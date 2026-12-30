// SPDX-License-Identifier: MPL-2.0
//! The 47 native instructions and the modules they run in.
use crate::{
    memory::Memory,
    sob::{Links, Module, Variable, Variables},
};
use anyhow::{Context, Result, bail, ensure};

/// Words of the native value stack.
const STACK: usize = 0x4000;
/// Marks an address that calls a native function, never a mapped one.
const NATIVE: u32 = 0xF000_0000;

/// Why the interpreter stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stop {
    /// `end`: the rest of the script runs in the next frame.
    Frame,
    /// The script returned from its first level.
    Finished,
    /// A native call: function, address of the arguments, result address.
    Call(u32, u32, u32),
    Budget,
}

struct Loaded {
    name: String,
    at: u32,
    size: u32,
}

/// One of the three copies of the user variables.
#[derive(Clone, Copy, Default)]
pub(crate) struct Copies {
    pub data: u32,
    /// Slots of the variables that are pointers.
    pointers: u32,
}

pub(crate) struct Machine {
    pub memory: Memory,
    pub variables: Vec<Variable>,
    pub live: Copies,
    pub initial: Copies,
    pub saved: Copies,
    /// `RETTGSEXP`, `SCRIPTBOOTFLG` and `RETAPPPROC`.
    library_variables: u32,
    library: Loaded,
    scripts: Vec<Loaded>,
    returns: Vec<u32>,
    stack: u32,
    pc: u32,
    sp: u32,
    result: i32,
}

/// Selects variables as the native save functions do; zero means all.
#[derive(Clone, Copy)]
pub(crate) struct Filter {
    pub class: i32,
    pub kind: i32,
}

impl Filter {
    pub fn takes(self, variable: &Variable) -> bool {
        let class = match self.class {
            1..=3 => i32::from(variable.class) == self.class - 1,
            _ => true,
        };
        class
            && match self.kind {
                0 => true,
                1..=3 => i32::from(variable.kind) == self.kind - 1,
                _ => false,
            }
    }
}

impl Machine {
    pub fn new(variables: &Variables, library: &Module) -> Result<Self> {
        let mut memory = Memory::default();
        let stack = memory.allocate(STACK * 4)?;
        let library_variables = memory.allocate(12)?;
        let mut copies = [Copies::default(); 3];
        for copy in &mut copies {
            copy.data = memory.store(&variables.data)?;
            copy.pointers = memory.allocate(variables.list.len() * 4)?;
            for (at, value) in &variables.own {
                memory.set(copy.data + at, (copy.data + value) as i32)?;
            }
            for (slot, variable) in variables.list.iter().enumerate() {
                if variable.kind == 1 {
                    let slot = copy.pointers + slot as u32 * 4;
                    memory.set(slot, (copy.data + variable.offset) as i32)?;
                }
            }
        }
        let mut machine = Self {
            memory,
            variables: variables.list.clone(),
            live: copies[0],
            initial: copies[1],
            saved: copies[2],
            library_variables,
            library: Loaded {
                name: "FUNC_LIB".into(),
                at: 0,
                size: 0,
            },
            scripts: vec![],
            returns: vec![],
            stack,
            pc: 0,
            sp: stack,
            result: 0,
        };
        machine.library.at = machine.link(library)?;
        machine.library.size = library.data.len() as u32;
        Ok(machine)
    }

    /// Address of a user variable as scripts see it.
    pub fn variable(&self, copy: Copies, index: usize) -> Result<u32> {
        let variable = self
            .variables
            .get(index)
            .with_context(|| format!("Lucifen variable {index}"))?;
        Ok(if variable.kind == 1 {
            copy.pointers + index as u32 * 4
        } else {
            copy.data + variable.offset
        })
    }

    /// Where the bytes of a variable are, following a pointer.
    pub fn contents(&self, copy: Copies, index: usize) -> Result<u32> {
        let at = self.variable(copy, index)?;
        if self.variables[index].kind == 1 {
            Ok(self.memory.get(at)? as u32)
        } else {
            Ok(at)
        }
    }

    pub fn copy_variables(&mut self, from: Copies, to: Copies, filter: Filter) -> Result<()> {
        for index in 0..self.variables.len() {
            let variable = self.variables[index];
            if filter.takes(&variable) {
                let source = self.contents(from, index)?;
                let target = self.contents(to, index)?;
                self.memory.copy(source, target, variable.size as usize)?;
            }
        }
        Ok(())
    }

    pub fn clear_variables(&mut self, filter: Filter) -> Result<()> {
        for index in 0..self.variables.len() {
            let variable = self.variables[index];
            if filter.takes(&variable) {
                let at = self.contents(self.live, index)?;
                self.memory.fill(at, variable.size as usize, 0)?;
            }
        }
        Ok(())
    }

    fn link(&mut self, module: &Module) -> Result<u32> {
        let at = self.memory.store(&module.data)?;
        let mut set = |links: &Links, address: &dyn Fn(&Self, u32) -> Result<u32>| {
            for (offset, value) in links {
                let address = address(self, *value)?;
                self.memory.set(at + offset, address as i32)?;
            }
            Ok::<_, anyhow::Error>(())
        };
        set(&module.variables, &|m, index| m.variable(m.live, index as usize))?;
        set(&module.functions, &|_, index| {
            ensure!(index < 0x1_0000, "Lucifen function {index}");
            Ok(NATIVE + index)
        })?;
        set(&module.library_variables, &|m, index| {
            ensure!(index < 3, "Lucifen library variable {index}");
            Ok(m.library_variables + index * 4)
        })?;
        set(&module.library, &|m, offset| {
            ensure!(offset < m.library.size, "Lucifen library offset {offset:#x}");
            Ok(m.library.at + offset)
        })?;
        set(&module.own, &|_, offset| Ok(at + offset))?;
        Ok(at)
    }

    fn enter(&mut self, name: &str, module: &Module) -> Result<()> {
        ensure!(self.scripts.len() < 64, "Lucifen script nesting");
        let at = self.link(module)?;
        self.scripts.push(Loaded {
            name: name.to_ascii_uppercase(),
            at,
            size: module.data.len() as u32,
        });
        self.pc = at;
        self.push(0)
    }

    fn leave(&mut self) -> Result<()> {
        let script = self.scripts.pop().context("no Lucifen script runs")?;
        self.memory.free(script.at)
    }

    /// Runs a script; the caller goes on after it has returned.
    pub fn call(&mut self, name: &str, module: &Module) -> Result<()> {
        let pc = self.pc;
        self.push(pc as i32)?;
        self.returns.push(pc);
        self.enter(name, module)
    }

    /// Ends the running script and starts another one in its place.
    pub fn replace(&mut self, name: &str, module: &Module) -> Result<()> {
        if !self.scripts.is_empty() {
            self.leave()?;
        }
        self.enter(name, module)
    }

    /// Goes back to the calling script. False when there is none.
    pub fn resume(&mut self) -> Result<bool> {
        if self.returns.pop().is_none() {
            return Ok(false);
        }
        self.leave()?;
        self.pc = self.pop()? as u32;
        Ok(true)
    }

    pub fn script(&self) -> &str {
        self.scripts.last().map_or("", |script| &script.name)
    }

    /// Module and offset of the instruction that runs next.
    pub fn place(&self) -> String {
        self.scripts
            .iter()
            .rev()
            .chain([&self.library])
            .find(|m| (m.at..m.at + m.size).contains(&self.pc))
            .map_or_else(
                || format!("{:#x}", self.pc),
                |m| format!("{}:{:X} in {}", m.name, self.pc - m.at, self.script()),
            )
    }

    fn push(&mut self, value: i32) -> Result<()> {
        ensure!(self.sp < self.stack + STACK as u32 * 4, "Lucifen stack is full");
        self.memory.set(self.sp, value)?;
        self.sp += 4;
        Ok(())
    }

    fn pop(&mut self) -> Result<i32> {
        ensure!(self.sp > self.stack, "Lucifen stack is empty");
        self.sp -= 4;
        self.memory.get(self.sp)
    }

    /// Runs until something outside the interpreter has to happen.
    pub fn run(&mut self, budget: &mut u32) -> Result<Stop> {
        while *budget > 0 {
            *budget -= 1;
            let at = self.pc;
            let code = self.memory.get(at)?;
            let word = |m: &Self, i: u32| m.memory.get(at + 4 + i * 4);
            let local = |m: &Self, i: u32| Ok::<_, anyhow::Error>(m.sp.wrapping_sub(word(m, i)? as u32));
            match code {
                0 => {
                    self.pc = at + 4;
                    return Ok(Stop::Frame);
                }
                1 | 2 => {
                    self.pc = at + 4;
                    let to = self.pop()?;
                    if to == 0 {
                        return Ok(Stop::Finished);
                    }
                    if code == 2 {
                        self.result = word(self, 0)?;
                    }
                    self.pc = to as u32;
                }
                3 => {
                    self.memory.set(word(self, 0)? as u32, self.result)?;
                    self.pc = at + 8;
                }
                4 => {
                    self.push(at as i32 + 8)?;
                    self.pc = word(self, 0)? as u32;
                }
                5 => {
                    let function = word(self, 0)? as u32;
                    ensure!(function >= NATIVE, "Lucifen native call to {function:#x}");
                    let call = Stop::Call(
                        function - NATIVE,
                        word(self, 1)? as u32,
                        word(self, 2)? as u32,
                    );
                    self.pc = at + 16;
                    return Ok(call);
                }
                6 => self.pc = word(self, 0)? as u32,
                7 => {
                    let index = word(self, 0)? as u32;
                    let entry = index.wrapping_mul(4).wrapping_add(at + 8);
                    self.pc = self.memory.get(entry)? as u32;
                }
                8 | 9 => {
                    let mut value = word(self, 0)?;
                    if code == 9 {
                        value = self.memory.get(value as u32)?;
                    }
                    self.push(value)?;
                    self.pc = at + 8;
                }
                10 => {
                    let value = self.pop()?;
                    self.memory.set(word(self, 0)? as u32, value)?;
                    self.pc = at + 8;
                }
                11 | 12 => {
                    let size = word(self, 0)? as u32;
                    self.sp = if code == 11 {
                        self.sp.wrapping_add(size)
                    } else {
                        self.sp.wrapping_sub(size)
                    };
                    ensure!(
                        (self.stack..=self.stack + STACK as u32 * 4).contains(&self.sp),
                        "Lucifen stack range"
                    );
                    self.pc = at + 8;
                }
                13..=21 | 24 | 25 | 41..=46 => {
                    let (a, b) = (word(self, 0)?, word(self, 1)?);
                    let divided = |value: Option<i32>| value.context("Lucifen division by zero");
                    let value = match code {
                        13 => a.wrapping_add(b),
                        14 => a.wrapping_sub(b),
                        15 => a.wrapping_mul(b),
                        16 => divided(a.checked_div(b))?,
                        17 => divided(a.checked_rem(b))?,
                        18 => {
                            let rest = divided(a.checked_rem(b))?;
                            if rest < 0 { rest.wrapping_add(b) } else { rest }
                        }
                        19 => a & b,
                        20 => a | b,
                        21 => a ^ b,
                        24 => a.wrapping_shr(b as u32),
                        25 => a.wrapping_shl(b as u32),
                        41 => i32::from(a < b),
                        42 => i32::from(a <= b),
                        43 => i32::from(a > b),
                        44 => i32::from(a >= b),
                        45 => i32::from(a == b),
                        _ => i32::from(a != b),
                    };
                    self.memory.set(word(self, 2)? as u32, value)?;
                    self.pc = at + 16;
                }
                26..=29 => {
                    let target = if code < 28 {
                        word(self, 0)? as u32
                    } else {
                        local(self, 0)?
                    };
                    let step = if code % 2 == 0 { 1 } else { -1 };
                    let value = self.memory.get(target)?.wrapping_add(step);
                    self.memory.set(target, value)?;
                    self.pc = at + 8;
                }
                30 => {
                    self.pc = if word(self, 0)? != 0 {
                        at + 12
                    } else {
                        word(self, 1)? as u32
                    };
                }
                22 | 23 | 31..=40 => {
                    let a = word(self, 0)?;
                    let value = match code {
                        22 => !a,
                        23 => i32::from(a == 0),
                        31 | 33 | 34 => a,
                        32 | 36 => self.memory.get(a as u32)?,
                        35 | 37 => self.memory.get(local(self, 0)?)?,
                        38 => {
                            let pointer = self.memory.get(local(self, 0)?)?;
                            self.memory.get(pointer as u32)?
                        }
                        39 => {
                            let pointer = self.memory.get(a as u32)?;
                            self.memory.get(pointer as u32)?
                        }
                        _ => local(self, 0)? as i32,
                    };
                    let target = match code {
                        33 => self.memory.get(word(self, 1)? as u32)? as u32,
                        34 | 36 | 37 => local(self, 1)?,
                        _ => word(self, 1)? as u32,
                    };
                    self.memory.set(target, value)?;
                    self.pc = at + 12;
                }
                _ => bail!("unknown Lucifen instruction {code:#x}"),
            }
        }
        Ok(Stop::Budget)
    }
}
