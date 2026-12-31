// SPDX-License-Identifier: MPL-2.0
//! SF0001 0403 controller state. Independent of the older 0402 weather slots.
use super::*;
#[path = "pj_field_draw.rs"]
mod draw;
#[path = "pj_field_emit.rs"]
mod emit;
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Field {
    #[serde(default)]
    emitters: emit::Emitters,
    #[serde(default)]
    images: BTreeMap<String, (String, [u32; 2])>,
    // 59C658..59C678 are retained across 45E750. The first two
    // vectors are random interval endpoints and the last is the origin.
    vectors: [[f32; 3]; 3],
    #[serde(default)]
    plane_order: Vec<i32>,
    pub(super) planes: BTreeMap<i32, Plane>,
    running: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Plane {
    #[serde(default)]
    pub(super) mode: i32,
    #[serde(default)]
    pub(super) parameter: f32,
    pub(super) position: [f32; 3],
    pub(super) angles: [f32; 3],
    shape: [f32; 7],
    pub(super) alpha: f32,
}
fn angle(v: i32) -> f32 {
    (v as f64 / 3600.0 * f64::from(std::f32::consts::TAU)) as f32
}
impl Field {
    pub(super) fn valid(&self) -> bool {
        self.emitters.valid()
            && self.images.len() <= 65536
            && self.images.values().all(|(name, size)| {
                !name.is_empty() && size.iter().all(|n| (1..=16384).contains(n))
            })
            && self.planes.len() <= 65536
            && (self.plane_order.is_empty()
                || (self.plane_order.len() == self.planes.len()
                    && self
                        .plane_order
                        .iter()
                        .all(|id| self.planes.contains_key(id))
                    && self
                        .plane_order
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == self.planes.len()))
            && self.vectors.iter().flatten().all(|v| v.is_finite())
            && self.planes.values().all(|p| {
                p.position
                    .iter()
                    .chain(&p.angles)
                    .chain(&p.shape)
                    .all(|v| v.is_finite())
                    && p.alpha.is_finite()
                    && p.parameter.is_finite()
            })
    }
    pub(super) fn tick(&mut self, rng: &mut (u32, u32), clock: u32) -> bool {
        if !self.running || self.planes.is_empty() || self.images.is_empty() {
            return false;
        }
        self.emitters.tick(self.vectors, rng, clock);
        true
    }
    fn reset(&mut self) {
        self.emitters.clear();
        self.images.clear();
        self.planes.clear();
        self.plane_order.clear();
        self.running = false;
    }
    pub(super) fn dispatch(&mut self, op: u32, a: &[i32]) -> Result<()> {
        match op {
            // 412450 calls 45E750 before writing the nine values.
            0x0403000a => {
                self.reset();
                for (i, v) in a.iter().enumerate() {
                    self.vectors[i / 3][i % 3] = if i < 6 {
                        (*v as f64 / 1000.) as f32
                    } else {
                        *v as f32
                    };
                }
            }
            // 45E420 updates by ID, allocating only for a new ID. Keep
            // 45DFE0 argument order, including the final percentage pair.
            0x04030210 => {
                ensure!(
                    self.planes.contains_key(&a[0]) || self.planes.len() < 65536,
                    "PJ field plane limit"
                );
                if self.plane_order.is_empty() {
                    self.plane_order.extend(self.planes.keys().copied());
                }
                let (mode, parameter) = if let Some(old) = self.planes.get(&a[0]) {
                    (old.mode, old.parameter)
                } else {
                    self.plane_order.push(a[0]);
                    (0, 0.)
                };
                self.planes.insert(
                    a[0],
                    Plane {
                        mode,
                        parameter,
                        position: [a[1], a[2], a[3]].map(|v| v as f32),
                        angles: [a[4], a[5], a[6]].map(angle),
                        shape: [
                            a[7] as f32,
                            a[8] as f32,
                            a[9] as f32,
                            a[10] as f32,
                            (a[13] as f64 / 100.) as f32,
                            (a[12] as f64 / 100.) as f32,
                            a[11] as f32,
                        ],
                        alpha: (a[14] as f64 / 255.) as f32,
                    },
                );
            }
            // The player calls 45D910 on the first transition to running.
            0x04030302 => self.running = true,
            // 412E80 -> 45E5A0 passes zero for relative opacity. The
            // unsigned packed alpha is computed later when drawing.
            0x04031505 => {
                if let Some(p) = self.planes.get_mut(&a[0]) {
                    p.alpha += (a[1] as f64 / 255.) as f32;
                }
            }
            0x04031604 => {
                if let Some(p) = self.planes.get_mut(&a[0]) {
                    p.mode = a[1];
                    p.parameter = a[2] as f32;
                }
            }
            0x04030401 => self.reset(),
            0x04031005 | 0x04031105 | 0x04031205 | 0x04031305 | 0x04031403 => {
                let Some(p) = self.planes.get_mut(&a[0]) else {
                    return Ok(());
                };
                if op == 0x04031403 {
                    p.alpha = (a[1] as f64 / 255.) as f32;
                } else {
                    let rotate = matches!(op, 0x04031205 | 0x04031305);
                    let target = if rotate {
                        &mut p.angles
                    } else {
                        &mut p.position
                    };
                    for (dst, &arg) in target.iter_mut().zip(&a[1..]) {
                        let v = if rotate { angle(arg) } else { arg as f32 };
                        if matches!(op, 0x04031105 | 0x04031305) {
                            *dst += v;
                        } else {
                            *dst = v;
                        }
                    }
                }
            }
            _ => bail!("unhandled PJ field operation {op:#x}"),
        }
        Ok(())
    }
}
impl Settings {
    pub(crate) fn register_emitter(
        &mut self,
        file: String,
        path: String,
        size: [u32; 2],
        a: &[i32; 13],
    ) -> Result<()> {
        ensure!(
            size.iter().all(|n| (1..=16384).contains(n)),
            "invalid emitter texture"
        );
        self.field.emitters.register(a, file.clone())?;
        self.field.images.insert(file, (path, size));
        Ok(())
    }
    pub(super) fn field_step(&mut self, op: u32, a: &[i32]) -> Result<()> {
        match op {
            0x04030302 => {
                let rng = self.random_state.get_or_insert((1, 1));
                if !self.field.running {
                    self.field.emitters.start(a[0], rng)?;
                } else {
                    self.field.emitters.prewarm(a[0], rng)?;
                }
                self.field.dispatch(op, a)
            }
            0x04030502 => self
                .field
                .emitters
                .prewarm(a[0], self.random_state.get_or_insert((1, 1))),
            0x04030606 => self.field.emitters.configure(
                a,
                self.random_state.get_or_insert((1, 1)),
                self.clock,
            ),
            _ => self.field.dispatch(op, a),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_updates_and_reset_survive_save() -> Result<()> {
        let mut field = Field::default();
        field.dispatch(0x0403000a, &[-1250, 0, 0, 100, 200, 300, 7, 8, 9])?;
        assert_eq!(field.vectors[0][0], -1.25);
        assert_eq!(field.vectors[2], [7., 8., 9.]);
        field.dispatch(
            0x04030210,
            &[6, 1, 2, 3, 0, 0, 0, 11, 22, 33, 44, 55, 60, 70, 255],
        )?;
        field.dispatch(0x04031005, &[6, 10, 20, 30])?;
        field.dispatch(0x04031105, &[6, 2, -3, 4])?;
        field.dispatch(0x04031205, &[6, 0, 0, 900])?;
        field.dispatch(0x04031305, &[6, 0, 0, -900])?;
        field.dispatch(0x04031403, &[6, 0])?;
        field.dispatch(0x04030302, &[0])?;
        let mut field: Field = serde_json::from_slice(&serde_json::to_vec(&field)?)?;
        assert!(field.running && field.valid());
        let p = &field.planes[&6];
        assert_eq!(p.shape, [11., 22., 33., 44., 0.7, 0.6, 55.]);
        assert_eq!(p.alpha, 0.);
        assert_eq!(p.position, [12., 17., 34.]);
        assert_eq!(p.angles, [0.; 3]);
        field.dispatch(0x04030401, &[])?;
        field.dispatch(0x04031105, &[6, 1, 2, 3])?;
        assert!(field.planes.is_empty() && !field.running);
        assert_eq!(field.vectors[2], [7., 8., 9.]);
        Ok(())
    }
}
