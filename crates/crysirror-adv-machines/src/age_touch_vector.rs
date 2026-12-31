// SPDX-License-Identifier: MPL-2.0
//! SYS4448 0x433210 (0x2c9). HISTORY binds an integer pointer to a
//! dynamically grown local vector. The same handler accepts global and
//! string vectors. Preserve normal pointer aliasing and the VM's sparse
//! zero / empty-string defaults, including across Frame::take and restore.
use super::*;

// Each slot reserves addresses, not allocated cells. Keep the VM's existing
// 262144-cell budget and leave scalar globals and frame locals disjoint.
// A reference carries the LOCAL tag *also* for a global vector, so ordinary
// operand indices cannot produce a vector address through Script::key.
const BASE: u32 = 0x6000_0000;
const TAG: u32 = LOCAL | BASE;
const WIDTH: u32 = 1 << 18;
const SLOTS: u32 = (LOCAL - BASE) / WIDTH;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Bank {
    // Use independent int and string names, even at the same script index.
    slots: BTreeMap<u32, u32>,
    lengths: Vec<u32>,
}

impl Bank {
    fn grow(&mut self, name: u32, index: u32) -> Result<u32> {
        ensure!(index < WIDTH, "AGE vector element budget exceeded");
        let slot = if let Some(&slot) = self.slots.get(&name) {
            slot
        } else {
            ensure!(
                self.lengths.len() < SLOTS as usize,
                "AGE vector slot budget exceeded"
            );
            let slot = self.lengths.len() as u32;
            self.slots.insert(name, slot);
            self.lengths.push(0);
            slot
        };
        let len = self
            .lengths
            .get_mut(slot as usize)
            .context("invalid AGE vector slot")?;
        ensure!(slot < SLOTS, "invalid AGE vector slot");
        *len = (*len).max(index + 1);
        Ok(TAG + slot * WIDTH + index)
    }
}

// Called before resolving local pointer operands. Never interpret an immediate
// (including negative integers) or inline literal as a variable index.
pub(super) fn check_operand(Arg(kind, index): Arg) -> Result<()> {
    if matches!(kind, 3 | 5 | 9 | 11 | 0x8003 | 0x8005 | 0x8009 | 0x800b) {
        ensure!(index < BASE, "reserved AGE vector address");
    }
    Ok(())
}

pub(super) fn address(kind: u32, index: u32, string: bool) -> Result<Option<u32>> {
    if index < BASE {
        return Ok(None);
    }
    let global = if string { 5 } else { 3 };
    ensure!(
        index >= TAG && (kind == global || kind == global + 6),
        "invalid AGE vector address"
    );
    Ok(Some(if kind == global {
        index & !LOCAL
    } else {
        index
    }))
}

// Pointer assignment/arithmetic may select an existing element. Only 0x2c9
// may extend a vector or change its backing slot.
pub(super) fn check_offset(s: &State, from: Arg, to: Arg) -> Result<()> {
    if !matches!(from.0, 3 | 5 | 9 | 11) {
        return Ok(());
    }
    if from.1 < BASE {
        return check_operand(to);
    }
    ensure!(
        from.1 >= TAG && from.1 / WIDTH == to.1 / WIDTH,
        "AGE pointer crossed vector boundary"
    );
    let bank = if from.0 >= 9 {
        &s.age.callbacks.vectors
    } else {
        &s.age.global_vectors
    };
    let slot = (from.1 - TAG) / WIDTH;
    let len = *bank
        .lengths
        .get(slot as usize)
        .context("unbound AGE vector")?;
    ensure!(to.1 % WIDTH < len, "AGE vector offset outside length");
    Ok(())
}

pub(super) fn check_range(s: &State, first: Arg, count: u32) -> Result<()> {
    if count != 0 {
        let last = first
            .1
            .checked_add(count - 1)
            .context("AGE range overflow")?;
        check_offset(s, first, Arg(first.0, last))?;
    }
    Ok(())
}

// Build the inverse once per bank at snapshot admission. Each slot belongs
// to exactly one typed vector, and every stored cell and live pointer must
// fall inside the declared extent, including those in suspended frames.
struct Index<'a> {
    bank: &'a Bank,
    strings: Vec<Option<bool>>,
}

impl Bank {
    fn index(&self) -> Option<Index<'_>> {
        if self.lengths.len() > SLOTS as usize
            || self.lengths.len() != self.slots.len()
            || self.lengths.iter().any(|n| !(1..=WIDTH).contains(n))
        {
            return None;
        }
        let mut strings = vec![None; self.lengths.len()];
        for (&name, &slot) in &self.slots {
            if name & !LOCAL >= BASE
                || strings
                    .get_mut(slot as usize)?
                    .replace(name & LOCAL != 0)
                    .is_some()
            {
                return None;
            }
        }
        Some(Index {
            bank: self,
            strings,
        })
    }
}

impl Index<'_> {
    fn contains(&self, index: u32, string: bool) -> bool {
        let slot = ((index & !LOCAL) - BASE) / WIDTH;
        self.strings.get(slot as usize) == Some(&Some(string))
            && index % WIDTH < self.bank.lengths[slot as usize]
    }

    fn cells(
        &self,
        ints: &BTreeMap<u32, i32>,
        strings: &BTreeMap<u32, String>,
        local: bool,
    ) -> bool {
        let range = if local {
            TAG..=u32::MAX
        } else {
            BASE..=LOCAL - 1
        };
        ints.range(range.clone())
            .all(|(&k, _)| self.contains(k, false))
            && strings
                .range(range)
                .all(|(&k, v)| self.contains(k, true) && v.len() <= 65536)
    }

    fn frame(
        &self,
        callbacks: &Callbacks,
        refs: &BTreeMap<u32, (u32, u32)>,
        ints: &BTreeMap<u32, i32>,
        strings: &BTreeMap<u32, String>,
    ) -> bool {
        let Some(local) = callbacks.vectors.index() else {
            return false;
        };
        local.cells(ints, strings, true)
            && refs.iter().all(|(&ptr, &(kind, index))| {
                if index < BASE || matches!(kind, 4 | 10) {
                    return true;
                }
                let string = matches!(kind, 5 | 11);
                if index < TAG
                    || !matches!(kind, 3 | 5 | 9 | 11)
                    || ptr / WIDTH != if string { 2 } else { 0 }
                {
                    return false;
                }
                let bank = if kind >= 9 { &local } else { self };
                bank.contains(index, string)
            })
    }
}

impl Display {
    pub(crate) fn valid_vectors(s: &State) -> bool {
        let a = &s.age;
        let Some(global) = a.global_vectors.index() else {
            return false;
        };
        global.cells(&s.ints, &s.strings, false)
            && global.cells(&a.alternate.ints, &a.alternate.strings, false)
            && a.alternate.ints.range(LOCAL..).next().is_none()
            && a.alternate.strings.range(LOCAL..).next().is_none()
            && global.frame(&a.callbacks, &a.refs, &s.ints, &s.strings)
            && s.frames.iter().chain(a.slots.values()).all(|f| {
                f.ints.range(..LOCAL).next().is_none()
                    && f.strings.range(..LOCAL).next().is_none()
                    && global.frame(&f.callbacks, &f.refs, &f.ints, &f.strings)
            })
    }
}

impl Script {
    pub(super) fn bind_vector(&self, s: &mut State, a: [Arg; 11]) -> Result<Output> {
        let index = self.num(s, a[2])?;
        ensure!(index >= 0, "negative AGE vector index {index}");
        let string = match a[1].0 {
            0x8003 | 0x8009 => false,
            0x8005 | 0x800b => true,
            other => bail!("invalid AGE vector type {other:#x}"),
        };
        let pointer = self.pointer(a[0])?;
        ensure!(
            a[0].0 == if string { 14 } else { 12 },
            "AGE vector pointer type mismatch"
        );
        let kind = a[1].0 & 0x7fff;
        let key = self.key(Arg(kind, a[1].1), string)?;
        let name = (key & !LOCAL) | if string { LOCAL } else { 0 };
        let bank = if key & LOCAL == 0 {
            &mut s.age.global_vectors
        } else {
            &mut s.age.callbacks.vectors
        };
        let element = bank.grow(name, index as u32)?;
        s.age.refs.insert(pointer, (kind, element));
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence(s: &mut State, code: &[u32]) -> Result<()> {
        let n = code.len() as u32;
        let header = [8u32, 0, 8, 4, 0, 4, 28, 0, n, 0, n, 0, n];
        let mut bytes = b"SYS4448 ".to_vec();
        for v in header.iter().chain(code) {
            bytes.extend(v.to_le_bytes());
        }
        let script = Script::new(bytes)?;
        s.pc = 0;
        while s.pc < n {
            let prev = s.pc;
            assert!(matches!(script.step(s)?, Output::Continue));
            assert!(s.pc > prev);
        }
        assert_eq!(s.pc, n);
        Ok(())
    }

    #[test]
    fn history_vector_grows_zero_filled_and_rebinds_a_live_pointer() -> Result<()> {
        // As at the SYS4448 HISTORY sites: l-ptr, 0x8009, l-int.
        let mut s = State::default();
        sequence(
            &mut s,
            &[
                0x55, 9, 2, 0, 3, 0x2c9, 12, 0, 0x8009, 1, 9, 2, 0x55, 12, 0, 0, 53, 0x63, 12, 1,
                12, 0, 0x2c9, 12, 0, 0x8009, 1, 0, 5000, 0x55, 3, 0, 12, 0, 0x55, 12, 1, 0, 61,
                0x2c9, 12, 0, 0x8009, 1, 9, 2, 0x55, 3, 1, 12, 0, 0x62, 12, 2, 12, 0, 0, 1, 0x55,
                3, 2, 12, 2,
            ],
        )?;
        assert_eq!((s.ints[&0], s.ints[&1], s.ints[&2]), (0, 61, 0));
        assert_eq!(s.age.callbacks.vectors.lengths, vec![5001]);
        assert!(s.ints.len() < 10);
        Ok(())
    }

    #[test]
    fn vector_frames_preserve_local_values_across_snapshot_and_share_globals() -> Result<()> {
        let mut s = State::default();
        let bind = [0x2c9, 12, 0, 0x8009, 1, 0, 2, 0x2c9, 12, 1, 0x8003, 1, 0, 2];
        sequence(&mut s, &bind)?;
        sequence(&mut s, &[0x55, 12, 0, 0, 37, 0x55, 12, 1, 0, 41])?;
        let caller = Frame::take(&mut s);
        s.frames.push(caller);
        sequence(&mut s, &bind)?;
        sequence(&mut s, &[0x55, 3, 0, 12, 0, 0x55, 3, 1, 12, 1])?;
        assert_eq!((s.ints[&0], s.ints[&1]), (0, 41));
        sequence(&mut s, &[0x55, 12, 0, 0, 90, 0x55, 12, 1, 0, 99])?;
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(Display::valid_vectors(&restored));
        let _callee = Frame::take(&mut restored);
        let caller = restored.frames.pop().unwrap();
        caller.restore(&mut restored);
        sequence(&mut restored, &[0x55, 3, 0, 12, 0, 0x55, 3, 1, 12, 1])?;
        assert_eq!((restored.ints[&0], restored.ints[&1]), (37, 99));
        Ok(())
    }

    #[test]
    fn vector_string_cells_are_empty_until_written_and_do_not_alias_scalar_or_int() -> Result<()> {
        let mut s = State::default();
        s.strings.insert(1, "履歴".to_owned());
        sequence(
            &mut s,
            &[
                0x2c9, 14, 0, 0x8005, 1, 0, 2, 0x2c9, 14, 1, 0x800b, 1, 0, 2, 0x2c9, 12, 0, 0x8003,
                1, 0, 2, 0x55, 12, 0, 0, 999, 0x192, 14, 0, 5, 1, 0x192, 5, 2, 14, 1, 0x193, 14, 1,
                14, 0, 14, 0, 0x192, 5, 3, 14, 1, 0x192, 5, 4, 14, 0, 0x55, 3, 1, 12, 0,
            ],
        )?;
        assert!(s.strings[&2].is_empty());
        assert_eq!(s.strings[&1], "履歴");
        assert_eq!(s.strings[&3], "履歴履歴");
        assert_eq!(s.strings[&4], "履歴");
        assert_eq!(s.ints[&1], 999);
        Ok(())
    }

    #[test]
    fn vector_errors_never_rebind_or_grow() -> Result<()> {
        let mut s = State::default();
        sequence(&mut s, &[0x2c9, 12, 0, 0x8009, 1, 0, 3])?;
        let refs = s.age.refs.clone();
        for invalid in [
            [0x2c9, 12, 0, 0x8009, 1, 0, u32::MAX],
            [0x2c9, 12, 0, 0x8009, 1, 0, WIDTH],
            [0x2c9, 12, 0, 9, 1, 0, 5],
            [0x2c9, 12, 0, 0x800b, 1, 0, 5],
            [0x2c9, 12, 0, 0x8009, 8, 0, 5],
            [0x2c9, 12, 4, 0x8009, 1, 0, 5],
            [0x61, 12, 0, 12, 0, 0, 1],
            [0x62, 12, 0, 12, 0, 0, 4],
            [0x61, 12, 0, 9, 1, 0, TAG],
        ] {
            assert!(sequence(&mut s, &invalid).is_err(), "{invalid:x?}");
        }
        assert!(sequence(&mut s, &[0x55, 9, TAG + 3, 0, 42]).is_err());
        assert_eq!(s.age.refs, refs);
        assert_eq!(s.age.callbacks.vectors.lengths, vec![4]);
        Ok(())
    }

    #[test]
    fn vector_bulk_writes_validate_the_last_cell_before_editing() -> Result<()> {
        let mut s = State::default();
        sequence(&mut s, &[0x2c9, 12, 0, 0x8009, 1, 0, 3, 0x55, 12, 0, 0, 27])?;
        let original = s.ints.clone();
        for bad in [&[0x6c, 12, 0, 0, 2][..], &[0x2d8, 12, 0, 0, 55, 0, 2]] {
            assert!(sequence(&mut s, bad).is_err());
            assert_eq!(s.ints, original);
        }
        sequence(
            &mut s,
            &[
                0x62, 12, 1, 12, 0, 0, 1, 0x2d8, 12, 1, 0, 55, 0, 2, 0x55, 3, 0, 12, 0,
            ],
        )?;
        assert_eq!(s.ints[&0], 55);
        assert!(Display::valid_vectors(&s));
        Ok(())
    }

    #[test]
    fn vector_snapshot_rejects_out_of_range_cells_aliases_and_stale_pointer_targets() -> Result<()>
    {
        let mut s = State::default();
        sequence(
            &mut s,
            &[0x2c9, 12, 0, 0x8009, 1, 0, 2, 0x2c9, 14, 0, 0x800b, 1, 0, 4],
        )?;
        assert!(Display::valid_vectors(&s));
        let mut frozen = Frame::take(&mut s);
        frozen.refs.insert(0, (9, TAG + 3));
        s.age.slots.insert(1, frozen);
        assert!(!Display::valid_vectors(&s));
        let mut frame = s.age.slots.remove(&1).unwrap();
        frame.refs.insert(0, (9, TAG + 2));
        frame.restore(&mut s);
        assert!(Display::valid_vectors(&s));
        s.ints.insert(TAG + 3, 27);
        assert!(!Display::valid_vectors(&s));
        s.ints.clear();
        s.strings.insert(TAG, "bad type".into());
        assert!(!Display::valid_vectors(&s));
        s.strings.clear();
        s.age.callbacks.vectors.slots.insert(LOCAL | 1, 0);
        assert!(!Display::valid_vectors(&s));
        s.age.callbacks.vectors.slots.insert(LOCAL | 1, 1);
        s.age.callbacks.vectors.lengths[1] = WIDTH + 1;
        assert!(!Display::valid_vectors(&s));
        Ok(())
    }
}
