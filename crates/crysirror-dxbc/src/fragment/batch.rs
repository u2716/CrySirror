// SPDX-License-Identifier: MPL-2.0
//! Bake neighboring texels together. A decoded instruction, source swizzle,
//! write mask and modifiers are shared across the row. This is the same
//! straight-line program as the scalar reference; only samples are indirect.
use super::*;

pub const BATCH: usize = 16;
type Row = [u32; BATCH];
type Registers = [[Row; 4]; TEMPS];
type Coordinates = [[f32; 2]; BATCH];

impl Source {
    #[inline]
    fn row(self, lane: usize, regs: &Registers, uv: &[[Row; 2]; 2]) -> Row {
        let (values, abs, neg) = match self {
            Self::Constant(bits) => return [bits[lane]; BATCH],
            Self::Temp(r, s, a, n) => (regs[r][s[lane] as usize], a, n),
            Self::Uv(s, a, n, i) => (uv[i][s[lane] as usize], a, n),
        };
        if !abs && !neg {
            return values;
        }
        values.map(|x| modifier(x, abs, neg))
    }
}

#[inline]
fn as_row(xs: Row, ys: Row, zs: Row, f: impl Fn(f32, f32, f32) -> f32) -> Row {
    std::array::from_fn(|i| {
        f(
            f32::from_bits(xs[i]),
            f32::from_bits(ys[i]),
            f32::from_bits(zs[i]),
        )
        .to_bits()
    })
}

fn arithmetic(op: u32, sat: bool, x: Row, y: Row, z: Row) -> Row {
    let row = match op {
        0 => as_row(x, y, z, |x, y, _| x + y),
        14 => as_row(x, y, z, |x, y, _| x / y),
        24 | 29 | 49 | 57 => {
            return std::array::from_fn(|i| {
                let (a, b) = (f32::from_bits(x[i]), f32::from_bits(y[i]));
                let yes = match op {
                    24 => a == b,
                    29 => a >= b,
                    49 => a < b,
                    _ => a != b,
                };
                0u32.wrapping_sub(yes as u32)
            });
        }
        50 => as_row(x, y, z, |x, y, z| x * y + z),
        51 => as_row(x, y, z, |x, y, _| x.min(y)),
        52 => as_row(x, y, z, |x, y, _| x.max(y)),
        54 => x,
        55 => std::array::from_fn(|i| if x[i] != 0 { y[i] } else { z[i] }),
        56 => as_row(x, y, z, |x, y, _| x * y),
        _ => {
            // Rare scalar intrinsics and conversions reuse the compute ALU.
            // Dot products are reduced from the original source lanes below.
            let mut out = [0; BATCH];
            for i in (0..BATCH).step_by(4) {
                let group = |v: &Row| std::array::from_fn(|k| v[i + k]);
                out[i..i + 4].copy_from_slice(&float_lanes(
                    op,
                    sat,
                    group(&x),
                    group(&y),
                    group(&z),
                ));
            }
            return out;
        }
    };
    if sat { saturated(row) } else { row }
}

fn saturated(row: Row) -> Row {
    row.map(|x| f32::from_bits(x).max(0.).min(1.).to_bits())
}

impl Coverage {
    fn run_batch(
        &self,
        regs: &mut Registers,
        coords: [&Coordinates; 2],
        mut fetch: impl FnMut(usize, [f32; 2]) -> [f32; 4],
    ) -> [bool; BATCH] {
        let uv = coords.map(|v| std::array::from_fn(|c| v.map(|xy| xy[c].to_bits())));
        let mut visible = [true; BATCH];
        for step in &self.steps {
            let read = |src: Source, c: usize| src.row(c, regs, &uv);
            // Snapshot all sources before masked writes, including self-swizzles.
            let mut dst = regs[step.dst];
            match step.action {
                Action::Discard(test, nz) => {
                    let flags = read(test, 0);
                    for i in 0..BATCH {
                        visible[i] &= (flags[i] != 0) != nz;
                    }
                    if !visible.contains(&true) {
                        break;
                    }
                    continue;
                }
                Action::Float(op @ 15..=17, [a, b, _]) => {
                    let mut dot = [(-0f32).to_bits(); BATCH];
                    for c in 0..(op - 13) as usize {
                        dot = as_row(read(a, c), read(b, c), dot, |x, y, s| s + x * y);
                    }
                    if step.saturate {
                        dot = saturated(dot);
                    }
                    for c in 0..4 {
                        if step.mask & (1 << c) != 0 {
                            dst[c] = dot;
                        }
                    }
                }
                Action::Float(op, [a, b, c]) => {
                    for j in 0..4 {
                        if step.mask & (1 << j) != 0 {
                            dst[j] =
                                arithmetic(op, step.saturate, read(a, j), read(b, j), read(c, j));
                        }
                    }
                }
                Action::Sample(slot, src, sw) => {
                    let x = read(src, 0);
                    let y = read(src, 1);
                    for i in 0..BATCH {
                        if !visible[i] {
                            continue;
                        }
                        let pixel = fetch(slot, [f32::from_bits(x[i]), f32::from_bits(y[i])]);
                        for c in 0..4 {
                            if step.mask & (1 << c) != 0 {
                                let f = pixel[sw[c] as usize];
                                dst[c][i] =
                                    if step.saturate { f.max(0.).min(1.) } else { f }.to_bits();
                            }
                        }
                    }
                }
            }
            regs[step.dst] = dst;
        }
        visible
    }

    pub fn visible_batch(
        &self,
        uv: &Coordinates,
        fetch: impl FnMut(usize, [f32; 2]) -> [f32; 4],
    ) -> [bool; BATCH] {
        self.run_batch(
            &mut [[[0; BATCH]; 4]; TEMPS],
            [uv, &[[0.; 2]; BATCH]],
            fetch,
        )
    }
}

impl Rgb {
    pub fn eval_batch(
        &self,
        uv: &Coordinates,
        secondary: &Coordinates,
        fetch: impl FnMut(usize, [f32; 2]) -> [f32; 4],
    ) -> [[f32; 3]; BATCH] {
        let mut regs = [[[0; BATCH]; 4]; TEMPS];
        self.code.run_batch(&mut regs, [uv, secondary], fetch);
        std::array::from_fn(|i| self.lanes.map(|c| f32::from_bits(regs[self.reg][c][i])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_matches_scalar_lanes_including_masks_and_signed_zero() {
        let x = [
            -0.,
            0.,
            f32::NEG_INFINITY,
            0.125,
            1.,
            -2.,
            0.3,
            1.2,
            f32::INFINITY,
            -0.01,
            f32::NAN,
            0.4,
            0.5,
            1e-40,
            3.,
            -0.75,
        ]
        .map(f32::to_bits);
        let y = std::array::from_fn(|i| x[(i + 3) % BATCH]);
        let z = std::array::from_fn(|i| x[(i + 5) % BATCH]);
        for op in [
            0, 14, 24, 25, 26, 27, 28, 29, 47, 49, 50, 51, 52, 54, 55, 56, 57, 64, 65, 66, 67, 68,
            75, 129, 130,
        ] {
            for sat in [true, false] {
                let out = arithmetic(op, sat, x, y, z);
                for i in 0..BATCH {
                    let expected = bake::arithmetic(op, sat, [x[i]; 4], [y[i]; 4], [z[i]; 4])[0];
                    assert_eq!(out[i], expected, "opcode {op} saturate {sat} pixel {i}");
                }
            }
        }
    }

    #[test]
    fn transposed_uv_swizzles_masks_dots_and_early_discard() {
        let uv = std::array::from_fn(|i| [i as f32 / 16., (i + 1) as f32 / 32.]);
        let secondary = uv.map(|[u, v]| [-v, u * 2.]);
        let sample = |j, [x, y]: [f32; 2]| [x, y, j as f32, -0.1];
        let vertex = |i| Source::Uv([1, 0, 2, 3], false, false, i);
        let prev = Source::Temp(0, [1, 0, 3, 2], true, true);
        let zero = Source::Constant([0; 4]);
        let step = |mask, action| Step {
            dst: 0,
            mask,
            saturate: false,
            action,
        };
        let mut code = Coverage {
            samples: vec![(0, 1), (1, 2)],
            steps: vec![
                step(15, Action::Sample(0, vertex(0), [0, 1, 2, 3])),
                step(3, Action::Float(50, [prev, prev, prev])),
                step(4, Action::Float(17, [prev, prev, zero])),
                step(1, Action::Sample(1, vertex(1), [0, 1, 3, 2])),
            ],
        };
        let rgb = Rgb {
            code: Coverage {
                samples: code.samples.clone(),
                steps: code.steps.clone(),
            },
            reg: 0,
            lanes: [0, 1, 2],
        };
        let got = rgb.eval_batch(&uv, &secondary, sample);
        for i in 0..BATCH {
            assert_eq!(
                got[i].map(f32::to_bits),
                rgb.eval(uv[i], secondary[i], sample).map(f32::to_bits)
            );
        }
        code.steps.truncate(1);
        code.steps.push(step(
            1,
            Action::Float(
                49,
                [vertex(0), Source::Constant([0.25f32.to_bits(); 4]), zero],
            ),
        ));
        code.steps.push(step(
            0,
            Action::Discard(Source::Temp(0, [0; 4], false, false), true),
        ));
        code.steps
            .push(step(15, Action::Sample(1, vertex(0), [0, 1, 2, 3])));
        let mut calls = 0;
        let got = code.visible_batch(&uv, |j, p| {
            calls += 1;
            sample(j, p)
        });
        let expected = uv.map(|coords| code.visible(coords, sample));
        assert_eq!(got, expected);
        assert_eq!(calls, BATCH + expected.into_iter().filter(|&b| b).count());
    }
}
