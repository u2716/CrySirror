// SPDX-License-Identifier: MPL-2.0
//! Lower SINCOS to two ordinary steps with simultaneous source semantics.
//! This lets constant folding, dead channel removal and vector batches all
//! use the same register model.
use super::*;

// Internal operations outside the DXBC opcode range.
const SIN: u32 = 0x10000;
const COS: u32 = 0x10001;

pub(super) fn float_lanes(op: u32, sat: bool, a: Bits, b: Bits, c: Bits) -> Bits {
    match op {
        1 => std::array::from_fn(|i| a[i] & b[i]),
        SIN | COS => a.map(|bits| {
            let v = f32::from_bits(bits);
            let pair = if v.is_subnormal() {
                (0.0f32.copysign(v), 1.)
            } else {
                v.sin_cos()
            };
            let result = if op == SIN { pair.0 } else { pair.1 };
            (if sat { result.max(0.).min(1.) } else { result }).to_bits()
        }),
        _ => crate::compute::float_lanes(op, sat, a, b, c),
    }
}

pub(super) fn lower(
    code: &[crate::decode::Instruction],
    steps: &mut Vec<Step>,
    written: &mut [u8; TEMPS],
    outputs: [&Operand; 2],
    mut src: Source,
    sat: bool,
) -> Option<()> {
    let mut masks = [0; 2];
    let mut regs = [0; 2];
    for (i, d) in outputs.into_iter().enumerate() {
        if d.ty == RegType::Null {
            continue;
        }
        if d.ty != RegType::Temp || !direct(d) || d.reg() as usize >= TEMPS {
            return None;
        }
        masks[i] = d.mask();
        regs[i] = d.reg() as usize;
    }
    if masks == [0, 0] || (regs[0] == regs[1] && masks[0] & masks[1] != 0) {
        return None;
    }
    let args = |input| [input, Source::Constant([0; 4]), Source::Constant([0; 4])];
    if masks[0] != 0 && masks[1] != 0 && matches!(src,Source::Temp(r,..) if regs[0]==r) {
        // Snapshot the input before either store. The temporary must be
        // unused in the whole program, including live outputs and UV math.
        let spare = (0..TEMPS).find(|&i| {
            !code
                .iter()
                .flat_map(|s| &s.operands)
                .any(|v| v.ty == RegType::Temp && v.reg() as usize == i)
        })?;
        steps.push(Step {
            dst: spare,
            mask: masks[0] | masks[1],
            saturate: false,
            action: Action::Float(54, args(src)),
        });
        src = Source::Temp(spare, [0, 1, 2, 3], false, false);
    }
    for (i, op) in [SIN, COS].into_iter().enumerate() {
        if masks[i] == 0 {
            continue;
        }
        steps.push(Step {
            dst: regs[i],
            mask: masks[i],
            saturate: sat,
            action: Action::Float(op, args(src)),
        });
        written[regs[i]] |= masks[i];
    }
    Some(())
}
