// SPDX-License-Identifier: MPL-2.0
//! Specialize an already validated straight-line blit for this draw. Only
//! actual constant bindings are solid; a uniform UV still samples a texture.
//! Track individual lanes because DXBC frequently reuses temporary registers.
use super::{Arg, Dest, Input, OUT, Op, Step, UV, Vec4, execute};

fn source_lanes(op: Op, dst: u8) -> u8 {
    match op {
        Op::Dot2 | Op::Sample(_) => 0b0011,
        Op::Dot3 => 0b0111,
        _ => dst,
    }
}

fn swizzled(lanes: u8, swizzle: [u8; 4]) -> u8 {
    let mut mask = 0u8;
    for (index, component) in swizzle.into_iter().enumerate() {
        if lanes & (1 << index) != 0 {
            mask |= 1 << component;
        }
    }
    mask
}

pub(super) fn for_inputs(steps: &[Step], inputs: &[Input<'_>]) -> Vec<Step> {
    let mut regs = [[Vec4::ZERO; OUT + 1]; 4];
    let mut known = [0u8; OUT + 1];
    known[UV] = 0b1100;
    let mut result = Vec::with_capacity(steps.len());
    for mut step in steps.iter().copied() {
        if let Op::Sample(slot) = step.op
            && let Input::Solid(value) = &inputs[slot]
        {
            step.op = Op::Mov;
            step.args = [Arg::Literal(*value); 3];
        }
        let cos = match step.op {
            Op::SinCos(c) => Some(c),
            _ => None,
        };
        let lanes = source_lanes(step.op, step.dst.1 | cos.map_or(0, |c| c.1));
        for arg in &mut step.args {
            if let Arg::Reg(i, swizzle, _) = *arg
                && swizzled(lanes, swizzle) & !known[i] == 0
            {
                *arg = Arg::Literal(arg.read(&regs[0]));
            }
        }
        let uniform = !matches!(step.op, Op::Sample(_))
            && step.args.iter().all(|a| matches!(a, Arg::Literal(_)));
        if uniform {
            // Use the same operations for NaNs, bit masks, FMA and saturation.
            execute(std::slice::from_ref(&step), inputs, &mut regs);
        }
        for Dest(i, mask) in cos.into_iter().chain([step.dst]) {
            if uniform {
                known[i] |= mask;
                // A later mixed swizzle may still require the register.
                result.push(Step {
                    op: Op::Mov,
                    dst: Dest(i, mask),
                    args: [Arg::Literal(regs[0][i]); 3],
                    sat: false,
                });
            } else {
                known[i] &= !mask;
            }
        }
        if !uniform {
            result.push(step);
        }
    }
    // All supported instructions are side-effect free. Keep a whole
    // instruction if either output is live, including both sin/cos results.
    let mut live = [0u8; OUT + 1];
    live[OUT] = 15;
    result.reverse();
    result.retain(|step| {
        let Dest(i, mask) = step.dst;
        let mut used = live[i] & mask;
        live[i] &= !mask;
        if let Op::SinCos(Dest(j, cos)) = step.op {
            used |= live[j] & cos;
            live[j] &= !cos;
        }
        if used == 0 {
            return false;
        }
        let lanes = source_lanes(step.op, used);
        for arg in step.args {
            if let Arg::Reg(i, swizzle, _) = arg {
                live[i] |= swizzled(lanes, swizzle);
            }
        }
        true
    });
    result.reverse();
    result
}

#[test]
fn specialization_preserves_masks_aliased_lanes_and_quad_gradients() {
    use super::{Arg::*, ImageSurface, Op::*, Sampler, Vec2, quad};
    let levels = [ImageSurface {
        width: 2,
        height: 2,
        rgba: (0..16).map(|x| x * 13).collect(),
    }];
    let inputs = [
        Input::Solid(Vec4::new(0.2, 0.4, 0.6, 0.8)),
        Input::Texture(Sampler::new(&levels).unwrap()),
    ];
    let zero = Literal(Vec4::ZERO);
    let reg = |i| Reg(i, [0, 1, 2, 3], false);
    let s = |op, dst, a, b| Step {
        op,
        dst,
        args: [a, b, zero],
        sat: false,
    };
    let steps = [
        s(Sample(0), Dest(0, 15), reg(UV), zero),
        s(SinCos(Dest(0, 12)), Dest(0, 3), reg(0), zero),
        s(Add, Dest(1, 15), reg(0), reg(UV)),
        s(Sample(1), Dest(0, 3), reg(1), zero),
        s(Dot3, Dest(2, 8), reg(0), Reg(0, [1, 0, 3, 2], true)),
        s(Mul, Dest(OUT, 7), reg(0), reg(1)),
        s(Mov, Dest(OUT, 8), reg(2), zero),
    ];
    let reduced = for_inputs(&steps, &inputs);
    assert!(reduced.len() < steps.len());
    for i in 0..32 {
        let uv = Vec2::splat(i as f32 / 32.);
        let d = Vec2::new(0.02, -0.14);
        let expected = quad(&steps, &inputs, uv, d);
        assert_eq!(expected, quad(&reduced, &inputs, uv, d));
        for result in super::lanes::strip(&steps, &inputs, [uv; super::lanes::N], d) {
            assert_eq!(expected, result);
        }
    }
}
