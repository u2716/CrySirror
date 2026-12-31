// SPDX-License-Identifier: MPL-2.0
//! SF0001 script contexts. 46A1B0 pushes return address, wait state,
//! wait parameter and context number in parallel. Ordinary calls keep
//! the number. Only 4086D6 enters the next table of event handlers.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Contexts {
    // Return-stack lengths immediately after entering each context.
    pub(super) boundaries: Vec<usize>,
    // 46A5E0 / 44F100 allocate five permanent banks, 19 / 14 entries each.
    // The current bank lives in Groups for input dispatch.
    events: [BTreeMap<i32, u32>; 5],
    slots: BTreeMap<i32, u8>,
    groups: BTreeMap<i32, u8>,
    // Wait state 7 is parked until a callback pushes another frame.
    parked: BTreeSet<usize>,
}
impl Contexts {
    pub(super) fn owner(&self, slot: i32) -> u8 {
        self.slots.get(&slot).copied().unwrap_or_default()
    }
    pub(super) fn forget(&mut self, slot: i32) {
        self.slots.remove(&slot);
    }
    pub(super) fn level(&self) -> u8 {
        self.boundaries.len() as u8
    }
    pub(super) fn layer(&mut self, slot: i32) {
        if self.level() == 0 {
            self.slots.remove(&slot);
        } else {
            self.slots.insert(slot, self.level());
        }
    }
    pub(super) fn group(&mut self, group: i32) {
        if self.level() == 0 {
            self.groups.remove(&group);
        } else {
            self.groups.insert(group, self.level());
        }
    }
    fn switch(&mut self, groups: &mut crate::pj_buttons::Groups, before: usize) {
        let after = self.boundaries.len();
        if after == before {
            return;
        }
        self.events[before] = std::mem::take(&mut groups.events);
        groups.events = std::mem::take(&mut self.events[after]);
        groups.clear_focus();
    }
    pub(super) fn order(&self, layers: &mut crate::scene::Layers) {
        for (&slot, &level) in &self.slots {
            if let Some(order) = layers
                .get_mut(&((100002i64 + i64::from(slot)) as u32))
                .and_then(|v| v.get_mut("order"))
                .and_then(|a| a.get_mut(0))
                && let Some(z) = order.as_i64()
            {
                // Published base-range orders include raw layer IDs and
                // compiled graphics. Keep the entire range below the child.
                *order = serde_json::json!(z + 65536 * i64::from(level));
            }
        }
    }
}
impl Settings {
    pub(crate) fn context_valid(&self, depth: usize) -> bool {
        let ctx = &self.contexts;
        ctx.boundaries.len() < 5
            && ctx.boundaries.windows(2).all(|p| p[0] < p[1])
            && ctx.boundaries.iter().all(|v| (1..=depth).contains(v))
            && ctx.parked.iter().all(|v| *v <= depth)
            && ctx
                .events
                .iter()
                .all(|bank| bank.keys().all(|v| (0..19).contains(v)))
            && ctx
                .slots
                .iter()
                .all(|(slot, d)| (-1..=65535).contains(slot) && (1..=4).contains(d))
            && ctx
                .groups
                .iter()
                .all(|(g, d)| (0..32).contains(g) && (1..=4).contains(d))
    }
    pub(crate) fn parked(&self, depth: usize) -> bool {
        self.contexts.parked.contains(&depth)
    }
    pub(crate) fn at_root(&self) -> bool {
        self.contexts.boundaries.is_empty()
    }
}
fn release(s: &mut State, level: u8) {
    if level == 0 {
        return;
    }
    // 405572 / 4086E4: destroy the button groups first, then all draw
    // records from the native group stride (20 / 40) up, inclusively.
    let mut groups = std::mem::take(&mut s.pj.contexts.groups);
    groups.retain(|&g, d| {
        if *d < level {
            return true;
        }
        s.pj.groups.release_group(g, &mut s.scene);
        false
    });
    s.pj.contexts.groups = groups;
    let mut slots = std::mem::take(&mut s.pj.contexts.slots);
    slots.retain(|&slot, d| {
        if *d < level {
            return true;
        }
        super::capture::clear(s, slot);
        false
    });
    s.pj.contexts.slots = slots;
}
fn unwind(s: &mut State, count: usize) -> Output {
    let old = s.pj.contexts.boundaries.len();
    let mut restored = false;
    let n = count.min(s.returns.len());
    for i in 0..n {
        let depth = s.returns.len();
        s.pc = s.returns.pop().unwrap();
        if s.pj.contexts.boundaries.last() == Some(&depth) {
            s.pj.contexts.boundaries.pop();
        }
        s.pj.contexts.parked.remove(&depth);
        restored = pj_menu::Menus::returned(s, depth);
        if s.pj.groups.returned(depth) {
            s.scene.pj_timeout = s.pj.groups.resume_timeouts.remove(&depth);
            s.scene.waiting = true;
            restored = true;
        }
        if restored && i + 1 < n {
            s.scene.waiting = false;
            s.scene.pj_timeout = None;
            s.scene.delay = 0;
            s.scene.choosing = false;
            s.pj.typing = None;
            s.pj.groups.polling = false;
        }
    }
    s.pj.contexts.switch(&mut s.pj.groups, old);
    if restored || s.pj.parked(s.returns.len()) {
        Output::Frame
    } else {
        Output::Continue
    }
}
impl Script {
    pub(super) fn context_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let level = s.pj.contexts.level();
        match op {
            // 408226 -> 41958F -> 4594C9 DestroyWindow. End only
            // this VM; the host owns other sessions and windows.
            0x01000001 => {
                s.halted = true;
            }
            // 40821B -> 419D24 returns zero. 419E1C does not advance
            // the script while state is nonzero, but events remain live.
            0x01000101 => {
                s.pj.contexts.parked.insert(s.returns.len());
                return Ok(Output::Frame);
            }
            0x01000302 => {
                ensure!(s.returns.len() < 255, "PJADV call stack overflow");
                s.call(self.target(word(&self.code, pos + 4)?)?)?;
            }
            0x01000401 => return Ok(unwind(s, 1)),
            // 405369 / 4085E9 stop when the saved context changes.
            0x01001001 => {
                let stop = s.pj.contexts.boundaries.last().copied().unwrap_or(1);
                return Ok(unwind(s, s.returns.len().saturating_sub(stop - 1)));
            }
            0x01001102 => {
                let n = value(s, word(&self.code, pos + 4)?)?.max(0);
                return Ok(unwind(s, n as usize));
            }
            0x01001201 => release(s, level),
            0x01001302 => {
                let pc = self.target(value(s, word(&self.code, pos + 4)?)? as u32)?;
                ensure!(
                    level < 4 && s.returns.len() < 255,
                    "PJADV subcontext capacity"
                );
                s.call(pc)?;
                s.pj.contexts.boundaries.push(s.returns.len());
                s.pj.contexts.switch(&mut s.pj.groups, level as usize);
            }
            0x01001401 => {
                // 4055C2 / 406CD3 clear non-root draws. 4087A2 in
                // the later layout resets group zero independently.
                if self.voice_capacity == 64 {
                    s.pj.groups.release_group(0, &mut s.scene);
                    s.pj.contexts.groups.remove(&0);
                } else if level != 0 {
                    release(s, 1);
                }
                s.returns.clear();
                s.pj.contexts.boundaries.clear();
                s.pj.contexts.parked.clear();
                s.pj.contexts.switch(&mut s.pj.groups, level as usize);
                s.pj.banks.clear();
                s.pj.menus.reset_interrupts();
                s.pj.groups.reset_returns();
            }
            _ => bail!("unknown PJADV context command {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::buttons;
    fn script(ops: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        (
            Script::new(code, vec![], vec![]).unwrap(),
            State {
                pc: 32,
                ..Default::default()
            },
        )
    }
    #[test]
    fn unwinds_calls_to_first_parent_and_keeps_timer_and_event_banks() -> Result<()> {
        let (p, mut s) = script(&[
            0x01001302, 0x10000001, // 32
            0x01000001, // 40
            0x01000801, // 44
            0x01000f03, 1, 68, // 48
            0x01000302, 72,         // 60
            0x01000001, // 68
            0x01001001, // 72
        ]);
        s.put(0x10000001, 44)?;
        s.pj.clock = 53;
        s.pj.timers.insert(0, 7);
        s.pj.groups.events.insert(1, 40);
        for _ in 0..4 {
            p.step(&mut s)?;
        }
        assert_eq!(s.returns, [40, 68]);
        assert_eq!(s.pj.groups.events[&1], 68);
        assert_eq!(s.pj.timers[&1], 53);
        let mut loaded: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(loaded.pj.context_valid(loaded.returns.len()));
        assert!(!loaded.pj.context_valid(0));
        p.step(&mut loaded)?;
        assert_eq!(loaded.pc, 40);
        assert!(loaded.returns.is_empty());
        assert_eq!(loaded.pj.timers[&0], 7);
        assert_eq!(loaded.pj.groups.events[&1], 40);
        loaded.pc = 32;
        p.step(&mut loaded)?;
        assert_eq!(loaded.pj.groups.events[&1], 68);
        Ok(())
    }
    #[test]
    fn counted_return_respects_signed_count_and_exhaustion() -> Result<()> {
        let (p, mut s) = script(&[
            0x01001102, 0x0fffffff, 0x01001102, 2, 0x01001102, 300, 0x01000401, 0x01000001,
        ]);
        s.returns = vec![56, 48, 40];
        p.step(&mut s)?;
        assert_eq!(s.returns.len(), 3);
        p.step(&mut s)?;
        assert_eq!(s.returns, [56]);
        assert_eq!(s.pc, 48);
        p.step(&mut s)?;
        assert!(s.returns.is_empty());
        assert_eq!(s.pc, 56);
        p.step(&mut s)?;
        assert_eq!(s.pc, 60);
        p.step(&mut s)?;
        assert!(s.halted);
        Ok(())
    }
    #[test]
    fn parked_script_accepts_callback_then_remains_parked() -> Result<()> {
        let (p, mut s) = script(&[0x01000101, 0x01000001, 0x01000b02, 9, 0x01000401]);
        s.pj.groups.events.insert(0, 40);
        assert!(matches!(p.step(&mut s)?, Output::Frame));
        assert!(matches!(p.step(&mut s)?, Output::Frame));
        assert_eq!(s.pc, 36);
        assert_eq!(
            crate::pj_buttons::Groups::event(&mut s, buttons::MOUSE_LEFT)?,
            0
        );
        assert_eq!(s.pc, 40);
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.ints[&0x40000000], 9);
        assert!(s.pj.parked(0));
        assert_eq!(s.pc, 36);
        assert!(!s.halted);
        Ok(())
    }
    #[test]
    fn cleanup_removes_child_images_and_buttons_not_parent() -> Result<()> {
        let (p, mut s) = script(&[0x01001302, 44, 0x01000001, 0x01001201, 0x01001401]);
        p.place(&mut s, 1, "parent".into(), false)?;
        s.scene.pictures.insert(1, "parent".into());
        s.pj.groups.allocate(0);
        p.step(&mut s)?;
        p.place(&mut s, 2, "child".into(), false)?;
        s.scene.pictures.insert(2, "child".into());
        s.pj.contexts.group(2);
        s.pj.groups.allocate(2);
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        assert!(layers[&100004]["order"][0].as_i64().unwrap() > 65535);
        p.step(&mut s)?;
        assert_eq!(s.scene.pictures.len(), 1);
        assert_eq!(s.scene.pictures[&1], "parent");
        assert!(s.pj.groups.exists(0));
        assert!(!s.pj.groups.exists(2));
        assert_eq!(s.returns, [40]);
        s.pj.banks.push(vec![1; 256]);
        p.step(&mut s)?;
        assert!(s.returns.is_empty() && s.pj.at_root() && s.pj.banks.is_empty());
        assert_eq!(s.pc, 52);
        Ok(())
    }
    #[test]
    fn fifth_child_and_invalid_jump_do_not_change_stack() -> Result<()> {
        let (p, mut s) = script(&[0x01001302, 32]);
        for _ in 0..4 {
            p.step(&mut s)?;
        }
        assert!(p.step(&mut s).is_err());
        assert_eq!(s.returns.len(), 4);
        let (p, mut s) = script(&[0x01001302, 36]);
        assert!(p.step(&mut s).is_err());
        assert!(s.returns.is_empty());
        Ok(())
    }
}
