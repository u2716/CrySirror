// SPDX-License-Identifier: MPL-2.0
//! CTalkCgImageManager: offset the composed picture, never the message UI.
//! Mode table at 0x4ed5db in the 2017 player. The phase is a frame counter.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Shake {
    mode: u32,
    magnitude: i32,
    frame: u32,
    fade: Option<(u32, u32)>,
    seed: u32,
}
impl Shake {
    pub fn begin(&mut self, mode: i32, magnitude: i32) -> Result<()> {
        let defaults = [2, 2, 32, 32, 30, 30, 3, 30, 30];
        let default = *defaults
            .get(mode as usize)
            .context("unsupported shake mode")?;
        ensure!((0..=16384).contains(&magnitude), "invalid shake amplitude");
        self.mode = mode as u32;
        self.magnitude = if magnitude == 0 { default } else { magnitude };
        self.frame = 0;
        self.fade = None;
        Ok(())
    }
    pub fn end(&mut self, ms: u32) {
        if ms == 0 {
            self.magnitude = 0;
            self.fade = None;
        } else {
            self.fade = Some((ms, ms));
        }
    }
    fn jitter(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        // The random distribution is uniform modulo the requested width.
        // Seed equivalence to the native process is not assumed.
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((self.seed >> 1) % bound as u32) as i32
    }
    pub fn step(&mut self, dt: u32) -> [i32; 2] {
        if self.magnitude == 0 {
            return [0, 0];
        }
        let mut a = self.magnitude.clamp(0, 16384);
        if let Some((left, total)) = &mut self.fade {
            *left = left.saturating_sub(dt);
            if *left == 0 || *total == 0 {
                self.end(0);
                return [0, 0];
            }
            a = (a as i64 * (*left).min(*total) as i64 / *total as i64) as i32;
        }
        let i = self.frame;
        self.frame = i.wrapping_add(1);
        let mut out = [0, 0];
        let axis = (self.mode & 1) as usize;
        match self.mode {
            0 | 1 => out[axis] = if i % 2 == 0 { a } else { -a },
            2 | 3 => {
                let angle = std::f64::consts::TAU * (i % 16) as f64 / 16.;
                out[axis] = (a * (65536. * angle.sin()).round() as i32) >> 16;
            }
            4 | 5 => {
                let decay = a.saturating_sub((i.saturating_mul(3)).min(16384) as i32);
                if decay <= 0 {
                    self.end(0);
                } else {
                    out[axis] = match i % 4 {
                        0 => decay,
                        2 => -decay,
                        _ => 0,
                    };
                }
            }
            6..=8 => {
                let w = if self.mode == 8 {
                    (2 * a - i.saturating_mul(4).min(32768) as i32).max(0)
                } else {
                    2 * a
                };
                if w == 0 {
                    self.end(0);
                } else {
                    out = [self.jitter(w) - w / 2, self.jitter(w) - w / 2];
                }
            }
            _ => self.end(0),
        }
        out
    }
}
