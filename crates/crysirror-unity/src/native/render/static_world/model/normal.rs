// SPDX-License-Identifier: MPL-2.0
//! Primary tangent normal for the HDRP material proxy. Prove the graph's
//! unpack before mapping a saved texture. Detail layers still need the graph.
use super::{Engine, UnityMaterial, material};
use crate::{
    native::bind::props,
    shader::{self, Property, ShaderInfo},
};
use anyhow::{Context, Result};
use crysirror_dxbc::{
    Shader,
    decode::{Instruction, Operand, RegType},
    fragment,
};

pub(super) fn resolve(e: &Engine, id: i32, m: &mut UnityMaterial) {
    if m.float("_SurfaceType") != Some(0.)
        || m.keyword("_SURFACE_TYPE_TRANSPARENT")
        || m.texture("_BumpMap").is_none()
        || m.texture("_NormalMap").is_some()
        || (m.float("_AlphaCutoffEnable").is_none() && m.texture("_BaseColorMap").is_none())
    {
        return;
    }
    let Ok(info) = material::shader_info(e, id) else {
        return;
    };
    map_primary(m, &info.properties, |scaled| {
        if let Some(cached) = e
            .gfx()
            .ok()
            .and_then(|g| g.graph_primary_normals.get(&id).copied())
        {
            return cached;
        }
        let result = (|| -> Result<bool> {
            let blob = props::with_fields(e, id, |fields, _| shader::d3d11_blob(fields))??;
            inspect(&info, &blob, scaled)
        })()
        .unwrap_or(false);
        if let Ok(mut gfx) = e.gfx() {
            gfx.graph_primary_normals.insert(id, result);
        }
        result
    });
}

fn map_primary(m: &mut UnityMaterial, props: &[Property], uses_map: impl FnOnce(bool) -> bool) {
    if m.texture("_NormalMap").is_some()
        || !props.iter().any(|p| {
            p.name == "_BumpMap"
                && p.ty == 4
                && p.texture_dim == 2
                && p.texture_default.eq_ignore_ascii_case("bump")
        })
    {
        return;
    }
    let Some(map) = m.texture("_BumpMap").cloned() else {
        return;
    };
    // The shared material samples all maps in the albedo UV domain.
    if let Some(base) = ["_BaseColorMap", "_BaseMap", "_MainTex", "_AlbedoMap"]
        .iter()
        .find_map(|k| m.texture(k))
        && (base.scale != [1.; 2] || base.offset != [0.; 2])
    {
        return;
    }
    let param = props.iter().find(|p| p.name == "_BumpScale");
    let scale = match param {
        Some(p) if matches!(p.ty, 2 | 3) => m.float("_BumpScale").unwrap_or(p.default[0]),
        Some(_) => return,
        None => 1., // Ignore old saved floats after a shader change.
    };
    if !(0.0..=8.0).contains(&scale) || !uses_map(param.is_some()) {
        return;
    }
    m.textures.insert("_NormalMap".into(), map);
    m.floats.insert("_NormalScale".into(), scale);
}

// The admission is shared by all opaque materials on a shader, so require
// every variant of the chosen surface pass to agree.
fn inspect(info: &ShaderInfo, blob: &shader::ProgramBlob, scaled: bool) -> Result<bool> {
    let Some(sub) = info.sub_shaders.first() else {
        return Ok(false);
    };
    let Some(pass) = ["GBuffer", "ForwardOnly", "Forward"]
        .iter()
        .find_map(|name| sub.passes.iter().find(|p| p.name == *name))
    else {
        return Ok(false);
    };
    if pass.extra_stages || pass.fragment.is_empty() {
        return Ok(false);
    }
    for variant in &pass.fragment {
        let ps = variant.resolved_d3d11(blob)?;
        let Some(tex) = ps
            .textures
            .iter()
            .find(|t| t.name == "_BumpMap" && t.dim == 2)
        else {
            return Ok(false);
        };
        let scale = if scaled {
            let Some((slot, offset)) = ps
                .buffers
                .iter()
                .filter(|b| b.name == "UnityPerMaterial")
                .find_map(|b| {
                    b.params
                        .iter()
                        .find(|p| p.name == "_BumpScale" && p.array == 0)
                        .map(|p| (b.slot, p.offset))
                })
            else {
                return Ok(false);
            };
            Some((slot, offset))
        } else {
            None
        };
        let vs = pass
            .vertex
            .iter()
            .find(|v| v.keywords == ps.keywords && v.tier == ps.tier)
            .or_else(|| shader::select(&pass.vertex, &ps.keywords))
            .context("missing vertex stage")?;
        let vertex = Shader::parse(shader::program(blob, vs.blob_index)?)?;
        let pixel = Shader::parse(shader::program(blob, ps.blob_index)?)?;
        let Some(uv) = fragment::uv0_register(&vertex, &pixel) else {
            return Ok(false);
        };
        if !unpacks(&pixel.program.instructions, tex.slot, uv, scale) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn direct(o: &Operand) -> bool {
    !o.neg && !o.abs && o.indices.iter().all(|index| index.rel.is_none())
}

fn literal(o: &Operand, lane: usize, value: f32) -> bool {
    o.ty == RegType::Immediate32
        && direct(o)
        && o.imm.get(o.swizzle()[lane] as usize) == Some(&value.to_bits())
}

// Track only lanes from the bound normal sample through UnpackNormalmapRGorAG.
// X = 2 * (R * A) - 1, Y = 2 * G - 1. Require the length calculation
// and, when declared, the material multiplier on both signed components.
fn unpacks(code: &[Instruction], slot: u32, uv: u32, scale: Option<(u32, u32)>) -> bool {
    #[derive(PartialEq, Eq, Clone, Copy)]
    enum Lane {
        Red,
        Green,
        Alpha,
        Product,
        X,
        Y,
    }
    use Lane::*;
    let mut lanes = std::collections::HashMap::new();
    let mut length = false;
    for op in code {
        if matches!(op.opcode, 2..=8 | 18 | 21..=23 | 31 | 48 | 62 | 63 | 76) {
            lanes.clear();
            length = false;
            continue;
        }
        let Some((dst, args)) = op.operands.split_first() else {
            continue;
        };
        if dst.ty != RegType::Temp || !direct(dst) {
            continue;
        }
        let sample = matches!(args, [coord, tex, _] if op.opcode == 69
            && op.offsets.0 == [0; 3] && tex.ty == RegType::Resource && direct(tex)
            && tex.reg() == slot && coord.ty == RegType::Input && direct(coord)
            && coord.reg() == uv && coord.swizzle()[..2] == [0, 1]);
        if sample {
            lanes.clear();
            length = false;
        } else if lanes.is_empty() {
            continue;
        }
        let read = |o: &Operand, i: usize| {
            if o.ty != RegType::Temp || !direct(o) {
                return None;
            }
            lanes.get(&(o.reg(), o.swizzle()[i])).copied()
        };
        if let [a, b] = args
            && op.opcode == 15
            && [a, b]
                .iter()
                .all(|o| [read(o, 0), read(o, 1)] == [Some(X), Some(Y)])
        {
            length = true;
            if scale.is_none() {
                return true;
            }
        }
        let mut scaled = [false; 2];
        let mut written = [None; 4];
        for (i, out) in written.iter_mut().enumerate() {
            if dst.mask() & (1 << i) == 0 || op.saturate {
                continue;
            }
            *out = match args {
                [_, tex, _] if sample => {
                    [Some(Red), Some(Green), None, Some(Alpha)][tex.swizzle()[i] as usize]
                }
                [a, b]
                    if op.opcode == 56
                        && matches!(
                            (read(a, i), read(b, i)),
                            (Some(Red), Some(Alpha)) | (Some(Alpha), Some(Red))
                        ) =>
                {
                    Some(Product)
                }
                [a, b, c] if op.opcode == 50 && literal(b, i, 2.) && literal(c, i, -1.) => {
                    match read(a, i) {
                        Some(Product) => Some(X),
                        Some(Green) => Some(Y),
                        _ => None,
                    }
                }
                [a, b, ..] if length && matches!(op.opcode, 50 | 56) => {
                    if let [cb, reg] = b.indices.as_slice()
                        && b.ty == RegType::ConstantBuffer
                        && direct(b)
                        && scale.is_some_and(|(slot, offset)| {
                            cb.imm == slot
                                && reg.imm == offset / 16
                                && offset % 16 == u32::from(b.swizzle()[i]) * 4
                        })
                    {
                        match read(a, i) {
                            Some(X) => scaled[0] = true,
                            Some(Y) => scaled[1] = true,
                            _ => {}
                        }
                    }
                    None
                }
                _ => None,
            };
        }
        if scaled == [true; 2] {
            return true;
        }
        for (i, value) in written.into_iter().enumerate() {
            if dst.mask() & (1 << i) == 0 {
                continue;
            }
            let key = (dst.reg(), i as u8);
            if let Some(v) = value {
                lanes.insert(key, v);
            } else {
                lanes.remove(&key);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PPtr,
        world6::{self, TexEnv, TexUse},
    };

    fn properties() -> Vec<Property> {
        let map = Property {
            name: "_BumpMap".into(),
            ty: 4,
            texture_default: "bump".into(),
            texture_dim: 2,
            default: [0.; 4],
            description: String::new(),
            attributes: vec![],
            flags: 0,
        };
        let scale = Property {
            name: "_BumpScale".into(),
            ty: 3,
            default: [0.65, 0., 1., 0.],
            texture_default: String::new(),
            ..map.clone()
        };
        vec![map, scale]
    }

    fn proxy() -> UnityMaterial {
        let mut m = UnityMaterial::default();
        m.floats.insert("_SurfaceType".into(), 0.);
        m.floats.insert("_AlphaCutoffEnable".into(), 0.);
        m.textures.insert(
            "_BumpMap".into(),
            TexEnv {
                texture: PPtr {
                    file_id: 0,
                    path_id: 43,
                },
                scale: [1.; 2],
                offset: [0.; 2],
            },
        );
        m
    }

    #[test]
    fn primary_map_uses_current_scale_and_normal_texels() -> Result<()> {
        for (declared, live, expected) in [
            (true, None, 0.65),
            (true, Some(0.25), 0.25),
            (true, Some(0.), 0.),
            (false, Some(0.2), 1.),
        ] {
            let mut m = proxy();
            let mut props = properties();
            if !declared {
                props.pop();
            }
            if let Some(scale) = live {
                m.floats.insert("_BumpScale".into(), scale);
            }
            m.floats.insert("_NormalScale".into(), 3.);
            map_primary(&mut m, &props, |scaled| scaled == declared);
            let (p, _) = world6::engine_material(&m, &mut |t, usage| {
                assert_eq!(t.texture.path_id, 43);
                assert_eq!(usage, TexUse::Normal);
                let mut img = crysirror_image::ImageSurface {
                    width: 1,
                    height: 1,
                    rgba: vec![255, 128, 0, 128],
                };
                world6::convert_texels(&mut img, usage);
                assert_eq!(img.rgba, [128, 127, 255, 255]);
                Ok(Some(3))
            })?;
            assert_eq!(p.normal_texture, Some(3));
            assert_eq!(p.normal_scale, expected);
        }
        Ok(())
    }

    #[test]
    fn preserve_normal_map_and_decline_stale_or_unused_slots() {
        let mut m = proxy();
        let mut original = m.textures["_BumpMap"].clone();
        original.texture.path_id = 99;
        m.textures.insert("_NormalMap".into(), original.clone());
        m.floats.insert("_NormalScale".into(), 0.75);
        map_primary(&mut m, &properties(), |_| {
            panic!("active normal has priority")
        });
        assert_eq!(m.texture("_NormalMap"), Some(&original));
        assert_eq!(m.float("_NormalScale"), Some(0.75));
        let mut m = proxy();
        map_primary(&mut m, &properties(), |_| false);
        let mut props = properties();
        props[0].texture_default = "white".into();
        map_primary(&mut m, &props, |_| panic!("not declared as a normal"));
        map_primary(&mut m, &[], |_| panic!("stale saved property"));
        assert!(m.texture("_NormalMap").is_none());
    }

    #[test]
    fn unpack_requires_connected_normal_lanes_and_bound_scale() {
        // sample r2, v7, t13, s0; mul r2.x, r2.x, r2.w; mad r3.xy, r2.xy, 2, -1;
        // dp2 r4.x, r3.xy, r3.xy; mul r9.xy, r3.xy, cb4[9].y
        let mut words = vec![
            0x50u32,
            0,
            (9 << 24) | 69,
            0x001000f2,
            2,
            0x00101046,
            7,
            0x00107e46,
            13,
            0x00106000,
            0,
            (7 << 24) | 56,
            0x00100012,
            2,
            0x00100006,
            2,
            0x00100ff6,
            2,
            (9 << 24) | 50,
            0x00100032,
            3,
            0x00100046,
            2,
            0x4001,
            2f32.to_bits(),
            0x4001,
            (-1f32).to_bits(),
            (7 << 24) | 15,
            0x00100012,
            4,
            0x00100046,
            3,
            0x00100046,
            3,
            (8 << 24) | 56,
            0x00100032,
            9,
            0x00100046,
            3,
            0x00208556,
            4,
            9,
        ];
        words[1] = words.len() as u32;
        let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let mut code = crysirror_dxbc::decode::decode(&bytes).unwrap().instructions;
        let scale = Some((4, 148));
        assert!(unpacks(&code, 13, 7, scale));
        assert!(unpacks(&code[..4], 13, 7, None));
        assert!(!unpacks(&code, 13, 7, Some((4, 144))));
        assert!(!unpacks(&code, 13, 6, scale));
        assert!(!unpacks(&code, 12, 7, scale));
        code[1].operands[2].indices[0].imm = 8;
        assert!(!unpacks(&code, 13, 7, scale));
    }

    #[test]
    #[ignore = "set UNITY_DEPTH_BUNDLE to an installed HDRP Shader Graph bundle"]
    fn installed_primary_normal_reaches_material() -> Result<()> {
        use crysirror_core::service::MemoryAssetReader;
        let bundle = crate::bundle::Bundle::open(std::sync::Arc::new(MemoryAssetReader(
            std::fs::read(std::env::var("UNITY_DEPTH_BUNDLE")?)?.into(),
        )))?;
        let mut mapped = 0;
        for n in bundle.nodes.iter().filter(|n| n.flags & 4 != 0) {
            let file = crate::SerializedFile::open(bundle.reader(n))?;
            for shader in file.objects.iter().filter(|o| o.class_id == 48) {
                let fields = file.decode(shader)?;
                let info = ShaderInfo::decode(&fields)?;
                let mut m = proxy();
                map_primary(&mut m, &info.properties, |scaled| {
                    shader::d3d11_blob(&fields)
                        .and_then(|blob| inspect(&info, &blob, scaled))
                        .unwrap_or(false)
                });
                if m.texture("_NormalMap").is_none() {
                    continue;
                }
                let (p, _) = world6::engine_material(&m, &mut |_, usage| {
                    assert_eq!(usage, TexUse::Normal);
                    Ok(Some(0))
                })?;
                assert_eq!(p.normal_texture, Some(0));
                eprintln!(
                    "primary normal mapped: {} scale={}",
                    info.name, p.normal_scale
                );
                mapped += 1;
            }
        }
        anyhow::ensure!(mapped > 0, "no verified primary normal");
        Ok(())
    }
}
