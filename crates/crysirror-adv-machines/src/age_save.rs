// SPDX-License-Identifier: MPL-2.0
//! SYS3/4 script persistence and diagnostic state. The profile and numbered
//! games are different lifetimes. A slot never rolls back opened assets,
//! configuration, read markers, or the process-wide diagnostic accumulator.
use super::*;
use std::collections::{BTreeSet, VecDeque};
#[path = "age_save_picker.rs"]
mod picker;
pub(crate) use picker::Picker;
#[path = "age_save_slot.rs"]
mod slot;
pub(crate) use slot::{Completed, Job};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Session {
    pub(super) diagnostic: String,
    #[serde(skip)]
    pub(crate) dialog: Option<Dialog>,
    clock: Clock,
    resume: VecDeque<Coordinate>,
    callback: bool,
    #[serde(default)]
    system_menu: Option<i32>,
}

pub(crate) enum Dialog {
    Picker(Picker),
    Diagnostic,
    Replace(Job),
}

#[derive(Default, Serialize, Deserialize)]
struct Clock {
    base: u32,
    pending: u32,
    #[serde(skip)]
    last: Option<u32>,
}
impl Session {
    // SYS4422 421fe0 / AGERC 10002e10. This flag belongs to the
    // application menu, not the game's own input or its options profile.
    pub(crate) fn disabled_commands(&self) -> &'static [u32] {
        if self.system_menu == Some(0) {
            &[0x9c63, 0x9c64, 0x9c65, 0x9c68, 0x9c6c, 0x9c6e, 0x9c6f]
        } else {
            &[]
        }
    }

    pub(crate) fn tick(&mut self, ms: u64, boot: Option<u32>) {
        let c = &mut self.clock;
        // Native subtracts two independently truncated seconds. Roll the
        // difference into base so a host checkpoint need not persist the
        // process clock (or charge time while the player was closed).
        let now = (ms / 1000) as u32;
        if let Some(last) = c.last.replace(now) {
            c.base = c.base.wrapping_add(now.wrapping_sub(last));
        } else if let Some(seconds) = boot {
            c.pending = seconds;
        }
    }
    pub(crate) fn play_seconds(&self) -> u32 {
        self.clock.base
    }
    fn commit(&mut self) {
        self.clock.base = self.clock.pending;
    }
    pub(crate) fn waiting(&self) -> bool {
        self.dialog.is_some()
    }
    pub(crate) fn message(&self, name: &str, at: u32, depth: usize) -> String {
        format!(
            "{}\n\nデバック情報：\nFILE={name} ADDRESS={at:X} LINE=-1 COMMAND=-(436) DEPTH={depth}\n",
            self.diagnostic
        )
    }
    pub(crate) fn dismissed(&mut self) {
        self.diagnostic.clear();
    }
}

pub(crate) enum Request {
    Picker(u32, String, String, i32),
    Seen(u32, u32),
    StoreRange(std::ops::Range<u32>),
    Diagnostic(u32),
    Disk(Job),
}

impl Script {
    pub(super) fn save_op(&self, s: &mut State, op: u32, at: u32, a: [Arg; 11]) -> Result<Output> {
        match op {
            0xad => s.age.saves.commit(),
            0xae => return self.resume_numbered(s),
            0xb2 => {
                let slot = self.num(s, a[0])? as u32;
                ensure!(slot < 100, "invalid AGE picture reload slot");
                if self.num(s, a[1])? == 1 {
                    s.age.persistence.insert(slot, 1);
                } else {
                    s.age.persistence.remove(&slot);
                }
            }
            0xb3 => s.age.persistence.clear(),
            0x140 => {
                let out = self.key(a[0], false)?;
                let name = self.text(s, a[1])?;
                let filter = self.text(s, a[2])?;
                let initial = self.num(s, a[3])?;
                return Ok(Output::AgeSave(Request::Picker(out, name, filter, initial)));
            }
            0x142 => s.age.saves.system_menu = Some(self.num(s, a[0])?),
            0x19d => {
                return Ok(Output::AgeSave(Request::Seen(
                    self.key(a[0], false)?,
                    self.num(s, a[1])? as u32,
                )));
            }
            0x361 => {
                // SYS4472 466550 uses each global's own key, including empty
                // cells, so a second store overwrites old values with zero.
                ensure!(a[0].0 == 3, "AGE profile range needs a global integer");
                let begin = self.key(a[0], false)?;
                let count = self.num(s, a[1])?.max(0) as u32;
                ensure!(
                    count <= 262144 && count <= LOCAL - begin,
                    "AGE profile range overflow"
                );
                if count > 0 {
                    return Ok(Output::AgeSave(Request::StoreRange(begin..begin + count)));
                }
            }
            // SYS4422 41f4b0, 41a400, 419240. The newline is *not* a flush.
            0x1b2 | 0x1b3 => {
                let part = if op == 0x1b3 {
                    "\r\n".to_owned()
                } else {
                    match a[0].0 {
                        2 | 5 | 11 => self.text(s, a[0])?,
                        1 | 4 | 10 => format!("{:.6}", self.float(s, a[0])?),
                        _ => self.num(s, a[0])?.to_string(),
                    }
                };
                ensure!(
                    s.age.saves.diagnostic.len() + part.len() <= 1 << 20,
                    "AGE diagnostic size"
                );
                s.age.saves.diagnostic.push_str(&part);
            }
            0x1b4 => return Ok(Output::AgeSave(Request::Diagnostic(at))),
            _ => {
                let status = self.key(a[0], false)?;
                let file = self.num(s, a[1])?;
                let mut job = Job::new(op, status, file);
                if matches!(op, 0x1ac | 0x1ae | 0x1af) {
                    job.other = self.num(s, a[2])?;
                }
                if matches!(op, 0x1a0 | 0xac) {
                    for (key, arg) in job.keys.iter_mut().zip(&a[2..9]) {
                        *key = self.key(*arg, false)?;
                    }
                }
                return Ok(Output::AgeSave(Request::Disk(job)));
            }
        }
        Ok(Output::Continue)
    }

    // The three footer tables contain dword addresses in insertion order.
    // Translations may append out-of-order entries. Never sort or use nearest PC.
    fn footer(&self, table: usize) -> Result<&[u8]> {
        let n = word(&self.bytes, 36 + 8 * table)? as usize;
        let start = 60 + word(&self.bytes, 40 + 8 * table)? as usize * 4;
        self.bytes
            .get(start..start + n * 4)
            .context("bad AGE footer")
    }
    fn ordinal(&self, table: usize, after: u32) -> Result<u32> {
        let pc = after.checked_sub(3).context("bad AGE return PC")?;
        Ok(self
            .footer(table)?
            .chunks_exact(4)
            .position(|v| v == pc.to_le_bytes())
            .with_context(|| format!("AGE return {after:#x} absent from T{}", table + 1))?
            as u32)
    }
    fn address(&self, table: usize, ordinal: u32) -> Result<u32> {
        let bytes = self.footer(table)?;
        ensure!(
            (ordinal as usize) < bytes.len() / 4,
            "bad AGE footer ordinal"
        );
        let pc = word(bytes, ordinal as usize * 4)?;
        ensure!(pc < self.end, "AGE footer target outside code");
        if table == 0 {
            Ok(pc)
        } else {
            ensure!(self.end - pc >= 3, "short AGE saved call");
            Ok(pc + 3)
        }
    }

    // SYS4422 416790. A child must run its entry prologue first. Ancestors
    // are parked *after* their T2 call so returning cannot call the child twice.
    fn resume_numbered(&self, s: &mut State) -> Result<Output> {
        if s.age.saves.callback || s.age.saves.resume.is_empty() {
            return Ok(Output::Continue);
        }
        let depth = s.frames.len();
        let entry = s.age.saves.resume.front().unwrap();
        if depth != entry.depth {
            // A normal nested call from an initialization prologue.
            return Ok(Output::Continue);
        }
        ensure!(entry.module == s.module, "unexpected AGE restore module");
        let returns = entry
            .returns
            .iter()
            .map(|&index| self.address(2, index))
            .collect::<Result<Vec<_>>>()?;
        let pc = match entry.call {
            Some(index) => self.address(1, index)?,
            None => self.address(
                0,
                entry
                    .boundary
                    .context("numbered AGE save has no terminal T1")?,
            )?,
        };
        s.age.callbacks.boundary = entry.boundary;
        s.age.callbacks.hotspot_depth = None;
        s.pc = pc;
        s.returns = returns;
        s.age.saves.resume.pop_front();
        if !s.age.saves.resume.is_empty() {
            ensure!(s.frames.len() < 64, "AGE saved stack overflow");
            let parent = Frame::take(s);
            s.frames.push(parent);
            start_frame(s)?;
            return Ok(Output::Switch);
        }
        s.age.save_depth = Some(depth);
        Ok(Output::Continue)
    }
}

#[derive(Serialize, Deserialize)]
struct Coordinate {
    depth: usize,
    module: u32,
    boundary: Option<u32>,
    call: Option<u32>,
    returns: Vec<u32>,
}
impl Coordinate {
    fn capture(s: &State) -> Result<VecDeque<Self>> {
        let cutoff = s.age.save_depth.unwrap_or(s.frames.len());
        ensure!(
            cutoff <= s.frames.len() && cutoff <= 64,
            "invalid AGE save boundary"
        );
        let mut frames = VecDeque::new();
        for depth in 0..=cutoff {
            let (module, callbacks, pc, returns) = if let Some(f) = s.frames.get(depth) {
                (f.module, &f.callbacks, f.pc, &f.returns)
            } else {
                (s.module, &s.age.callbacks, s.pc, &s.returns)
            };
            // Only the terminal frame resumes at T1. Keep the real local
            // calls below its modal callback, validating every one as T3.
            let count = if depth == cutoff {
                callbacks.hotspot_depth.unwrap_or(returns.len())
            } else {
                returns.len()
            };
            frames.push_back(Self {
                depth,
                module,
                boundary: callbacks.boundary,
                call: (depth < cutoff).then_some(pc),
                returns: returns
                    .get(..count)
                    .context("invalid AGE hotspot return depth")?
                    .to_vec(),
            });
        }
        Ok(frames)
    }
    // Convert the captured live return PCs to relocatable T2/T3 ordinals
    // before writing. A captured T1 read-message index is already an ordinal.
    fn relativize(&mut self, script: &Script) -> Result<()> {
        self.call = self.call.map(|pc| script.ordinal(1, pc)).transpose()?;
        for pc in &mut self.returns {
            *pc = script.ordinal(2, *pc)?;
        }
        Ok(())
    }
}

fn start_frame(s: &mut State) -> Result<()> {
    let entry = s
        .age
        .saves
        .resume
        .front()
        .context("missing saved AGE root")?;
    s.module = entry.module;
    s.pc = 0;
    s.age.saves.commit();
    Ok(())
}

pub(super) fn finish_callback(s: &mut State) -> Result<bool> {
    if !s.age.saves.callback {
        return Ok(false);
    }
    Frame::take(s);
    s.age.saves.callback = false;
    s.age.save_depth = None;
    start_frame(s)?;
    Ok(true)
}

impl Catalog {
    pub(crate) fn drain_opened(&self, opened: &mut BTreeSet<u32>) -> Result<bool> {
        let mut pending = self
            .opened
            .lock()
            .map_err(|_| anyhow::anyhow!("AGE asset tracker poisoned"))?;
        let mut changed = false;
        for id in std::mem::take(&mut *pending) {
            changed |= opened.insert(id);
        }
        Ok(changed)
    }
    fn setting_number(&self, key: &str) -> Result<u32> {
        self.setting(key)?
            .map(|b| Ok(std::str::from_utf8(b)?.parse()?))
            .unwrap_or(Ok(0))
    }
    pub(crate) fn seen(&self, opened: &BTreeSet<u32>, id: u32) -> Result<bool> {
        Ok(
            (id >> 24 == 0 || self.setting_number("SAVEVERSION")? >= 310)
                && self.member_name(id).is_ok()
                && opened.contains(&id),
        )
    }
    fn callback_load(&self) -> Option<u32> {
        self.bytes[self.records..]
            .chunks_exact(80)
            .take(self.count as usize)
            .position(|r| {
                r[..64]
                    .split(|&b| b == 0)
                    .next()
                    .unwrap()
                    .eq_ignore_ascii_case(b"CALLBACK_LOAD.BIN")
            })
            .map(|index| index as u32)
    }
}

#[cfg(test)]
#[path = "age_save_tests.rs"]
mod tests;
