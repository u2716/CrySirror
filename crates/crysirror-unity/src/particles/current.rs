// SPDX-License-Identifier: MPL-2.0
//! Sample a particle copy without advancing its emitter. Use the same
//! motion tracks, gradient tracks and random streams as VFX simulation.
use super::*;
use anyhow::{Context, ensure};
use crysirror_vfx::random_f32;

pub(crate) struct Sample {
    pub age: f32,
    pub speed: f32,
    pub seed: u32,
    pub particle: u64,
}

impl Sample {
    fn parameter(&self, module: &Fields, by_speed: bool) -> Result<f32> {
        if !by_speed {
            return Ok(self.age);
        }
        let range = module
            .components("range")
            .context("missing particle speed range")?;
        let [min, max] = range.as_slice() else {
            bail!("invalid particle speed range")
        };
        ensure!(
            min.is_finite() && max.is_finite() && max > min,
            "invalid particle speed interval"
        );
        Ok(((self.speed - *min) / (*max - *min)).clamp(0., 1.))
    }

    pub fn size(&self, fields: &Fields, mut value: Vec3) -> Result<Vec3> {
        for (name, by_speed) in [("SizeModule", false), ("SizeBySpeedModule", true)] {
            let Some(module) = fields.fields(name).filter(|m| enabled(m)) else {
                continue;
            };
            let t = self.parameter(module, by_speed)?;
            let scale = |name: &str, stream: u32| -> Result<f32> {
                module.fields(name).context("missing particle size curve")?;
                Ok(motion::axis(module, name)?
                    .sample(t, self.seed, self.particle, stream)
                    .max(0.))
            };
            let x = scale("curve", 43)?;
            if module.bool("separateAxes") == Some(true) {
                value *= Vec3::new(x, scale("y", 44)?, scale("z", 45)?);
            } else {
                value *= x;
            }
        }
        Ok(value)
    }

    pub fn color(&self, fields: &Fields, mut value: [f32; 4]) -> Result<[f32; 4]> {
        for (name, by_speed) in [("ColorModule", false), ("ColorBySpeedModule", true)] {
            let Some(module) = fields.fields(name).filter(|m| enabled(m)) else {
                continue;
            };
            let g = module
                .fields("gradient")
                .context("missing particle gradient")?;
            let Module::TintOverLife {
                first,
                second,
                random_time,
            } = tint::over_life(g)?
            else {
                bail!("invalid particle tint")
            };
            let t = if random_time {
                random_f32(self.seed, self.particle, 46)
            } else {
                self.parameter(module, by_speed)?
            };
            let low = first.sample(t);
            let tint = if let Some(second) = second {
                let high = second.sample(t);
                let mix = random_f32(self.seed, self.particle, 47);
                std::array::from_fn(|i| low[i] + (high[i] - low[i]) * mix)
            } else {
                low
            };
            value = std::array::from_fn(|i| value[i] * tint[i]);
        }
        Ok(value)
    }
}
