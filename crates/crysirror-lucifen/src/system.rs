// SPDX-License-Identifier: MPL-2.0
//! Native functions 0x3 to 0xA2 and 0x216 to 0x24B: settings, texts,
//! memory, numbers, variables, files, timers and input.
use crate::{
    font::Shade,
    machine::Filter,
    memory::{decode, float_prefix, int_prefix},
    motion::{Motion, Track},
    player::{Answer, Args, Halt, Player, given, unhandled},
    settings,
};
use anyhow::Result;
use crysirror_core::service::HostServices;
use serde_json::{Value as Json, json};
use std::borrow::Cow;

/// Knuth's subtractive generator, as the run-time library of 1992 had it.
pub(crate) struct Subtractive {
    list: [i32; 55],
    next: usize,
}
impl Subtractive {
    const MODULUS: i32 = 1_000_000_000;
    fn less(a: i32, b: i32) -> i32 {
        let n = a.wrapping_sub(b);
        if n < 0 { n.wrapping_add(Self::MODULUS) } else { n }
    }
    pub fn new(seed: i32) -> Self {
        let mut list = [0; 55];
        list[54] = seed;
        let (mut last, mut value) = (seed, 1);
        for i in 1..=54 {
            let at = 21 * i % 55;
            list[at - 1] = value;
            value = Self::less(last, value);
            last = list[at - 1];
        }
        let mut out = Self { list, next: 55 };
        (0..3).for_each(|_| out.stir());
        out
    }
    fn stir(&mut self) {
        for i in 0..24 {
            self.list[i] = Self::less(self.list[i], self.list[i + 31]);
        }
        for i in 24..55 {
            self.list[i] = Self::less(self.list[i], self.list[i - 24]);
        }
    }
    pub fn next(&mut self) -> i32 {
        if self.next == 55 {
            self.stir();
            self.next = 0;
        }
        self.next += 1;
        self.list[self.next - 1]
    }
}

/// The Mersenne twister with the seeding of its 1999 version.
pub(crate) struct Twister {
    state: [u32; 624],
    next: usize,
}
impl Twister {
    fn new(mut seed: u32) -> Self {
        let mut state = [0; 624];
        for word in &mut state {
            let step = seed.wrapping_mul(69069).wrapping_add(1);
            *word = seed & 0xFFFF_0000 | step >> 16;
            seed = step.wrapping_mul(69069).wrapping_add(1);
        }
        Self { state, next: 624 }
    }
    fn next(&mut self) -> u32 {
        if self.next == 624 {
            for i in 0..624 {
                let y = self.state[i] & 0x8000_0000 | self.state[(i + 1) % 624] & 0x7FFF_FFFF;
                let magic = if y & 1 != 0 { 0x9908_B0DF } else { 0 };
                self.state[i] = self.state[(i + 397) % 624] ^ y >> 1 ^ magic;
            }
            self.next = 0;
        }
        let mut y = self.state[self.next];
        self.next += 1;
        y ^= y >> 11;
        y ^= y << 7 & 0x9D2C_5680;
        y ^= y << 15 & 0xEFC6_0000;
        y ^ y >> 18
    }
}

#[derive(Default)]
struct Timer {
    start: u64,
    paused: Option<u64>,
}

pub(crate) struct System {
    random: Subtractive,
    twister: Option<Twister>,
    timers: Vec<Timer>,
    clipboard: Vec<u8>,
    pub global_file: String,
    /// The settings were changed by the player's own dialog.
    changed: bool,
    closing: bool,
    /// The text buffer behind functions that return a text of their own.
    scratch: u32,
    /// Message boxes of the host, by the call that waits.
    dialog: Option<crate::dialog::Dialog>,
    pub sheet: Option<crate::sheet::Sheet>,
    cursor: i32,
    counters: [i32; 3],
    pointer: Option<Pointer>,
}

/// A layer that follows the mouse in place of the pointer.
#[derive(Clone, Copy)]
struct Pointer {
    layer: i32,
    frames: i32,
    ms: u64,
    back: bool,
    hot: [i32; 2],
    first: crate::surface::Rect,
    since: u64,
}
impl Default for System {
    fn default() -> Self {
        Self {
            random: Subtractive::new(1),
            twister: None,
            timers: vec![],
            clipboard: vec![],
            global_file: "GAMEDATA.DAT".into(),
            changed: false,
            closing: false,
            scratch: 0,
            dialog: None,
            sheet: None,
            cursor: 0,
            counters: [0; 3],
            pointer: None,
        }
    }
}

impl System {
    /// A window of the program itself is open over a waiting script.
    pub fn modal(&self) -> bool {
        self.dialog.is_some() || self.sheet.is_some()
    }
    /// The next number of the game's generator.
    pub fn random(&mut self) -> i32 {
        self.random.next()
    }
    /// A random number below one.
    pub fn fraction(&mut self) -> f64 {
        f64::from(self.random.next()) / f64::from(Subtractive::MODULUS)
    }
}

/// `n`/512 of a turn as a 16.16 sine.
fn sine(n: i32) -> i32 {
    (f64::from(n & 511) * std::f64::consts::TAU / 512.0).sin().mul_add(65536.0, 0.0) as i32
}

/// `wvsprintf`: flags, width, precision and the letters it knows.
pub(crate) fn format(form: &[u8], mut next: impl FnMut() -> i32, text: impl Fn(i32) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let mut out = vec![];
    let mut at = 0;
    while at < form.len() {
        let c = form[at];
        at += 1;
        if c != b'%' {
            out.push(c);
            // The second byte of a character may look like a percent sign.
            if matches!(c, 0x81..=0x9F | 0xE0..=0xFC) && at < form.len() {
                out.push(form[at]);
                at += 1;
            }
            continue;
        }
        let (mut left, mut zero, mut sharp) = (false, false, false);
        while let Some(flag) = form.get(at) {
            match flag {
                b'-' => left = true,
                b'0' => zero = true,
                b'#' => sharp = true,
                _ => break,
            }
            at += 1;
        }
        let mut number = || {
            let from = at;
            while form.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            (at > from).then(|| int_prefix(&String::from_utf8_lossy(&form[from..at])) as usize)
        };
        let width = number().unwrap_or(0);
        let precision = if form.get(at) == Some(&b'.') {
            at += 1;
            let from = at;
            while form.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            Some(int_prefix(&String::from_utf8_lossy(&form[from..at])) as usize)
        } else {
            None
        };
        while matches!(form.get(at), Some(b'l' | b'h')) {
            at += 1;
        }
        let Some(letter) = form.get(at) else { break };
        at += 1;
        let digits = |text: String| {
            let short = precision.unwrap_or(1).saturating_sub(text.len());
            "0".repeat(short) + &text
        };
        let body: Vec<u8> = match letter {
            b'd' | b'i' => {
                let value = next();
                let sign = if value < 0 { "-" } else { "" };
                let text = digits(value.unsigned_abs().to_string());
                if zero && !left && precision.is_none() {
                    let short = width.saturating_sub(text.len() + sign.len());
                    format!("{sign}{}{text}", "0".repeat(short)).into()
                } else {
                    format!("{sign}{text}").into()
                }
            }
            b'u' => digits((next() as u32).to_string()).into(),
            b'x' => {
                let text = digits(format!("{:x}", next()));
                if sharp { format!("0x{text}").into() } else { text.into() }
            }
            b'X' => {
                let text = digits(format!("{:X}", next()));
                if sharp { format!("0X{text}").into() } else { text.into() }
            }
            b'c' | b'C' => vec![next() as u8],
            b's' | b'S' => {
                let mut text = match next() {
                    0 => b"(null)".to_vec(),
                    at => text(at)?,
                };
                text.truncate(precision.unwrap_or(usize::MAX));
                text
            }
            other => vec![*other],
        };
        let short = width.saturating_sub(body.len());
        let fill = if zero && !left { b'0' } else { b' ' };
        if left {
            out.extend(body);
            out.extend(vec![b' '; short]);
        } else {
            out.extend(vec![fill; short]);
            out.extend(body);
        }
    }
    Ok(out)
}

/// `lstrcmp`: words compare by character, case only breaks ties.
fn compare(a: &[u8], b: &[u8], fold: bool) -> i32 {
    let (a, b) = (decode(a), decode(b));
    let low = |t: &str| t.chars().flat_map(char::to_lowercase).collect::<String>();
    let mut order = low(&a).cmp(&low(&b));
    if order.is_eq() && !fold {
        // Lower case sorts before upper case.
        order = b.cmp(&a);
    }
    order as i32
}

impl Player {
    pub fn ui(&mut self, h: &mut dyn HostServices, operation: Json) -> Result<()> {
        let batch = serde_json::to_vec(&json!({"ui": [operation]}))?;
        Ok(h.submit_engine(self.client, 1, &batch)?)
    }
    pub fn save_settings(&mut self) {
        let bytes = self.settings.write();
        let now = self.unix_ms();
        self.store.put(settings::FILE, bytes, now);
    }
    /// Copies a text into a buffer the script gave.
    fn put(&mut self, at: i32, text: &[u8], room: i32) -> Result<()> {
        let keep = if room > 0 { text.len().min(room as usize - 1) } else { text.len() };
        self.machine.memory.set_raw(at, &text[..keep])
    }
    pub fn own_text(&mut self, text: &[u8]) -> Result<i32> {
        if self.system.scratch != 0 {
            self.machine.memory.free(self.system.scratch)?;
        }
        self.system.scratch = self.machine.memory.store(&[text, &[0]].concat())?;
        Ok(self.system.scratch as i32)
    }

    pub fn system_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args, at: u32) -> Answer {
        let float = |bits: i32| f64::from(f32::from_bits(bits as u32));
        let bits = |value: f64| (value as f32).to_bits() as i32;
        let truth = |v: bool| Ok(i32::from(v));
        match id {
            // Window behaviour: the host owns the frame, its menu and focus.
            0x3 | 0xE | 0x15..=0x17 | 0x38 | 0x23A => Ok(0),
            // Another display mode: the host scales the picture instead.
            0xD => Ok(1),
            // Two counted switches of the window the host has no use for.
            0xF | 0x11 | 0x13 => {
                self.system.counters[(id as usize - 0xF) / 2] += 1;
                Ok(0)
            }
            0x10 | 0x12 | 0x14 => {
                let counter = &mut self.system.counters[(id as usize - 0x10) / 2];
                *counter = (*counter - 1).max(0);
                Ok(0)
            }
            // Scroll lock, caps lock, num lock.
            0x237..=0x239 => {
                let locks = h.keyboard_locks(self.client)?;
                let locks = locks.physical.unwrap_or(locks.logical);
                truth([locks.scroll_lock, locks.caps_lock, locks.num_lock][(id - 0x237) as usize])
            }
            // `[layer, frames, ms, back and forth, x, y]`: an animated pointer.
            0x23D => {
                if a[0] == 0 {
                    self.system.pointer = None;
                    return Ok(0);
                }
                let Some(layer) = self.stage.layers.get(&a[0]) else { return Ok(3) };
                let crate::layers::Body::Picture(picture) = &layer.body else { return Ok(3) };
                self.system.pointer = Some(Pointer {
                    layer: a[0],
                    frames: a[1].max(1),
                    ms: a[2].max(1) as u64,
                    back: a[3] & 255 != 0,
                    hot: [a[4], a[5]],
                    first: picture.part,
                    since: self.now,
                });
                Ok(0)
            }
            0x4 => {
                if let Some(slot) = self.settings.switches.get_mut(a[0] as usize) {
                    *slot = if a[0] == 3 || a[0] == 6 { a[1] & 0xFFFF } else { a[1] & 255 };
                }
                Ok(0)
            }
            0x5 => Ok(self.settings.switches.get(a[0] as usize).copied().unwrap_or(0)),
            0x6 => Ok(match a[0] {
                // Processor features count from one; the sprite library is loaded.
                9 | 21 => 1,
                0 => 0,
                _ => 0,
            }),
            0x7 => {
                let text: Option<Cow<'_, [u8]>> = match a[0] {
                    0 => Some(Cow::Owned(self.config.identity.clone().into_bytes())),
                    1 => None,
                    2 => Some(Cow::Borrowed(b"")),
                    3 => None,
                    _ => return Ok(-1),
                };
                let length = text.as_ref().map_or(0, |t| t.len() as i32 + 1);
                if a[2] == 0 {
                    return Ok(length);
                }
                self.put(a[1], text.as_deref().unwrap_or(b""), a[2])?;
                Ok(0)
            }
            0x8 => {
                if (a[0], a[1] & 255) == (2, 0) {
                    let name = self.machine.memory.raw(a[2])?.to_vec();
                    self.settings.set_font(&name);
                    return Ok(0);
                }
                Ok(self.settings.set(a[0], a[1], a[2]))
            }
            0x9 => {
                if (a[0], a[1] & 255) == (2, 0) {
                    let name = self.settings.font().to_vec();
                    return Ok(self.own_text(&name)?);
                }
                Ok(self.settings.get(a[0], a[1]))
            }
            0x18 => match a[0] {
                0 => self.settings_sheet(),
                3 => {
                    self.system.closing = true;
                    self.halted = true;
                    Ok(1)
                }
                // The window of display modes; the host has no such choice.
                4 => Ok(0),
                5 => self.about(h),
                _ => Ok(0),
            },
            0x1A..=0x1D => {
                let filter = Filter { class: a[0] & 255, kind: a[1] & 255 };
                let m = &mut self.machine;
                let (live, saved, initial) = (m.live, m.saved, m.initial);
                match id {
                    0x1A => m.copy_variables(initial, live, filter)?,
                    0x1B => m.clear_variables(filter)?,
                    0x1C => m.copy_variables(live, saved, filter)?,
                    _ => m.copy_variables(saved, live, filter)?,
                }
                Ok(0)
            }
            // What the menus of the window ask for; the host has its own.
            0x19 => Ok(0),
            0xA => {
                let n = usize::try_from(a[0]).ok();
                let Some(voice) = n.and_then(|n| self.voices().map(|v| v.list.get_mut(n)).transpose()).transpose()? else {
                    return Ok(-1);
                };
                match a[1] {
                    0 => voice.volume = a[2],
                    1 => voice.on = a[2] & 255 != 0,
                    2 => voice.heard = a[2] & 255 != 0,
                    _ => return Ok(-1),
                }
                Ok(0)
            }
            0xB => {
                let voices = self.voices()?;
                let Some(voice) = usize::try_from(a[0]).ok().and_then(|n| voices.list.get(n)) else { return Ok(0) };
                let text = match a[1] {
                    0 => return Ok(voice.volume),
                    1 => return truth(voice.on),
                    2 => return truth(voice.heard),
                    3 => voice.name.clone(),
                    4 => voice.other.clone(),
                    5 if voice.heard && !voice.other.is_empty() => voice.other.clone(),
                    5 => voice.name.clone(),
                    6 => match voices.names.iter().find(|(_, person)| *person as i32 == a[0]) {
                        Some((name, _)) => crate::memory::encode(name).into_owned(),
                        None => return Ok(0),
                    },
                    _ => return Ok(0),
                };
                Ok(self.own_text(&text)?)
            }
            // Puts the settings of text to use, or only when they changed.
            0xC => {
                let changed = self.system.changed;
                if a[0] & 255 != 0 && !changed {
                    return Ok(0);
                }
                self.dress(a[2], a[3], a[4], a[5] & 255 != 0)?;
                if a[6] & 255 != 0 {
                    let limit = usize::from(*self.settings.byte(26));
                    self.text.limit = limit + usize::from(limit != 0);
                }
                if a[1] & 255 != 0 {
                    self.system.changed = false;
                }
                truth(changed)
            }
            // `[layer, kind, ms, zoom, power]`: grows and shrinks back.
            0x35 => {
                let Some(layer) = self.stage.layers.get(&a[0]).filter(|_| a[1] & 255 <= 1) else { return Ok(0) };
                let (size, opacity) = (layer.size().map(f64::from), f64::from(layer.opacity));
                let zoom = crate::memory::float_prefix(&self.text(a[3])?);
                let power = if a[4] == 0 { 0.0 } else { crate::memory::float_prefix(&self.text(a[4])?) };
                let down = if a[1] & 255 == 0 && zoom < 1.0 { 2 } else { 1 };
                let points = vec![
                    [(size[0] * zoom).trunc(), (size[1] * zoom).trunc(), opacity],
                    [size[0], size[1], opacity],
                ];
                let track = Track::Size { anchor: [1, down], opacity: true, fixed: false, from: [0; 2] };
                let mut motion = Motion::new(a[0], track, a[2] >> 1, points, 0, false);
                motion.ease = power;
                let id = self.handle();
                Ok(self.motions.start(id, motion, &mut self.stage))
            }
            // The place of the greatest, or of the smallest.
            0x105A | 0x105B => {
                let count = a[0].clamp(0, a.len() as i32 - 1) as usize;
                let mut best = 0;
                for (n, value) in a[1..].iter().take(count).enumerate() {
                    let now = a[1 + best];
                    if if id == 0x105A { *value > now } else { *value < now } {
                        best = n;
                    }
                }
                Ok(best as i32)
            }
            0x22 => {
                self.system.global_file = self.text(a[0])?;
                Ok(0)
            }
            0x26 => truth(false),
            0x37 => {
                if a[0] == 0 && let Some(slot) = usize::try_from(a[1]).ok().and_then(|n| self.saves.facts.get_mut(n)) {
                    *slot = a[2];
                }
                Ok(0)
            }
            0x39 => {
                let text = self.machine.memory.raw(a[1])?.to_vec();
                self.put(a[0], &text, 0)?;
                Ok(a[0])
            }
            0x3A => {
                let text = self.machine.memory.raw(a[1].wrapping_add(a[2]))?;
                let text = text[..text.len().min(a[3].max(0) as usize)].to_vec();
                self.put(a[0], &text, 0)?;
                Ok(0)
            }
            0x3B => {
                let text = self.machine.memory.raw(a[1].wrapping_add(a[2]))?;
                let end = text.iter().position(|c| *c == a[3] as u8).unwrap_or(text.len());
                let text = text[..end].to_vec();
                self.put(a[0], &text, 0)?;
                Ok(0)
            }
            0x3C => {
                let m = &self.machine.memory;
                let text = [m.raw(a[0])?, m.raw(a[1])?].concat();
                self.put(a[0], &text, 0)?;
                Ok(a[0])
            }
            0x3D => Ok(if a[0] == 0 { 0 } else { self.machine.memory.raw(a[0])?.len() as i32 }),
            0x3E | 0x3F => {
                let m = &self.machine.memory;
                Ok(compare(m.raw(a[0])?, m.raw(a[1])?, id == 0x3F))
            }
            0x40 => {
                let m = &self.machine.memory;
                let (one, two) = (m.raw(a[0].wrapping_add(a[2]))?, m.raw(a[1].wrapping_add(a[3]))?);
                let same = one.iter().zip(two).take_while(|(x, y)| x == y).count() as i32;
                Ok(a[4] - same.min(a[4]))
            }
            0x41 => {
                let m = &self.machine.memory;
                let mut place = at + 8;
                let next = || {
                    place += 4;
                    m.get(place - 4).unwrap_or(0)
                };
                let text = format(m.raw(a[1])?, next, |at| Ok(m.raw(at)?.to_vec()))?;
                self.put(a[0], &text, 0)?;
                Ok(0)
            }
            0x42 => Ok(if a[0] == 0 { 0 } else { int_prefix(&self.text(a[0])?) }),
            0x43 => Ok(if a[0] == 0 { 0 } else { bits(float_prefix(&self.text(a[0])?)) }),
            0x44 | 0x45 => {
                if a[0] != 0 {
                    let mut text = self.machine.memory.raw(a[0])?.to_vec();
                    let mut i = 0;
                    while i < text.len() {
                        if matches!(text[i], 0x81..=0x9F | 0xE0..=0xFC) {
                            i += 2;
                            continue;
                        }
                        text[i] = if id == 0x44 { text[i].to_ascii_uppercase() } else { text[i].to_ascii_lowercase() };
                        i += 1;
                    }
                    self.put(a[0], &text, 0)?;
                }
                Ok(0)
            }
            0x46 => {
                if a[0] == 0 {
                    return Ok(1);
                }
                self.system.clipboard = self.machine.memory.raw(a[0])?.to_vec();
                let text = decode(&self.system.clipboard).into_owned();
                self.ui(h, json!({"op": "set_clipboard", "text": text}))?;
                Ok(0)
            }
            0x49 | 0x4A => Ok(if a[0] <= 0 { 0 } else { self.machine.memory.allocate(a[0] as usize)? as i32 }),
            0x4B => {
                if a[0] == 0 {
                    return Ok(0);
                }
                self.machine.memory.free(a[0] as u32)?;
                Ok(1)
            }
            0x4C => {
                if a[0] == 0 {
                    return Ok(0);
                }
                for n in 0..a[2].max(0) {
                    self.machine.memory.set((a[0] + n * 4) as u32, a[1])?;
                }
                Ok(1)
            }
            0x4D => {
                if a[0] == 0 {
                    return Ok(0);
                }
                self.machine.memory.fill(a[0] as u32, a[2].max(0) as usize, a[1] as u8)?;
                Ok(1)
            }
            0x4E => {
                if a[0] == 0 || a[1] == 0 {
                    return Ok(0);
                }
                self.machine.memory.copy(a[1] as u32, a[0] as u32, a[2].max(0) as usize)?;
                Ok(1)
            }
            0x4F => Ok(1),
            0x50 => Ok(sine(a[0])),
            0x51 => Ok(sine(a[0] + 128)),
            0x52 => Ok(if a[0] == 0 { 0 } else { self.system.random.next() % a[0] }),
            0x53 => {
                self.system.random = Subtractive::new(a[0]);
                Ok(0)
            }
            0x54 => {
                self.system.twister = Some(Twister::new(a[0] as u32));
                Ok(1)
            }
            0x55 => {
                let twister = self.system.twister.get_or_insert_with(|| Twister::new(4357));
                Ok(twister.next() as i32)
            }
            0x56 => Ok(bits(float(a[0]) + float(a[1]))),
            0x57 => Ok(bits(float(a[0]) - float(a[1]))),
            0x58 => Ok(bits(float(a[0]) * float(a[1]))),
            0x59 => Ok(bits(float(a[0]) / float(a[1]))),
            0x216 => Ok(self.now as i32),
            0x217 => {
                let time = self.civil()?;
                let parts = [time.year as i32, i32::from(time.month), i32::from(time.day), i32::from(time.hour), i32::from(time.minute)];
                for (at, value) in a.into_iter().zip(parts) {
                    self.set(at, value)?;
                }
                Ok(0)
            }
            0x218 => {
                self.system.timers = (0..a[0] & 0xFFFF).map(|_| Timer::default()).collect();
                Ok(0)
            }
            0x219..=0x21D => {
                let now = self.now;
                let Some(timer) = self.system.timers.get_mut((a[0] & 0xFFFF) as usize) else { return Ok(0) };
                match id {
                    0x219 => *timer = Timer { start: now, paused: None },
                    0x21A => return Ok(timer.paused.unwrap_or(now).saturating_sub(timer.start) as i32),
                    0x21B => {
                        timer.start = now.saturating_sub(a[1].max(0) as u64);
                        return Ok(0);
                    }
                    _ => {
                        timer.hold(id == 0x21C, now);
                        return Ok(0);
                    }
                }
                Ok(1)
            }
            0x21E | 0x21F => {
                let now = self.now;
                self.system.timers.iter_mut().for_each(|timer| timer.hold(id == 0x21E, now));
                Ok(0)
            }
            0x220 => truth(self.input.action(a[0] & 255, false)),
            0x221 => truth(self.input.action(a[0] & 255, true)),
            0x222 => Ok(self.input.first_action(a[0] & 255, a[1] & 255, false)),
            0x223 => Ok(self.input.first_action(a[0] & 255, a[1] & 255, true)),
            0x224 => Ok(self.input.add(a[0], a[1], a[2])),
            0x225 => Ok(self.input.remove(a[0], a[1], a[2])),
            0x226 => Ok(self.input.change(a[0], a[1], a[2], a[3])),
            0x227 | 0x228 => truth(self.input.action(id as i32 - 0x227 + 4, false)),
            0x229..=0x22C => truth(self.input.action(id as i32 - 0x229, false)),
            0x22D | 0x22E => truth(self.input.action(id as i32 - 0x22D + 4, true)),
            0x22F..=0x232 => truth(self.input.action(id as i32 - 0x22F, true)),
            0x233 | 0x234 => {
                let keys = if self.settings.get(4, 0) != 0 { [29, 157] } else { [42, 54] };
                let input = &self.input;
                truth(keys.iter().any(|key| {
                    if id == 0x233 { input.key_pressed(*key) } else { input.key_down(*key) }
                }))
            }
            0x235 => truth(self.input.key_pressed(a[0] & 255)),
            0x236 => truth(self.input.key_down(a[0] & 255)),
            0x23B => truth(self.input.key_released(a[0] & 255)),
            0x23C => {
                self.system.cursor = a[0] & 255;
                Ok(0)
            }
            0x23E => {
                self.ui(h, json!({"op": "set_cursor_visible", "visible": a[0] & 1 != 0}))?;
                Ok(0)
            }
            0x23F => {
                let at = self.input.at;
                self.set(a[0], at[0])?;
                self.set(a[1], at[1])?;
                Ok(0)
            }
            0x240 => {
                self.input.at = [a[0], a[1]];
                self.ui(h, json!({"op": "warp_pointer", "position": [a[0], a[1]]}))?;
                Ok(0)
            }
            0x241 => {
                let ([x, y], [w, h]) = (self.input.at, self.config.canvas);
                truth(x >= 0 && y >= 0 && x < w as i32 && y < h as i32)
            }
            0x242..=0x244 => truth(self.input.button_pressed((id - 0x242) as u8)),
            0x245..=0x247 => truth(self.input.button_down((id - 0x245) as u8)),
            0x248 | 0x249 => {
                self.set(a[0], self.input.wheel.abs())?;
                truth(self.input.button_down((id - 0x245) as u8))
            }
            // No game controller of its own kind, and no format to choose.
            0x24A..=0x24D | 0x315 | 0x316 => Ok(0),
            0x311..=0x314 => self.message_box(h, id, a),
            _ => Err(unhandled(id)),
        }
    }

    pub fn tick_pointer(&mut self) {
        let Some(pointer) = self.system.pointer else { return };
        let at = self.input.at;
        let Some(layer) = self.stage.layers.get_mut(&pointer.layer) else {
            self.system.pointer = None;
            return;
        };
        let step = (self.now.saturating_sub(pointer.since) / pointer.ms) as i32;
        let frame = if pointer.back {
            let step = step % (2 * pointer.frames - 1).max(1);
            step.min(2 * pointer.frames - 2 - step).max(0)
        } else {
            step % pointer.frames
        };
        layer.at = [at[0] - pointer.hot[0], at[1] - pointer.hot[1]];
        if let crate::layers::Body::Picture(picture) = &mut layer.body {
            picture.part = pointer.first.moved(frame * pointer.first.width(), 0);
        }
    }

    /// The program's own settings window; the script waits until it is closed.
    fn settings_sheet(&mut self) -> Answer {
        let canvas = self.config.canvas;
        let settings = &self.settings;
        let sheet = self.system.sheet.get_or_insert_with(|| crate::sheet::Sheet::new(settings, canvas));
        let [clicked, held] = self.input.left_button();
        let struck = |code| self.input.key_struck(code);
        let hands = crate::sheet::Hands { at: self.input.live_at, clicked, held, struck: &struck };
        let Some(answer) = sheet.poll(&hands) else { return Err(Halt::Wait) };
        self.system.sheet = None;
        if let Some(raw) = answer {
            self.settings.set_block(raw);
            self.input.bind(&self.settings);
            self.system.changed = true;
            let wait = self.settings.get(0, 12);
            self.widgets.tips = (*self.settings.byte(13) != 0).then_some([wait, 0]);
        }
        Ok(1)
    }

    /// The version of the program, which both games leave at the first one.
    fn about(&mut self, h: &mut dyn HostServices) -> Answer {
        let mut dialog = match self.system.dialog.take() {
            Some(dialog) => dialog,
            None => crate::dialog::Dialog::open(h, self.client, "Version 1.00", false)?,
        };
        if dialog.poll(h)?.is_none() {
            self.system.dialog = Some(dialog);
            return Err(Halt::Wait);
        }
        Ok(1)
    }

    /// 0x311 only tells; 0x313 and 0x314 ask and answer yes with one.
    fn message_box(&mut self, h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let text = self.text(if id == 0x314 { a[2] } else { a[1] })?;
        let mut dialog = match self.system.dialog.take() {
            Some(dialog) => dialog,
            None => crate::dialog::Dialog::open(h, self.client, &text, id != 0x311)?,
        };
        match dialog.poll(h)? {
            Some(answer) => Ok(i32::from(answer)),
            None => {
                self.system.dialog = Some(dialog);
                Err(Halt::Wait)
            }
        }
    }
}

impl Timer {
    fn hold(&mut self, pause: bool, now: u64) {
        match self.paused {
            None if pause => self.paused = Some(now),
            Some(from) if !pause => {
                self.start += now.saturating_sub(from);
                self.paused = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, ensure};

    #[test]
    fn formats_like_the_native_library() {
        let run = |form: &str, values: &[i32]| {
            let mut values = values.iter().copied();
            let out = format(form.as_bytes(), || values.next().unwrap(), |_| Ok(b"abc".to_vec()));
            String::from_utf8(out.unwrap()).unwrap()
        };
        assert_eq!(run("%02d/%3d|%-4d|", &[5, 7, 9]), "05/  7|9   |");
        assert_eq!(run("%s-%.2s-%5s%%", &[1, 1, 1]), "abc-ab-  abc%");
        assert_eq!(run("%04X %x %c", &[255, 16, 65]), "00FF 10 A");
        assert_eq!(run("%03d", &[-5]), "-05");
    }

    #[test]
    fn the_twister_is_the_known_one() {
        // First output of the 1999 generator for its default seed.
        assert_eq!(Twister::new(4357).next(), 2_867_219_139);
    }

    #[test]
    fn sines_are_fixed_point() -> Result<()> {
        ensure!(sine(128) == 65536 && sine(0) == 0 && sine(384) == -65536);
        let mut random = Subtractive::new(1);
        let first = random.next();
        Some(first).filter(|n| (0..Subtractive::MODULUS).contains(n)).context("range")?;
        Ok(())
    }
}

impl Player {
    /// Gives a message window, a choice and a font what the settings say.
    fn dress(&mut self, window: i32, choice: i32, font: i32, letters: bool) -> Answer<()> {
        let mut byte = |at: usize| i32::from(*self.settings.byte(at));
        let (framed, opacity, marks) = (byte(69), byte(70), byte(4) != 0);
        let colour = i32::from_le_bytes(std::array::from_fn(|n| byte(72 + n) as u8));
        let (quality, edge, shade, bold) = (byte(64), byte(65) != 0, byte(66) != 0, byte(67) != 0);
        for panel in [window, choice] {
            if given(panel).is_some_and(|panel| panel != 0) {
                let mut a: Args = [0; 24];
                (a[0], a[1], a[2], a[3]) = (panel, framed, colour, opacity);
                self.panel_call(0x2E8, a)?;
            }
        }
        self.mark_choice(choice, marks);
        if letters {
            let id = if font == 0 { self.fonts.usual } else { font };
            let face = decode(self.settings.font()).into_owned();
            if let Some(font) = self.fonts.list.get_mut(&id).filter(|font| font.own) {
                font.shade = match (edge, shade) {
                    (true, _) => Shade::Edge,
                    (_, true) => Shade::Shadow([2, 2]),
                    _ => Shade::None,
                };
                (font.quality, font.bold) = (quality as u8, bold);
                if !face.is_empty() {
                    font.face = face;
                }
            }
        }
        Ok(())
    }
}
