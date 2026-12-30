// SPDX-License-Identifier: MPL-2.0
//! Four-channel, recolourable Shader Graph surface. The material graph
//! accepts either a preview colour mask or a pair of generated textures.
//! Resolve the graph's static inputs into PBR maps. Animated weathering,
//! detail UV layers and view-dependent effects still require the full graph.
use super::{Engine, UnityMaterial, material, world6};
use anyhow::{Context, Result};
use crysirror_image::{ImageSurface, color::srgb8_transfer, mip_sampler::Sampler};
use std::fmt::Write;

const METAL: [&str; 4] = ["_Metallic", "_Metallic2", "_Metallic3", "_Metallic4"];
const GLOSS: [&str; 4] = [
    "_Glossiness",
    "_Glossiness2",
    "_Glossiness3",
    "_Glossiness4",
];
const TINT: [&str; 4] = ["_Color", "_Color2", "_Color3", "_Color4"];

pub(super) fn resolve(e: &Engine, id: i32, m: &mut UnityMaterial) {
    if !m.shader.starts_with("Shader Graphs/") || m.texture("_DetailMainTex").is_none() {
        return;
    }
    let Ok(info) = material::shader_info(e, id) else {
        m.floats.remove("_TestColorMask");
        return;
    };
    // Do not infer this unusual texture layout from the names of saved
    // properties alone. The active shader must declare the whole contract.
    let prop = |key: &str| info.properties.iter().find(|p| p.name == key);
    if ![
        "_MainTex",
        "_TestColorMask",
        "_DetailMainTex",
        "_BumpMap",
        "_MetallicGlossMap",
        "_OcculusionStrength",
    ]
    .into_iter()
    .chain(METAL)
    .chain(GLOSS)
    .chain(TINT)
    .all(|k| prop(k).is_some())
    {
        m.floats.remove("_TestColorMask");
        return;
    }
    for k in ["_TestColorMask", "_BumpScale", "_OcculusionStrength"]
        .into_iter()
        .chain(METAL)
        .chain(GLOSS)
    {
        if let Some(p) = prop(k) {
            m.floats.entry(k.into()).or_insert(p.default[0]);
        }
    }
    for k in TINT {
        if let Some(p) = prop(k) {
            m.colors.entry(k.into()).or_insert(p.default);
        }
    }
}

pub(super) fn map_inputs(m: &mut UnityMaterial) {
    // HDRP Lit expects _NormalMap. The graph instead unpacks RG/AG at
    // _BumpMap, which is also how TexUse::Normal decodes the texels.
    if let Some(t) = m.texture("_BumpMap").cloned() {
        m.textures.insert("_NormalMap".into(), t);
        if let Some(s) = m.float("_BumpScale") {
            m.floats.insert("_NormalScale".into(), s);
        }
    }
    // Old saved properties may shadow the graph's real base map.
    m.textures.remove("_BaseMap");
    m.textures.remove("_BaseColorMap");
    m.textures.remove("_MaskMap");
    if let Some(t) = m.texture("_DetailMainTex").cloned() {
        m.textures.insert("_MetallicGlossMap".into(), t);
    }
}

#[derive(Debug)]
pub(super) struct Surface {
    mask: i32,
    filter: Option<i32>,
    preview: bool,
    metallic: [f32; 4],
    smooth: [f32; 4],
    tint: [[f32; 4]; 4],
    ao: f32,
}

fn mix(v: [f32; 4], mask: [f32; 3]) -> f32 {
    let mut out = v[0];
    for (t, x) in mask.into_iter().zip(v[1..].iter()) {
        out += (*x - out) * t;
    }
    out
}

impl Surface {
    pub(super) fn read(m: &UnityMaterial) -> Option<Self> {
        if !m.shader.starts_with("Shader Graphs/")
            || m.texture("_MainTex").is_none()
            || !METAL.into_iter().chain(GLOSS).all(|k| m.float(k).is_some())
            || !TINT.into_iter().all(|k| m.color(k).is_some())
        {
            return None;
        }
        let id = |k: &str| i32::try_from(m.texture(k)?.texture.path_id).ok();
        Some(Self {
            mask: id("_DetailMainTex")?,
            filter: id("_MetallicGlossMap"),
            preview: m.float("_TestColorMask")? != 0.,
            metallic: METAL.map(|k| m.float(k).unwrap_or_default()),
            smooth: GLOSS.map(|k| m.float(k).unwrap_or_default()),
            tint: TINT.map(|k| world6::linear_color(m.color(k).unwrap_or([1.; 4]))),
            ao: m.float("_OcculusionStrength")?,
        })
    }

    pub(super) fn key(
        &self,
        key: &mut String,
        revision: Option<&dyn Fn(i32) -> Result<u64>>,
    ) -> Result<()> {
        write!(key, ":layers:{self:?}")?;
        if let Some(f) = revision {
            for id in [Some(self.mask), self.filter].into_iter().flatten() {
                write!(key, ":{}", f(id)?)?;
            }
        }
        Ok(())
    }

    fn orm(&self, mask: [f32; 3], filter: [f32; 4]) -> [u8; 4] {
        // Forward/GBuffer: lerp the three palettes in order for preview.
        // Runtime detail RGBA already carries metal in R and gloss in B.
        // The original metallic map modulates those values using R and A.
        let (metal, smooth) = if self.preview {
            (mix(self.metallic, mask), mix(self.smooth, mask))
        } else {
            (mask[0], mask[2])
        };
        let byte = |x: f32| (255. * x.clamp(0., 1.)).round() as u8;
        [
            255,
            byte(1. - smooth * filter[3]),
            byte(metal * filter[0]),
            255,
        ]
    }

    pub(super) fn convert(
        &self,
        e: &Engine,
        id: i32,
        usage: world6::TexUse,
        img: &mut ImageSurface,
    ) -> Result<()> {
        let aux = match usage {
            world6::TexUse::Color if self.preview => Some(self.mask),
            world6::TexUse::MetallicGloss { .. } => self.filter,
            _ => None,
        };
        let layer = aux
            .map(|id| -> Result<_> {
                let p = material::model_pixels(e, id)?
                    .with_context(|| format!("missing layer map {id}"))?;
                Ok(p)
            })
            .transpose()?;
        let sampling = crate::native::bind::graphics::offscreen::sampling;
        let mut sampler = None;
        if let (Some(layer), Some(id)) = (&layer, aux) {
            let mut s = Sampler::from_rgba8(layer.width, layer.height, &layer.rgba)?;
            (s.wrap, s.filter, s.bias, s.srgb) = sampling(e, id)?;
            sampler = Some(s);
        }
        let srgb = sampling(e, id)?.3;
        let transfer = srgb8_transfer();
        let decode = |x| {
            if srgb {
                transfer.decode(x)
            } else {
                x as f32 / 255.
            }
        };
        for (i, p) in img.rgba.chunks_exact_mut(4).enumerate() {
            let sample = || {
                let x = (i % img.width as usize) as f32;
                let y = (i / img.width as usize) as f32;
                let uv = [
                    (x + 0.5) / img.width as f32,
                    1. - (y + 0.5) / img.height as f32,
                ];
                sampler
                    .as_ref()
                    .map_or([1.; 4], |s| s.sample(uv, [0.; 2], [0.; 2]))
            };
            match usage {
                world6::TexUse::Color => {
                    // The generated base texture already includes the tint.
                    let [r, g, b, _] = sample();
                    for k in 0..3 {
                        let tint = if self.preview {
                            mix(self.tint.map(|c| c[k]), [r, g, b])
                        } else {
                            1.
                        };
                        p[k] = transfer.encode(decode(p[k]) * tint * 0.79 + 0.01);
                    }
                }
                world6::TexUse::MetallicGloss { .. } => {
                    let mask = [p[0], p[1], p[2]].map(decode);
                    p.copy_from_slice(&self.orm(mask, sample()));
                }
                world6::TexUse::Occlusion => {
                    p[0] = ((decode(p[1]) + 1. - self.ao).clamp(0., 1.) * 255.).round() as u8;
                    p[3] = 255;
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PPtr, world6::TexEnv};
    fn mat() -> UnityMaterial {
        let mut m = UnityMaterial {
            shader: "Shader Graphs/any".into(),
            ..Default::default()
        };
        for (i, key) in [
            "_MainTex",
            "_BumpMap",
            "_MetallicGlossMap",
            "_DetailMainTex",
        ]
        .into_iter()
        .enumerate()
        {
            m.textures.insert(
                key.into(),
                TexEnv {
                    texture: PPtr {
                        file_id: 0,
                        path_id: 1 + i as i64,
                    },
                    scale: [1.; 2],
                    offset: [0.; 2],
                },
            );
        }
        for i in 0..4 {
            m.floats.insert(METAL[i].into(), i as f32 / 3.);
            m.floats.insert(GLOSS[i].into(), 1. - i as f32 / 3.);
            m.colors.insert(TINT[i].into(), [1.; 4]);
        }
        m.floats.insert("_TestColorMask".into(), 0.);
        m.floats.insert("_OcculusionStrength".into(), 1.);
        m.floats.insert("_BumpScale".into(), 0.42);
        m
    }
    #[test]
    fn graph_cloth_baked_uses_detail_red_blue_and_filter_red_alpha() {
        let mut m = mat();
        let s = Surface::read(&m).unwrap();
        assert_eq!(s.orm([0., 1., 0.], [1.; 4]), [255, 255, 0, 255]);
        assert_eq!(
            s.orm([1., 0., 0.5], [0.25, 0., 0., 0.5]),
            [255, 191, 64, 255]
        );
        assert_eq!(s.filter, Some(3));
        for name in ["_BaseMap", "_BaseColorMap"] {
            m.textures
                .insert(name.into(), m.texture("_BumpMap").unwrap().clone());
        }
        map_inputs(&mut m);
        assert!(m.texture("_BaseMap").is_none() && m.texture("_BaseColorMap").is_none());
        assert_eq!(m.texture("_MetallicGlossMap").unwrap().texture.path_id, 4);
        assert_eq!(m.texture("_NormalMap").unwrap().texture.path_id, 2);
        assert_eq!(m.float("_NormalScale"), Some(0.42));
    }
    #[test]
    fn graph_cloth_preview_blends_rgb_in_order_and_invalidates_aux_maps() {
        let mut m = mat();
        m.floats.insert("_TestColorMask".into(), 1.);
        let s = Surface::read(&m).unwrap();
        assert_eq!(s.orm([0., 0., 0.], [1.; 4]), [255, 0, 0, 255]);
        assert_eq!(s.orm([1., 1., 0.], [1.; 4]), [255, 170, 170, 255]);
        assert_eq!(s.orm([1., 1., 1.], [1.; 4]), [255, 255, 255, 255]);
        let key = |id| {
            let mut k = String::new();
            s.key(&mut k, Some(&|t| Ok(if t == id { 1 } else { 0 })))
                .unwrap();
            k
        };
        assert_ne!(key(3), key(0));
        assert_ne!(key(4), key(0));
        m.floats.remove("_TestColorMask");
        assert!(Surface::read(&m).is_none());
    }
}
