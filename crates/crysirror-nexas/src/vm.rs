// SPDX-License-Identifier: MPL-2.0
//! Windows x86, PE timestamp 0x4a82609f, image base 0x400000.
//! Step at 0x51fa10, jump table at 0x5201fc. The machine owns execution
//! state. The caller owns the variable bank and completes host calls exactly
//! once before the next instruction. See the crate README for the native map.
use crate::{Instruction, Script};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argument {
    pub tag: u32,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Budget,
    End,
    Call { selector: u16, args: Vec<Argument> },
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

    #[cfg(feature = "runtime")]
    pub(crate) fn callback(script: &Script<'_>, label: i32) -> Result<Self> {
        let pc = script
            .instructions()
            .position(|i| i.opcode == 27 && i.operand == label as u32)
            .context("missing NeXAS callback")?;
        Ok(Self {
            pc: pc + 1,
            ..Default::default()
        })
    }
    /// Select the first entry of a newly loaded code image.
    #[cfg(feature = "runtime")]
    pub(crate) fn at_entry(
        script: &Script<'_>,
        vars: &mut [i32],
        label: u32,
        args: [i32; 8],
    ) -> Result<Self> {
        let mut machine = Self {
            pending: true,
            ..Default::default()
        };
        machine.enter(script, vars, label, args)?;
        Ok(machine)
    }

    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Return from a suspended selector to a saved opcode-7 site. Like the
    /// ordinary native epilogue, advance past that instruction exactly once.
    pub fn resume_after(&mut self, script: &Script<'_>, site: usize) -> Result<()> {
        ensure!(
            self.pending && script.instruction(site).is_some_and(|i| i.opcode == 7),
            "invalid NeXAS return site"
        );
        self.pc = site;
        self.complete(0)
    }

    /// Native handlers 0x44a520 / 0x44a690 select an opcode-27 entry and
    /// apply the parameter bindings at 0x51f6b0. A negative slot ends the
    /// list, 99999 requests the corresponding compiled default.
    pub fn enter(
        &mut self,
        script: &Script<'_>,
        variables: &mut [i32],
        label: u32,
        args: [i32; 8],
    ) -> Result<()> {
        ensure!(self.pending, "NeXAS transfer without pending call");
        let target = script
            .instructions()
            .position(|i| {
                i == Instruction {
                    opcode: 27,
                    operand: label,
                }
            })
            .with_context(|| format!("missing NeXAS label {label}"))?;
        let mut stores = Vec::new();
        if let Some(row) = script
            .records
            .iter()
            .find(|r| r[..4] == label.to_le_bytes())
        {
            let word = |i: usize| i32::from_le_bytes(row[4 * i..4 * i + 4].try_into().unwrap());
            for (i, arg) in args.into_iter().enumerate() {
                let slot = word(1 + i);
                if slot < 0 {
                    break;
                }
                ensure!(
                    (slot as usize) < variables.len(),
                    "invalid NeXAS parameter slot"
                );
                stores.push((slot as usize, if arg == 99999 { word(9 + i) } else { arg }));
            }
        }
        for (slot, value) in stores {
            variables[slot] = value;
        }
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
        script: &Script<'_>,
        variables: &mut [i32],
        branches: bool,
        budget: usize,
    ) -> Result<Stop> {
        ensure!(!self.pending, "NeXAS host call requires completion");
        let len = script.instructions().len();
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
}

// The helpers write the target minus one except at a forward scope fence.
// This function returns the PC after the common increment at 0x5201aa.
fn branch(script: &Script<'_>, pc: usize, op: u32, key: u32) -> Option<usize> {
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
        for i in pc + 1..script.instructions().len() {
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
    (from..script.instructions().len()).find(|&i| {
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

    #[test]
    fn every_windows_opcode_steps_in_scan_mode() -> Result<()> {
        for op in 0..60 {
            // Give pop a value, division a nonzero divisor and lookup a valid index.
            let code = program(&[(0, 1), (4, 0), (op, 0)]);
            let mut machine = Machine::default();
            let stop = machine.run(&Script::parse(&code)?, &mut [2, 3], false, 3)?;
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
        let mut vars = [0; 4];
        let args = [99999, 7, 0, 0, 0, 0, 0, 0];
        assert!(matches!(
            machine.run(&script, &mut vars, true, 1)?,
            Stop::Call { selector: 366, .. }
        ));
        assert!(machine.enter(&script, &mut vars[..2], 9, args).is_err());
        assert_eq!(vars, [0; 4]);
        assert!(machine.enter(&script, &mut vars, 42, args).is_err());
        machine.enter(&script, &mut vars, 9, args)?;
        assert_eq!(vars, [0, 44, 0, 7]);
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
                vm.run(&Script::parse(&code)?, &mut [], true, 10)?,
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
            vm.run(&Script::parse(&code)?, &mut [-7], true, 4)?;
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
        assert_eq!(vm.run(&script, &mut [], true, 2)?, Stop::Budget);
        assert_eq!(
            vm.run(&script, &mut [], true, 10)?,
            Stop::Call {
                selector: 403,
                args: vec![
                    Argument { tag: 1, value: 11 },
                    Argument { tag: 0, value: 22 }
                ]
            }
        );
        assert_eq!(vm.pc(), 7);
        assert_eq!(vm.source_line(), 53);
        assert!(vm.run(&script, &mut [], true, 1).is_err());
        vm.complete(-71)?;
        assert!(vm.complete(0).is_err());
        assert_eq!(vm.run(&script, &mut [], true, 10)?, Stop::End);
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
            vm.run(&script, &mut [], true, 1)?;
            assert_eq!(vm.pc(), 2, "opcode {op}");
            vm.run(&script, &mut [], true, 5)?;
            assert_eq!(vm.accumulator(), 6);
            let mut scan = Machine::default();
            scan.run(&script, &mut [], false, 1)?;
            assert_eq!(scan.pc(), 1);
        }
        let bytes = program(&[(3, 7), (3, 0), (1, 7), (3, 0xffff), (0, 9), (3, 7)]);
        let script = Script::parse(&bytes)?;
        let mut vm = Machine::default();
        vm.run(&script, &mut [], true, 3)?;
        assert_eq!(vm.pc(), 4);
        let bytes = program(&[(3, 7), (1, 7)]);
        let mut vm = Machine::default();
        assert_eq!(
            vm.run(&Script::parse(&bytes)?, &mut [], true, 20)?,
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
            assert!(vm.run(&Script::parse(&bytes)?, &mut [], true, 1).is_err());
            assert_eq!(vm.pc(), 0);
        }
        let bytes = program(&[3, 27, 30, 32, 36, 38, 40, 41, 57].map(|op| (op, 0)));
        let mut vm = Machine::default();
        assert_eq!(
            vm.run(&Script::parse(&bytes)?, &mut [], true, 9)?,
            Stop::End
        );
        Ok(())
    }
}
