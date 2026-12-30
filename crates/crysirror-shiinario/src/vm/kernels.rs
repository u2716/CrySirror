// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Own versions of embedded x86 routines that would be slow on the
//! interpreter. A routine is recognised by its code. A kernel returns false,
//! before it writes anything, for a call that it leaves to the interpreter.

use super::Vm;
use super::memory::Memory;
use super::native::Call;
use super::{pixels, routine};

pub type Kernel = fn(&mut Vm, Call) -> bool;

/// Key stream over a constant number of words: the head, the count and the
/// tail of its code.
const XOR_HEAD: &[u8] = b"\x9c\x60\x8b\x6c\x24\x28\x83\xec\x24\xff\x75\x00\xff\x75\x04\xff\x75\x08\xff\x75\x0c\xff\x75\x10\x8b\x34\x24\x8b\x06\x8b\x5e\x04\xb9";
const XOR_TAIL: &[u8] = b"\x31\x03\x40\x83\xc3\x04\xc1\xc0\x03\x0f\xc8\x49\x75\xf2\x83\xc4\x38\x61\x9d";

pub fn find(mem: &Memory, target: i32) -> Option<Kernel> {
    let tail = XOR_HEAD.len() + 4;
    let code = mem.vec(target, tail + XOR_TAIL.len() + 1);
    if code.starts_with(XOR_HEAD) && code[tail..].starts_with(XOR_TAIL) {
        return Some(xor_stream);
    }
    // Only builds that were compared with their own code.
    let signature: String = routine::signature(mem, target).iter().map(|b| format!("{b:02X}")).collect();
    Some(match signature.as_str() {
        "5E66FE0CE791241C0CD6FE7991B5368C3CC00308" => pixels::subpixel32,
        "44E63699447A41599F15C8F84A9A5464F0C0E517" => pixels::subpixel32_without_last,
        "47305BC5708566203ED531C87A4B0B177FA9EC3D" => pixels::subpixel32_weighted,
        "E17C33CA39A48D249E621A1EB13D0FBE757B99D8" => pixels::enlarge32,
        "F420A46FA68357CAF25DF581DD343F81250B5636" => pixels::enlarge32,
        "A3DCAB9DFB6CC480BF9F3995AEC7212737E5EB95" => pixels::scale32_sse,
        "E4A694FDFEB6B98B6B486A905F1B3116D4C4DBA9" => pixels::blur32,
        "4A177932B7CDFCE9D2FBC516D15DCB24243F0A00" => pixels::blend32,
        "60E811498D402206EC8562EE495A115C4A828B79" => pixels::rule_alpha,
        "992F9776E50F5FBD5AB6733AD893836B4C13458E" => pixels::copy32,
        "649843201017621317B4493924B9AF51F5FDD445" => pixels::sepia,
        "ED8F3CADF6C30D98C2133F56F7209213D4423519" => pixels::saturation,
        "EE95B19696EABB2722809AF27EBEFAD9A6266667" => pixels::compare16,
        _ => return None,
    })
}

fn xor_stream(vm: &mut Vm, call: Call) -> bool {
    let count = vm.mem.i32(call.target + XOR_HEAD.len() as i32) as u32;
    let (mut key, at) = (vm.l(call, 0) as u32, vm.l(call, 1));
    if count == 0 || count > 0x0400_0000 {
        return false;
    }
    let Some(words) = vm.mem.get_mut(at, count as usize * 4) else { return false };
    for w in words.chunks_exact_mut(4) {
        let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) ^ key;
        w.copy_from_slice(&v.to_le_bytes());
        key = key.wrapping_add(1).rotate_left(3).swap_bytes();
    }
    true
}
