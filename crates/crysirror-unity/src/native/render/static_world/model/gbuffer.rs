// SPDX-License-Identifier: MPL-2.0
//! HDRP Lit stores a material feature id in GBuffer2.a. For transmission
//! and subsurface scattering the Lit BSDF sets metallic to zero. A material
//! property named _Metallic can still drive an unrelated graph expression.
use super::{Engine, UnityMaterial, material};
use crate::{
    native::bind::props,
    shader::{self, ShaderInfo},
};
use anyhow::Result;
use crysirror_asset::pbr::PbrMaterial;
use crysirror_dxbc::{ComponentType, Shader, fragment};

pub(super) fn resolve(e: &Engine, m: &UnityMaterial) -> bool {
    if m.float("_SurfaceType") != Some(0.)
        || m.keyword("_SURFACE_TYPE_TRANSPARENT")
        || (m.float("_Metallic").unwrap_or(0.) == 0.
            && m.texture("_MaskMap").is_none()
            && m.texture("_MetallicGlossMap").is_none())
    {
        return false;
    }
    let Some(id) = m.shader_id else { return false };
    if let Some(found) = e
        .gfx()
        .ok()
        .and_then(|gfx| gfx.graph_dielectrics.get(&id).copied())
    {
        return found;
    }
    let Ok(info) = material::shader_info(e, id) else {
        return false;
    };
    let result = inspect(&info, || {
        props::with_fields(e, id, |fields, _| shader::d3d11_blob(fields))?
    })
    .unwrap_or(false);
    if let Ok(mut gfx) = e.gfx() {
        gfx.graph_dielectrics.insert(id, result);
    }
    result
}

// MaterialGBufferMacros.hlsl and Lit.hlsl, PackFloatInt8bit(coatMask, featureId, 8).
// Accept only normalized 8-bit literals, including shader float rounding.
fn dielectric(alpha: f32) -> bool {
    let packed = alpha * 255.;
    (0.0..=1.0).contains(&alpha)
        && (packed - packed.round()).abs() <= 0.0001
        && matches!((packed.round() as u32) >> 5, 1..=3)
}

fn feature(pixel: &Shader) -> Option<f32> {
    let target = pixel.outputs.iter().find(|o| {
        o.semantic.eq_ignore_ascii_case("SV_Target")
            && o.index == 2
            && o.component == ComponentType::Float
            && o.mask & 8 != 0
    })?;
    fragment::immediate_output(pixel, target.register, 3)
}

fn inspect(info: &ShaderInfo, load: impl FnOnce() -> Result<shader::ProgramBlob>) -> Result<bool> {
    let Some(sub) = info.sub_shaders.first() else {
        return Ok(false);
    };
    let tag = |k: &str, v: &str| {
        sub.tags
            .iter()
            .any(|(key, value)| key.eq_ignore_ascii_case(k) && value.eq_ignore_ascii_case(v))
    };
    if !tag("RenderPipeline", "HDRenderPipeline") || !tag("RenderType", "HDLitShader") {
        return Ok(false);
    }
    let mut passes = sub.passes.iter().filter(|p| p.name == "GBuffer");
    let Some(pass) = passes.next() else {
        return Ok(false);
    };
    if passes.next().is_some() || pass.extra_stages || pass.fragment.is_empty() {
        return Ok(false);
    }
    let blob = load()?;
    // Cached per shader, so reject mixed variants and dynamic feature ids.
    for ps in &pass.fragment {
        let pixel = Shader::parse(shader::program(&blob, ps.blob_index)?)?;
        if !feature(&pixel).is_some_and(dielectric) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn apply(pbr: &mut PbrMaterial, nonmetal: bool) {
    if nonmetal {
        pbr.metallic_factor = 0.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world6;
    use anyhow::ensure;
    #[test]
    fn feature_id_is_independent_of_clear_coat() {
        for packed in 0u32..=255 {
            assert_eq!(
                dielectric(packed as f32 / 255.),
                (32..128).contains(&packed)
            );
        }
        for x in [f32::NAN, -1., 0.5, 2.] {
            assert!(!dielectric(x));
        }
        let mut p = PbrMaterial::default();
        p.metallic_factor = 0.9;
        p.metallic_roughness_texture = Some(5);
        apply(&mut p, false);
        assert_eq!(p.metallic_factor, 0.9);
        apply(&mut p, true);
        assert_eq!(p.metallic_factor, 0.);
        assert_eq!(p.metallic_roughness_texture, Some(5));
    }

    #[test]
    #[ignore = "set UNITY_DEPTH_BUNDLE to an installed HDRP Shader Graph bundle"]
    fn installed_scattering_does_not_consume_graph_tint_as_metal() -> Result<()> {
        use crysirror_core::service::MemoryAssetReader;
        let bundle = crate::bundle::Bundle::open(std::sync::Arc::new(MemoryAssetReader(
            std::fs::read(std::env::var("UNITY_DEPTH_BUNDLE")?)?.into(),
        )))?;
        let mut count = 0;
        for node in bundle.nodes.iter().filter(|n| n.flags & 4 != 0) {
            let file = crate::SerializedFile::open(bundle.reader(node))?;
            for obj in file.objects.iter().filter(|o| o.class_id == 48) {
                let fields = file.decode(obj)?;
                let info = ShaderInfo::decode(&fields)?;
                if !inspect(&info, || shader::d3d11_blob(&fields))? {
                    continue;
                }
                let mut m = UnityMaterial::default();
                m.floats.insert("_Metallic".into(), 0.25);
                m.floats.insert("_SurfaceType".into(), 0.);
                let (mut p, _) = world6::engine_material(&m, &mut |_, _| Ok(None))?;
                ensure!(p.metallic_factor == 0.25);
                apply(&mut p, true);
                ensure!(p.metallic_factor == 0. && m.float("_Metallic") == Some(0.25));
                eprintln!("deferred dielectric {}", info.name);
                count += 1;
            }
        }
        ensure!(count > 0);
        Ok(())
    }
}
