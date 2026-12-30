// SPDX-License-Identifier: MPL-2.0
//! Run each blit instruction across a strip of independent derivative quads.
//! Each Vec4 holds one channel from four pixels. Resolve the input swizzle
//! once per written channel and delay writes until all sources have been read.
use super::{Arg, Dest, Input, OUT, Op, Step, UV, Vec2, Vec4};
pub(super) const N: usize = 4;
type Block = [Vec4; N];
type Register = [Block; 4];
const ZERO: Block = [Vec4::ZERO; N];

#[inline(always)]
fn read(arg: Arg, c: usize, regs: &[Register; OUT + 1]) -> Block {
    match arg {
        Arg::Literal(v) => [Vec4::splat(v[c]); N],
        Arg::Reg(i, sw, neg) => {
            let v = regs[i][sw[c] as usize];
            if neg { v.map(|x| -x) } else { v }
        }
    }
}

#[inline(always)]
fn write(reg: &mut Register, mask: u8, value: Register, saturate: bool) {
    for c in 0..4 {
        if mask & (1 << c) != 0 {
            reg[c] = if saturate {
                value[c].map(|x| x.max(Vec4::ZERO).min(Vec4::ONE))
            } else {
                value[c]
            };
        }
    }
}

#[inline]
fn transpose(x: [Vec4; 4]) -> [Vec4; 4] {
    std::array::from_fn(|i| Vec4::new(x[0][i], x[1][i], x[2][i], x[3][i]))
}

pub(super) fn strip(
    steps: &[Step],
    images: &[Input<'_>],
    origins: [Vec2; N],
    delta: Vec2,
) -> [[Vec4; 4]; N] {
    let mut regs = [[ZERO; 4]; OUT + 1];
    for (j, uv) in origins.into_iter().enumerate() {
        regs[UV][0][j] = Vec4::splat(uv.x) + Vec4::new(0., 1., 0., 1.) * delta.x;
        regs[UV][1][j] = Vec4::splat(uv.y) + Vec4::new(0., 0., 1., 1.) * delta.y;
    }
    for &Step {
        op,
        dst: Dest(i, mask),
        args: [a, b, c],
        sat,
    } in steps
    {
        let mut result = [ZERO; 4];
        match op {
            Op::Sample(slot) => {
                let u = read(a, 0, &regs);
                let v = read(a, 1, &regs);
                match &images[slot] {
                    Input::Solid(color) => result = color.to_array().map(|s| [Vec4::splat(s); N]),
                    Input::Texture(t) => {
                        for j in 0..N {
                            let x = u[j];
                            let y = v[j];
                            let dx = [x.y - x.x, y.y - y.x];
                            let dy = [x.z - x.x, y.z - y.x];
                            let colors = std::array::from_fn(|k| {
                                Vec4::from_array(t.sample([x[k], y[k]], dx, dy))
                            });
                            for (ch, value) in transpose(colors).into_iter().enumerate() {
                                result[ch][j] = value;
                            }
                        }
                    }
                }
            }
            Op::Dot2 | Op::Dot3 => {
                let product = |ch| -> Block {
                    let x = read(a, ch, &regs);
                    let y = read(b, ch, &regs);
                    std::array::from_fn(|j| x[j] * y[j])
                };
                let x = product(0);
                let y = product(1);
                let mut d: Block = std::array::from_fn(|j| x[j] + y[j]);
                if matches!(op, Op::Dot3) {
                    let z = product(2);
                    for j in 0..N {
                        d[j] += z[j];
                    }
                }
                result = [d; 4];
            }
            Op::SinCos(Dest(r, cos)) => {
                let mut co = [ZERO; 4];
                for ch in 0..4 {
                    let x = read(a, ch, &regs);
                    if cos & (1 << ch) != 0 {
                        co[ch] = x.map(|v| Vec4::from_array(v.to_array().map(f32::cos)));
                    }
                    if mask & (1 << ch) != 0 {
                        result[ch] = x.map(|v| Vec4::from_array(v.to_array().map(f32::sin)));
                    }
                }
                write(&mut regs[r], cos, co, false);
            }
            _ => {
                for (ch, d) in result.iter_mut().enumerate() {
                    if mask & (1 << ch) == 0 {
                        continue;
                    }
                    let x = read(a, ch, &regs);
                    let y = read(b, ch, &regs);
                    let z = read(c, ch, &regs);
                    let ones = Vec4::splat(f32::from_bits(u32::MAX));
                    *d = std::array::from_fn(|j| match op {
                        Op::Add => x[j] + y[j],
                        Op::Mul => x[j] * y[j],
                        Op::Div => x[j] / y[j],
                        Op::Min => x[j].min(y[j]),
                        Op::Max => x[j].max(y[j]),
                        Op::Mad => x[j].mul_add(y[j], z[j]),
                        Op::Mov => x[j],
                        Op::GreaterEqual => Vec4::select(x[j].cmpge(y[j]), ones, Vec4::ZERO),
                        Op::Less => Vec4::select(x[j].cmplt(y[j]), ones, Vec4::ZERO),
                        Op::And => Vec4::from_array(std::array::from_fn(|k| {
                            f32::from_bits(x[j][k].to_bits() & y[j][k].to_bits())
                        })),
                        Op::Select => Vec4::from_array(std::array::from_fn(|k| {
                            if x[j][k].to_bits() != 0 {
                                y[j][k]
                            } else {
                                z[j][k]
                            }
                        })),
                        _ => unreachable!(),
                    });
                }
            }
        }
        write(&mut regs[i], mask, result, sat);
    }
    std::array::from_fn(|j| transpose(regs[OUT].map(|component| component[j])))
}

#[cfg(test)]
pub(super) fn compare_cost(steps: &[Step], images: &[Input<'_>]) {
    use std::{hint::black_box, time::Instant};
    let delta = Vec2::new(1. / 256., -1. / 256.);
    for strip_first in [false, true] {
        for batch in [strip_first, !strip_first] {
            let start = Instant::now();
            for y in (0..256).step_by(2) {
                for x in (0..256).step_by(2 * N) {
                    let origins = std::array::from_fn(|j| {
                        Vec2::new((x + 2 * j) as f32 + 0.5, y as f32 + 0.5) * delta + Vec2::Y
                    });
                    let result = if batch {
                        strip(steps, images, origins, delta)
                    } else {
                        origins.map(|uv| super::quad(steps, images, uv, delta))
                    };
                    black_box(result);
                }
            }
            eprintln!(
                "blit timing batch={batch} us={}",
                start.elapsed().as_micros()
            );
        }
    }
}
