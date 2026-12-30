// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Signature of an embedded x86 routine: SHA-1 over the offset and the bytes
//! of every instruction that can be reached from its entry. The method and
//! its values are from OpenShiina 0.6.0 (X86Routine.cs).

use std::collections::BTreeMap;

use iced_x86::{Decoder, DecoderOptions, FlowControl, OpKind};
use sha1::{Digest, Sha1};

use super::memory::Memory;

/// Past this the code is not a routine.
const MOST: usize = 20_000;

pub fn signature(mem: &Memory, entry: i32) -> [u8; 20] {
    let mut code = BTreeMap::<u32, Vec<u8>>::new();
    let mut work = vec![entry as u32];
    while let Some(mut ip) = work.pop() {
        while !code.contains_key(&ip) && code.len() < MOST {
            let bytes = mem.vec(ip as i32, 15);
            let i = Decoder::with_ip(32, &bytes, ip.into(), DecoderOptions::NONE).decode();
            if i.is_invalid() {
                break;
            }
            code.insert(ip, bytes[..i.len()].to_vec());
            let near = i.op_count() > 0 && i.op0_kind() == OpKind::NearBranch32;
            match i.flow_control() {
                FlowControl::Return | FlowControl::IndirectBranch | FlowControl::Exception => break,
                FlowControl::UnconditionalBranch => {
                    if near {
                        work.push(i.near_branch32());
                    }
                    break;
                }
                FlowControl::ConditionalBranch | FlowControl::Call if near => work.push(i.near_branch32()),
                _ => {}
            }
            ip = i.next_ip32();
        }
    }
    let mut sha = Sha1::new();
    for (ip, bytes) in code {
        sha.update(ip.wrapping_sub(entry as u32).to_le_bytes());
        sha.update(bytes);
    }
    sha.finalize().into()
}
