// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Window messages and timers. The slot of 07E4 sees every message first
//! and takes it with an "end" other than zero.

use std::collections::BTreeMap;

use super::system::WINDOW;
use super::{FAIL, NEXT, QUIT, R, SLOTS, Table, Vm, WAIT};

#[derive(Default)]
pub struct State {
    /// Interval and next due time.
    timers: BTreeMap<i32, (i32, u32)>,
    behind: bool,
    paused: Option<u32>,
    lost: u32,
    background: Option<bool>,
}

pub mod message {
    pub const PAINT: i32 = 0x000f;
    pub const CLOSE: i32 = 0x0010;
    pub const ACTIVATE_APP: i32 = 0x001c;
    pub const KEY_DOWN: i32 = 0x0100;
    pub const KEY_UP: i32 = 0x0101;
    pub const SYS_KEY_DOWN: i32 = 0x0104;
    pub const TIMER: i32 = 0x0113;
    pub const LEFT_DOWN: i32 = 0x0201;
    pub const LEFT_UP: i32 = 0x0202;
    pub const LEFT_DOUBLE: i32 = 0x0203;
    pub const RIGHT_DOWN: i32 = 0x0204;
    pub const RIGHT_UP: i32 = 0x0205;
    pub const MIDDLE_DOWN: i32 = 0x0207;
    pub const MIDDLE_UP: i32 = 0x0208;
    pub const WHEEL: i32 = 0x020a;

    pub fn point(x: i32, y: i32) -> i32 {
        y << 16 | (x & 0xffff)
    }
    pub fn key(scan: i32, down: bool, repeat: bool) -> i32 {
        1 | (scan & 0xff) << 16
            | if repeat || !down { 1 << 30 } else { 0 }
            | if down { 0 } else { i32::MIN }
    }
}

impl Vm {
    /// Run a slot from its entry to its end, and give the value of the end.
    pub fn run_slot(&mut self, slot: usize) -> R {
        let c = &mut self.slots[slot];
        if c.code_base == 0 {
            return Ok(1);
        }
        let saved = c.flags;
        c.frame_top = 0;
        c.pc = c.entry;
        c.base = c.code_base;
        c.flags = 1;
        for _ in 0..1_000_000 {
            if self.slots[slot].flags & 1 == 0 || self.quit {
                break;
            }
            // Text of such a slot is drawn at once. A wait for a key would
            // never end here, so it is cut short.
            let mut steps = 0;
            while self.slots[slot].flags & 8 != 0 && !self.quit {
                steps += 1;
                if steps > 100_000 {
                    self.slots[slot].flags &= !8;
                } else {
                    self.step_text(slot)?;
                }
            }
            if matches!(self.run(slot)?, QUIT | WAIT) {
                break;
            }
        }
        if saved & 1 == 0 {
            self.slots[slot].flags = 0;
        }
        self.tasks_changed();
        Ok(self.slots[slot].exit)
    }

    pub(crate) fn run_event(&mut self, global: i32) -> R<Option<i32>> {
        match usize::try_from(self.global_or(global, -1)) {
            Ok(slot) if slot < SLOTS => self.run_slot(slot).map(Some),
            _ => Ok(None),
        }
    }

    /// Offer a message to the slot of 07E4. True when it took it.
    pub(crate) fn hook(&mut self, message: i32, w: i32, l: i32) -> R<bool> {
        let Ok(slot) = usize::try_from(self.global_or(0x48_80a8, -1)) else { return Ok(false) };
        if slot >= SLOTS || self.slots[slot].sp < 4 {
            return Ok(false);
        }
        for v in [l, w, message, WINDOW] {
            self.push(slot, v)?;
        }
        let result = self.run_slot(slot)?;
        self.slots[slot].sp += 4;
        Ok(result != 0)
    }

    pub fn window_event(&mut self, message: i32, w: i32, l: i32) -> R<()> {
        if !self.hook(message, w, l)? && message == message::WHEEL {
            let up = (w >> 16) as i16 >= 0;
            self.globals.insert(0x13b_52b4, if up { 1 } else { -1 });
        }
        Ok(())
    }

    pub fn toggle_fullscreen(&mut self) -> R<()> {
        let key = message::key(0x1c, true, false) | 1 << 29;
        if !self.hook(message::SYS_KEY_DOWN, 0x0d, key)? {
            self.run_event(0x48_808c)?;
        }
        Ok(())
    }

    pub fn activate(&mut self, front: bool) -> R<()> {
        self.events.behind = !front;
        let paused = !front && !self.runs_in_background();
        if paused != self.events.paused.is_some() {
            let now = self.host.milliseconds();
            match self.events.paused.take() {
                Some(since) => {
                    self.events.lost = self.events.lost.wrapping_add(now.wrapping_sub(since));
                }
                None => self.events.paused = Some(now),
            }
            self.host.sound().pause_all(paused);
        }
        if !self.hook(message::ACTIVATE_APP, front.into(), 0)? {
            self.run_event(if front { 0x48_8090 } else { 0x48_8094 })?;
        }
        Ok(())
    }

    /// Whether the window may close when the player asks for it.
    pub fn close(&mut self) -> R<bool> {
        if self.hook(message::CLOSE, 0, 0)? {
            return Ok(false);
        }
        Ok(self.run_event(0x48_8098)?.is_none_or(|end| end != 0))
    }

    pub fn paused(&self) -> bool {
        self.events.paused.is_some()
    }
    /// timeGetTime without the time that the game stood still.
    pub fn clock(&self) -> u32 {
        let now = self.events.paused.unwrap_or_else(|| self.host.milliseconds());
        now.wrapping_sub(self.events.lost)
    }
    /// Background of RIO.INI, or what 07E5 and 07E6 made of it.
    pub(crate) fn runs_in_background(&mut self) -> bool {
        if let Some(on) = self.events.background {
            return on;
        }
        let on = self.rio_int("Background", 0) != 0;
        self.events.background = Some(on);
        on
    }

    /// Run the timer slot once for every timer that is due.
    pub(crate) fn fire_timers(&mut self) -> R<()> {
        if self.events.timers.is_empty() {
            return Ok(());
        }
        let now = self.clock();
        let ids: Vec<i32> = self.events.timers.keys().copied().collect();
        for id in ids {
            let Some((interval, due)) = self.events.timers.get_mut(&id) else { continue };
            if (now.wrapping_sub(*due) as i32) < 0 {
                continue;
            }
            *due = due.wrapping_add(*interval as u32);
            if now.wrapping_sub(*due) as i32 >= 0 {
                *due = now.wrapping_add(*interval as u32);
            }
            if !self.hook(message::TIMER, id, 0)? {
                self.run_event(0x48_80ac)?;
            }
        }
        Ok(())
    }
}

pub fn register(t: &mut Table) {
    t.on(0x0af0, |vm, c, i| vm.set_global(c, i, 0x48_80ac));
    t.on(0x0afa, |vm, c, i| {
        let [id, ms] = vm.vs(c, i)?;
        let ms = ms.max(1);
        let due = vm.clock().wrapping_add(ms as u32);
        vm.events.timers.insert(id, (ms, due));
        vm.set(c, i, 2, id)
    });
    t.on(0x0afb, |vm, c, i| {
        let id = vm.v(c, i, 0)?;
        Ok(if vm.events.timers.remove(&id).is_some() { NEXT } else { FAIL })
    });
}

impl Vm {
    pub(crate) fn set_background(&mut self, on: bool) {
        self.events.background = Some(on);
    }
}
