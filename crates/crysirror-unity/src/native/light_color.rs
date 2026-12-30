// SPDX-License-Identifier: MPL-2.0
//! Resolve the project and per-light switches before supplying either
//! forward shader constants or retained scene lights.
use super::{
    Engine, R,
    bind::{auto, misc_core, props},
};
use crate::managed::Fields;
use glam::Vec3;

#[derive(Clone, Copy, Default)]
pub(super) struct LightColor {
    pub linear_intensity: bool,
    pub temperature: bool,
}

impl LightColor {
    pub fn read(e: &Engine) -> R<Self> {
        let (graphics, _) = auto::static_fields(e, "UnityEngine.Rendering.GraphicsSettings")?;
        Ok(Self::from_settings(&graphics))
    }

    fn from_settings(graphics: &Fields) -> Self {
        Self {
            linear_intensity: graphics.bool("m_LightsUseLinearIntensity").unwrap_or(false),
            temperature: graphics
                .bool("m_LightsUseColorTemperature")
                .unwrap_or(false),
        }
    }

    pub fn radiance(self, f: &Fields, intensity: f32, linear: bool) -> Vec3 {
        let color = props::floats(f.get("m_Color"), 3)
            .filter(|v| v.len() >= 3)
            .map_or(Vec3::ONE, |v| Vec3::from_slice(&v));
        if !linear {
            return color * intensity;
        }
        if !self.linear_intensity {
            return Vec3::from_array((color * intensity).to_array().map(gamma_to_linear));
        }
        let mut rgb = Vec3::from_array(color.to_array().map(gamma_to_linear)) * intensity;
        if self.temperature && f.bool("m_UseColorTemperature") == Some(true) {
            let k = f.float("m_ColorTemperature").unwrap_or(6570.) as f32;
            let [r, g, b, _] = misc_core::cct_to_rgb(k);
            rgb *= Vec3::new(r, g, b);
        }
        rgb
    }
}

// UnityCG GammaToLinearSpaceExact uses a power curve for overbright values.
pub(super) fn gamma_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else if c < 1. {
        ((c + 0.055) / 1.055).powf(2.4)
    } else {
        c.powf(2.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Value as Field;

    #[test]
    fn project_and_light_flags_gate_temperature_and_order_of_operations() {
        let raw = Vec3::new(0.25, 0.5, 1.);
        let k = misc_core::cct_to_rgb(3000.);
        assert!(k[0] > k[1] && k[1] > k[2]);
        let legacy = Vec3::new(0.21404114, 1., 4.594794);
        let linear = Vec3::new(0.10175218, 0.42808228, 2.);
        for flags in 0..8 {
            let settings = Fields(vec![
                ("m_LightsUseLinearIntensity".into(), Field::Int(flags & 1)),
                (
                    "m_LightsUseColorTemperature".into(),
                    Field::Int((flags >> 1) & 1),
                ),
            ]);
            let light = Fields(vec![
                ("m_Color".into(), Field::Floats(vec![0.25, 0.5, 1., 0.])),
                ("m_UseColorTemperature".into(), Field::Int(flags >> 2)),
                ("m_ColorTemperature".into(), Field::Float(3000.)),
            ]);
            let state = LightColor::from_settings(&settings);
            assert_eq!(state.radiance(&light, 2., false), raw * 2.);
            let expected = match flags {
                7 => linear * Vec3::from_slice(&k),
                n if n & 1 != 0 => linear,
                _ => legacy,
            };
            assert!(
                state.radiance(&light, 2., true).abs_diff_eq(expected, 1e-5),
                "{flags}"
            );
            assert!(
                LightColor::from_settings(&Fields::default())
                    .radiance(&light, 2., true)
                    .abs_diff_eq(legacy, 1e-5)
            );
        }
    }
}
