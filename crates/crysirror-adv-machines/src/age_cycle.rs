// SPDX-License-Identifier: MPL-2.0
//! Five independent cyclic channels. Finite sheet animation instead runs
//! on the object's shared one-shot clock and can hold an effect wait.
use super::*;
use glam::{Mat4, Vec3};

#[derive(Clone, Serialize, Deserialize)]
struct Cycle<T> {
    period: u32,
    elapsed: u64,
    target: T,
}
impl<T> Cycle<T> {
    fn new(period: u32, target: T) -> Self {
        Self {
            period,
            elapsed: 0,
            target,
        }
    }
    fn triangle(&self) -> f32 {
        let period = u64::from(self.period);
        let x = self.elapsed % period;
        (x.min(period - x) * 2) as f32 / period as f32
    }
    fn advance(&mut self, dt: u32) -> bool {
        self.elapsed = (self.elapsed + u64::from(dt)) % u64::from(self.period);
        dt % self.period != 0
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Grid {
    count: u32,
    cols: u32,
}
impl Grid {
    fn valid(&self) -> bool {
        self.count != 0 && self.cols != 0
    }
    fn cell(&self, mut rect: [i32; 4], i: u32) -> [i32; 4] {
        rect[0] = rect[0].saturating_add(rect[2].saturating_mul((i % self.cols) as i32));
        rect[1] = rect[1].saturating_add(rect[3].saturating_mul((i / self.cols) as i32));
        rect
    }
}
impl Cycle<Grid> {
    fn index(&self) -> u32 {
        (self.elapsed / u64::from(self.period)) as u32
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Cycles {
    scale: Option<Cycle<Vec3>>,
    rotation: Option<Cycle<Vec3>>,
    translation: Option<Cycle<Vec3>>,
    drift: bool,
    tint: Option<Cycle<[u8; 4]>>,
    sheet: Option<Cycle<Grid>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Cells {
    grid: Grid,
    delay: u32,
    duration: u32,
    flags: u32,
}
impl Cycles {
    pub(super) fn matrix(&self) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        if let Some(c) = &self.scale {
            m = Mat4::from_scale(Vec3::ONE.lerp(c.target, c.triangle()));
        }
        if let Some(c) = &self.rotation
            && let Some(axis) = c.target.try_normalize()
        {
            let degrees = c.elapsed * 360 / u64::from(c.period);
            m = Mat4::from_axis_angle(axis, (degrees as f32).to_radians()) * m;
        }
        if let Some(c) = &self.translation {
            let amount = if self.drift {
                c.elapsed as f32 / c.period as f32
            } else {
                c.triangle()
            };
            m = Mat4::from_translation(c.target * amount) * m;
        }
        m
    }
    fn tick(&mut self, dt: u32) -> bool {
        let mut changed = false;
        for v in [&mut self.scale, &mut self.rotation, &mut self.translation]
            .into_iter()
            .flatten()
        {
            changed |= v.advance(dt);
        }
        if let Some(c) = &mut self.tint {
            changed |= c.advance(dt);
        }
        if let Some(c) = &mut self.sheet {
            let previous = c.index();
            c.elapsed =
                (c.elapsed + u64::from(dt)) % (u64::from(c.period) * u64::from(c.target.count));
            changed |= previous != c.index();
        }
        changed
    }
    fn valid(&self) -> bool {
        [&self.scale, &self.rotation, &self.translation]
            .into_iter()
            .flatten()
            .all(|v| v.target.is_finite() && v.elapsed < u64::from(v.period))
            && self
                .tint
                .as_ref()
                .is_none_or(|v| v.elapsed < u64::from(v.period))
            && self.sheet.as_ref().is_none_or(|v| {
                v.target.valid() && v.elapsed < u64::from(v.period) * u64::from(v.target.count)
            })
    }
}
impl Object {
    pub(super) fn cycle_valid(&self) -> bool {
        self.cycles.as_deref().is_none_or(Cycles::valid)
            && self.cells.as_ref().is_none_or(|c| c.grid.valid())
    }
    pub(super) fn sample_tint(&self) -> [u8; 4] {
        let mut sampled = self.tint;
        if let Some(c) = self.cycles.as_ref().and_then(|v| v.tint.as_ref()) {
            let p = c.triangle();
            for (i, out) in sampled.iter_mut().enumerate() {
                if i == 3 && self.mode == 0 {
                    continue;
                }
                let from = f32::from(*out);
                *out = (from + (f32::from(c.target[i]) - from) * p) as u8;
            }
        }
        sampled
    }
    pub(super) fn sample_rect(&self) -> [i32; 4] {
        if let Some(c) = &self.cells {
            let Some(t) = self.motion.elapsed.checked_sub(c.delay) else {
                return if c.flags & 2 == 0 {
                    [0; 4]
                } else {
                    self.source
                };
            };
            let i = (u64::from(t) * u64::from(c.grid.count) / u64::from(c.duration.max(1)))
                .min(u64::from(c.grid.count - 1)) as u32;
            return c.grid.cell(self.source, i);
        }
        if let Some(c) = self.cycles.as_ref().and_then(|v| v.sheet.as_ref()) {
            return c.target.cell(self.source, c.index());
        }
        self.source
    }
    pub(super) fn tick_cycles(&mut self, dt: u32) -> bool {
        let mut dirty = self.cycles.as_mut().is_some_and(|c| c.tick(dt));
        if let Some(c) = &self.cells {
            dirty = true;
            if self.motion.elapsed.saturating_sub(c.delay) >= c.duration
                && self.motion.elapsed >= c.delay
            {
                self.source = if c.flags & 1 == 0 {
                    [0; 4]
                } else {
                    c.grid.cell(self.source, c.grid.count - 1)
                };
                self.cells = None;
            }
        }
        dirty
    }
}
impl Script {
    pub(super) fn cycle_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        let id = n(0)?;
        let period = if op == 0x230 { 0 } else { n(1)? };
        let mut v = [0; 4];
        let mut vec = Vec3::ZERO;
        if matches!(op, 0x233..=0x235 | 0x264) {
            vec = Vec3::new(
                self.float(s, a[2])? as f32,
                self.float(s, a[3])? as f32,
                self.float(s, a[4])? as f32,
            );
            ensure!(vec.is_finite(), "invalid cyclic transform");
        } else if op != 0x230 {
            for (i, x) in v
                .iter_mut()
                .take(if op == 0x239 { 4 } else { 2 })
                .enumerate()
            {
                *x = n(i + 2)?;
            }
        }
        let reg = &mut s.age.graphics;
        if op == 0x239 {
            if let Some(obj) = reg.objects.get_mut(&id).filter(|o| o.surface.is_some()) {
                ensure!(
                    period >= 0 && v[0] >= 0 && v[1] > 0 && v[2] > 0,
                    "invalid AGE sheet interval"
                );
                obj.restart_motion();
                obj.cells = Some(Cells {
                    grid: Grid {
                        count: v[1] as u32,
                        cols: v[2] as u32,
                    },
                    delay: period as u32,
                    duration: v[0] as u32,
                    flags: v[3] as u32,
                });
            }
        } else if op == 0x230 {
            reg.get_object(id)?.cycles = None;
        } else {
            ensure!(period > 0, "invalid AGE cyclic period");
            let period = period as u32;
            let obj = reg.get_object(id)?;
            let cycles = obj.cycles.get_or_insert_with(Default::default);
            match op {
                0x231 => {
                    ensure!(v[0] > 0 && v[1] > 0, "invalid AGE cycle grid");
                    cycles.sheet = Some(Cycle::new(
                        period,
                        Grid {
                            count: v[0] as u32,
                            cols: v[1] as u32,
                        },
                    ));
                }
                0x232 => cycles.tint = Some(Cycle::new(period, color(obj.tint, v[0], v[1]))),
                0x233 => cycles.scale = Some(Cycle::new(period, vec / 100.)),
                0x234 => cycles.rotation = Some(Cycle::new(period, vec)),
                0x235 | 0x264 => {
                    cycles.translation = Some(Cycle::new(period, vec));
                    cycles.drift = op == 0x264;
                }
                _ => unreachable!(),
            }
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
