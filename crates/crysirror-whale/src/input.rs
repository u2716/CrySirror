// SPDX-License-Identifier: MPL-2.0
//! The mouse, the keys and the buttons on sprites, and the events scripts
//! wait for.
use crate::stage::{Stage, channel};
use crysirror_core::service::{InputFrame, buttons as b};
use std::collections::{BTreeMap, VecDeque};

/// Number, key and kind of an event, as `eventWait` gives them.
pub(crate) type Event = [i32; 3];

pub(crate) mod event {
    /// Nothing happened.
    pub const IDLE: i32 = 256;
    /// Skipping or going on by itself began or ended.
    pub const MODE: i32 = 257;
    /// A text was shown for long enough.
    pub const AUTO: i32 = 260;
    pub const CLOSE: i32 = 261;
}

/// Virtual key codes of the engine's keys.
const KEYS: [(u64, i32); 57] = [
    (b::ENTER, 0x0d), (b::SPACE, 0x20), (b::LEFT, 0x25), (b::UP, 0x26), (b::RIGHT, 0x27), (b::DOWN, 0x28),
    (b::TAB, 0x09), (b::SHIFT, 0x10), (b::CTRL, 0x11), (b::ALT, 0x12), (b::ESCAPE, 0x1b), (b::BACKSPACE, 0x08),
    (b::HOME, 0x24), (b::END, 0x23), (b::PAGE_UP, 0x21), (b::PAGE_DOWN, 0x22), (b::INSERT, 0x2d), (b::DELETE, 0x2e),
    (b::KEY_0, 0x30), (b::KEY_1, 0x31), (b::KEY_2, 0x32), (b::KEY_3, 0x33), (b::KEY_4, 0x34), (b::KEY_5, 0x35),
    (b::KEY_6, 0x36), (b::KEY_7, 0x37), (b::KEY_8, 0x38), (b::KEY_9, 0x39), (b::KEY_A, 0x41), (b::KEY_C, 0x43),
    (b::KEY_D, 0x44), (b::KEY_E, 0x45), (b::KEY_F, 0x46), (b::KEY_H, 0x48), (b::KEY_I, 0x49), (b::KEY_J, 0x4a),
    (b::KEY_L, 0x4c), (b::KEY_M, 0x4d), (b::KEY_Q, 0x51), (b::KEY_R, 0x52), (b::KEY_S, 0x53), (b::KEY_W, 0x57),
    (b::KEY_Z, 0x5a), (b::F1, 0x70), (b::F2, 0x71), (b::F3, 0x72), (b::F4, 0x73), (b::F5, 0x74), (b::F6, 0x75),
    (b::F7, 0x76), (b::F8, 0x77), (b::F9, 0x78), (b::F10, 0x79), (b::F11, 0x7a), (b::F12, 0x7b),
    (b::WHEEL_UP, 0), (b::WHEEL_DOWN, 0),
];
const LEFT: i32 = 1;
const RIGHT: i32 = 2;
const MIDDLE: i32 = 4;
const DOWN: i32 = 2;
const UP: i32 = 3;

#[derive(Clone, Debug)]
pub(crate) struct Button {
    sprite: i32,
    /// Alpha a pixel needs to count.
    pub least: i32,
    /// Arrow keys it takes for itself: 1 up, 2 down, 4 left, 8 right.
    pub arrows: i32,
    /// Another place than that of its sprite: left, top, right, bottom.
    pub rect: Option<[i32; 4]>,
    pub hint: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Input {
    pub at: [i32; 2],
    was: Option<[i32; 2]>,
    pub down: u64,
    struck: VecDeque<(u64, bool)>,
    pub buttons: BTreeMap<i32, Button>,
    /// The button under the pointer, and the one that was pressed.
    pub now: i32,
    pressed: i32,
    /// Where a script wants the pointer.
    pub warp: Option<[i32; 2]>,
    /// The program is asked to close.
    pub closing: bool,
}

impl Input {
    pub fn new() -> Self {
        Self { now: -1, pressed: -1, ..Self::default() }
    }
    /// Takes in a frame. `scale` turns pixels of the canvas into the units of
    /// scripts.
    pub fn listen(&mut self, frame: &InputFrame, scale: f64) {
        self.at = [frame.pointer_x, frame.pointer_y].map(|n| (f64::from(n) / scale) as i32);
        let begun = frame.buttons_down & !self.down | frame.buttons_pressed;
        let gone = self.down & !frame.buttons_down | frame.buttons_pressed & !frame.buttons_down;
        for bit in (0..64).map(|n| 1u64 << n) {
            if begun & bit != 0 {
                self.struck.push_back((bit, true));
            }
            if gone & bit != 0 {
                self.struck.push_back((bit, false));
            }
        }
        while self.struck.len() > 64 {
            self.struck.pop_front();
        }
        self.down = frame.buttons_down;
    }
    pub fn forget(&mut self) {
        self.struck.clear();
    }
    /// Whether a key given by its code is held.
    pub fn held(&self, key: i32) -> bool {
        let bit = match key {
            1 => b::MOUSE_LEFT,
            2 => b::MOUSE_RIGHT,
            4 => b::MOUSE_MIDDLE,
            _ => KEYS.iter().find(|(_, code)| *code == key && key != 0).map_or(0, |(bit, _)| *bit),
        };
        self.down & bit != 0
    }
    /// Held keys that make the text go fast.
    pub fn hurries(&self) -> bool {
        self.down & (b::CTRL | b::MOUSE_MIDDLE) != 0
    }
    pub fn clicked(&self) -> bool {
        self.struck.iter().any(|(bit, down)| !down && bit & (b::MOUSE_LEFT | b::ENTER | b::SPACE) != 0)
    }

    pub fn set(&mut self, id: i32, sprite: i32, least: i32, arrows: i32) {
        self.buttons.insert(id, Button { sprite, least, arrows, rect: None, hint: vec![] });
    }
    pub fn sprite_of(&self, id: i32) -> i32 {
        self.buttons.get(&id).map_or(-1, |own| own.sprite)
    }
    pub fn erase(&mut self, sprite: i32) {
        self.buttons.retain(|_, own| own.sprite != sprite);
    }

    /// Corners of a button on the screen.
    fn rect(own: &Button, stage: &Stage) -> Option<[f64; 4]> {
        if let Some(rect) = own.rect {
            return Some(rect.map(f64::from));
        }
        stage.rect(own.sprite)
    }
    fn hit(&self, stage: &Stage) -> i32 {
        let at = self.at.map(f64::from);
        let mut best: Option<(i32, i32)> = None;
        for (id, own) in &self.buttons {
            if !stage.shows(own.sprite) {
                continue;
            }
            let Some([left, top, right, bottom]) = Self::rect(own, stage) else { continue };
            if at[0] < left || at[1] < top || at[0] >= right || at[1] >= bottom {
                continue;
            }
            if own.rect.is_none() && own.least > 0 && stage.alpha(own.sprite, at) < own.least {
                continue;
            }
            // The nearest of those that lie over each other.
            let depth = stage.depth(own.sprite);
            if best.is_none_or(|(most, _)| depth < most) {
                best = Some((depth, *id));
            }
        }
        best.map_or(-1, |(_, id)| id)
    }
    /// The nearest button in a direction.
    fn beside(&self, key: i32, stage: &Stage) -> Option<(i32, [i32; 2])> {
        let middle = |own: &Button| Self::rect(own, stage).map(|[l, t, r, b]| [(l + r) / 2.0, (t + b) / 2.0]);
        let own = self.buttons.get(&self.now).and_then(middle);
        let from = own.unwrap_or_else(|| self.at.map(f64::from));
        let others = self.buttons.iter().filter(|(id, own)| **id != self.now && stage.shows(own.sprite));
        let mut best: Option<(f64, i32, [f64; 2])> = None;
        for (id, own) in others {
            let Some(at) = middle(own) else { continue };
            let (x, y) = (at[0] - from[0], at[1] - from[1]);
            let (ahead, aside) = match key {
                0x25 => (-x, y),
                0x26 => (-y, x),
                0x27 => (x, y),
                _ => (y, x),
            };
            let far = ahead + aside.abs() * 2.0;
            if ahead > 0.5 && best.is_none_or(|(least, ..)| far < least) {
                best = Some((far, *id, at));
            }
        }
        best.map(|(_, id, at)| (id, at.map(|n| n as i32)))
    }

    /// The next thing that happened, if there is one.
    pub fn next(&mut self, stage: &Stage) -> Option<Event> {
        let moved = self.was != Some(self.at);
        let over = if moved || !self.struck.is_empty() || !self.buttons.contains_key(&self.now) { self.hit(stage) } else { self.now };
        self.was = Some(self.at);
        if over != self.now {
            if self.now >= 0 && self.buttons.contains_key(&self.now) {
                let old = std::mem::replace(&mut self.now, -1);
                self.was = None;
                return Some([old, 0, 0]);
            }
            self.now = over;
            if over >= 0 {
                return Some([over, 0, 1]);
            }
        }
        while let Some((bit, down)) = self.struck.pop_front() {
            let now = self.now;
            let event = match (bit, down) {
                (b::MOUSE_LEFT, true) => {
                    self.pressed = now;
                    [now, LEFT, DOWN]
                }
                (b::MOUSE_LEFT, false) => {
                    if self.pressed != now {
                        continue;
                    }
                    if now >= 0 {
                        self.now = -1;
                        self.was = None;
                    }
                    [now, LEFT, UP]
                }
                (b::MOUSE_RIGHT, true) => [-1, RIGHT, DOWN],
                (b::MOUSE_RIGHT, false) => [-1, RIGHT, UP],
                (b::MOUSE_MIDDLE, true) => [now, MIDDLE, DOWN],
                (b::MOUSE_MIDDLE, false) => [now, MIDDLE, UP],
                (b::WHEEL_DOWN, true) => [now, 0, 4],
                (b::WHEEL_UP, true) => [now, 0, 5],
                (b::WHEEL_DOWN | b::WHEEL_UP, false) => continue,
                (b::ENTER, _) => {
                    let kind = if down { DOWN } else { UP };
                    if now == -1 { [-1, 0x0d, kind] } else { [now, LEFT, kind] }
                }
                (b::LEFT | b::RIGHT | b::UP | b::DOWN, true) => {
                    let (key, claim) = match bit {
                        b::LEFT => (0x25, 4),
                        b::UP => (0x26, 1),
                        b::RIGHT => (0x27, 8),
                        _ => (0x28, 2),
                    };
                    if self.buttons.get(&now).is_some_and(|own| own.arrows & claim != 0) {
                        [now, key, DOWN]
                    } else if let Some((id, at)) = self.beside(key, stage) {
                        (self.warp, self.at, self.was, self.now) = (Some(at), at, Some(at), id);
                        self.struck.clear();
                        return Some([id, 0, 1]);
                    } else {
                        [now, key, DOWN]
                    }
                }
                (bit, down) => {
                    let Some((_, key)) = KEYS.iter().find(|(own, _)| *own == bit) else { continue };
                    [now, *key, if down { DOWN } else { UP }]
                }
            };
            return Some(event);
        }
        None
    }
}

impl Stage {
    /// Where a sprite lies on the screen, in the units of scripts.
    pub fn rect(&self, n: i32) -> Option<[f64; 4]> {
        let own = self.sprites.get(&n)?;
        let front = own.front.as_ref()?;
        let size = self.cell_size(front);
        let mut at = [front.v[channel::X], front.v[channel::Y]];
        let mut by = [front.v[channel::W], front.v[channel::H]];
        if own.parent != 0
            && let Some([left, top, ..]) = self.rect(own.parent)
        {
            at = [at[0] + left, at[1] + top];
            by = by.map(f64::abs);
        }
        let size = [size[0] * by[0].abs(), size[1] * by[1].abs()];
        let corner = [0, 1].map(|i| at[i] - size[i] * f64::from(front.centre[i]) / 2.0);
        Some([corner[0], corner[1], corner[0] + size[0], corner[1] + size[1]])
    }
}
