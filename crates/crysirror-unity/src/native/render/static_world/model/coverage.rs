// SPDX-License-Identifier: MPL-2.0
//! Execute UV-dependent depth predicates and color expressions for the shared
//! material renderer. Screen-space and view-dependent operations need rasterization.
use super::{Engine, Pixels, TexEnv, UnityMaterial, material, world6};
use crate::{
    native::bind::{graphics::offscreen::sampling, props},
    shader::{self, ParamKind, ShaderInfo, SubProgram, SurfaceProgram},
};
use anyhow::{Context, Result, ensure};
use crysirror_dxbc::{
    Shader,
    fragment::{self, BATCH},
};
use crysirror_image::{
    ImageSurface,
    mip_sampler::{Filter, Sampler, Wrap},
};
use std::{collections::BTreeSet, fmt::Write, sync::Arc};

// Keep engine access and texture acquisition on the calling thread. Only
// partition independent texels once the sampled maps are immutable.
fn bake_texels(
    img: &mut ImageSurface,
    run: impl Fn(usize, &[[f32; 2]; BATCH], &mut [[u8; 4]]) + Sync,
) {
    bake_with_uv(img, None, |first, uv, _, pixels| run(first, uv, pixels));
}

// A full UV buffer at 4096² takes 128 MiB. Each worker owns at most
// one band (~512 KiB, or a single wide scanline) while evaluating it.
pub(super) fn bake_with_uv(
    img: &mut ImageSurface,
    data: Option<&super::MeshData>,
    run: impl Fn(usize, &[[f32; 2]; BATCH], &[[f32; 2]; BATCH], &mut [[u8; 4]]) + Sync,
) {
    use rayon::prelude::*;
    let (width, height) = (img.width as usize, img.height as usize);
    if width == 0 || height == 0 {
        return;
    }
    let data = data.filter(|d| !d.uv[1].is_empty() && d.uv[0].len() == d.uv[1].len());
    let tile = if data.is_some() { (65536 / width).max(1) * width } else { 4096 };
    let shade = |index: usize, bytes: &mut [u8]| {
        let first = index * tile;
        let secondary = data.map_or_else(Vec::new, |mesh| {
            super::eye::secondary_rows(mesh, width, height, first / width, (first + bytes.len() / 4) / width)
        });
        for (block, pixels) in bytes.as_chunks_mut::<4>().0.chunks_mut(BATCH).enumerate() {
            let start = first + block * BATCH;
            let uv = std::array::from_fn(|offset| {
                let i = start + offset.min(pixels.len() - 1);
                [
                    ((i % width) as f32 + 0.5) / width as f32,
                    1. - ((i / width) as f32 + 0.5) / height as f32,
                ]
            });
            let uv1 = std::array::from_fn(|lane| {
                secondary.get(block * BATCH + lane.min(pixels.len() - 1))
                    .copied().unwrap_or_default().to_array()
            });
            run(start, &uv, &uv1, pixels);
        }
    };
    if img.rgba.len() <= tile * 4 {
        shade(0, &mut img.rgba);
    } else {
        img.rgba.par_chunks_mut(tile * 4).enumerate().for_each(|(i, t)| shade(i, t));
    }
}

fn stages<'a>(info: &'a ShaderInfo, m: &UnityMaterial) -> Option<(&'a SubProgram, &'a SubProgram)> {
    let mut keys: BTreeSet<_> = m.keywords.iter().cloned().collect();
    keys.insert("_ALPHATEST_ON".into());
    keys.remove("WRITE_NORMAL_BUFFER");
    let pass =
        info.sub_shaders.first()?.passes.iter().find(|p| {
            matches!(p.name.as_str(), "DepthOnly" | "DepthForwardOnly") && !p.extra_stages
        })?;
    let ps = shader::select(&pass.fragment, &keys)?;
    if !ps.keywords.contains("_ALPHATEST_ON") || ps.keywords.contains("WRITE_NORMAL_BUFFER") {
        return None;
    }
    let vs = pass
        .vertex
        .iter()
        .find(|v| v.keywords == ps.keywords && v.tier == ps.tier)
        .or_else(|| shader::select(&pass.vertex, &ps.keywords))?;
    Some((vs, ps))
}

fn link(blob: &shader::ProgramBlob, vs: &SubProgram, ps: &SubProgram) -> Result<SurfaceProgram> {
    let vertex = Shader::parse(shader::program(blob, vs.blob_index)?)?;
    let pixel = Shader::parse(shader::program(blob, ps.blob_index)?)?;
    let uv =
        fragment::uv0_register(&vertex, &pixel).context("vertex stage does not forward UV0")?;
    Ok(SurfaceProgram {
        uv,
        secondary: fragment::uv_register(&vertex, &pixel, 1),
        pixel,
        bindings: ps.resolved_d3d11(blob)?,
    })
}

fn uniform(
    info: &ShaderInfo,
    m: &UnityMaterial,
    ps: &SubProgram,
    slot: u32,
    word: u32,
    linear: bool,
) -> Option<u32> {
    let b = ps
        .buffers
        .iter()
        .find(|b| b.slot == slot && matches!(b.name.as_str(), "UnityPerMaterial" | "$Globals"))?;
    let byte = word.checked_mul(4)?;
    for p in &b.params {
        let ParamKind::Vector { dim } = p.kind else {
            continue;
        };
        if p.array != 0
            || !matches!(p.ty, 0 | 3)
            || p.offset % 4 != 0
            || byte < p.offset
            || (byte - p.offset) / 4 >= dim
        {
            continue;
        }
        let k = p.name.as_str();
        let lane = ((byte - p.offset) / 4) as usize;
        let prop = info.properties.iter().find(|v| v.name == k);
        if let Some(prop) = prop {
            match prop.ty {
                2 | 3 if lane == 0 => return Some(m.float(k).unwrap_or(prop.default[0]).to_bits()),
                0 | 1 => {
                    let mut c = m.color(k).unwrap_or(prop.default);
                    if prop.ty == 0 && linear {
                        c = world6::linear_color(c)
                    }
                    return Some(c.get(lane)?.to_bits());
                }
                _ => return None,
            }
        }
        if let Some(map) = k.strip_suffix("_ST").and_then(|n| m.texture(n)) {
            return Some(
                [map.scale[0], map.scale[1], map.offset[0], map.offset[1]]
                    .get(lane)?
                    .to_bits(),
            );
        }
    }
    None
}

#[derive(Debug)]
struct Map {
    id: Option<i32>,
    default: [f32; 4],
    inline: Option<u32>,
    sampler_source: Option<i32>,
}

fn bind(info: &ShaderInfo, m: &UnityMaterial, ps: &SubProgram, t: u32, s: u32) -> Option<Map> {
    let tex = ps.textures.iter().find(|p| p.slot == t && p.dim == 2)?;
    let prop = info
        .properties
        .iter()
        .find(|v| v.name == tex.name && v.ty == 4)?;
    let id = |k: &str| i32::try_from(m.texture(k)?.texture.path_id).ok();
    let inline = ps.samplers.iter().find(|(_, reg)| *reg == s).map(|v| v.0);
    let sampler_source = if let Some(bits) = inline {
        if bits > 255 || bits & 3 == 3 {
            return None;
        }
        None
    } else {
        let owner = ps.textures.iter().find(|p| p.sampler == Some(s))?;
        if id(&tex.name).is_some() {
            Some(id(&owner.name)?)
        } else {
            None
        }
    };
    Some(Map {
        id: id(&tex.name),
        default: shader::default_texture_value(&prop.texture_default),
        inline,
        sampler_source,
    })
}

pub(super) struct Coverage {
    pub albedo: TexEnv,
    program: fragment::Coverage,
    maps: Vec<Map>,
}

impl Coverage {
    fn specialize(
        info: &ShaderInfo,
        m: &UnityMaterial,
        pass: &SurfaceProgram,
        linear: bool,
    ) -> Option<Self> {
        let ps = &pass.bindings;
        let program = fragment::Coverage::compile(&pass.pixel, pass.uv, |s, w| {
            uniform(info, m, ps, s, w, linear)
        })?;
        let maps = program
            .samples
            .iter()
            .map(|&(t, s)| bind(info, m, ps, t, s))
            .collect::<Option<Vec<_>>>()?;
        let albedo = ["_BaseColorMap", "_BaseMap", "_MainTex", "_AlbedoMap"]
            .iter()
            .find_map(|k| m.texture(k))?
            .clone();
        // UV0 in the shader is absolute. A tiled albedo cannot represent
        // an independent, non-periodic mask in the same PBR image.
        if albedo.scale != [1.; 2] || albedo.offset != [0.; 2] {
            return None;
        }
        Some(Self {
            albedo,
            program,
            maps,
        })
    }

    pub(super) fn read(e: &Engine, m: &UnityMaterial) -> Option<Self> {
        if m.float("_SurfaceType") != Some(0.)
            || m.keyword("_SURFACE_TYPE_TRANSPARENT")
            || !(m.keyword("_ALPHATEST_ON") || m.float("_AlphaCutoffEnable") == Some(1.))
        {
            return None;
        }
        let id = m.shader_id?;
        let info = material::shader_info(e, id).ok()?;
        let (vs, ps) = stages(&info, m)?;
        let pass = linked(e, id, vs, ps)?;
        Self::specialize(&info, m, &pass, e.settings().ok()?.quality.color_space == 1)
    }

    pub(super) fn key(
        &self,
        key: &mut String,
        revision: Option<&dyn Fn(i32) -> Result<u64>>,
    ) -> Result<()> {
        write!(key, ":depth:{:?}:{:?}", self.program, self.maps)?;
        if let Some(f) = revision {
            for id in self
                .maps
                .iter()
                .flat_map(|m| [m.id, m.sampler_source])
                .flatten()
            {
                write!(key, ":{}", f(id)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn bake(&self, e: &Engine, img: &mut ImageSurface, inputs: &mut BakeMaps<'_>) -> Result<()> {
        let solid = |i: usize, _| self.maps[i].default;
        if self.maps.iter().all(|m| m.id.is_none()) && !self.program.uses_uv_math() {
            let alpha = if self.program.visible([0.; 2], solid) {
                255
            } else {
                0
            };
            for p in img.rgba.chunks_exact_mut(4) {
                p[3] = alpha
            }
            return Ok(());
        }
        let sources = inputs.load_maps(e, &self.maps)?;
        let samplers = bind_maps(&self.maps, &sources, |id| Ok(sampling(e, id)?))?;
        ensure!(
            samplers.len() == self.program.samples.len(),
            "depth texture bindings"
        );
        let program = self
            .program
            .specialize(|i| samplers[i].is_none().then_some(self.maps[i].default));
        if let Some(visible) = program.constant_visibility() {
            for p in img.rgba.chunks_exact_mut(4) {
                p[3] = if visible { 255 } else { 0 };
            }
            return Ok(());
        }
        bake_texels(img, |_, uv, p| {
            let visible = program.visible_batch(uv, |j, uv| {
                samplers[j]
                    .as_ref()
                    .map_or_else(|| solid(j, uv), |s| s.sample(uv, [0.; 2], [0.; 2]))
            });
            for (dst, show) in p.iter_mut().zip(visible) {
                dst[3] = if show { 255 } else { 0 };
            }
        });
        Ok(())
    }
}

fn linked(e: &Engine, id: i32, vs: &SubProgram, ps: &SubProgram) -> Option<Arc<SurfaceProgram>> {
    let key = (id, vs.blob_index, ps.blob_index);
    let cached = e.gfx().ok()?.surface_programs.get(&key).cloned();
    let pass = match cached {
        Some(pass) => pass?,
        None => {
            let pass = props::with_fields(e, id, |fields, _| {
                link(&shader::d3d11_blob(fields)?, vs, ps)
            })
            .ok()?
            .ok()
            .map(Arc::new);
            e.gfx().ok()?.surface_programs.insert(key, pass.clone());
            pass?
        }
    };
    Some(pass)
}
/// One output image only. Color and coverage sample the original upload,
/// never the working image modified by conversion or a previous stage.
pub(super) struct BakeMaps<'a> {
    base_id: i32,
    base: &'a Pixels,
    auxiliary: Vec<(i32, Pixels)>,
}

impl<'a> BakeMaps<'a> {
    pub(super) fn new(base_id: i32, base: &'a Pixels) -> Self {
        Self { base_id, base, auxiliary: Vec::new() }
    }

    pub(super) fn retain_for(&mut self, mask: Option<&Coverage>) {
        self.retain_maps(mask.map_or(&[], |m| m.maps.as_slice()));
    }

    fn retain_maps(&mut self, maps: &[Map]) {
        self.auxiliary.retain(|(id, _)| maps.iter().any(|map| map.id == Some(*id)));
    }

    fn load_maps(&mut self, e: &Engine, maps: &[Map]) -> Result<Vec<Option<Pixels>>> {
        self.resolve(maps, |id| {
            material::model_pixels(e, id)?.with_context(|| format!("missing surface map {id}"))
        })
    }

    fn resolve(
        &mut self,
        maps: &[Map],
        mut load: impl FnMut(i32) -> Result<Pixels>,
    ) -> Result<Vec<Option<Pixels>>> {
        // Share only the immutable pixels. Each shader slot still binds its own sampler.
        let mut source = |id: i32| -> Result<Pixels> {
            if id == self.base_id {
                return Ok(self.base.clone());
            }
            if let Some((_, pixels)) = self.auxiliary.iter().find(|(key, _)| *key == id) {
                return Ok(pixels.clone());
            }
            let pixels = load(id)?;
            self.auxiliary.push((id, pixels.clone()));
            Ok(pixels)
        };
        maps.iter().map(|map| map.id.map(&mut source).transpose()).collect()
    }
}

fn bind_maps<'a>(
    maps: &[Map],
    sources: &'a [Option<Pixels>],
    settings: impl Fn(i32) -> Result<([Wrap; 2], Filter, f32, bool)>,
) -> Result<Vec<Option<Sampler<'a>>>> {
    let mut samplers = Vec::new();
    for (map, src) in maps.iter().zip(sources) {
        let (Some(id), Some(src)) = (map.id, src) else {
            samplers.push(None);
            continue;
        };
        let mut s = Sampler::from_rgba8(src.width, src.height, &src.rgba)?;
        s.srgb = settings(id)?.3;
        if let Some(bits) = map.inline {
            let wrap = |n: u32| {
                [Wrap::Repeat, Wrap::Clamp, Wrap::Mirror, Wrap::MirrorOnce][(n & 3) as usize]
            };
            s.wrap = [wrap(bits >> 2), wrap(bits >> 4)];
            s.filter = [Filter::Point, Filter::Bilinear, Filter::Trilinear][(bits & 3) as usize];
        } else {
            (s.wrap, s.filter, s.bias, _) =
                settings(map.sampler_source.context("missing surface sampler")?)?;
        }
        samplers.push(Some(s));
    }
    Ok(samplers)
}
// Derive UV-dependent colors from the compiled Forward expression or
// a proven, camera-independent deferred albedo output.
// Reflection binds arbitrary texture, sampler and parameter names.
pub(super) struct Gradient {
    pub albedo: TexEnv,
    program: fragment::Rgb,
    maps: Vec<Map>,
}

impl Gradient {
    fn stages<'a>(
        info: &'a ShaderInfo,
        m: &UnityMaterial,
    ) -> Option<(&'a SubProgram, &'a SubProgram)> {
        let pass =
            info.sub_shaders.first()?.passes.iter().find(|p| {
                matches!(p.name.as_str(), "Forward" | "ForwardOnly") && !p.extra_stages
            })?;
        let mut keys: BTreeSet<_> = m.keywords.iter().cloned().collect();
        keys.insert("_ALPHATEST_ON".into());
        let ps = shader::select(&pass.fragment, &keys)?;
        if !ps.keywords.contains("_ALPHATEST_ON")
            || ps.keywords.contains("_SURFACE_TYPE_TRANSPARENT")
        {
            return None;
        }
        let vs = pass
            .vertex
            .iter()
            .find(|v| v.keywords == ps.keywords && v.tier == ps.tier)
            .or_else(|| shader::select(&pass.vertex, &ps.keywords))?;
        Some((vs, ps))
    }

    fn specialize(info: &ShaderInfo, m: &UnityMaterial, pass: &SurfaceProgram) -> Option<Self> {
        let ps = &pass.bindings;
        let (name, albedo) = ["_BaseColorMap", "_BaseMap", "_MainTex"]
            .iter()
            .find_map(|&k| Some((k, m.texture(k)?.clone())))?;
        if albedo.scale != [1.; 2] || albedo.offset != [0.; 2] {
            return None;
        }
        let base = ps.textures.iter().find(|t| t.name == name)?.slot;
        let program =
            fragment::Rgb::masked_tint(&pass.pixel, base, pass.uv, pass.secondary, |s, w| {
                uniform(info, m, ps, s, w, true)
            })?;
        let maps = program
            .samples()
            .iter()
            .map(|&(t, s)| bind(info, m, ps, t, s))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            albedo,
            program,
            maps,
        })
    }

    pub(super) fn read(e: &Engine, m: &UnityMaterial) -> Option<Self> {
        if m.float("_SurfaceType") != Some(0.)
            || m.keyword("_SURFACE_TYPE_TRANSPARENT")
            || e.settings().ok()?.quality.color_space != 1
        {
            return None;
        }
        let id = m.shader_id?;
        let info = material::shader_info(e, id).ok()?;
        if m.float("_AlphaCutoffEnable") != Some(1.) {
            let (vs, ps) = Self::deferred_stages(&info, m)?;
            let pass = linked(e, id, vs, ps)?;
            return Self::deferred(&info, m, &pass);
        }
        let (vs, ps) = Self::stages(&info, m)?;
        let pass = linked(e, id, vs, ps)?;
        Self::specialize(&info, m, &pass)
    }

    fn deferred_stages<'a>(info: &'a ShaderInfo, m: &UnityMaterial) -> Option<(&'a SubProgram, &'a SubProgram)> {
        let sub = info.sub_shaders.first()?;
        let has_tag = |key: &str, value: &str| sub.tags.iter().any(|(k, v)|
            k.eq_ignore_ascii_case(key) && v.eq_ignore_ascii_case(value));
        if !has_tag("RenderPipeline", "HDRenderPipeline") || !has_tag("RenderType", "HDLitShader") {
            return None;
        }
        let pass = sub.passes.iter().find(|p| p.name == "GBuffer" && !p.extra_stages)?;
        let mut keys: BTreeSet<_> = m.keywords.iter().cloned().collect();
        keys.insert("DECALS_OFF".into());
        let ps = shader::select(&pass.fragment, &keys)?;
        if ps.keywords.contains("_ALPHATEST_ON") || ps.keywords.contains("_SURFACE_TYPE_TRANSPARENT") {
            return None;
        }
        let vs = pass.vertex.iter().find(|v| v.keywords == ps.keywords && v.tier == ps.tier)
            .or_else(|| shader::select(&pass.vertex, &ps.keywords))?;
        Some((vs, ps))
    }

    fn deferred(info: &ShaderInfo, m: &UnityMaterial, pass: &SurfaceProgram) -> Option<Self> {
        // HDRP Lit encodes diffuse (possibly already reduced by metallic)
        // in target 0. It is not a second albedo source for a metallic PBR map.
        if m.float("_Metallic").unwrap_or(0.) != 0. || m.texture("_MaskMap").is_some()
            || m.texture("_MetallicGlossMap").is_some() {
            return None;
        }
        let ps = &pass.bindings;
        let (name, albedo) = ["_BaseColorMap", "_BaseMap", "_MainTex", "_AlbedoMap"]
            .into_iter().find_map(|k| Some((k, m.texture(k)?.clone())))?;
        if albedo.scale != [1.; 2] || albedo.offset != [0.; 2] {
            return None;
        }
        let base = ps.textures.iter().find(|t| t.name == name)?.slot;
        let out = pass.pixel.outputs.iter().find(|s| s.index == 0 && s.semantic.eq_ignore_ascii_case("SV_Target")
            && s.mask & 7 == 7 && s.component == crysirror_dxbc::ComponentType::Float)?;
        let program = fragment::Rgb::target(&pass.pixel, out.register, pass.uv, pass.secondary,
            |s, w| uniform(info, m, ps, s, w, true))?;
        if !program.samples().iter().any(|&(slot, _)| slot == base) { return None; }
        let maps = program.samples().iter().map(|&(t,s)| bind(info,m,ps,t,s)).collect::<Option<Vec<_>>>()?;
        Some(Self { albedo, program, maps })
    }

    pub(super) fn factor(&self) -> Option<[f32; 3]> {
        let [map] = self.maps.as_slice() else { return None };
        if map.inline.is_some() || map.sampler_source != map.id { return None; }
        self.program.texture_factor()
    }
    pub(super) fn key(
        &self,
        key: &mut String,
        revision: Option<&dyn Fn(i32) -> Result<u64>>,
    ) -> Result<()> {
        write!(key, ":gradient:{:?}:{:?}", self.program, self.maps)?;
        if let Some(revision) = revision {
            for id in self
                .maps
                .iter()
                .flat_map(|m| [m.id, m.sampler_source])
                .flatten()
            {
                write!(key, ":{}", revision(id)?)?;
            }
        }
        Ok(())
    }
    pub(super) fn bake(
        &self,
        e: &Engine,
        img: &mut ImageSurface,
        data: &super::MeshData,
        inputs: &mut BakeMaps<'_>,
    ) -> Result<()> {
        let sources = inputs.load_maps(e, &self.maps)?;
        let samplers = bind_maps(&self.maps, &sources, |id| Ok(sampling(e, id)?))?;
        let program = self
            .program
            .specialize(|j| samplers[j].is_none().then_some(self.maps[j].default));
        let transfer = crysirror_image::color::srgb8_transfer();
        bake_with_uv(img, program.uses_secondary_uv().then_some(data), |_, uv, uv1, p| {
            let rgb = program.eval_batch(uv, uv1, |j, coord| {
                samplers[j].as_ref().map_or_else(
                    || self.maps[j].default,
                    |s| s.sample(coord, [0.; 2], [0.; 2]),
                )
            });
            for (dst, color) in p.iter_mut().zip(rgb) {
                dst[..3].copy_from_slice(&color.map(|x| transfer.encode(x)));
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PPtr;

    #[test]
    fn bake_maps_share_original_pixels_but_not_sampler_state() -> Result<()> {
        let base = Pixels {
            width: 2,
            height: 1,
            rgba: Arc::from([0, 0, 255, 255, 255, 255, 255, 0]),
            revision: 5,
        };
        let aux = Pixels { rgba: Arc::from([255, 0, 0, 255, 0, 255, 0, 255]), ..base.clone() };
        let slot = |id, inline| Map { id, default: [0.; 4], inline, sampler_source: Some(12) };
        let maps = [
            slot(Some(-7), Some(0)),
            slot(Some(9), Some(0)), // point, repeat
            slot(Some(9), None),    // use the sampler of texture 12
            slot(None, None),
            slot(Some(-7), Some(4)), // point, clamp U
        ];
        let mut inputs = BakeMaps::new(-7, &base);
        let mut fetched = Vec::new();
        let sources = inputs.resolve(&maps, |id| {
            fetched.push(id);
            Ok(aux.clone())
        })?;
        assert_eq!(fetched, [9]);
        assert!(sources[3].is_none());
        for (i, src) in [(0, &base), (1, &aux), (2, &aux), (4, &base)] {
            assert!(Arc::ptr_eq(&sources[i].as_ref().unwrap().rgba, &src.rgba));
        }
        let samplers = bind_maps(&maps, &sources, |id| {
            let wrap = if id == 12 { Wrap::Clamp } else { Wrap::Repeat };
            Ok(([wrap; 2], Filter::Point, 0., false))
        })?;
        let sample = |i: usize| {
            samplers[i].as_ref().unwrap().sample([1.25, 0.5], [0.; 2], [0.; 2])
        };
        assert_eq!(sample(0), [0., 0., 1., 1.]);
        assert_eq!(sample(4), [1., 1., 1., 0.]);
        assert_eq!(sample(1), [1., 0., 0., 1.]);
        assert_eq!(sample(2), [0., 1., 0., 1.]);
        assert!(samplers[3].is_none());

        // A later coverage pass still reads the original alpha, even after color conversion.
        let mut output = ImageSurface { width: 2, height: 1, rgba: base.rgba.to_vec() };
        output.rgba.fill(0);
        inputs.retain_maps(&maps[..2]);
        let mask = inputs.resolve(&maps[..2], |_| unreachable!("second decode during coverage"))?;
        assert_eq!(mask[0].as_ref().unwrap().rgba[3], 255);
        assert_eq!(output.rgba[3], 0);
        assert!(Arc::ptr_eq(&mask[1].as_ref().unwrap().rgba, &aux.rgba));
        inputs.retain_for(None);
        assert!(inputs.auxiliary.is_empty());
        Ok(())
    }

    #[test]
    fn bake_maps_reload_after_upload_and_propagate_missing_sources() -> Result<()> {
        let mut base = Pixels { width: 1, height: 1, rgba: Arc::from([1, 2, 3, 4]), revision: 1 };
        let mut aux = base.clone();
        let maps = [11, 12].map(|id| Map {
            id: Some(id), default: [0.; 4], inline: Some(0), sampler_source: None,
        });
        let before = BakeMaps::new(11, &base).resolve(&maps, |_| Ok(aux.clone()))?;
        Arc::make_mut(&mut base.rgba)[0] = 55;
        Arc::make_mut(&mut aux.rgba)[0] = 99;
        base.revision += 1;
        aux.revision += 1;
        let mut inputs = BakeMaps::new(11, &base);
        assert!(inputs.resolve(&maps, |_| anyhow::bail!("missing upload")).is_err());
        let after = inputs.resolve(&maps, |id| {
            assert_eq!(id, 12);
            Ok(aux.clone())
        })?;
        for (i, expected) in [55, 99].into_iter().enumerate() {
            let old = before[i].as_ref().unwrap();
            let new = after[i].as_ref().unwrap();
            assert_eq!((old.revision, old.rgba[0]), (1, 1));
            assert_eq!((new.revision, new.rgba[0]), (2, expected));
        }
        Ok(())
    }

    fn tex(id: i64) -> TexEnv {
        TexEnv {
            texture: PPtr {
                file_id: 0,
                path_id: id,
            },
            scale: [1.; 2],
            offset: [0.; 2],
        }
    }

    #[test]
    #[ignore = "set UNITY_DEPTH_BUNDLE to an installed HDRP Shader Graph bundle"]
    fn graph_deferred_direct_rgb_from_installed_output() -> Result<()> {
        use crysirror_core::service::MemoryAssetReader;
        let bundle = crate::bundle::Bundle::open(Arc::new(MemoryAssetReader(
            std::fs::read(std::env::var("UNITY_DEPTH_BUNDLE")?)?.into(),
        )))?;
        let mut direct = 0;
        let mut declined = 0;
        for n in bundle.nodes.iter().filter(|n| n.flags & 4 != 0) {
            let f = crate::SerializedFile::open(bundle.reader(n))?;
            for o in f.objects.iter().filter(|o| o.class_id == 48) {
                let fields = f.decode(o)?;
                let info = ShaderInfo::decode(&fields)?;
                let mut m = UnityMaterial::default();
                let color = [0.25, 0.5, 0.875, 0.125];
                m.colors.insert("_Color".into(), color);
                m.textures.insert("_MainTex".into(), tex(1));
                let Some((vs, ps)) = Gradient::deferred_stages(&info, &m) else {continue};
                let blob = shader::d3d11_blob(&fields)?;
                let pass = link(&blob, vs, ps)?;
                let Some(surface) = Gradient::deferred(&info, &m, &pass) else {
                    declined += 1;
                    continue;
                };
                let Some(factor) = surface.factor() else {continue};
                let sample = [0.75, 0.375, 0.25, 0.5];
                let rgb = surface.program.eval([0.4, 0.6], [0.; 2], |slot, xy| {
                    assert_eq!(surface.maps[slot].id, Some(1));
                    assert_eq!(xy, [0.4, 0.6]);
                    sample
                });
                for i in 0..3 {
                    assert_eq!(factor[i], world6::linear_color(color)[i]);
                    assert_eq!(rgb[i], sample[i] * factor[i]);
                }
                m.floats.insert("_Metallic".into(), 0.5);
                ensure!(Gradient::deferred(&info, &m, &pass).is_none());
                direct += 1;
            }
        }
        eprintln!("installed deferred direct={direct} declined={declined}");
        ensure!(direct > 0 && declined > 0);
        Ok(())
    }

    #[test]
    fn surface_secondary_rows_match_full_map_across_bands_overlap_and_clipping() {
        use crate::native::gfx::SubMesh;
        use glam::Vec4;
        let mut data = super::super::MeshData::default();
        data.uv[0] = vec![
            Vec4::ZERO, Vec4::ZERO, Vec4::X, Vec4::Y, Vec4::X + Vec4::Y,
            Vec4::new(-0.25, 0.1, 0., 0.), Vec4::new(0.7, 0.45, 0., 0.),
            Vec4::new(0.25, 1.25, 0., 0.),
        ];
        data.uv[1] = vec![
            Vec4::ZERO, Vec4::Y, Vec4::X + Vec4::Y, Vec4::ZERO,
            Vec4::X, Vec4::X, Vec4::X, Vec4::X,
        ];
        data.submeshes.push(SubMesh {
            base_vertex: 1,
            indices: vec![0, 1, 2, 1, 3, 2, 4, 5, 6, 2, 3, 2, 11, 2, 3],
            ..Default::default()
        });
        let (width, height) = (513, 355);
        let mut img = ImageSurface {
            width: width as u32, height: height as u32, rgba: vec![29; width * height * 4],
        };
        let reference = super::super::eye::secondary_rows(&data, width, height, 0, height);
        assert_eq!(reference[width * 128 + 128], glam::Vec2::X);
        bake_with_uv(&mut img, Some(&data), |start, _, secondary, pixels| {
            for (j, p) in pixels.iter_mut().enumerate() {
                assert_eq!(secondary[j], reference[start + j].to_array());
                p[0] = (start + j) as u8;
            }
        });
        for (i, p) in img.rgba.chunks_exact(4).enumerate() {
            assert_eq!(p, [i as u8, 29, 29, 29]);
        }
        data.uv[1].clear();
        bake_with_uv(&mut img, Some(&data), |_, _, secondary, _| {
            assert!(secondary.iter().all(|v| *v == [0.; 2]));
        });
    }

    #[test]
    fn surface_tiles_preserve_uv_and_alpha_at_partial_rows() {
        let mut img = ImageSurface {
            width: 137,
            height: 79,
            rgba: vec![73; 137 * 79 * 4],
        };
        bake_texels(&mut img, |first, uvs, pixels| {
            for (offset, (uv, p)) in uvs.iter().zip(pixels).enumerate() {
                let i = first + offset;
                p[0] = (uv[0] * 137.) as u8;
                p[1] = ((1. - uv[1]) * 79.) as u8;
                p[2] = i as u8;
            }
        });
        for (i, p) in img.rgba.chunks_exact(4).enumerate() {
            assert_eq!(p, [(i % 137) as u8, (i / 137) as u8, i as u8, 73]);
        }
    }

    #[test]
    #[ignore = "set UNITY_DEPTH_BUNDLE to an installed Shader Graph bundle"]
    fn graph_coverage_installed_gradient() -> Result<()> {
        use crysirror_core::service::MemoryAssetReader;
        let b = crate::bundle::Bundle::open(Arc::new(MemoryAssetReader(
            std::fs::read(std::env::var("UNITY_DEPTH_BUNDLE")?)?.into(),
        )))?;
        let mut count = 0;
        for n in b.nodes.iter().filter(|n| n.flags & 4 != 0) {
            let f = crate::SerializedFile::open(b.reader(n))?;
            for o in f.objects.iter().filter(|o| o.class_id == 48) {
                let fields = f.decode(o)?;
                let info = ShaderInfo::decode(&fields)?;
                if !info.properties.iter().any(|p| p.name == "_GradationPower") {
                    continue;
                }
                let mut m = UnityMaterial::default();
                m.textures.insert("_MainTex".into(), tex(1));
                m.textures.insert("_ColorMask".into(), tex(2));
                for (i, k) in ["_Color", "_UnderColor", "_TopColor"].iter().enumerate() {
                    let mut c = [0.; 4];
                    c[i] = 1.;
                    m.colors.insert(k.to_string(), c);
                }
                for name in ["_TopGradation", "_UnderGradation"] {
                    m.floats.insert(name.into(), 1.);
                }
                m.floats.insert("_GradationPower".into(), 0.);
                let (vs, ps) = Gradient::stages(&info, &m).context("gradient stages")?;
                let blob = shader::d3d11_blob(&fields)?;
                let pass = link(&blob, vs, ps)?;
                let gradient = Gradient::specialize(&info, &m, &pass).with_context(|| {
                    format!(
                        "gradient {:?}/{:?} {:?}",
                        pass.uv, pass.secondary, ps.keywords
                    )
                })?;
                let eval = |g: &Gradient, r: f32| {
                    g.program.eval([0.1, 0.4], [0.6, 0.8], |i, uv| match i {
                        0 => {
                            assert_eq!(uv, [0.1, 0.4]);
                            [r, 0.5, 0.5, 1.]
                        }
                        1 => [0., 0.5, 0.5, 0.],
                        2 => {
                            assert_eq!(uv, [0.6, 0.8]);
                            g.maps[i].default
                        }
                        _ => g.maps[i].default,
                    })
                };
                for mask in 0..(1usize << gradient.maps.len().min(6)) {
                    let solid = |j: usize| {
                        (j < 6 && mask & (1 << j) != 0).then_some(gradient.maps[j].default)
                    };
                    let specialized = gradient.program.specialize(solid);
                    let uv = std::array::from_fn(|i| [i as f32 / 15., 1. - i as f32 / 17.]);
                    let uv1 = uv.map(|[x, y]| [x * 0.42, y + 0.3]);
                    let fetch = |j, xy: [f32; 2]| solid(j).unwrap_or([xy[0], xy[1], 0.2, 0.8]);
                    let batch = specialized.eval_batch(&uv, &uv1, fetch);
                    for i in 0..BATCH {
                        let reference = gradient.program.eval(uv[i], uv1[i], fetch);
                        assert_eq!(batch[i].map(f32::to_bits), reference.map(f32::to_bits));
                    }
                    for i in 0..31 {
                        let u = i as f32 / 29.;
                        let a = [u, 1. - u];
                        let b = [u * 0.42, 0.3 + u];
                        let sample = |j, xy: [f32; 2]| solid(j).unwrap_or([xy[0], xy[1], 0.2, 0.8]);
                        let original = gradient.program.eval(a, b, sample);
                        let baked = specialized.eval(a, b, |j, xy| {
                            assert!(solid(j).is_none());
                            sample(j, xy)
                        });
                        assert_eq!(original.map(f32::to_bits), baked.map(f32::to_bits));
                    }
                }
                let color = eval(&gradient, 1.);
                assert_eq!(color, eval(&gradient, 0.));
                for (actual, w) in color.into_iter().zip([0.25, 0.25, 0.5]) {
                    assert!((actual - (0.6038274 * w + 0.03)).abs() < 1e-5, "{color:?}");
                }
                m.floats.insert("_GradationPower".into(), 1.);
                let changed = Gradient::specialize(&info, &m, &pass).unwrap();
                assert!((eval(&changed, 1.)[2] - (0.6038274 * 0.25 + 0.03)).abs() < 1e-5);
                // Renaming the graph, custom properties and even the base
                // slot cannot change the expression selected from bytecode.
                let mut renamed = info.clone();
                renamed.name = "Other/Surface".into();
                let mut pass = pass;
                let rename = |s: &str| {
                    if s == "_MainTex" {
                        "_BaseMap".to_owned()
                    } else {
                        format!("renamed{s}")
                    }
                };
                for p in &mut renamed.properties {
                    p.name = rename(&p.name);
                }
                for t in &mut pass.bindings.textures {
                    t.name = rename(&t.name);
                }
                for cb in &mut pass.bindings.buffers {
                    for p in &mut cb.params {
                        p.name = rename(&p.name);
                    }
                }
                m.colors = m.colors.into_iter().map(|(k, v)| (rename(&k), v)).collect();
                m.floats = m.floats.into_iter().map(|(k, v)| (rename(&k), v)).collect();
                m.textures = m
                    .textures
                    .into_iter()
                    .map(|(k, v)| (rename(&k), v))
                    .collect();
                let other = Gradient::specialize(&renamed, &m, &pass).context("renamed graph")?;
                assert_eq!(eval(&changed, 1.), eval(&other, 1.));
                // Keep names unchanged and remove the packed dot product.
                for op in &mut pass.pixel.program.instructions {
                    if op.opcode == 15 {
                        op.opcode = 56
                    }
                }
                assert!(Gradient::specialize(&renamed, &m, &pass).is_none());
                count += 1;
            }
        }
        assert!(count > 0);
        Ok(())
    }

    #[test]
    #[ignore = "set UNITY_DEPTH_BUNDLE to an installed Shader Graph bundle"]
    fn graph_coverage_installed_depth_predicate() -> Result<()> {
        use crysirror_core::service::MemoryAssetReader;
        let path = std::env::var("UNITY_DEPTH_BUNDLE")?;
        let b =
            crate::bundle::Bundle::open(Arc::new(MemoryAssetReader(std::fs::read(path)?.into())))?;
        let mut checked = 0;
        let mut dither = 0;
        for n in &b.nodes {
            if n.flags & 4 == 0 {
                continue;
            }
            let f = crate::SerializedFile::open(b.reader(n))?;
            for o in f.objects.iter().filter(|o| o.class_id == 48) {
                let fields = f.decode(o)?;
                let info = ShaderInfo::decode(&fields)?;
                if !info.properties.iter().any(|p| p.name == "_AlphaMask2") {
                    continue;
                }
                let mut m = UnityMaterial::default();
                m.textures.insert("_MainTex".into(), tex(1));
                let Some((vs, ps)) = stages(&info, &m) else {
                    continue;
                };
                let blob = shader::d3d11_blob(&fields)?;
                let original = Shader::parse(shader::program(&blob, ps.blob_index)?)?;
                if original
                    .program
                    .instructions
                    .iter()
                    .any(|i| i.opcode == 105)
                {
                    // Screen coordinates drive the screen-space dither table.
                    if let Ok(pass) = link(&blob, vs, ps) {
                        assert!(Coverage::specialize(&info, &m, &pass, true).is_none());
                    }
                    dither += 1;
                    continue;
                }
                let pass = link(&blob, vs, ps)?;
                let bake = |m: &UnityMaterial| {
                    Coverage::specialize(&info, m, &pass, true).context("unbound depth shader")
                };
                let default = bake(&m)?;
                assert_eq!(default.program.samples, [(0, 0), (1, 0)]);
                assert!(
                    default
                        .program
                        .visible([0.5; 2], |i, _| default.maps[i].default)
                );
                assert_eq!(default.maps[0].default, [1.; 4]);
                assert_eq!(default.maps[1].default, [1.; 4]);
                m.textures.insert("_AlphaMask".into(), tex(17));
                m.textures.insert("_AlphaMask2".into(), tex(31));
                for k in ["_alpha_a", "_alpha_b", "_alpha_d"] {
                    m.floats.insert(k.into(), 1.);
                }
                let mask = bake(&m)?;
                assert_eq!((mask.maps[0].id, mask.maps[1].id), (Some(17), Some(31)));
                let visible = |b: &Coverage, a: [f32; 4], d: f32| {
                    let texels = [a, [d, 1., 1., 1.]];
                    let reference = b.program.visible([0.5; 2], |i, _| texels[i]);
                    for fixed in 0u8..4 {
                        let reduced = b
                            .program
                            .specialize(|i| (fixed & (1 << i) != 0).then_some(texels[i]));
                        assert_eq!(
                            reference,
                            reduced.visible([0.5; 2], |i, _| {
                                assert_eq!(fixed & (1 << i), 0);
                                texels[i]
                            })
                        );
                    }
                    reference
                };
                let coords = std::array::from_fn(|i| [i as f32 / 15., 1. - i as f32 / 17.]);
                let fetch = |j, [x, y]: [f32; 2]| if j == 0 { [x, y, x, 1.] } else { [y; 4] };
                assert_eq!(
                    mask.program.visible_batch(&coords, fetch),
                    coords.map(|xy| mask.program.visible(xy, fetch))
                );
                assert!(visible(&mask, [1.; 4], 0.3));
                assert!(!visible(&mask, [1.; 4], 0.29));
                assert!(!visible(&mask, [1., 0., 1., 1.], 1.));
                assert!(!visible(&mask, [0., 1., 1., 1.], 1.));
                m.floats.insert("_alpha_c".into(), 1.);
                assert!(visible(&bake(&m)?, [0., 0., 1., 0.], 1.));
                m.floats.insert("_ExGloss".into(), 0.5);
                assert!(visible(&bake(&m)?, [0.; 4], 0.));
                let key = |b: &Coverage, id| -> Result<_> {
                    let mut k = String::new();
                    b.key(&mut k, Some(&|i| Ok(u64::from(i == id))))?;
                    Ok(k)
                };
                assert_ne!(key(&mask, 0)?, key(&mask, 17)?);
                assert_ne!(key(&mask, 0)?, key(&mask, 31)?);
                assert_ne!(key(&mask, 0)?, key(&bake(&m)?, 0)?);
                checked += 1;
            }
        }
        assert!(checked > 0 && dither > 0);
        Ok(())
    }
}
