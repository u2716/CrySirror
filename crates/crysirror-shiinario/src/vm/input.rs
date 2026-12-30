// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Keyboard, mouse and joystick, folded into the engine's button mask:
//! 1 up, 2 down, 4 left, 8 right, 10 cancel, 20 decide, 40 menu, 80 End,
//! 100 Ctrl, 200 Tab, 800 middle button.

use std::collections::HashMap;

use super::{Instruction, NEXT, R, Table, Vm};

/// DirectInput scan code of a virtual key, or zero.
pub fn scan_of(key: i32) -> i32 {
    (1..0x100).find(|scan| scan_key(*scan) == Some(key)).unwrap_or(0)
}

#[derive(Default)]
pub struct State {
    /// Phase, last buttons, start and delay by caller.
    repeat: HashMap<i32, (i32, i32, u32, i32)>,
    /// KeyRepeatDelay, KeyRepeatSpeed and Joypad of RIO.INI.
    settings: Option<(i32, i32, bool)>,
    /// Tasks in 03EB that wait for a press, after every button was let go.
    pressed: HashMap<usize, bool>,
}

/// Buttons by virtual keys.
const KEYS: [(i32, &[i32]); 10] = [
    (1, &[0x26, 0x68]),
    (2, &[0x28, 0x62]),
    (4, &[0x25, 0x64]),
    (8, &[0x27, 0x66]),
    (0x20, &[0x5a, 0x20, 0x0d]),
    (0x10, &[0x58]),
    (0x40, &[0x24, 0x60, 0x1b]),
    (0x80, &[0x23]),
    (0x100, &[0x11]),
    (0x200, &[0x09]),
];

/// Virtual key of a DirectInput scan code.
fn scan_key(scan: i32) -> Option<i32> {
    const DIGITS: &[u8] = b"1234567890";
    const ROWS: [(i32, &[u8]); 4] =
        [(0x02, DIGITS), (0x10, b"QWERTYUIOP"), (0x1e, b"ASDFGHJKL"), (0x2c, b"ZXCVBNM")];
    for (start, keys) in ROWS {
        if let Some(k) = usize::try_from(scan - start).ok().and_then(|n| keys.get(n)) {
            return Some((*k).into());
        }
    }
    Some(match scan {
        0x01 => 0x1b,
        0x0e => 0x08,
        0x0f => 0x09,
        0x1c | 0x9c => 0x0d,
        0x1d | 0x9d => 0x11,
        0x2a | 0x36 => 0x10,
        0x38 | 0xb8 => 0x12,
        0x39 => 0x20,
        0x3b..=0x44 => 0x70 + scan - 0x3b,
        0x57 => 0x7a,
        0x58 => 0x7b,
        0x47..=0x49 => 0x67 + scan - 0x47,
        0x4b..=0x4d => 0x64 + scan - 0x4b,
        0x4f..=0x51 => 0x61 + scan - 0x4f,
        0x52 => 0x60,
        0xc7 => 0x24,
        0xc8 => 0x26,
        0xc9 => 0x21,
        0xcb => 0x25,
        0xcd => 0x27,
        0xcf => 0x23,
        0xd0 => 0x28,
        0xd1 => 0x22,
        0xd2 => 0x2d,
        0xd3 => 0x2e,
        _ => return None,
    })
}

fn directions(joy: &super::Joystick) -> i32 {
    i32::from(joy.y < 0x4000)
        | i32::from(joy.y > 0xdfff) << 1
        | i32::from(joy.x < 0x2000) << 2
        | i32::from(joy.x > 0xdfff) << 3
}

impl Vm {
    fn input_settings(&mut self) -> (i32, i32, bool) {
        if let Some(s) = self.input.settings {
            return s;
        }
        let pad = self.rio_int("Joypad", 0);
        let s = (
            self.rio_int("KeyRepeatDelay", 300),
            self.rio_int("KeyRepeatSpeed", 50),
            self.rio_int("Joystick", pad) != 0,
        );
        self.input.settings = Some(s);
        s
    }

    /// Buttons held now, or none while the window is behind another.
    pub fn buttons(&mut self) -> i32 {
        if !self.host.active() {
            return 0;
        }
        let mut b = 0;
        for (bit, keys) in KEYS {
            if keys.iter().any(|k| self.host.key_down(*k)) {
                b |= bit;
            }
        }
        let mouse = self.host.mouse_buttons();
        for (from, to) in [(1, 0x20), (2, 0x10), (4, 0x800)] {
            if mouse & from != 0 {
                b |= to;
            }
        }
        if self.input_settings().2
            && let Some(joy) = self.host.joystick()
        {
            let j = directions(&joy) | (joy.buttons & 1) << 5 | (joy.buttons & 2) << 3;
            if j != 0 {
                self.globals.insert(0x13b_4404, 1);
            }
            b |= j;
        }
        b
    }

    /// Buttons with key repeat, kept apart for every caller.
    pub fn repeat(&mut self, caller: i32, buttons: i32) -> i32 {
        if buttons == 0 {
            self.input.repeat.remove(&caller);
            return 0;
        }
        let (delay, speed, _) = self.input_settings();
        let now = self.clock();
        let (phase, last, start, wait) =
            self.input.repeat.get(&caller).copied().unwrap_or_default();
        let mut next = delay;
        if last & buttons == buttons && phase != 0 {
            if phase != 1 {
                let due = now.wrapping_sub(start) >= wait as u32;
                let state = (if due { 1 } else { phase }, buttons, start, wait);
                self.input.repeat.insert(caller, state);
                return 0;
            }
            next = speed;
        }
        self.input.repeat.insert(caller, (2, buttons, now, next));
        buttons
    }
}

pub fn position(vm: &mut Vm, c: usize, i: &Instruction) -> R {
    let (x, y) = vm.host.mouse();
    vm.globals.insert(0xbc_e348, x);
    vm.globals.insert(0xbc_e344, y);
    vm.set(c, i, 0, x)?;
    vm.set(c, i, 1, y)
}
pub fn buttons(vm: &mut Vm, c: usize, i: &Instruction) -> R {
    let b = if vm.host.active() { vm.host.mouse_buttons() } else { 0 };
    vm.set(c, i, 0, b & 1)?;
    vm.set(c, i, 1, b >> 1 & 1)
}

pub fn register(t: &mut Table) {
    // GetAsyncKeyState as a signed word.
    t.on(0x03e8, |vm, c, i| {
        let key = vm.v(c, i, 0)?;
        let down = vm.host.active() && vm.host.key_down(key);
        vm.set(c, i, 1, if down { -0x8000 } else { 0 })
    });
    t.on(0x0456, position);
    t.on(0x0457, |vm, c, i| {
        let [x, y] = vm.vs(c, i)?;
        vm.globals.insert(0xbc_e348, x);
        vm.globals.insert(0xbc_e344, y);
        vm.host.set_mouse(x, y);
        Ok(NEXT)
    });
    t.on(0x0458, buttons);
    t.on(0x0459, |vm, c, i| {
        let mut b = vm.host.mouse_buttons();
        if vm.global(0x13b_52bc) != 0 {
            b = b & 4 | (b & 1) << 1 | (b & 2) >> 1;
        }
        vm.set(c, i, 0, b & 7)
    });
    // Which button is which, as 0459 uses it.
    t.on(0x049c, |vm, c, i| vm.set(c, i, 0, vm.global(0x13b_52bc)));
    t.on(0x049d, |vm, c, i| vm.set_global(c, i, 0x13b_52bc));
    // Directions and buttons of the joystick.
    t.on(0x03fc, |vm, c, i| {
        let (directions, buttons) = match vm.host.joystick() {
            Some(joy) => (directions(&joy), joy.buttons),
            None => (0, 0),
        };
        vm.set(c, i, 0, directions)?;
        vm.set(c, i, 1, buttons)
    });
    // A point of the window becomes one of the picture, which it is already.
    t.on(0x0492, |vm, c, i| vm.vs::<2>(c, i).map(|_| NEXT));
    t.on(0x03e9, |vm, c, i| {
        let b = vm.buttons();
        vm.set(c, i, 0, b)
    });
    t.on(0x03ea, |vm, c, i| {
        let b = vm.buttons();
        let b = vm.repeat(0x100, b);
        vm.set(c, i, 0, b)
    });
    // Wait until all buttons are up, then for one of the mask.
    t.on(0x03eb, |vm, c, i| {
        let mask = vm.v(c, i, 0)?;
        let b = vm.buttons();
        let b = vm.repeat(0x100, b);
        let ready = vm.input.pressed.entry(c).or_insert(false);
        if !*ready {
            *ready = b == 0;
        }
        if !*ready || mask & b == 0 {
            return vm.again(c);
        }
        vm.input.pressed.remove(&c);
        Ok(NEXT)
    });
    // A DirectInput key with key repeat.
    t.on(0x03ec, |vm, c, i| {
        let key = vm.v(c, i, 0)?;
        if !vm.host.active() {
            return vm.set(c, i, 1, 0);
        }
        let down = scan_key(key & 0xff).is_some_and(|k| vm.host.key_down(k));
        let v = vm.repeat(key, if down { 0x80 } else { 0 });
        vm.set(c, i, 1, v)
    });
}
