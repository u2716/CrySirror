// SPDX-License-Identifier: MPL-2.0
//! 45D980 / 45D700 step to a choice or the next unread page. 45B290
//! additionally uses the dispatch filter at 470E90 and collapses the layer
//! list in 470F90. M#34 persists read history independently of game slots.
use super::*;
use script::Arg::Number as N;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Off,
    Choice,
    Unread,
    Fast,
}
#[derive(Default)]
pub(super) struct Skip {
    mode: Mode,
    pub no_choices: bool,
    can_advance: bool,
    advancing: bool,
    pub(super) seen: BTreeSet<(i32, usize)>,
    deferred: BTreeMap<i32, Option<(i32, i32)>>,
}
impl Skip {
    pub fn begin(&mut self, op: i32) {
        self.mode = match op {
            117 => Mode::Choice,
            119 => Mode::Unread,
            153 => Mode::Fast,
            _ => Mode::Off,
        };
    }
    pub fn end(&mut self) {
        self.mode = Mode::Off;
        self.advancing = false;
    }
    // 45D6E0 sets the read latch even if 45D6D0 unlocks input later.
    // 469C70 only enables rapid advancement for a previously read line.
    pub fn allow_advance(&mut self) {
        self.can_advance = true;
    }
    pub fn advance(&mut self) {
        self.advancing |= self.can_advance;
    }
    pub fn advancing(&self) -> bool {
        self.advancing
    }
    pub fn page(&mut self, scene: i32, pc: usize, locked: bool) -> Result<bool> {
        self.can_advance = locked || self.seen.contains(&(scene, pc));
        self.advancing &= self.can_advance;
        self.text(scene, pc)
    }
    pub fn restart(&mut self) {
        self.no_choices = false;
        self.can_advance = false;
        self.end();
        self.deferred.clear();
    }
    pub fn bypass(&self, op: i32) -> bool {
        match self.mode {
            Mode::Fast => matches!(op,32|33|43..=46|50|66|67|70|72|73|79|87|100|110..=112|138),
            Mode::Choice | Mode::Unread => matches!(op, 43 | 46 | 50 | 100),
            Mode::Off => false,
        }
    }
    pub fn text(&mut self, scene: i32, pc: usize) -> Result<bool> {
        let key = (scene, pc);
        if self.mode == Mode::Unread && !self.seen.contains(&key) {
            self.end();
        }
        if self.mode != Mode::Off {
            return Ok(false);
        }
        ensure!(
            self.seen.len() < 1 << 20 || self.seen.contains(&key),
            "read history limit"
        );
        self.seen.insert(key);
        Ok(true)
    }
    pub fn active(&self) -> bool {
        self.mode == Mode::Fast
    }
    pub fn clear(&mut self) {
        self.deferred.clear();
    }
    pub fn queue(&mut self, slot: i32, row: &Record, vars: &Vars, visible: bool) -> Result<()> {
        let selector = row.args.first().context("missing M$ selector")?.number()?;
        let prior = self.deferred.get(&slot).map_or(visible, Option::is_some);
        let next = match selector {
            0 => None,
            1 => {
                let [_, _, frame, point, _, _] = row.expect()?;
                Some((vars.value(frame), point.number()?))
            }
            2 | 3 | 4 | 6 | 9 | 10 => {
                let [_, frame, from, to, _] = row.expect()?;
                if prior && matches!(selector, 2 | 10) {
                    None
                } else {
                    Some((
                        vars.value(frame),
                        if matches!(selector, 9 | 10) {
                            from.number()?
                        } else {
                            to.number()?
                        },
                    ))
                }
            }
            5 | 7 | 8 => return Ok(()),
            _ => bail!("unsupported M$ selector {selector}"),
        };
        self.deferred.insert(slot, next);
        Ok(())
    }
    pub fn publication(&mut self) -> Option<(i32, Record)> {
        if self.active() {
            return None;
        }
        let (slot, placement) = self.deferred.pop_first()?;
        let args = match placement {
            Some((frame, pos)) => vec![N(1), N(0), N(frame), N(pos), N(9999), N(1)],
            None => vec![N(0), N(9999), N(1)],
        };
        Some((
            slot,
            Record {
                op: Instruction::Layer(slot),
                args: args.into(),
                string: None,
            },
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unread_breaks_only_on_new_page_and_fast_mode_coalesces() -> Result<()> {
        let mut skip = Skip::default();
        assert!(skip.text(2, 5)?);
        skip.begin(119);
        assert!(!skip.text(2, 5)?);
        assert!(skip.text(2, 6)?);
        assert!(!skip.bypass(50));
        skip.begin(153);
        assert!(skip.bypass(50) && skip.bypass(79) && !skip.bypass(3));
        let vars = Vars::default();
        let row = |n| Record {
            op: Instruction::Layer(0),
            args: [N(n), N(3), N(0), N(1), N(50)].into(),
            string: None,
        };
        skip.queue(0, &row(4), &vars, false)?;
        skip.queue(0, &row(2), &vars, false)?;
        skip.queue(1, &row(3), &vars, false)?;
        assert!(skip.publication().is_none());
        skip.end();
        assert_eq!(skip.publication().unwrap().1.numbers()?, [0, 9999, 1]);
        assert_eq!(
            skip.publication().unwrap().1.numbers()?,
            [1, 0, 3, 1, 9999, 1]
        );
        assert!(skip.publication().is_none());
        Ok(())
    }
}
