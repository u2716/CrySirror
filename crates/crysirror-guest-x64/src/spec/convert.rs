// SPDX-License-Identifier: MPL-2.0
//! Legacy SSE/SSE2 signed conversions under the guest's masked exception
//! policy. Return status separately; an implicit MXCSR write in an external
//! helper would be invisible to register liveness in translated blocks.
use icicle_vm::cpu::{Cpu, ValueSource};

pub(super) fn integer<const DOUBLE: bool, const WIDE: bool>(
    cpu: &mut Cpu,
    dst: pcode::VarNode,
    args: [pcode::Value; 2],
) {
    let control = cpu.read::<u32>(args[1]);
    let daz = control & (1 << 6) != 0;
    let x = if DOUBLE {
        let x = f64::from_bits(cpu.read::<u64>(args[0]));
        if daz && x.is_subnormal() { 0. } else { x }
    } else {
        let x = f32::from_bits(cpu.read::<u32>(args[0]));
        if daz && x.is_subnormal() {
            0.
        } else {
            f64::from(x)
        }
    };
    let value = match (control >> 13) & 3 {
        0 => x.round_ties_even(),
        1 => x.floor(),
        2 => x.ceil(),
        _ => x.trunc(),
    };
    // The positive bound is exclusive. In particular MAX_INT64 rounds up
    // to 2^63 in binary64, so comparing with MAX_INT64 as f64 is unsafe.
    let sign = if WIDE { 1u64 << 63 } else { 1u64 << 31 };
    let limit = sign as f64;
    let (bits, flags) = if !(-limit..limit).contains(&value) {
        (sign, 1u128)
    } else {
        (value as i64 as u64, if x == value { 0 } else { 1 << 5 })
    };
    cpu.write_var(dst, u128::from(bits) | (flags << 64));
}
