// SPDX-License-Identifier: MPL-2.0
//! Windows x86, PE timestamp 0x4a82609f, image base 0x400000.
//! Step at 0x51fa10, jump table at 0x5201fc. The machine owns execution
//! state. The caller owns the variable bank and completes host calls exactly
//! once before the next instruction. See the crate README for the native map.
//!
//! Files with script functions run the newer instruction set: timestamp
//! 0x4ea646ab, step at 0x4e4f70, jump table at 0x4e5ce8. It adds strings,
//! absolute jumps and calls to functions of the same file.
use crate::{Block, Instruction, Layout, Pool, Script};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;

/// Integers and strings that scripts keep under an index.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "runtime", derive(serde::Serialize, serde::Deserialize))]
pub struct Bank {
    pub integers: Vec<i32>,
    pub texts: Vec<Vec<u8>>,
}

/// The variables of a script file, and those that all files share.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "runtime", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "runtime", serde(from = "stored::Memory"))]
pub struct Memory {
    pub local: Bank,
    pub global: Bank,
}

#[cfg(feature = "runtime")]
mod stored {
    use super::Bank;
    /// Older saves have only the integers.
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    pub enum Memory {
        Integers(Vec<i32>),
        Banks { local: Bank, global: Bank },
    }
    impl From<Memory> for super::Memory {
        fn from(memory: Memory) -> Self {
            match memory {
                Memory::Integers(integers) => integers.into(),
                Memory::Banks { local, global } => Self { local, global },
            }
        }
    }
}

impl From<Vec<i32>> for Memory {
    fn from(integers: Vec<i32>) -> Self {
        Self {
            local: Bank {
                integers,
                texts: Vec::new(),
            },
            global: Bank::default(),
        }
    }
}

impl Memory {
    #[cfg(feature = "runtime")]
    pub(crate) fn clear(&mut self) {
        self.local.integers.fill(0);
        self.local.texts.iter_mut().for_each(Vec::clear);
    }
    /// Fits the bank to a newly loaded file. Values under the same index stay.
    pub fn resize(&mut self, script: &Script) {
        let bank = &mut self.local;
        bank.integers.resize(script.main.integers.len(), 0);
        bank.texts.resize(script.main.texts.len(), Vec::new());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argument {
    pub tag: u32,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Budget,
    End,
    /// The value of a string argument is its index: in `texts` for files with
    /// functions, in the strings of the file for the older ones.
    Call {
        selector: u16,
        args: Vec<Argument>,
        texts: Vec<Vec<u8>>,
    },
}

/// A running script function with its own variables.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "runtime", derive(serde::Serialize, serde::Deserialize))]
struct Frame {
    function: u32,
    /// Where the caller goes on.
    back: usize,
    bank: Bank,
}

/// String results. Three buffers rotate, one holds the text of numbers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "runtime", derive(serde::Serialize, serde::Deserialize))]
struct Scratch {
    buffers: [Vec<u8>; 4],
    next: usize,
    integer: i32,
}

#[derive(Debug, Default)]
pub struct Machine {
    pc: usize,
    regs: [i32; 2],
    values: Vec<i32>,
    args: Vec<Argument>,
    pending: bool,
    steps: u64,
    pub(crate) suspend_marks: bool,
    current: Option<u32>,
    seen: BTreeSet<u32>,
    source: u32,
    ended: bool,
    texts: Vec<Vec<u8>>,
    frames: Vec<Frame>,
    scratch: Scratch,
}

#[cfg(feature = "runtime")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "Machine")]
pub(crate) struct MachineState {
    pc: usize,
    regs: [i32; 2],
    values: Vec<i32>,
    #[serde(with = "arg_state")]
    args: Vec<Argument>,
    pending: bool,
    steps: u64,
    pub(crate) suspend_marks: bool,
    current: Option<u32>,
    seen: BTreeSet<u32>,
    source: u32,
    ended: bool,
    #[serde(default)]
    texts: Vec<Vec<u8>>,
    #[serde(default)]
    frames: Vec<Frame>,
    #[serde(default)]
    scratch: Scratch,
}
#[cfg(feature = "runtime")]
mod arg_state {
    use super::Argument;
    use serde::{Deserialize, Serialize};
    pub fn serialize<S: serde::Serializer>(args: &[Argument], s: S) -> Result<S::Ok, S::Error> {
        args.iter()
            .map(|a| (a.tag, a.value))
            .collect::<Vec<_>>()
            .serialize(s)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Argument>, D::Error> {
        Ok(Vec::<(u32, i32)>::deserialize(d)?
            .into_iter()
            .map(|(tag, value)| Argument { tag, value })
            .collect())
    }
}
impl Machine {
    pub fn pc(&self) -> usize {
        self.pc
    }
    pub fn accumulator(&self) -> i32 {
        self.regs[0]
    }
    pub fn source_line(&self) -> u32 {
        self.source
    }
    pub fn seen(&self, mark: u32) -> bool {
        self.seen.contains(&mark)
    }

    /// Complete opcode 7. The native call writes EAX before advancing PC.
    pub fn complete(&mut self, value: i32) -> Result<()> {
        ensure!(self.pending, "no NeXAS call pending");
        self.pending = false;
        self.regs[0] = value;
        self.pc += 1;
        Ok(())
    }

    /// Complete opcode 7 with a string result.
    pub fn complete_text(&mut self, text: Vec<u8>) -> Result<()> {
        ensure!(self.pending, "no NeXAS call pending");
        let reference = self.scratch.keep(text);
        self.complete(reference)
    }

    #[cfg(feature = "runtime")]
    pub(crate) fn callback(script: &Script, label: i32) -> Result<Self> {
        let pc = script
            .entry(label as u32)
            .context("missing NeXAS callback")?;
        Ok(Self {
            pc: pc + 1,
            ..Default::default()
        })
    }
    /// Give a newly loaded file its variables. Files with functions fit the bank
    /// to their own size and run their start block, the rest of the bank stays.
    pub fn load(script: &Script, memory: &mut Memory) -> Result<Self> {
        if script.layout == Layout::Split {
            memory.resize(script);
            let mut start = Self::default();
            let stop = start.run_split(
                script,
                [&script.start, &script.main],
                memory,
                true,
                64 * script.start.code.len() + 1,
            )?;
            ensure!(stop == Stop::End, "NeXAS start block does not end");
        }
        Ok(Self::default())
    }
    /// Select the first entry of a newly loaded code image.
    #[cfg(feature = "runtime")]
    pub(crate) fn at_entry(
        script: &Script,
        memory: &mut Memory,
        label: u32,
        args: [i32; 8],
    ) -> Result<Self> {
        let mut machine = Self::load(script, memory)?;
        machine.pending = true;
        machine.enter(script, memory, label, args)?;
        Ok(machine)
    }

    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// The pending call in the main code. A call from a script function counts
    /// as the call of that function, because functions do not outlive a jump.
    pub fn site(&self) -> usize {
        self.frames.first().map_or(self.pc, |frame| frame.back - 1)
    }

    /// Return from a suspended selector to a saved opcode-7 site. Like the
    /// ordinary native epilogue, advance past that instruction exactly once.
    pub fn resume_after(&mut self, script: &Script, site: usize) -> Result<()> {
        ensure!(
            self.pending && script.instruction(site).is_some_and(|i| i.opcode == 7),
            "invalid NeXAS return site"
        );
        self.frames.clear();
        self.pc = site;
        self.complete(0)
    }

    /// Native handlers 0x44a520 / 0x44a690 select an opcode-27 entry and
    /// apply the parameter bindings at 0x51f6b0. A negative slot ends the
    /// list, 99999 requests the corresponding compiled default.
    pub fn enter(
        &mut self,
        script: &Script,
        memory: &mut Memory,
        label: u32,
        args: [i32; 8],
    ) -> Result<()> {
        ensure!(self.pending, "NeXAS transfer without pending call");
        let target = script
            .entry(label)
            .with_context(|| format!("missing NeXAS label {label}"))?;
        let variables = &mut memory.local.integers;
        let mut stores = Vec::new();
        if let Some(row) = script.records.iter().find(|r| r[0] as u32 == label) {
            for (i, arg) in args.into_iter().enumerate() {
                let slot = row[1 + i];
                if slot < 0 {
                    break;
                }
                if slot as usize >= variables.len() {
                    ensure!(
                        script.layout == Layout::Split,
                        "invalid NeXAS parameter slot"
                    );
                    continue;
                }
                stores.push((slot as usize, if arg == 99999 { row[9 + i] } else { arg }));
            }
        }
        for (slot, value) in stores {
            variables[slot] = value;
        }
        self.frames.clear();
        self.pc = target;
        self.complete(0)
    }

    fn mark(&mut self) {
        if let Some(id) = self.current.take()
            && !self.suspend_marks
        {
            self.seen.insert(id);
        }
    }

    /// Execute a bounded slice in the selected control-flow mode (+0x214).
    /// A host call suspends this machine with the PC still on the call.
    pub fn run(
        &mut self,
        script: &Script,
        memory: &mut Memory,
        branches: bool,
        budget: usize,
    ) -> Result<Stop> {
        ensure!(!self.pending, "NeXAS host call requires completion");
        match script.layout {
            Layout::Single => self.run_single(script, &mut memory.local.integers, branches, budget),
            Layout::Split => {
                let main = [&script.main; 2];
                self.run_split(script, main, memory, branches, budget)
            }
        }
    }

    fn run_single(
        &mut self,
        script: &Script,
        variables: &mut [i32],
        branches: bool,
        budget: usize,
    ) -> Result<Stop> {
        let len = script.main.code.len();
        for _ in 0..budget {
            if self.ended || self.pc == len {
                break;
            }
            let Instruction {
                opcode: op,
                operand: x,
            } = script.instruction(self.pc).context("invalid NeXAS PC")?;
            self.steps += 1;
            let [a, b] = self.regs;
            let idx = x as usize;
            let mut next = self.pc + 1;
            match op {
                0 => self.regs[0] = x as i32,
                // Labels and block delimiters reach the common PC increment.
                3 | 27 | 30 | 32 | 36 | 38 | 40 | 41 | 57 => {}
                1 | 2 | 31 | 33 | 37 | 39 | 42 | 58 | 59 => {
                    if branches && (!matches!(op, 2 | 33 | 39) || a == 0) {
                        next = branch(script, self.pc, op, x).unwrap_or(next);
                    }
                }
                4 => {
                    ensure!(self.values.len() < len, "NeXAS value stack limit");
                    self.values
                        .push(*self.regs.get(idx).context("bad NeXAS source register")?);
                }
                5 => {
                    ensure!(self.args.len() < len, "NeXAS argument stack limit");
                    self.args.push(Argument { tag: x, value: a });
                }
                6 => {
                    let reg = self
                        .regs
                        .get_mut(idx)
                        .context("bad NeXAS target register")?;
                    *reg = self.values.pop().context("empty NeXAS value stack")?;
                }
                7 => {
                    let n = (x >> 16) as usize;
                    ensure!(
                        n <= 32 && n <= self.args.len(),
                        "invalid NeXAS argument count {n}"
                    );
                    let args = self.args.split_off(self.args.len() - n);
                    self.pending = true;
                    return Ok(Stop::Call {
                        selector: x as u16,
                        args,
                        texts: Vec::new(),
                    });
                }
                8 => {
                    let r = self.regs.get_mut(idx).context("bad NeXAS index register")?;
                    *r = *variables
                        .get(*r as usize)
                        .context("bad NeXAS variable index")?;
                }
                9..=13 | 15..=26 | 43 | 45 | 46 => self.regs[0] = alu(op, b, a)?,
                14 | 34 | 35 | 47..=56 => {
                    let v = variables
                        .get_mut(idx)
                        .context("bad NeXAS variable destination")?;
                    *v = match op {
                        14 => a,
                        34 => v.wrapping_add(1),
                        35 => v.wrapping_sub(1),
                        47..=51 => alu(op - 38, *v, a)?,
                        52..=54 => alu(op - 35, *v, a)?,
                        _ => alu(op - 10, *v, a)?,
                    };
                }
                28 => self.ended = branches,
                29 => {
                    self.mark();
                    self.current = (x != u32::MAX).then_some(x);
                }
                44 => self.source = x,
                60..=u32::MAX => bail!("unknown NeXAS opcode {op:#x} at record {}", self.pc),
            }
            self.pc = next;
        }
        if self.pc == len {
            self.mark();
            self.ended = true;
        }
        Ok(if self.ended { Stop::End } else { Stop::Budget })
    }

    /// The newer instruction set. `main` has the block with the code and the
    /// block with the strings, which differ only for the start block.
    fn run_split(
        &mut self,
        script: &Script,
        main: [&Block; 2],
        memory: &mut Memory,
        branches: bool,
        mut budget: usize,
    ) -> Result<Stop> {
        let Memory { local, global } = memory;
        // One turn per code block: the inner loop leaves it at a call or return.
        loop {
            let nested = !self.frames.is_empty();
            let ([block, constants], bank) = match self.frames.last_mut() {
                Some(frame) => {
                    let block = script
                        .functions
                        .get(&frame.function)
                        .context("missing NeXAS script function")?;
                    ([block; 2], &mut frame.bank)
                }
                None => (main, &mut *local),
            };
            let mut cells = Cells {
                strings: &constants.strings,
                bank,
                global,
                scratch: &mut self.scratch,
            };
            let returned = loop {
                if self.ended {
                    return Ok(Stop::End);
                }
                let Some(&Instruction {
                    opcode: op,
                    operand: x,
                }) = block.code.get(self.pc)
                else {
                    if nested {
                        break true;
                    }
                    self.mark();
                    self.ended = true;
                    return Ok(Stop::End);
                };
                if budget == 0 {
                    return Ok(Stop::Budget);
                }
                budget -= 1;
                self.steps += 1;
                let [a, b] = self.regs;
                let mut next = self.pc + 1;
                match op {
                    0 => self.regs[0] = x as i32,
                    // Labels of the old layout: the compiler still writes them,
                    // the program only searches them.
                    1..=3 | 27 | 30..=33 | 36..=42 | 57..=60 => {}
                    4 => {
                        ensure!(self.values.len() < 65536, "NeXAS value stack limit");
                        self.values.push(
                            *self
                                .regs
                                .get(x as usize)
                                .context("bad NeXAS source register")?,
                        );
                    }
                    5 => {
                        ensure!(self.args.len() < 1024, "NeXAS argument stack limit");
                        // The program copies a string at once, so that a later
                        // result may take over its buffer.
                        let value = if x == 0 {
                            a
                        } else {
                            self.texts.push(cells.text(a)?.to_vec());
                            self.texts.len() as i32 - 1
                        };
                        self.args.push(Argument {
                            tag: u32::from(x != 0),
                            value,
                        });
                    }
                    6 => {
                        let reg = self
                            .regs
                            .get_mut(x as usize)
                            .context("bad NeXAS target register")?;
                        *reg = self.values.pop().context("empty NeXAS value stack")?;
                    }
                    7 => {
                        let n = (x >> 16) as usize;
                        ensure!(
                            n <= 32 && n <= self.args.len(),
                            "invalid NeXAS argument count {n}"
                        );
                        let mut args = self.args.split_off(self.args.len() - n);
                        let strings = args.iter().filter(|arg| arg.tag != 0).count();
                        let texts = self.texts.split_off(self.texts.len() - strings);
                        for (i, arg) in args.iter_mut().filter(|arg| arg.tag != 0).enumerate() {
                            arg.value = i as i32;
                        }
                        let selector = x as u16;
                        if selector & 0x8000 == 0 {
                            self.pending = true;
                            return Ok(Stop::Call {
                                selector,
                                args,
                                texts,
                            });
                        }
                        let function = u32::from(selector & 0x7fff);
                        if let Some(callee) = script
                            .functions
                            .get(&function)
                            .filter(|callee| !callee.code.is_empty())
                        {
                            ensure!(self.frames.len() < 256, "NeXAS function call depth");
                            // The arguments fill the first variables of each kind.
                            let mut integers: Vec<_> = args
                                .iter()
                                .filter(|arg| arg.tag == 0)
                                .map(|arg| arg.value)
                                .collect();
                            integers.resize(callee.integers.len(), 0);
                            let mut texts = texts;
                            texts.resize(callee.texts.len(), Vec::new());
                            self.frames.push(Frame {
                                function,
                                back: next,
                                bank: Bank { integers, texts },
                            });
                            self.pc = 0;
                            break false;
                        }
                    }
                    8 => {
                        let r = self
                            .regs
                            .get_mut(x as usize)
                            .context("bad NeXAS index register")?;
                        *r = *cells.integer(*r as u32);
                    }
                    9 if x != 0 => {
                        let mut text = cells.text(b)?.to_vec();
                        text.extend_from_slice(cells.text(a)?);
                        self.regs[0] = cells.scratch.keep(text);
                    }
                    25 | 26 if x != 0 => {
                        self.regs[0] = i32::from((cells.text(b)? == cells.text(a)?) == (op == 25));
                    }
                    // A zero divisor only gives a message, the value stays.
                    12 | 13 if a == 0 => {}
                    9..=13 | 15..=26 | 43 | 45 | 46 => self.regs[0] = alu(op, b, a)?,
                    34 | 35 => {
                        let index = if x == u32::MAX { a as u32 } else { x };
                        let v = cells.integer(index);
                        *v = v.wrapping_add(if op == 34 { 1 } else { -1 });
                    }
                    14 | 47..=56 => {
                        let (index, value) = if x == u32::MAX { (a as u32, b) } else { (x, a) };
                        if index & TEXT != 0 && matches!(op, 14 | 47) {
                            let text = cells.text(value)?.to_vec();
                            if let Some(target) = cells.target(index) {
                                if op == 14 {
                                    *target = text;
                                } else {
                                    target.extend(text);
                                }
                            }
                        } else {
                            let v = cells.integer(index);
                            *v = match op {
                                14 => value,
                                50 | 51 if value == 0 => *v,
                                47..=51 => alu(op - 38, *v, value)?,
                                52..=54 => alu(op - 35, *v, value)?,
                                _ => alu(op - 10, *v, value)?,
                            };
                        }
                    }
                    28 => self.ended = branches,
                    29 => {
                        if let Some(id) = self.current.take()
                            && !self.suspend_marks
                        {
                            self.seen.insert(id);
                        }
                        self.current = (x != u32::MAX).then_some(x);
                    }
                    44 => self.source = x,
                    61 => {
                        let reg = self
                            .regs
                            .get_mut(x as usize)
                            .context("bad NeXAS number register")?;
                        cells.scratch.buffers[3] = reg.to_string().into_bytes();
                        *reg = -4;
                    }
                    66 => {
                        let reg = self
                            .regs
                            .get_mut(x as usize)
                            .context("bad NeXAS text register")?;
                        if let Some(n) = number(cells.text(*reg)?) {
                            *reg = n;
                        }
                    }
                    62 => {
                        if x != 0 {
                            let text = cells.text(a)?.to_vec();
                            self.regs[0] = cells.scratch.keep(text);
                        }
                        if nested {
                            break true;
                        }
                    }
                    63..=65 => {
                        let taken = match op {
                            63 => true,
                            64 => a == 0,
                            _ => a != 0,
                        };
                        if taken && branches {
                            next = (x as usize).checked_add(1).context("NeXAS jump target")?;
                        }
                    }
                    67..=u32::MAX => bail!("unknown NeXAS opcode {op:#x} at record {}", self.pc),
                }
                self.pc = next;
            };
            if returned && let Some(frame) = self.frames.pop() {
                self.pc = frame.back;
            }
        }
    }
}

const TEXT: u32 = 0x8000_0000;
const GLOBAL: u32 = 0x4000_0000;

impl Scratch {
    /// Puts a string result in the next buffer and returns its reference.
    fn keep(&mut self, text: Vec<u8>) -> i32 {
        let slot = self.next;
        self.next = (slot + 1) % 3;
        self.buffers[slot] = text;
        -1 - slot as i32
    }
}

/// What the operands of the running block can refer to.
struct Cells<'a> {
    strings: &'a Pool,
    bank: &'a mut Bank,
    global: &'a mut Bank,
    scratch: &'a mut Scratch,
}

impl Cells<'_> {
    /// An index outside the bank uses one spare cell, as in the program.
    fn integer(&mut self, index: u32) -> &mut i32 {
        let bank = if index & GLOBAL != 0 {
            &mut *self.global
        } else {
            &mut *self.bank
        };
        bank.integers
            .get_mut((index & !GLOBAL) as usize)
            .unwrap_or(&mut self.scratch.integer)
    }
    /// The string that a reference stands for: a constant, a result or a variable.
    fn text(&self, reference: i32) -> Result<&[u8]> {
        Ok(match reference {
            0.. => self
                .strings
                .get(reference as usize)
                .with_context(|| format!("bad NeXAS string index {reference}"))?,
            -4..=-1 => &self.scratch.buffers[(-1 - reference) as usize],
            _ => {
                let index = reference as u32 & !TEXT;
                let bank = if index & GLOBAL != 0 {
                    &*self.global
                } else {
                    &*self.bank
                };
                bank.texts
                    .get((index & !GLOBAL) as usize)
                    .map_or(&[], Vec::as_slice)
            }
        })
    }
    fn target(&mut self, index: u32) -> Option<&mut Vec<u8>> {
        let bank = if index & GLOBAL != 0 {
            &mut *self.global
        } else {
            &mut *self.bank
        };
        bank.texts.get_mut((index & !(TEXT | GLOBAL)) as usize)
    }
}

/// The whole text must be a number: decimal, or hexadecimal behind "0x".
fn number(text: &[u8]) -> Option<i32> {
    let text = std::str::from_utf8(text).ok()?;
    match text.strip_prefix("0x").filter(|hex| !hex.is_empty()) {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(|n| n as i32),
        None => text.parse().ok(),
    }
}

// The helpers write the target minus one except at a forward scope fence.
// This function returns the PC after the common increment at 0x5201aa.
fn branch(script: &Script, pc: usize, op: u32, key: u32) -> Option<usize> {
    if op == 1 || op == 2 {
        let label = |operand| Instruction { opcode: 3, operand };
        for i in (0..pc).rev() {
            let item = script.instruction(i)?;
            if item == label(key) {
                return Some(i);
            }
            if item == label(key & 0xffff0000) {
                break;
            }
        }
        for i in pc + 1..script.main.code.len() {
            let item = script.instruction(i)?;
            if item == label(key) {
                return Some(i);
            }
            if item == label(key | 0xffff) {
                return Some(i + 1);
            }
        }
        return None;
    }
    let (from, opcode) = match op {
        31 => (0, 30),
        33 => (pc + 1, 32),
        37 => (0, 36),
        39 | 59 => (pc + 1, 38),
        42 => (0, 41),
        58 => (pc + 1, 57),
        _ => return None,
    };
    (from..script.main.code.len()).find(|&i| {
        script.instruction(i)
            == Some(Instruction {
                opcode,
                operand: key,
            })
    })
}

fn alu(op: u32, b: i32, a: i32) -> Result<i32> {
    Ok(match op {
        9 => b.wrapping_add(a),
        10 => b.wrapping_sub(a),
        11 => b.wrapping_mul(a),
        12 => b.checked_div(a).context("NeXAS signed divide fault")?,
        13 => b.checked_rem(a).context("NeXAS signed remainder fault")?,
        15 => i32::from(a != 0 || b != 0),
        16 => i32::from(a != 0 && b != 0),
        17 => b | a,
        18 => b & a,
        19 => b ^ a,
        20 => !a,
        21 => i32::from(a <= b),
        22 => i32::from(a >= b),
        23 => i32::from(a < b),
        24 => i32::from(a > b),
        25 => i32::from(a == b),
        26 => i32::from(a != b),
        43 => i32::from(a == 0),
        45 => b.wrapping_shr(a as u32),
        46 => b.wrapping_shl(a as u32),
        _ => bail!("invalid NeXAS ALU opcode {op}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(records: &[(u32, u32)]) -> Vec<u8> {
        let mut bytes = (records.len() as u32).to_le_bytes().to_vec();
        for &(op, x) in records {
            bytes.extend(op.to_le_bytes());
            bytes.extend(x.to_le_bytes());
        }
        bytes.extend([0; 12]);
        bytes
    }

    fn bank<const N: usize>(integers: [i32; N]) -> Memory {
        Vec::from(integers).into()
    }

    #[test]
    fn every_windows_opcode_steps_in_scan_mode() -> Result<()> {
        for op in 0..60 {
            // Give pop a value, division a nonzero divisor and lookup a valid index.
            let code = program(&[(0, 1), (4, 0), (op, 0)]);
            let mut machine = Machine::default();
            let stop = machine.run(&Script::parse(&code)?, &mut bank([2, 3]), false, 3)?;
            if op == 7 {
                assert!(matches!(stop, Stop::Call { selector: 0, .. }));
                machine.complete(0)?;
            } else {
                assert_eq!(stop, Stop::End, "opcode {op}");
            }
            assert_eq!(machine.pc(), 3, "opcode {op}");
        }
        Ok(())
    }

    #[test]
    fn entry_defaults_return_and_atomic_slot_validation() -> Result<()> {
        let mut bytes = program(&[(7, 366), (28, 0), (27, 9), (7, 367)]);
        bytes.truncate(bytes.len() - 4);
        for word in [
            1i32, 9, 1, 3, -1, -1, -1, -1, -1, -1, 44, 55, 0, 0, 0, 0, 0, 0,
        ] {
            bytes.extend(word.to_le_bytes());
        }
        let script = Script::parse(&bytes)?;
        let mut machine = Machine::default();
        let mut vars = bank([0; 4]);
        let args = [99999, 7, 0, 0, 0, 0, 0, 0];
        assert!(matches!(
            machine.run(&script, &mut vars, true, 1)?,
            Stop::Call { selector: 366, .. }
        ));
        assert!(machine.enter(&script, &mut bank([0; 2]), 9, args).is_err());
        assert_eq!(vars, bank([0; 4]));
        assert!(machine.enter(&script, &mut vars, 42, args).is_err());
        machine.enter(&script, &mut vars, 9, args)?;
        assert_eq!(vars, bank([0, 44, 0, 7]));
        assert_eq!(machine.pc(), 3);
        assert!(matches!(
            machine.run(&script, &mut vars, true, 1)?,
            Stop::Call { selector: 367, .. }
        ));
        assert!(machine.resume_after(&script, 1).is_err());
        machine.resume_after(&script, 0)?;
        assert_eq!(machine.run(&script, &mut vars, true, 1)?, Stop::End);
        assert_eq!(machine.steps(), 3);
        Ok(())
    }

    #[test]
    fn signed_alu_and_variable_operations() -> Result<()> {
        for (op, expected) in [
            (9, -5),
            (10, -9),
            (11, -14),
            (12, -3),
            (13, -1),
            (15, 1),
            (16, 1),
            (17, -5),
            (18, 0),
            (19, -5),
            (20, -3),
            (21, 0),
            (22, 1),
            (23, 0),
            (24, 1),
            (25, 0),
            (26, 1),
            (43, 0),
            (45, -2),
            (46, -28),
        ] {
            let code = program(&[(0, (-7i32) as u32), (4, 0), (0, 2), (6, 1), (op, 0)]);
            let mut vm = Machine::default();
            assert_eq!(
                vm.run(&Script::parse(&code)?, &mut bank([]), true, 10)?,
                Stop::End
            );
            assert_eq!(vm.accumulator(), expected, "opcode {op}");
        }
        for (op, expected) in [
            (14, 2),
            (34, -6),
            (35, -8),
            (47, -5),
            (48, -9),
            (49, -14),
            (50, -3),
            (51, -1),
            (52, -5),
            (53, 0),
            (54, -5),
            (55, -2),
            (56, -28),
        ] {
            let code = program(&[(0, 2), (op, 0), (0, 0), (8, 0)]);
            let mut vm = Machine::default();
            vm.run(&Script::parse(&code)?, &mut bank([-7]), true, 4)?;
            assert_eq!(vm.accumulator(), expected, "variable opcode {op}");
        }
        assert_eq!(alu(46, 1, 33)?, 2);
        assert_eq!(alu(9, i32::MAX, 1)?, i32::MIN);
        assert!(alu(12, i32::MIN, -1).is_err());
        assert!(alu(13, 0, 0).is_err());
        Ok(())
    }

    #[test]
    fn calls_suspend_once_and_preserve_arguments() -> Result<()> {
        let bytes = program(&[
            (27, 0),
            (29, 10),
            (44, 53),
            (0, 11),
            (5, 1),
            (0, 22),
            (5, 0),
            (7, 0x20193),
            (29, 11),
            (28, 0),
            (0, 33),
        ]);
        let script = Script::parse(&bytes)?;
        let mut vm = Machine::default();
        assert_eq!(vm.run(&script, &mut bank([]), true, 2)?, Stop::Budget);
        assert_eq!(
            vm.run(&script, &mut bank([]), true, 10)?,
            Stop::Call {
                selector: 403,
                args: vec![
                    Argument { tag: 1, value: 11 },
                    Argument { tag: 0, value: 22 }
                ],
                texts: vec![]
            }
        );
        assert_eq!(vm.pc(), 7);
        assert_eq!(vm.source_line(), 53);
        assert!(vm.run(&script, &mut bank([]), true, 1).is_err());
        vm.complete(-71)?;
        assert!(vm.complete(0).is_err());
        assert_eq!(vm.run(&script, &mut bank([]), true, 10)?, Stop::End);
        assert_eq!(vm.accumulator(), -71);
        assert!(vm.seen(10));
        assert!(!vm.seen(11));
        Ok(())
    }

    #[test]
    fn native_search_direction_fences_and_control_flag() -> Result<()> {
        for (op, label) in [
            (1, 3),
            (2, 3),
            (31, 30),
            (33, 32),
            (37, 36),
            (39, 38),
            (42, 41),
            (58, 57),
            (59, 38),
        ] {
            let bytes = program(&[(op, 7), (0, 33), (label, 7), (0, 6), (28, 0)]);
            let script = Script::parse(&bytes)?;
            let mut vm = Machine::default();
            vm.run(&script, &mut bank([]), true, 1)?;
            assert_eq!(vm.pc(), 2, "opcode {op}");
            vm.run(&script, &mut bank([]), true, 5)?;
            assert_eq!(vm.accumulator(), 6);
            let mut scan = Machine::default();
            scan.run(&script, &mut bank([]), false, 1)?;
            assert_eq!(scan.pc(), 1);
        }
        let bytes = program(&[(3, 7), (3, 0), (1, 7), (3, 0xffff), (0, 9), (3, 7)]);
        let script = Script::parse(&bytes)?;
        let mut vm = Machine::default();
        vm.run(&script, &mut bank([]), true, 3)?;
        assert_eq!(vm.pc(), 4);
        let bytes = program(&[(3, 7), (1, 7)]);
        let mut vm = Machine::default();
        assert_eq!(
            vm.run(&Script::parse(&bytes)?, &mut bank([]), true, 20)?,
            Stop::Budget
        );
        assert_eq!(vm.pc(), 0);
        Ok(())
    }

    #[test]
    fn invalid_words_fail_at_original_pc_and_markers_advance() -> Result<()> {
        for pair in [(7, 0x10001), (6, 1), (8, 2), (60, 0), (14, 1)] {
            let bytes = program(&[pair]);
            let mut vm = Machine::default();
            assert!(
                vm.run(&Script::parse(&bytes)?, &mut bank([]), true, 1)
                    .is_err()
            );
            assert_eq!(vm.pc(), 0);
        }
        let bytes = program(&[3, 27, 30, 32, 36, 38, 40, 41, 57].map(|op| (op, 0)));
        let mut vm = Machine::default();
        assert_eq!(
            vm.run(&Script::parse(&bytes)?, &mut bank([]), true, 9)?,
            Stop::End
        );
        Ok(())
    }

    const TITLE: u32 = TEXT;
    const NAMES: [&[&[u8]]; 3] = [
        &[b"abc", b"\x82\xa0", b"12", b"0x1F", b"x"],
        &[b"i", b"j"],
        &[b"t"],
    ];

    /// Runs the code of a file with functions until it ends.
    fn finish(code: &[(u32, u32)]) -> Result<(Machine, Memory)> {
        let script = Script::parse(&crate::build::split(&[], (code, NAMES), &[]))?;
        let mut memory = Memory::default();
        memory.global.integers = vec![5];
        memory.global.texts = vec![b"all".to_vec()];
        let mut machine = Machine::load(&script, &mut memory)?;
        assert_eq!(machine.run(&script, &mut memory, true, 1000)?, Stop::End);
        Ok((machine, memory))
    }

    #[test]
    fn strings_join_compare_and_change_to_numbers() -> Result<()> {
        // title = "abc" + "x"; title += "12"
        let (_, memory) = finish(&[
            (0, 0),
            (4, 0),
            (0, 4),
            (6, 1),
            (9, 1),
            (14, TITLE),
            (0, 2),
            (47, TITLE),
        ])?;
        assert_eq!(memory.local.texts, [b"abcx12"]);
        for (text, expected) in [(2, 12), (3, 31), (4, 4), (TITLE, TITLE as i32)] {
            let (machine, _) = finish(&[(0, text), (66, 0)])?;
            assert_eq!(machine.accumulator(), expected, "{text}");
        }
        // "12" == text of the number 12, and != "abc"
        for (other, op, expected) in [(2, 25, 1), (2, 26, 0), (0, 25, 0), (0, 26, 1)] {
            let (machine, _) = finish(&[(0, 12), (61, 0), (4, 0), (0, other), (6, 1), (op, 1)])?;
            assert_eq!(machine.accumulator(), expected, "{other} {op}");
        }
        assert!(finish(&[(0, 5), (66, 0)]).is_err());
        Ok(())
    }

    #[test]
    fn a_zero_divisor_and_a_missing_variable_change_nothing() -> Result<()> {
        let (machine, _) = finish(&[(0, 9), (4, 0), (0, 0), (6, 1), (12, 0)])?;
        assert_eq!(machine.accumulator(), 0);
        let (_, memory) = finish(&[
            (0, 9),
            (14, 0),
            (0, 0),
            (50, 0),
            (51, 0),
            (0, 7),
            (14, 99),
            // Index in A, value in B.
            (4, 0),
            (0, 1),
            (6, 1),
            (14, u32::MAX),
            (0, 3),
            (47, GLOBAL),
        ])?;
        assert_eq!(memory.local.integers, [9, 7]);
        assert_eq!(memory.global.integers, [8]);
        Ok(())
    }

    #[test]
    fn jumps_count_instructions_of_their_block() -> Result<()> {
        let (machine, _) = finish(&[
            (0, 0),
            (64, 2),
            (28, 0),
            (0, 1),
            (65, 5),
            (28, 0),
            (0, 42),
            (63, 8),
            (0, 1),
        ])?;
        assert_eq!(machine.accumulator(), 42);
        Ok(())
    }

    #[test]
    fn functions_have_their_own_variables_and_results() -> Result<()> {
        const CALL: u32 = 0x8000;
        // main: i = f(4, "abc"); t = g()
        let code = [
            (0, 4),
            (5, 0),
            (0, 0),
            (5, 1),
            (7, 2 << 16 | CALL | 3),
            (14, 0),
            (7, CALL | 4),
            (14, TITLE),
            (7, CALL | 99),
        ];
        // f(n, text): calls the program with the text, then returns n * 2
        let f = [
            (0, TITLE),
            (5, 1),
            (7, 1 << 16 | 20),
            (0, 0),
            (8, 0),
            (4, 0),
            (0, 2),
            (6, 1),
            (11, 0),
            (62, 0),
            (0, 1),
        ];
        let g = [(0, 0), (62, 1), (28, 0)];
        let bytes = crate::build::split(
            &[(0, 6), (14, 1)],
            (&code, NAMES),
            &[
                (3, &f, [&[], &[b"n"], &[b"text"]]),
                (4, &g, [&[b"own"], &[], &[]]),
            ],
        );
        let script = Script::parse(&bytes)?;
        let mut memory = Memory::default();
        let mut machine = Machine::load(&script, &mut memory)?;
        assert_eq!(memory.local.integers, [0, 6]);
        let stop = machine.run(&script, &mut memory, true, 1000)?;
        let args = vec![Argument { tag: 1, value: 0 }];
        let texts = vec![b"abc".to_vec()];
        assert_eq!(
            stop,
            Stop::Call {
                selector: 20,
                args,
                texts
            }
        );
        assert_eq!(machine.site(), 4);
        machine.complete(0)?;
        assert_eq!(machine.run(&script, &mut memory, true, 1000)?, Stop::End);
        assert_eq!(memory.local.integers, [8, 6]);
        assert_eq!(memory.local.texts, [b"own"]);
        Ok(())
    }
}
