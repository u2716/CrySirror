// SPDX-License-Identifier: MPL-2.0
//! SC3 01 1E, Sousou's Choco transcript. Each of two channels has a
//! script-visible scroll position, content height and opacity. Motion and
//! the last bubble's reveal run on the 60 Hz script clock.
use crate::{
    draw::Canvas,
    engine::Engine,
    geometry::{rect, vec2},
    text::{self, Kind, Text},
    vars::Vars,
    vm::Flow,
};
use anyhow::{Result, ensure};

#[derive(Default)]
pub(crate) struct Chat {
    channels: [Channel; 2],
    selected: usize,
    heading: Vec<text::Glyph>,
}
#[derive(Default)]
struct Channel {
    entries: Vec<Entry>,
    scroll_left: i32,
    reveal: i32,
}
struct Entry {
    top: i32,
    height: i32,
    right: bool,
    author: u8,
    stamp: Option<(u16, u16)>,
    text: Text,
}

const SCROLL: usize = 0x16fd;
const HEIGHT: usize = 0x16fe;
const OPACITY: usize = 0x1700;
const VIEW: i32 = 720;
impl Chat {
    pub fn step(&mut self, v: &mut Vars) {
        for (i, ch) in self.channels.iter_mut().enumerate() {
            let off = i * 4;
            if ch.scroll_left > 0 {
                let target = v[HEIGHT + off].saturating_sub(VIEW).max(0);
                let current = v[SCROLL + off];
                v[SCROLL + off] =
                    current.saturating_add(target.saturating_sub(current) / ch.scroll_left);
                ch.scroll_left -= 1;
            } else {
                ch.reveal = (ch.reveal + 16).min(256);
            }
        }
    }
    pub fn draw(&self, v: &Vars, canvas: &mut Canvas) {
        for (i, ch) in self.channels.iter().enumerate() {
            let opacity = v[OPACITY + 4 * i].clamp(0, 256) as f32 / 256.;
            if opacity == 0. || ch.entries.is_empty() {
                continue;
            }
            let first = canvas.draws.len();
            let heading_x = 960. - text::bounds(&self.heading).w * 0.5;
            text::draw(canvas, &self.heading, vec2(heading_x, 64.), opacity, true);
            for (j, row) in ch.entries.iter().enumerate() {
                let y = row.top.saturating_sub(v[SCROLL + 4 * i]);
                if y.saturating_add(row.height) <= 0 || y >= VIEW {
                    continue;
                }
                let fade = if j + 1 == ch.entries.len() {
                    ch.reveal as f32 / 256.
                } else {
                    1.
                };
                let alpha = opacity * fade;
                let w = (text::bounds(&row.text.glyphs).w + 66.).clamp(168., 1040.);
                let x = if row.right { 1390. - w } else { 530. };
                let top = 180. + y as f32;
                if let Some((sx, sy)) = row.stamp {
                    canvas.picture(
                        crate::draw::Texture::System(5),
                        rect(f32::from(sx), f32::from(sy), 240., 240.),
                        rect(if row.right { 1080. } else { 540. }, top, 240., 240.),
                        crate::draw::white(alpha),
                    );
                    continue;
                }
                let color = if row.right {
                    [0.08, 0.34, 0.37, alpha]
                } else {
                    [0.12, 0.16 + 0.02 * f32::from(row.author % 4), 0.26, alpha]
                };
                canvas.fill(rect(x, top, w, row.height as f32), color);
                row.text.draw(canvas, vec2(x + 30., top + 26.), alpha, true);
            }
            for item in &mut canvas.draws[first..] {
                let r = &mut item.target;
                *r = rect(r.x / 1.5, r.y / 1.5, r.w / 1.5, r.h / 1.5);
            }
        }
    }
}
impl Engine {
    fn clear_chat(&mut self, i: usize) -> Result<()> {
        ensure!(i < 2, "invalid Choco channel {i}");
        self.chat.selected = i;
        self.chat.channels[i] = Default::default();
        for base in [SCROLL, HEIGHT, OPACITY] {
            self.vars[base + i * 4] = 0;
        }
        Ok(())
    }
    pub(crate) fn chat_instruction(&mut self) -> Result<Flow> {
        let mode = self.byte()?;
        let index = self.chat.selected;
        let off = 4 * index;
        match mode {
            0 => {
                let heading = self.arg()? as u16;
                // _choco.scx binds table 7 to captions and 8 to chat via
                // 01 21. Arguments are ordinals, not sparse MES keys.
                let tokens = self.tokens(self.vm.table_string(7, heading.into())?)?;
                self.chat.heading = text::plain_line(&tokens, vec2(0., 0.), 48., 0);
                self.clear_chat(1)?;
                self.clear_chat(0)?;
                self.vars.set_flag(0xcee, false);
            }
            2 => {
                let ch = &self.chat.channels[index];
                return Ok(Flow::retry_if(
                    ch.scroll_left > 0 || (!ch.entries.is_empty() && ch.reveal < 256),
                ));
            }
            3 => self.vars.set_flag(0xcee, false),
            4 => {
                let id = usize::try_from(self.arg()?)?;
                self.clear_chat(id)?;
            }
            5 => {
                let id = usize::try_from(self.arg()?)?;
                ensure!(id < 2, "invalid Choco channel {id}");
                self.chat.selected = id;
            }
            1 | 6 | 9 | 20 | 21 => {
                let [side, author, style, line] = self.args()?;
                let options = if mode == 6 {
                    self.arg()? as u8
                } else {
                    self.byte()?
                };
                let mut top = self.vars[HEIGHT + off];
                if side as i16 == -1 {
                    self.vars[HEIGHT + off] = top.saturating_add(118);
                } else {
                    let key = u32::from(line as u16);
                    let mut body = Text::default();
                    let stamp = if matches!(mode, 20 | 21) {
                        // data01, sprite table entries 48..58 (240px + 8px gutter).
                        Some(match key {
                            0 => (992, 1486),
                            1 => (992, 1734),
                            2 => (1108, 1178),
                            3..=10 => (
                                248 * ((10 - key as u16) / 2),
                                if key % 2 == 1 { 1734 } else { 1486 },
                            ),
                            _ => anyhow::bail!("unknown Choco stamp {key}"),
                        })
                    } else {
                        let tokens = self.tokens(self.vm.table_string(8, key as usize)?)?;
                        let mut set = self.setting(Kind::Plain, 0);
                        set.mode.window = vec2(0., 0.);
                        set.mode.size = 42.;
                        set.mode.line_width = 948.;
                        set.mode.line_gap = 0.;
                        set.mode.ruby_always = false;
                        set.set(&tokens, &mut body)?;
                        None
                    };
                    let ch = &mut self.chat.channels[index];
                    if !ch.entries.is_empty() {
                        top = top.saturating_add(36);
                    }
                    let height = if matches!(mode, 20 | 21) {
                        228
                    } else {
                        let lines =
                            (text::bounds(&body.glyphs).h / 42.).ceil().clamp(1., 256.) as i32;
                        if lines <= 1 { 140 } else { 60 + lines * 42 }
                    };
                    if ch.entries.len() >= 48 {
                        ch.entries.remove(0);
                    }
                    ch.entries.push(Entry {
                        top,
                        height,
                        right: side != 0,
                        author: author as u8,
                        stamp,
                        text: body,
                    });
                    self.vars[HEIGHT + off] = top.saturating_add(height);
                    ch.reveal = if self.vars[OPACITY + off] <= 0 || self.vm.boost {
                        256
                    } else {
                        0
                    };
                    if style != 0 && style != 1 || options != 0 {
                        self.note(format!("Choco style {style}/{options}"));
                    }
                }
                let end = self.vars[HEIGHT + off].saturating_sub(VIEW);
                if end > self.vars[SCROLL + off] {
                    if self.vars[OPACITY + off] > 0 && !self.vm.boost {
                        self.chat.channels[index].scroll_left = 16;
                    } else {
                        self.vars[SCROLL + off] = end;
                    }
                }
            }
            _ => anyhow::bail!("unknown 01 1E variant {mode}"),
        }
        Ok(Flow::Next)
    }
}
