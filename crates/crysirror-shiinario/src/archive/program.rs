// SPDX-License-Identifier: MPL-2.0
//! The encryption that a game adds to the common one. Newer programs hold it
//! as a block of x86 code that is called for every stage. The code runs on the
//! shared interpreter over its own memory, so no list of games is needed.

use anyhow::{Result, bail, ensure};
use crysirror_x86::{Bus, Cpu, EAX, ESP, Stop};

/// Size of the descriptor in front of the code.
pub(super) const DESCRIPTOR: usize = 32;

const CODE: u32 = 0x1000_0000;
const STATE: u32 = 0x2000_0000;
const STACK: u32 = 0x3000_0000;
const DATA: u32 = 0x4000_0000;
const STACK_SIZE: usize = 0x1_0000;
/// Return address that ends a call.
const RETURN: u32 = 0xffff_fff0;
/// Windows functions that the code is given to look up others.
const GET_MODULE_HANDLE: u32 = 0xffff_ffa0;
const GET_PROC_ADDRESS: u32 = 0xffff_ffb0;
const BUDGET: u64 = 200_000_000;

const START: u32 = 1;
const BEFORE_UNPACKING: u32 = 0x202;
const AFTER_UNPACKING: u32 = 0x204;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Program {
    code: Vec<u8>,
    /// Stages, size, address, key and three more words.
    state: [u8; DESCRIPTOR],
}

struct Memory<'a> {
    code: Vec<u8>,
    state: [u8; DESCRIPTOR],
    stack: Vec<u8>,
    data: &'a mut [u8],
}

impl Memory<'_> {
    fn part(&mut self, address: u32, len: usize) -> Option<&mut [u8]> {
        let (base, bytes) = match address >> 28 {
            1 => (CODE, &mut self.code[..]),
            2 => (STATE, &mut self.state[..]),
            3 => (STACK, &mut self.stack[..]),
            4..=7 => (DATA, &mut *self.data),
            _ => return None,
        };
        let at = (address - base) as usize;
        bytes.get_mut(at..at.checked_add(len)?)
    }
}

impl Bus for Memory<'_> {
    fn read(&mut self, address: u32, out: &mut [u8]) -> Result<(), ()> {
        out.copy_from_slice(self.part(address, out.len()).ok_or(())?);
        Ok(())
    }
    fn write(&mut self, address: u32, data: &[u8]) -> Result<(), ()> {
        self.part(address, data.len()).ok_or(())?.copy_from_slice(data);
        Ok(())
    }
}

impl Program {
    /// Start the code, which tells the stages it has.
    pub(super) fn new(code: Vec<u8>, descriptor: [u8; DESCRIPTOR]) -> Result<Self> {
        let mut program = Self { code, state: descriptor };
        program.state[8..12].copy_from_slice(&CODE.to_le_bytes());
        program.state = program.call(&mut [], STATE, START)?;
        Ok(program)
    }

    pub(super) fn decrypt(&self, data: &mut [u8], post: bool) -> Result<()> {
        let stage = if post { AFTER_UNPACKING } else { BEFORE_UNPACKING };
        let stages = u32::from_le_bytes(self.state[..4].try_into()?);
        if stages & stage == stage {
            self.call(data, DATA, stage)?;
        }
        Ok(())
    }

    fn call(&self, data: &mut [u8], address: u32, stage: u32) -> Result<[u8; DESCRIPTOR]> {
        let size = data.len() as u32;
        let mut memory =
            Memory { code: self.code.clone(), state: self.state, stack: vec![0; STACK_SIZE], data };
        let arguments = [RETURN, GET_MODULE_HANDLE, GET_PROC_ADDRESS, address, size, stage, STATE];
        let top = STACK_SIZE - 64;
        for (k, v) in arguments.into_iter().enumerate() {
            memory.stack[top + 4 * k..][..4].copy_from_slice(&v.to_le_bytes());
        }
        let mut cpu = Cpu::default();
        cpu.regs[ESP] = STACK + top as u32;
        cpu.eip = CODE;
        match cpu.run(&mut memory, BUDGET, &|eip| eip >= GET_MODULE_HANDLE) {
            Stop::Trap(RETURN) => {}
            Stop::Trap(_) => bail!("the encryption of the game asks for a Windows function"),
            Stop::Budget => bail!("the encryption of the game does not end"),
            Stop::Fault(f) => {
                bail!("the encryption of the game: fault {:08X} at {:X}", f.code, f.eip.wrapping_sub(CODE))
            }
        }
        ensure!(cpu.regs[EAX] != 0, "the encryption of the game fails");
        Ok(memory.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_the_stages_that_the_code_has() {
        let mut code = Vec::new();
        code.extend(b"\x8b\x44\x24\x14"); // mov eax, [esp+20]: stage
        code.extend(b"\x8b\x4c\x24\x18"); // mov ecx, [esp+24]: descriptor
        code.extend(b"\xa8\x01\x74\x06"); // test al, 1; jz +6
        code.extend(b"\x81\x09\x04\x02\0\0"); // or dword [ecx], 0x204
        code.extend(b"\xa8\x04\x74\x09"); // test al, 4; jz +9
        code.extend(b"\x8b\x54\x24\x0c"); // mov edx, [esp+12]: data
        code.extend(b"\x8b\x49\x0c"); // mov ecx, [ecx+12]: key
        code.extend(b"\x31\x0a"); // xor [edx], ecx
        code.extend(b"\xb8\x01\0\0\0\xc3"); // mov eax, 1; ret
        let mut descriptor = [0; DESCRIPTOR];
        descriptor[0] = 1;
        descriptor[12..16].copy_from_slice(&[1, 2, 3, 4]);
        let program = Program::new(code, descriptor).unwrap();
        let mut data = [0; 6];
        program.decrypt(&mut data, false).unwrap();
        assert_eq!(data, [0; 6]);
        program.decrypt(&mut data, true).unwrap();
        assert_eq!(data, [1, 2, 3, 4, 0, 0]);
        // Too short for what the code writes.
        assert!(program.decrypt(&mut data[..3], true).is_err());
    }

    #[test]
    fn code_that_needs_windows_is_refused() {
        // call [esp+4]
        assert!(Program::new(b"\xff\x54\x24\x04\xc3".to_vec(), [0; DESCRIPTOR]).is_err());
    }
}
