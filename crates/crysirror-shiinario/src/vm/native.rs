// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Machine code inside of the modules (0276). A routine gets a block with
//! pointers to the variables b, a, s and f of the task and to the top of its
//! stack. It runs on the shared x86 interpreter over script memory; routines
//! that are known to be slow there have a version of their own.

use std::collections::HashMap;

use crysirror_x86::{Bus, Cpu, ESP, Stop};

use super::kernels::{self, Kernel};
use super::memory::{self, Memory};
use super::{NEXT, R, Table, Vm};

const STACK_TOP: i32 = 0x0a10_0000;
const ARGUMENTS: i32 = 0x0a20_0000;
/// Return address that ends a routine.
const RETURN: u32 = 0xffff_fff0;
/// Far more than any routine needs for a picture.
const BUDGET: u64 = 20_000_000_000;

#[derive(Default)]
pub struct State {
    cpu: Cpu,
    known: HashMap<i32, Option<Kernel>>,
}

impl State {
    pub fn forget(&mut self) {
        self.known.clear();
    }
}

struct Guest<'a>(&'a mut Memory);

impl Bus for Guest<'_> {
    fn read(&mut self, address: u32, out: &mut [u8]) -> Result<(), ()> {
        out.copy_from_slice(self.0.get(address as i32, out.len()).ok_or(())?);
        Ok(())
    }
    fn write(&mut self, address: u32, data: &[u8]) -> Result<(), ()> {
        self.0.get_mut(address as i32, data.len()).ok_or(())?.copy_from_slice(data);
        Ok(())
    }
    fn code(&mut self, address: u32, out: &mut [u8; 16]) -> bool {
        self.0.get(address as i32, 16).map(|b| out.copy_from_slice(b)).is_some()
    }
}

/// What a routine is given.
#[derive(Clone, Copy)]
pub struct Call {
    pub target: i32,
    /// Variables b.
    pub b: i32,
    /// Variables f of the task.
    pub f: i32,
    /// l[0]
    pub stack: i32,
}

impl Vm {
    /// Run a routine on the interpreter.
    pub(super) fn interpret(&mut self, c: usize, call: Call) -> R<()> {
        let block = [memory::B, memory::A, memory::S, call.f, call.stack];
        for (k, v) in block.into_iter().enumerate() {
            self.mem.set32(ARGUMENTS + 4 * k as i32, v);
        }
        self.mem.set32(STACK_TOP, ARGUMENTS);
        self.mem.set32(STACK_TOP - 4, RETURN as i32);
        let mut cpu = std::mem::take(&mut self.native.cpu);
        cpu.regs[ESP] = (STACK_TOP - 4) as u32;
        cpu.eip = call.target as u32;
        let stop = cpu.run(&mut Guest(&mut self.mem), BUDGET, &|eip| eip == RETURN);
        self.native.cpu = cpu;
        let at = call.target.wrapping_sub(self.slots[c].base);
        match stop {
            Stop::Trap(_) => Ok(()),
            Stop::Budget => Err(self.error(c, format!("x86 routine {at:05X} does not end"))),
            Stop::Fault(f) => Err(self.error(
                c,
                format!("x86 routine {at:05X}: fault {:08X} at {:08X} {:X?}", f.code, f.eip, f.info),
            )),
        }
    }
    pub(crate) fn l(&self, call: Call, index: i32) -> i32 {
        self.mem.i32(call.stack.wrapping_add(4 * index))
    }
}

pub fn register(t: &mut Table) {
    t.on(0x0276, |vm, c, i| {
        let target = vm.v(c, i, 0)?;
        let call = Call { target, b: memory::B, f: vm.f_address(c, 0), stack: vm.stack_address(c, vm.slots[c].sp) };
        let kernel = match vm.native.known.get(&target) {
            Some(k) => *k,
            None => {
                let k = kernels::find(&vm.mem, target);
                vm.native.known.insert(target, k);
                k
            }
        };
        if !kernel.is_some_and(|run| run(vm, call)) {
            vm.interpret(c, call)?;
        }
        Ok(NEXT)
    });
}
