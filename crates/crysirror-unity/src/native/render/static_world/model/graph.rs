// SPDX-License-Identifier: MPL-2.0
//! Texture coverage for HDRP graphs whose mask is not simply albedo alpha.
//! Only the mapped image is converted. A texture can also be drawn unmodified.
use super::{Engine, UnityMaterial, material};
use crysirror_image::ImageSurface;
use std::fmt::Write;

pub(super) fn resolve(e: &Engine, id: i32, m: &mut UnityMaterial) {
    if !m.shader.starts_with("Shader Graphs/") {
        return;
    }
    let transparent = m.float("_SurfaceType") == Some(1.);
    if !transparent && m.texture("_Texture4").is_none() {
        return;
    }
    let Ok(info) = material::shader_info(e, id) else {
        return;
    };
    if !transparent {
        if !info.properties.iter().any(|p| p.name == "_eyebaseoffset") {
            m.colors.remove("_eyebaseoffset");
            return;
        }
        for p in &info.properties {
            match p.name.as_str() {
                "_Color" | "_Color2" | "_Color3" | "_Color4" | "__BaseColor" | "_texture2uv"
                | "_texture3uv" | "_Texture4UV" | "_eyebaseoffset" => {
                    m.colors.entry(p.name.clone()).or_insert(p.default);
                }
                "_Smoothness" | "_Texture4Rotator" => {
                    m.floats.entry(p.name.clone()).or_insert(p.default[0]);
                }
                _ => {}
            }
        }
        return;
    }
    // Check the live shader declaration. Materials retain unused properties
    // when an artist changes shaders, and can omit default values.
    for key in ["AlphaPower", "_ShadowScale", "_NamidaScale", "_AlphaClip"] {
        if let Some(p) = info
            .properties
            .iter()
            .find(|p| p.name == key && matches!(p.ty, 2 | 3))
        {
            m.floats.entry(key.to_owned()).or_insert(p.default[0]);
        } else {
            m.floats.remove(key);
        }
    }
}

pub(super) enum Conversion {
    RedCoverage {
        power: f32,
        opacity: f32,
        srgb: bool,
    },
    GreenCoverage {
        scale: f32,
        clip: f32,
        srgb: bool,
    },
    Shadow {
        power: f32,
    },
}

impl Conversion {
    pub(super) fn for_material(m: &UnityMaterial, e: Option<&Engine>) -> Option<Self> {
        if !m.shader.starts_with("Shader Graphs/") || m.float("_SurfaceType") != Some(1.) {
            return None;
        }
        let opacity = m.color("_Color")?[3];
        let srgb = || {
            let id = m.texture("_MainTex")?.texture.path_id;
            crate::native::bind::graphics::offscreen::sampling(e?, id.try_into().ok()?)
                .ok()
                .map(|s| s.3)
        };
        if let Some(scale) = m.float("_NamidaScale") {
            return Some(Self::GreenCoverage {
                scale,
                clip: m.float("_AlphaClip")?,
                srgb: srgb()?,
            });
        }
        match (
            m.float("AlphaPower"),
            m.float("_ShadowScale"),
            m.float("_AlphaCutoffEnable"),
        ) {
            (Some(power), None, Some(1.)) if power.is_finite() => Some(Self::RedCoverage {
                power,
                opacity,
                srgb: srgb()?,
            }),
            (None, Some(scale), Some(0.)) => Some(Self::Shadow {
                power: (scale + 0.1).clamp(0.001, 10.),
            }),
            _ => None,
        }
    }

    pub(super) fn key(&self, key: &mut String) {
        match *self {
            Self::RedCoverage {
                power,
                opacity,
                srgb,
            } => write!(key, ":red:{srgb}:{}:{}", power.to_bits(), opacity.to_bits()),
            Self::GreenCoverage { scale, clip, srgb } => {
                write!(key, ":green:{srgb}:{}:{}", scale.to_bits(), clip.to_bits())
            }
            Self::Shadow { power } => write!(key, ":shadow:{}", power.to_bits()),
        }
        .unwrap();
    }

    pub(super) fn adjust(&self, base: &mut [f32; 4]) {
        if matches!(self, Self::RedCoverage { .. }) {
            // The shader multiplies opacity before exponentiation.
            base[3] = 1.;
        }
    }

    pub(super) fn convert(&self, img: &mut ImageSurface) {
        // Both graphs tint the mesh with the material colour, not mask RGB.
        let lut: [u8; 256] = std::array::from_fn(|i| {
            let x = i as f32 / 255.;
            let a = match *self {
                Self::GreenCoverage { scale, clip, srgb } => {
                    let mask = if srgb {
                        crysirror_image::color::srgb8_to_linear(i as u8)
                    } else {
                        x
                    };
                    let coverage = mask * scale;
                    if coverage < clip { 0. } else { coverage }
                }
                Self::RedCoverage {
                    power,
                    opacity,
                    srgb,
                } => {
                    let x = if srgb {
                        crysirror_image::color::srgb8_to_linear(i as u8)
                    } else {
                        x
                    };
                    let a = (x * opacity).clamp(0.0001, 1.).powf(power);
                    if a < 0.1 { 0. } else { a }
                }
                Self::Shadow { power } => x.max(0.001).powf(power),
            };
            (255. * a).round() as u8
        });
        let channel = match self {
            Self::RedCoverage { .. } => 0,
            Self::GreenCoverage { .. } => 1,
            Self::Shadow { .. } => 3,
        };
        for p in img.rgba.chunks_exact_mut(4) {
            let a = lut[p[channel] as usize];
            p.copy_from_slice(&[255, 255, 255, a]);
        }
    }
}

#[test]
fn graph_mask_red_coverage_is_independent_of_alpha_and_bakes_opacity_once() {
    let mut img = ImageSurface {
        width: 3,
        height: 1,
        rgba: vec![0, 255, 255, 255, 128, 0, 255, 0, 255, 0, 0, 0],
    };
    let op = Conversion::RedCoverage {
        power: 0.5,
        opacity: 0.5,
        srgb: false,
    };
    let mut factor = [0.1, 0.2, 0.3, 0.5];
    op.convert(&mut img);
    op.adjust(&mut factor);
    assert_eq!(factor, [0.1, 0.2, 0.3, 1.]);
    assert_eq!(
        img.rgba,
        [255, 255, 255, 0, 255, 255, 255, 128, 255, 255, 255, 180]
    );
    let mut keys = [String::new(), String::new(), String::new()];
    op.key(&mut keys[0]);
    Conversion::RedCoverage {
        power: 0.5,
        opacity: 1.,
        srgb: false,
    }
    .key(&mut keys[1]);
    Conversion::Shadow { power: 0.5 }.key(&mut keys[2]);
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
}

#[test]
fn graph_mask_shadow_uses_alpha_and_leaves_tint_opacity_to_the_material() {
    let mut img = ImageSurface {
        width: 1,
        height: 1,
        rgba: vec![0, 200, 0, 64],
    };
    let mut factor = [0., 0., 0., 0.75];
    let op = Conversion::Shadow { power: 0.5 };
    op.convert(&mut img);
    op.adjust(&mut factor);
    assert_eq!(img.rgba, [255, 255, 255, 128]);
    assert_eq!(factor[3], 0.75);
}

#[test]
fn graph_mask_green_uses_scale_before_cutoff_without_green_albedo() {
    let mut img = ImageSurface {
        width: 3,
        height: 1,
        rgba: vec![255, 0, 255, 255, 0, 127, 0, 255, 0, 255, 0, 0],
    };
    let op = Conversion::GreenCoverage {
        scale: 0.5,
        clip: 0.25,
        srgb: false,
    };
    op.convert(&mut img);
    assert_eq!(
        img.rgba,
        [255, 255, 255, 0, 255, 255, 255, 0, 255, 255, 255, 128]
    );
}
