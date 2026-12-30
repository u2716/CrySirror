// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Edit controls (0960 to 097E) and the texts of windows. A control lies over
//! the picture of the game, so it is painted onto a copy of it.

use std::collections::BTreeMap;

use super::{FAIL, NEXT, Table, Vm, system::WINDOW};

const FIRST: i32 = 0x6000_0001;
const LIMIT: usize = 4096;

const BACKSPACE: i32 = 0x08;
const TAB: i32 = 0x09;
const END: i32 = 0x23;
const HOME: i32 = 0x24;
const LEFT: i32 = 0x25;
const RIGHT: i32 = 0x27;
const DELETE: i32 = 0x2e;
const KEYS: [i32; 7] = [BACKSPACE, TAB, END, HOME, LEFT, RIGHT, DELETE];

struct Field {
    /// Left, top, width, height.
    rect: [i32; 4],
    text: Vec<char>,
    caret: usize,
}

#[derive(Default)]
pub struct State {
    fields: BTreeMap<i32, Field>,
    focused: Option<i32>,
    held: [bool; KEYS.len()],
    pressed: bool,
    pub title: String,
    changed: bool,
}

impl State {
    fn key(&mut self, key: i32) {
        if key == TAB {
            let after = self.fields.keys().find(|n| self.focused.is_none_or(|f| **n > f));
            self.focused = after.or(self.fields.keys().next()).copied();
            return;
        }
        let Some(field) = self.focused.and_then(|n| self.fields.get_mut(&n)) else { return };
        match key {
            BACKSPACE if field.caret > 0 => {
                field.caret -= 1;
                field.text.remove(field.caret);
            }
            DELETE if field.caret < field.text.len() => drop(field.text.remove(field.caret)),
            LEFT => field.caret = field.caret.saturating_sub(1),
            RIGHT => field.caret = (field.caret + 1).min(field.text.len()),
            HOME => field.caret = 0,
            END => field.caret = field.text.len(),
            _ => {}
        }
    }
    fn insert(&mut self, text: &str) {
        let Some(field) = self.focused.and_then(|n| self.fields.get_mut(&n)) else { return };
        for c in text.chars().filter(|c| !c.is_control()) {
            if field.text.len() < LIMIT {
                field.text.insert(field.caret, c);
                field.caret += 1;
            }
        }
    }
}

impl Vm {
    /// Mouse, keys and typed characters of a frame for the controls.
    pub(crate) fn step_edits(&mut self) {
        if self.edits.fields.is_empty() {
            return;
        }
        let active = self.host.active();
        let pressed = active && self.host.mouse_buttons() & 1 != 0;
        if pressed && !std::mem::replace(&mut self.edits.pressed, pressed) {
            let (x, y) = self.host.mouse();
            self.edits.focused = self
                .edits
                .fields
                .iter()
                .rev()
                .find(|(_, f)| {
                    let [l, t, w, h] = f.rect;
                    (l..l.saturating_add(w)).contains(&x) && (t..t.saturating_add(h)).contains(&y)
                })
                .map(|(n, _)| *n);
            self.edits.changed = true;
        }
        self.edits.pressed = pressed;
        for (k, key) in KEYS.into_iter().enumerate() {
            let down = active && self.host.key_down(key);
            if down && !self.edits.held[k] {
                self.edits.key(key);
                self.edits.changed = true;
            }
            self.edits.held[k] = down;
        }
        let area = self.edits.focused.and_then(|n| self.edits.fields.get(&n)).map(|f| f.rect);
        self.host.text_field(area);
        let typed = self.host.typed();
        if !typed.is_empty() {
            self.edits.insert(&typed);
            self.edits.changed = true;
        }
    }

    /// The window's picture as BGR rows, when it changed since the last call.
    pub fn take_picture(&mut self) -> Option<Vec<u8>> {
        let edited = std::mem::take(&mut self.edits.changed);
        if !std::mem::take(&mut self.paint.changed) && !edited || self.paint.window.is_empty() {
            return None;
        }
        let mut picture = self.paint.window.clone();
        for n in self.edits.fields.keys().copied().collect::<Vec<_>>() {
            self.paint_edit(n, &mut picture);
        }
        Some(picture)
    }

    fn paint_edit(&mut self, n: i32, picture: &mut [u8]) {
        let field = &self.edits.fields[&n];
        let ([l, t, w, h], caret) = (field.rect, field.caret);
        let text = field.text.clone();
        let (width, height) = (self.width, self.height);
        let glyphs: Vec<_> = text
            .iter()
            .map(|c| {
                let bytes = self.page.encode(&c.to_string());
                let code = bytes.iter().fold(0, |n, b| n << 8 | i32::from(*b));
                self.host.glyph(None, code)
            })
            .collect();
        let ascent = self.host.ascent(None);
        // White paper in a black frame.
        for y in t.max(0)..(t + h).min(height) {
            for x in l.max(0)..(l + w).min(width) {
                let edge = x == l || y == t || x == l + w - 1 || y == t + h - 1;
                let at = ((y * width + x) * 3) as usize;
                picture[at..at + 3].fill(if edge { 0 } else { 255 });
            }
        }
        let mut dot = |x: i32, y: i32, level: i32| {
            let inside = (l + 1).max(0)..(l + w - 1).min(width);
            if inside.contains(&x) && ((t + 1).max(0)..(t + h - 1).min(height)).contains(&y) {
                let at = ((y * width + x) * 3) as usize;
                picture[at..at + 3].fill((255 * (64 - level.clamp(0, 64)) / 64) as u8);
            }
        };
        let before: i32 = glyphs[..caret].iter().map(|g| g.advance).sum();
        let mut x = l + 3 - (before - (w - 8)).max(0);
        for (k, g) in glyphs.iter().enumerate() {
            if k == caret && self.edits.focused == Some(n) {
                (t + 2..t + h - 2).for_each(|y| dot(x, y, 64));
            }
            let top = t + 3 + g.origin_y.map_or(0, |o| ascent - o);
            for gy in 0..g.height {
                for gx in 0..g.width {
                    let level = g.bits.get((gy * g.pitch + gx) as usize).copied().unwrap_or(0);
                    if level != 0 {
                        dot(x + g.origin_x + gx, top + gy, level.into());
                    }
                }
            }
            x += g.advance;
        }
        if caret == glyphs.len() && self.edits.focused == Some(n) {
            (t + 2..t + h - 2).for_each(|y| dot(x, y, 64));
        }
    }
}

pub fn register(t: &mut Table) {
    t.on(0x0960, |vm, c, i| {
        let text = vm.text(c, i, 0)?;
        let [_, x, y, w, h] = vm.vs(c, i)?;
        let free = (FIRST..FIRST + 256).find(|n| !vm.edits.fields.contains_key(n));
        let Some(n) = free.filter(|_| w > 0 && h > 0) else { return Ok(FAIL) };
        let text: Vec<char> = text.chars().take(LIMIT).collect();
        let field = Field { rect: [x, y, w, h], caret: text.len(), text };
        vm.edits.fields.insert(n, field);
        vm.edits.changed = true;
        vm.set(c, i, 5, n)
    });
    t.on(0x097e, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if vm.edits.fields.remove(&n).is_some() {
            vm.edits.changed = true;
            if vm.edits.focused == Some(n) {
                vm.edits.focused = None;
            }
            if vm.edits.fields.is_empty() {
                vm.host.text_field(None);
            }
        }
        Ok(NEXT)
    });
    t.on(0x07a8, |vm, c, i| {
        let window = vm.v(c, i, 0)?;
        let text = vm.text(c, i, 1)?;
        if let Some(field) = vm.edits.fields.get_mut(&window) {
            field.text = text.chars().take(LIMIT).collect();
            field.caret = field.text.len();
            vm.edits.changed = true;
        } else {
            vm.host.set_title(&text);
            vm.edits.title = text;
        }
        Ok(NEXT)
    });
    // GetWindowText into a buffer of at most 256 bytes with its end.
    t.on(0x07a9, |vm, c, i| {
        let [window, to, capacity] = vm.vs(c, i)?;
        let text: String = match vm.edits.fields.get(&window) {
            Some(field) => field.text.iter().collect(),
            None if window == WINDOW => vm.edits.title.clone(),
            None => return Ok(FAIL),
        };
        if capacity <= 0 {
            return Ok(FAIL);
        }
        let mut out = Vec::new();
        for ch in text.chars() {
            let next = vm.page.encode(&ch.to_string());
            if out.len() + next.len() >= capacity as usize {
                break;
            }
            out.extend(next);
        }
        vm.mem.write_cstr(to, &out);
        Ok(NEXT)
    });
}
