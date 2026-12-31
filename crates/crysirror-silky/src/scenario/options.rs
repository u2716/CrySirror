//! Fuyukuru 1.01 SYSTEM / SOUND. Retain the shared text clock, volume law and
//! settings bank. The extra speaker strips belong to this title's save only.
#[cfg(test)]
mod tests;
use super::*;
use crate::{settings::Settings, sound::Mixer};
use serde::{Deserialize, Serialize};

pub(super) fn defaults() -> Settings {
    let mut s = Settings::default();
    s.volume[..4].copy_from_slice(&[100, 70, 90, 100]);
    s.auto_voice_wait = false;
    s
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Speakers {
    pub volume: [u8; 10],
    enabled: [bool; 10],
}
impl Speakers {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
impl Default for Speakers {
    fn default() -> Self {
        Self {
            volume: [100, 95, 90, 100, 100, 90, 90, 90, 90, 100],
            enabled: [true; 10],
        }
    }
}

impl Mixer for Data {
    fn actor(&self, path: &str) -> usize {
        // The sound page puts I before H. Select by recording, since aliases
        // and undisclosed speakers can have the same displayed name.
        let file = path.rsplit('/').next().unwrap_or_default().as_bytes();
        match file {
            [b'V', key, b'0'..=b'9', ..] => b"ABCDEFGIH".iter().position(|c| c == key).unwrap_or(9),
            _ => 9,
        }
    }
    fn gain(&self, channel: usize, actor: usize) -> f32 {
        if channel == 1 {
            self.settings.bus_gain(
                3,
                Some((self.speakers.volume[actor], self.speakers.enabled[actor])),
            )
        } else {
            self.settings.gain(channel, 0)
        }
    }
}

mod controls;
mod dialog;
mod paint;
pub(super) use controls::Controls;
#[cfg(test)]
use controls::parse_hints;
use controls::{change, level, selected};
pub(super) use dialog::Dialog;
use paint::stored;

fn viewport_range(sound: bool) -> std::ops::Range<u32> {
    if sound { 10..660 } else { 30..642 }
}

const FULL: [u32; 4] = [0, 0, 1280, 720];
const EXTRA: [[u32; 4]; 2] = [[450, 287, 380, 45], [450, 345, 380, 45]];
const RAIL: u32 = 0xd02;

#[derive(Default)]
pub(super) struct Panel {
    sound: bool,
    scroll: u32,
    focus: Option<usize>,
    held: Option<usize>,
    pointer: Option<[i32; 2]>,
    reset: bool,
    question: Dialog,
    extra: Option<usize>,
    sample: MessageClock,
    visible: usize,
    sample_end: Option<u64>,
}
impl Panel {
    fn max_scroll(&self) -> u32 {
        if self.sound { 365 } else { 612 }
    }
    fn scroll_by(&mut self, delta: i32) {
        self.scroll = (self.scroll as i32 + delta).clamp(0, self.max_scroll() as i32) as u32;
    }
    fn reset_page(&self, d: &mut Data) {
        if self.sound {
            let s = defaults();
            d.settings.volume = s.volume;
            d.settings.audible = s.audible;
            d.settings.stop_voice = s.stop_voice;
            d.speakers = Speakers::default();
        } else {
            d.settings = Settings {
                volume: d.settings.volume,
                audible: d.settings.audible,
                stop_voice: d.settings.stop_voice,
                ..defaults()
            };
        }
    }
    fn extra_input(&mut self, d: &mut Data, i: InputFrame, cancel: bool) {
        let keys = i.buttons_pressed;
        if cancel || keys & buttons::F2 != 0 {
            self.extra = None;
            return;
        }
        let pos = [i.pointer_x, i.pointer_y];
        let hit = EXTRA.iter().position(|&r| display::inside(i, r));
        let click = keys & buttons::MOUSE_LEFT != 0;
        if (self.pointer.replace(pos) != Some(pos) || click) && hit.is_some() {
            self.extra = hit;
        }
        if keys & (buttons::UP | buttons::DOWN) != 0 {
            self.extra = self.extra.map(|n| 1 - n);
        }
        if click && hit.is_none() {
            self.extra = None;
        } else if click
            || keys & (buttons::ENTER | buttons::SPACE | buttons::LEFT | buttons::RIGHT) != 0
        {
            let b = if self.extra == Some(0) {
                &mut d.settings.movies
            } else {
                &mut d.settings.auto_voice_wait
            };
            *b = !*b;
        }
    }
    fn edit(&mut self, c: &Controls, d: &mut Data, i: InputFrame, cancel: bool) -> bool {
        let keys = i.buttons_pressed;
        if self.reset {
            if let Some(yes) = self.question.input(c, i, cancel) {
                if yes {
                    self.reset_page(d);
                }
                self.reset = false;
                self.question = Dialog::default();
            }
            return false;
        }
        if self.extra.is_some() {
            self.extra_input(d, i, cancel);
            return false;
        }
        if cancel {
            return true;
        }
        if keys & buttons::F2 != 0 {
            self.extra = Some(0);
            self.held = None;
            return false;
        }
        let click = keys & buttons::MOUSE_LEFT != 0;
        let list = &c.pages[self.sound as usize];
        let range = viewport_range(self.sound);
        let pos = [i.pointer_x, i.pointer_y];
        let moved = self.pointer.replace(pos) != Some(pos) || self.held.is_some();
        if i.buttons_down & buttons::MOUSE_LEFT == 0 || click {
            self.held = None;
        }
        if self.held.is_none() {
            let old = self.scroll;
            if keys & buttons::WHEEL_DOWN != 0 {
                self.scroll_by(54)
            }
            if keys & buttons::WHEEL_UP != 0 {
                self.scroll_by(-54)
            }
            if keys & buttons::PAGE_DOWN != 0 {
                self.scroll_by(324)
            }
            if keys & buttons::PAGE_UP != 0 {
                self.scroll_by(-324)
            }
            if keys & buttons::HOME != 0 {
                self.scroll = 0
            }
            if keys & buttons::END != 0 {
                self.scroll = self.max_scroll()
            }
            if moved || click || old != self.scroll {
                self.focus = list.iter().position(|a| {
                    if a.id >= 0xd00 {
                        a.hit(pos[0], pos[1])
                    } else {
                        (range.start as i32..range.end as i32).contains(&pos[1])
                            && a.hit(pos[0], pos[1] + self.scroll as i32)
                    }
                });
            }
            if click {
                self.held = self.focus;
            }
            if keys & (buttons::UP | buttons::DOWN) != 0 {
                let down = keys & buttons::DOWN != 0;
                let n = list.len();
                let index = match self.focus {
                    Some(k) => {
                        if down {
                            (k + 1) % n
                        } else {
                            (k + n - 1) % n
                        }
                    }
                    None => {
                        if down {
                            0
                        } else {
                            n - 1
                        }
                    }
                };
                self.focus = Some(index);
                let a = &list[index];
                if a.id < 0xd00 {
                    let [_, y, _, h] = a.rect;
                    self.scroll = self
                        .scroll
                        .clamp(
                            (y + h).saturating_sub(range.end),
                            y.saturating_sub(range.start),
                        )
                        .min(self.max_scroll());
                }
            }
        }
        let Some(index) = self.held.or(self.focus) else {
            return false;
        };
        let a = &list[index];
        let activate = click || keys & (buttons::ENTER | buttons::SPACE) != 0;
        let adjust = keys & (buttons::LEFT | buttons::RIGHT) != 0;
        let right = keys & buttons::RIGHT != 0;
        if a.id == RAIL {
            if self.held.is_some() {
                self.scroll = (pos[1].saturating_sub(115).clamp(0, 487) as u32 * self.max_scroll()
                    + 243)
                    / 487;
            } else if adjust {
                self.scroll_by(if right { 18 } else { -18 });
            }
        } else if let Some((v, travel, half)) = level(d, self.sound, a.id) {
            let value = if self.held.is_some() {
                let distance = pos[0]
                    .saturating_sub((a.rect[0] + half) as i32)
                    .clamp(0, travel as i32) as u32;
                (distance * 100 + travel / 2) / travel
            } else if adjust {
                u32::from(if right {
                    (v + 5).min(100)
                } else {
                    v.saturating_sub(5)
                })
            } else {
                return false;
            };
            change(d, self.sound, a.id, Some(value as u8));
        } else if activate || (adjust && a.id < 0xd00) {
            match a.id {
                0xd00 => self.scroll_by(-18),
                0xd01 => self.scroll_by(18),
                0xe00 | 0xe01 => {
                    if self.sound != (a.id == 0xe01) {
                        *self = Self {
                            sound: a.id == 0xe01,
                            ..Default::default()
                        };
                    }
                }
                0xf00 => {
                    self.reset = true;
                    self.held = None;
                }
                0x1000 => return true,
                _ => change(d, self.sound, a.id, None),
            }
        }
        false
    }
}
