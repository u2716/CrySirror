// SPDX-License-Identifier: MPL-2.0
//! Extract a UV-only colour result by following component dependencies from
//! the actual pixel output. Other targets (normal, emission, etc.) can use
//! unrelated camera inputs, samples and conditionals. Never bake a dependent
//! branch, indirect write, missing component or unbound input as zero.
use super::*;
use crate::decode::Components;

// Visit in reverse order. A data operation has a known destination layout,
// flow/declarations have none, and unknown opcodes invalidate the proof.
fn data_op(ins: &crate::decode::Instruction, scopes: &mut Vec<u32>) -> Option<bool> {
    match ins.opcode {
        21..=23 => {
            scopes.push(match ins.opcode {
                21 => 31,
                22 => 48,
                _ => 76,
            });
            return Some(false);
        }
        31 | 48 | 76 if scopes.pop()? == ins.opcode => return Some(false),
        18 if scopes.last() == Some(&31) => return Some(false),
        6 | 10 if scopes.last() == Some(&76) => return Some(false),
        2 | 3 if scopes.iter().any(|&s| s == 48 || s == 76) => return Some(false),
        7 | 8 if scopes.contains(&48) => return Some(false),
        88..=106 | 58 => return Some(false),
        // No early returns, calls, discards or unknown stores.
        0
        | 1
        | 11
        | 12
        | 14..=17
        | 24..=30
        | 32..=37
        | 39..=47
        | 49..=52
        | 54..=57
        | 59..=61
        | 64..=75
        | 77
        | 79
        | 80
        | 83..=87
        | 122..=126
        | 129..=131
        | 138..=141 => {}
        _ => return None,
    }
    let o = &ins.operands;

    if ins.opcode == 77 && (o.len() != 3 || o[..2].iter().any(|v|
        !matches!(v.ty, RegType::Temp | RegType::Null))) {
        return None;
    }
    Some(true)
}

/// Exact component from a single, unconditional literal output assignment.
/// Other targets may depend on dynamic control flow and per-fragment inputs.
pub fn immediate_output(pixel: &Shader, target: u32, lane: u8) -> Option<f32> {
    let (ret, body) = pixel.program.instructions.split_last()?;
    if pixel.program.stage != Stage::Pixel || lane >= 4 || ret.opcode != 62 {
        return None;
    }
    let mut scopes = Vec::new();
    let mut literal = None;
    for ins in body.iter().rev() {
        // Discarded fragments never reach the render target.
        if ins.opcode == 13 || !data_op(ins, &mut scopes)? {
            continue;
        }
        for (i, dst) in ins.operands.iter().enumerate() {
            if dst.ty != RegType::Output { continue; }
            if !direct(dst) { return None; }
            if dst.reg() != target || dst.mask() & (1 << lane) == 0 { continue; }
            if i != 0 || literal.is_some() || !scopes.is_empty() || ins.opcode != 54
                || ins.saturate || ins.operands.len() != 2 { return None; }
            let src = &ins.operands[1];
            if src.ty != RegType::Immediate32 || src.neg || src.abs { return None; }
            let word = match src.imm.as_slice() {
                [v] => *v,
                words if words.len() == 4 => *words.get(src.swizzle()[lane as usize] as usize)?,
                _ => return None,
            };
            literal = Some(f32::from_bits(word));
        }
    }
    literal.filter(|_| scopes.is_empty())
}

impl Rgb {
    /// Only the RGB lanes of a single unconditional final move are eligible.
    /// The caller must verify the render target format and each sampler.
    pub fn target(
        pixel: &Shader,
        target: u32,
        uv: u32,
        secondary: Option<u32>,
        word: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<Self> {
        if pixel.program.stage != Stage::Pixel || secondary == Some(uv) {
            return None;
        }
        let code = &pixel.program.instructions;
        if code.last()?.opcode != 62 {
            return None;
        }
        let mut output = None;
        let mut live = [0u8; TEMPS];
        let mut scopes = Vec::new();
        let mut slice = Vec::new();
        for ins in code[..code.len() - 1].iter().rev() {
            if !data_op(ins, &mut scopes)? {
                continue;
            }
            let o = &ins.operands;
            let dst = o.first()?;
            if dst.ty == RegType::Output {
                if !direct(dst) {
                    return None;
                }
                if dst.reg() != target || dst.mask() & 7 == 0 {
                    continue;
                }
                if !scopes.is_empty()
                    || output.is_some()
                    || dst.mask() & 7 != 7
                    || ins.opcode != 54
                    || ins.saturate
                    || o.len() != 2
                {
                    return None;
                }
                let v = &o[1];
                if v.ty != RegType::Temp || !direct(v) || v.neg || v.abs {
                    return None;
                }
                let reg = v.reg() as usize;
                let [x, y, z, _] = v.swizzle();
                *live.get_mut(reg)? = (1 << x) | (1 << y) | (1 << z);
                output = Some((reg, [x as usize, y as usize, z as usize]));
                continue;
            }
            let n = if ins.opcode == 77 { 2 } else { 1 };
            let mut needed = 0;
            for v in o.get(..n)? {
                if v.ty == RegType::Null {
                    continue;
                }
                if v.ty != RegType::Temp || !direct(v) {
                    return None;
                }
                needed |= live.get(v.reg() as usize)? & v.mask();
            }
            if needed == 0 {
                continue;
            }
            if !scopes.is_empty() || slice.len() >= 256 {
                return None;
            }
            let mut op = ins.clone();
            // The two SINCOS results can share a register. Read the
            // original live masks before killing either result.
            for v in &mut op.operands[..n] {
                if v.ty == RegType::Temp {
                    let keep = live[v.reg() as usize] & v.mask();
                    v.components = Components::Mask(keep);
                }
            }
            for v in &op.operands[..n] {
                if v.ty == RegType::Temp {
                    live[v.reg() as usize] &= !v.mask();
                }
            }
            let reads = match ins.opcode {
                69 | 15 => 3,
                16 => 7,
                17 => 15,
                _ => needed,
            };
            for v in &o[n..] {
                if v.ty != RegType::Temp {
                    continue;
                }
                if !direct(v) {
                    return None;
                }
                let lanes = live.get_mut(v.reg() as usize)?;
                for (i, k) in v.swizzle().into_iter().enumerate() {
                    if reads & (1 << i) != 0 {
                        *lanes |= 1 << k;
                    }
                }
            }
            slice.push(op);
        }
        if !scopes.is_empty() || live.iter().any(|&lane| lane != 0) {
            return None;
        }
        let (reg, lanes) = output?;
        slice.reverse();
        let (code, _) = Coverage::sequence(&slice, uv, secondary, word)?;
        Some(Self { code, reg, lanes })
    }
}

impl Rgb {
    /// Recognize a direct UV0 lookup multiplied by a uniform RGB vector.
    /// Keep this in the PBR material instead of resampling, quantizing and
    /// storing a separate texture per tint. Do not fold saturation or UV edits.
    pub fn texture_factor(&self) -> Option<[f32; 3]> {
        let [fetch, multiply] = self.code.steps.as_slice() else {
            return None;
        };
        if fetch.saturate || multiply.saturate || multiply.dst != self.reg {
            return None;
        }
        let Action::Sample(0, Source::Uv([0, 1, _, _], false, false, 0), channels) = fetch.action
        else {
            return None;
        };
        let Action::Float(56, [a, b, _]) = multiply.action else {
            return None;
        };
        let (reg, sw, rgba) = match (a, b) {
            (Source::Temp(r, s, false, false), Source::Constant(k))
            | (Source::Constant(k), Source::Temp(r, s, false, false)) => (r, s, k),
            _ => return None,
        };
        if reg != fetch.dst {
            return None;
        }
        let mut factor = [0.; 3];
        for (i, &k) in self.lanes.iter().enumerate() {
            let t = sw[k] as usize;
            if multiply.mask & (1 << k) == 0
                || fetch.mask & (1 << t) == 0
                || channels[t] as usize != i
            {
                return None;
            }
            factor[i] = f32::from_bits(rgba[k]);
        }
        Some(factor)
    }
}
