// SPDX-License-Identifier: MPL-2.0
//! AGE receives a window's latest touch sample, not a consumable event queue.
//! The host has already mapped screen coordinates to the logical canvas.
use super::*;
use crysirror_core::service::TouchPoint;

const UP: u32 = TouchPoint::UP;
const PRIMARY: u32 = TouchPoint::PRIMARY;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct TouchState {
    // Registered by default. Mode bit 0 unregisters the window, independent
    // of action/pointer bindings and of the physical host's focus gate.
    disabled: bool,
    #[serde(skip)]
    contacts: Vec<[i32; 4]>,
    // 477FA5..477FCF initially disable all eight gesture slots (-1).
    #[serde(default)]
    bindings: [Option<u8>; 8],
    #[serde(skip)]
    current: Option<u32>,
}

impl TouchState {
    // 477C50 indexes +1ABC by the current gesture (+1A90). This sample
    // is an already classified ID, independent of 308's WM_TOUCH packet.
    pub(super) fn observe_gesture(&mut self, gesture: Option<u32>) {
        self.current = gesture;
    }

    pub(super) fn gesture_action(&self) -> u32 {
        self.current
            .and_then(|i| self.bindings.get(i as usize))
            .copied()
            .flatten()
            .and_then(|row| 1u32.checked_shl(u32::from(row)))
            .unwrap_or(0)
    }

    pub(crate) fn observe(&mut self, points: &[TouchPoint]) {
        self.contacts.clear();
        if self.disabled {
            return;
        }
        // 474590/474480: preserve message order within the host packet.
        // An UP record must not displace a live point when the script requests N.
        self.contacts.extend(
            points
                .iter()
                .take(TouchPoint::LIMIT)
                .filter(|p| p.flags & UP == 0)
                .map(|p| [p.x, p.y, p.flags as i32, p.id as i32]),
        );
    }
}

impl Script {
    pub(super) fn touch_step(&self, s: &mut State, op: u32, a: &[Arg]) -> Result<Output> {
        if op == 0x30a {
            // SYS4450 426B60 reads the gesture first. Both comparisons are
            // unsigned and reject negative values, including -1.
            let gesture = self.num(s, a[1])? as u32;
            let action = self.num(s, a[0])? as u32;
            ensure!(
                action < 32 && gesture < 8,
                "SetGesKeyの引数が不正です． (action={action}, gesture={gesture})"
            );
            s.age.touch.bindings[gesture as usize] = Some(action as u8);
            return Ok(Output::Continue);
        }
        // 426B20 -> 407B20. TWF_WANTPALM is the registration *flag*,
        // not an extra bit in the script's disable mask.
        if op == 0x308 {
            let disabled = self.num(s, a[0])? & 1 != 0;
            s.age.touch.disabled = disabled;
            if disabled || self.limit_touch {
                s.age.touch.contacts.clear();
            }
            return Ok(Output::Continue);
        }
        let primary = match op {
            0x2fc => true,
            0x2fd => false,
            _ => bail!("unsupported AGE touch opcode {op:#x}"),
        };
        let limit = if primary {
            1
        } else {
            self.num(s, a[5])?.max(0) as usize
        };
        let result = self.key(a[0], false)?;
        let points = &s.age.touch.contacts;
        // 42FEB0 -> 4743A0 selects the LAST live PRIMARY. 430000 ->
        // 474480 takes the FIRST N live contacts regardless of primary.
        let selected = if self.limit_touch || s.age.touch.disabled {
            0..0
        } else if primary {
            points
                .iter()
                .rposition(|r| r[2] as u32 & PRIMARY != 0)
                .map_or(0..0, |i| i..i + 1)
        } else {
            0..points.len().min(limit)
        };
        let count = selected.len() as u32;
        // Both instructions leave every other destination untouched on a
        // miss. Resolve and bounds-check the columns only on a hit.
        if count == 0 {
            s.put(result, 0)?;
            return Ok(Output::Continue);
        }

        let mut bases = [0; 4];
        for (base, &arg) in bases.iter_mut().zip(&a[1..5]) {
            vector::check_range(s, arg, count)?;
            *base = self.key(arg, false)?;
            self.key(Arg(arg.0, arg.1 + (count - 1)), false)?;
        }
        // Near capacity, count distinct new cells before modifying the VM.
        // Columns and the count destination may alias each other.
        if s.ints.len() + 4 * selected.len() + 1 > 262144 {
            let additional = std::iter::once(result)
                .chain(
                    bases
                        .into_iter()
                        .flat_map(|base| (0..count).map(move |i| base + i)),
                )
                .filter(|k| !s.ints.contains_key(k))
                .collect::<std::collections::BTreeSet<_>>();
            ensure!(
                s.ints.len() + additional.len() <= 262144,
                "AGE touch variable budget"
            );
        }
        if primary {
            s.put(result, 1)?;
        }
        for (offset, index) in selected.enumerate() {
            let point = s.age.touch.contacts[index];
            for (base, value) in bases.into_iter().zip(point) {
                s.put(base + offset as u32, value)?;
            }
        }
        if !primary {
            s.put(result, count as i32)?;
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY_READ: [u32; 11] = [0x2fc, 9, 0, 9, 1, 9, 2, 9, 3, 9, 4];
    const MULTI_READ: [u32; 13] = [0x2fd, 9, 0, 9, 1, 9, 4, 9, 7, 9, 10, 0, 2];

    fn point(id: u32, x: i32, y: i32, flags: u32) -> TouchPoint {
        TouchPoint { id, x, y, flags }
    }

    fn run(s: &mut State, code: &[u32], limited: bool) -> Result<()> {
        let n = code.len() as u32;
        let header = [13u32, 0, 0, 1, 0, 0, 28, 0, n, 0, n, 0, n];
        let mut bytes = b"SYS4450 ".to_vec();
        for w in header.iter().chain(code) {
            bytes.extend(w.to_le_bytes());
        }
        let mut script = Script::new(bytes)?;
        script.limit_touch = limited;
        s.pc = 0;
        assert!(matches!(script.step(s)?, Output::Continue));
        assert_eq!(s.pc, n);
        Ok(())
    }

    #[test]
    fn last_primary_keeps_raw_id_and_flags_and_reads_do_not_consume() -> Result<()> {
        let mut s = State::default();
        // Exercise 4743A0 directly with several primary records. The host
        // normally admits only one primary per packet.
        s.age.touch.observe(&[
            point(1, 10, 20, PRIMARY | 2),
            point(u32::MAX, -4, 35, PRIMARY | 1 | 0x80),
            point(3, 40, 50, PRIMARY | UP),
            point(4, 80, 90, 1),
        ]);
        for _ in 0..2 {
            run(&mut s, &PRIMARY_READ, false)?;
            assert_eq!(
                [0, 1, 2, 3, 4].map(|v| s.ints[&(LOCAL | v)]),
                [1, -4, 35, 0x91, -1]
            );
        }
        s.age
            .touch
            .observe(&[point(12, 1, 2, 1), point(15, 30, 50, PRIMARY | UP)]);
        run(&mut s, &PRIMARY_READ, false)?;
        assert_eq!(
            [0, 1, 2, 3, 4].map(|v| s.ints[&(LOCAL | v)]),
            [0, -4, 35, 0x91, -1]
        );
        Ok(())
    }

    #[test]
    fn multi_limits_live_records_in_message_order_not_id_order() -> Result<()> {
        let mut s = State::default();
        s.age.touch.observe(&[
            point(70, 10, 20, UP),
            point(30, 5, 6, 2),
            point(1, 9, 7, PRIMARY | 1),
            point(2, 3, 2, 1),
        ]);
        run(&mut s, &MULTI_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 2);
        for (base, values) in [(1, [5, 9]), (4, [6, 7]), (7, [2, 17]), (10, [30, 1])] {
            assert_eq!([base, base + 1].map(|v| s.ints[&(LOCAL | v)]), values);
            assert!(!s.ints.contains_key(&(LOCAL | (base + 2))));
        }
        for max in [0, u32::MAX] {
            let mut code = MULTI_READ;
            code[12] = max;
            run(&mut s, &code, false)?;
            assert_eq!(s.ints[&LOCAL], 0);
            assert_eq!(s.ints[&(LOCAL | 11)], 1);
        }
        s.age.touch.observe(&[]);
        run(&mut s, &MULTI_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 0);
        assert_eq!(s.ints[&(LOCAL | 1)], 5);
        Ok(())
    }

    #[test]
    fn mode_low_bit_and_limit_gate_live_samples_without_snapshot_replay() -> Result<()> {
        let mut s = State::default();
        let points = [point(7, 10, 20, PRIMARY | 2)];
        s.age.touch.observe(&points);
        run(&mut s, &[0x308, 0, 3], false)?;
        s.age.touch = serde_json::from_slice(&serde_json::to_vec(&s.age.touch)?)?;
        s.age.touch.observe(&points);
        run(&mut s, &PRIMARY_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 0);
        run(&mut s, &[0x308, 0, 2], false)?;
        run(&mut s, &PRIMARY_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 0);
        s.age.touch.observe(&points);
        run(&mut s, &PRIMARY_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 1);
        s.age.touch = serde_json::from_slice(&serde_json::to_vec(&s.age.touch)?)?;
        run(&mut s, &PRIMARY_READ, false)?;
        assert_eq!(s.ints[&LOCAL], 0);
        run(&mut s, &[0x308, 0, 0], true)?;
        s.age.touch.observe(&points);
        run(&mut s, &MULTI_READ, true)?;
        assert_eq!(s.ints[&LOCAL], 0);
        Ok(())
    }

    #[test]
    fn multi_checks_actual_column_lengths_before_writing_a_single_cell() -> Result<()> {
        let mut s = State::default();
        s.age.touch.observe(&[point(1, 1, 2, 1), point(2, 3, 4, 1)]);
        let mut code = MULTI_READ;
        code[10] = 12; // Only one local remains.
        assert!(run(&mut s, &code, false).is_err());
        assert!(s.ints.is_empty());
        code[12] = 1;
        run(&mut s, &code, false)?;
        assert_eq!(s.ints[&(LOCAL | 12)], 1);
        run(&mut s, &[0x2c9, 12, 0, 0x8009, 1, 0, 0], false)?;
        let before = s.ints.clone();
        code[9..=10].copy_from_slice(&[12, 0]); // One-element local vector.
        code[12] = 2;
        assert!(run(&mut s, &code, false).is_err());
        assert_eq!(s.ints, before);
        Ok(())
    }
}
