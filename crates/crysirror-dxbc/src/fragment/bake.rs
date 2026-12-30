// SPDX-License-Identifier: MPL-2.0
//! Specialize a pure material program once per bake. Only the reflected
//! constants and samplers whose values are independent of UV may be folded.
use super::*;

// Dispatch once per vector for common operations. Keep SM evaluation
// for reductions, predicates and the special zero behaviour of log2.
#[inline]
pub(super) fn arithmetic(op: u32, sat: bool, a: Bits, b: Bits, c: Bits) -> Bits {
    let (x, y, z) = (
        a.map(f32::from_bits),
        b.map(f32::from_bits),
        c.map(f32::from_bits),
    );
    let result: [f32; 4] = match op {
        0 => std::array::from_fn(|i| x[i] + y[i]),
        50 => std::array::from_fn(|i| x[i] * y[i] + z[i]),
        54 => x,
        56 => std::array::from_fn(|i| x[i] * y[i]),
        _ => return float_lanes(op, sat, a, b, c),
    };
    if sat {
        result.map(|x| x.max(0.).min(1.).to_bits())
    } else {
        result.map(f32::to_bits)
    }
}

fn reads(op: u32, mask: u8) -> u8 {
    match op {
        15..=17 => (1 << (op - 13)) - 1,
        _ => mask,
    }
}

fn source_mask(mask: u8, sw: [u8; 4]) -> u8 {
    let mut needed = 0;
    for (i, k) in sw.into_iter().enumerate() {
        if mask & (1 << i) != 0 {
            needed |= 1 << k;
        }
    }
    needed
}

impl Rgb {
    /// For immutable inputs. Provide values only when the sampler returns
    /// the same four channels at every coordinate. The returned program uses
    /// the original slot numbers but may perform fewer texture reads.
    pub fn specialize(&self, solid: impl Fn(usize) -> Option<[f32; 4]>) -> Self {
        let mut live = [0u8; TEMPS];
        for i in self.lanes {
            live[self.reg] |= 1 << i;
        }
        Self {
            code: self.code.reduce(solid, live),
            reg: self.reg,
            lanes: self.lanes,
        }
    }
}

impl Coverage {
    /// Reduce a visibility predicate for immutable texture bindings. Dynamic
    /// samples keep their original indices. Discards consume raw bits, so even
    /// negative zero must remain distinct from a zero bit pattern.
    pub fn specialize(&self, solid: impl Fn(usize) -> Option<[f32; 4]>) -> Self {
        self.reduce(solid, [0; TEMPS])
    }

    /// A reduced predicate may no longer depend on texture or vertex data.
    pub fn constant_visibility(&self) -> Option<bool> {
        match self.steps.as_slice() {
            [] => Some(true),
            [
                Step {
                    action: Action::Discard(Source::Constant(v), nz),
                    ..
                },
            ] => Some((v[0] != 0) != *nz),
            _ => None,
        }
    }

    fn reduce(&self, solid: impl Fn(usize) -> Option<[f32; 4]>, mut live: [u8; TEMPS]) -> Self {
        let mut known = [0u8; TEMPS];
        let mut constants = [[0; 4]; TEMPS];
        let mut steps = self.steps.clone();
        for step in &mut steps {
            let fold = |arg: &mut Source, mask: u8| {
                if let Source::Temp(reg, sw, ..) = *arg {
                    if source_mask(mask, sw) & !known[reg] == 0 {
                        *arg = Source::Constant(arg.read(&constants, &[[0; 4]; 2]));
                    }
                }
            };
            let folded = match &mut step.action {
                Action::Float(op, args) => {
                    for a in &mut *args {
                        fold(a, reads(*op, step.mask));
                    }
                    match *args {
                        [
                            Source::Constant(a),
                            Source::Constant(b),
                            Source::Constant(c),
                        ] => Some(float_lanes(*op, step.saturate, a, b, c)),
                        _ => None,
                    }
                }
                Action::Sample(slot, coord, sw) => {
                    fold(coord, 3);
                    solid(*slot).map(|pixel| {
                        sw.map(|k| {
                            let x = pixel[k as usize];
                            if step.saturate {
                                x.max(0.).min(1.).to_bits()
                            } else {
                                x.to_bits()
                            }
                        })
                    })
                }
                Action::Discard(test, nz) => {
                    fold(test, 1);
                    if let Source::Constant(v) = *test {
                        if (v[0] != 0) == *nz {
                            // Any earlier discards have the same result.
                            return Self {
                                samples: self.samples.clone(),
                                steps: vec![*step],
                            };
                        }
                    }
                    continue;
                }
            };
            known[step.dst] &= !step.mask;
            if let Some(value) = folded {
                known[step.dst] |= step.mask;
                for (i, v) in value.into_iter().enumerate() {
                    if step.mask & (1 << i) != 0 {
                        constants[step.dst][i] = v;
                    }
                }
                let zero = Source::Constant([0; 4]);
                step.action = Action::Float(54, [Source::Constant(value), zero, zero]);
                step.saturate = false;
            }
        }
        // Track live lanes backwards, including a read of the previous
        // destination in a read-modify-write instruction.
        for step in steps.iter_mut().rev() {
            if let Action::Discard(test, _) = step.action {
                if let Source::Temp(r, sw, ..) = test {
                    live[r] |= 1 << sw[0];
                }
                continue;
            }
            step.mask &= live[step.dst];
            if step.mask == 0 {
                continue;
            }
            live[step.dst] &= !step.mask;
            let mut mark = |src: Source, mask| {
                if let Source::Temp(r, sw, ..) = src {
                    live[r] |= source_mask(mask, sw);
                }
            };
            match step.action {
                Action::Float(op, args) => {
                    for arg in args {
                        mark(arg, reads(op, step.mask));
                    }
                }
                Action::Sample(_, src, _) => mark(src, 3),
                Action::Discard(..) => unreachable!(),
            }
        }
        steps.retain(|step| match step.action {
            Action::Discard(Source::Constant(_), _) => false,
            Action::Discard(..) => true,
            _ => step.mask != 0,
        });
        Self {
            samples: self.samples.clone(),
            steps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vector_dispatch_matches_scalar_for_saturation_and_signed_zeros() {
        let special = [0x80000000, 0x7f800000, 0xff800000, 0x7fc12345];
        let finite = [0x80000001, 0, 0xbfd12345, 0x3e99999a];
        for op in [0, 50, 54, 56] {
            for sat in [false, true] {
                for (a, b, c) in [
                    (special, finite, finite),
                    (finite, finite, special),
                    (finite, finite, finite),
                ] {
                    assert_eq!(
                        arithmetic(op, sat, a, b, c),
                        float_lanes(op, sat, a, b, c),
                        "{op} {sat}"
                    );
                }
            }
        }
    }

    #[test]
    fn discard_preserves_bit_tests_and_dependencies_across_overwrites() {
        let uv = Source::Uv([0, 1, 2, 3], false, false, 0);
        let test = Source::Temp(0, [2; 4], false, false);
        let step = |mask, action| Step {
            mask,
            action,
            dst: 0,
            saturate: false,
        };
        let code = Coverage {
            samples: vec![(3, 0), (2, 0)],
            steps: vec![
                step(15, Action::Sample(0, uv, [0, 1, 3, 2])),
                step(0, Action::Discard(test, true)),
                step(4, Action::Sample(1, uv, [0, 1, 0, 2])),
                step(0, Action::Discard(test, false)),
            ],
        };
        for a in [0., -0., 1., f32::NAN] {
            for b in [0., -0., 1.] {
                let texels = [[1., 1., 1., a], [b, 0., 0., 0.]];
                for fixed in 0u8..4 {
                    let reduced = code.specialize(|i| (fixed & (1 << i) != 0).then_some(texels[i]));
                    let expected = code.visible([0.; 2], |i, _| texels[i]);
                    assert_eq!(
                        reduced.visible([0.; 2], |i, _| {
                            assert_eq!(fixed & (1 << i), 0);
                            texels[i]
                        }),
                        expected
                    );
                    if fixed == 3 {
                        assert_eq!(reduced.constant_visibility(), Some(expected));
                    }
                    if let Some(result) = reduced.constant_visibility() {
                        assert_eq!(result, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn partial_updates_swizzles_dot_and_secondary_uv() {
        const ID: [u8; 4] = [0, 1, 2, 3];
        let u = Source::Uv(ID, false, false, 0);
        let v = Source::Uv(ID, false, false, 1);
        let t = Source::Temp(0, ID, false, false);
        let z = Source::Constant([0; 4]);
        let op = |dst, mask, action| Step {
            dst,
            mask,
            action,
            saturate: false,
        };
        let expr = Rgb {
            code: Coverage {
                samples: vec![(0, 1), (1, 3)],
                steps: vec![
                    op(0, 15, Action::Sample(0, v, [3, 1, 2, 0])),
                    op(0, 3, Action::Sample(1, u, ID)),
                    op(1, 4, Action::Float(17, [t, t, z])),
                    op(
                        0,
                        3,
                        Action::Float(50, [t, Source::Temp(0, [3; 4], true, true), t]),
                    ),
                    op(
                        2,
                        7,
                        Action::Float(0, [t, Source::Temp(1, [2; 4], false, false), z]),
                    ),
                ],
            },
            reg: 2,
            lanes: [0, 1, 2],
        };
        for solid in 0..4 {
            let constant = |j: usize| (solid & (1 << j) != 0).then_some([-0.3, 0.2, 0.1, 0.65]);
            let fast = expr.specialize(constant);
            assert_eq!(fast.uses_secondary_uv(), solid & 1 == 0);
            if solid == 3 {
                assert_eq!(fast.code.steps.len(), 1);
            }
            for i in 0..33 {
                let u = [i as f32 * 0.13, 0.7];
                let v = [1. - u[0], 0.1];
                let fetch = |j, p: [f32; 2]| constant(j).unwrap_or([p[0], p[1], 1., p[1]]);
                let reference = expr.eval(u, v, fetch);
                let result = fast.eval(u, v, |j, p| {
                    assert!(constant(j).is_none());
                    fetch(j, p)
                });
                assert_eq!(result.map(f32::to_bits), reference.map(f32::to_bits));
            }
        }
    }
}
