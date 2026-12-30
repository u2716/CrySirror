// SPDX-License-Identifier: MPL-2.0
//! Writes the message, its speaker and choices straight into a bitmap,
//! without a window.
use crate::{
    font::Font,
    memory::decode,
    player::{Answer, Args, Player, given, unhandled},
    text::{Item, wide},
};
use crysirror_core::service::HostServices;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pen {
    surface: i32,
    start: [i32; 2],
    at: [i32; 2],
    font: i32,
    /// Writes the alpha of the bitmap too.
    alpha: bool,
    /// Wide characters sit in the middle of their cell.
    centred: bool,
    spacing: i32,
}

/// One thing the pen does for a part of a message.
#[derive(Debug, PartialEq)]
enum Stroke<'a> {
    Sign(&'a [u8]),
    Line,
}
/// Takes a message apart by the simpler rules of the pen: marks and
/// everything in angle brackets are left out.
fn strokes(text: &[u8]) -> Vec<Stroke<'_>> {
    let mut out = vec![];
    let mut at = 0;
    while at < text.len() {
        let size = match text[at] {
            b'$' | b'&' => 1,
            b'<' => {
                let mut end = at + 1;
                while text.get(end).is_some_and(|b| *b != b'>') {
                    end += if wide(text[end]) { 2 } else { 1 };
                }
                end += 1;
                end + usize::from(text.get(end) == Some(&b'\\')) - at
            }
            b'\\' => {
                out.push(Stroke::Line);
                1
            }
            b => {
                let size = match b {
                    b'@' if text.get(at + 1) == Some(&b'@') => 2,
                    b'@' => 1 + text[at + 1..].iter().take(6).take_while(|b| b.is_ascii_digit()).count(),
                    b if wide(b) => 2,
                    _ => 1,
                };
                out.push(Stroke::Sign(&text[at..(at + size).min(text.len())]));
                size
            }
        };
        at += size;
    }
    out
}

impl Player {
    fn pen_font(&self, id: i32) -> Option<Font> {
        self.fonts.list.get(&id).cloned()
    }
    /// Writes the bytes of the message between two places.
    fn pen_run(&mut self, h: &mut dyn HostServices, from: usize, to: usize) -> Answer<bool> {
        let Some(mut pen) = self.pen else { return Ok(false) };
        let message = self.text.now.message.clone();
        let to = to.min(message.len());
        let Some(font) = self.pen_font(pen.font).filter(|_| from < to) else { return Ok(false) };
        let library = h.font_library(self.client)?;
        let Some(surface) = self.stage.bitmap(pen.surface) else { return Ok(false) };
        for stroke in strokes(&message[from..to]) {
            match stroke {
                Stroke::Line => pen.at = [pen.start[0], pen.at[1] + font.height + font.spacing],
                Stroke::Sign(sign) => {
                    let text = decode(sign);
                    let centred = pen.centred && wide(sign[0]);
                    let wait = if centred {
                        (font.height - font.measure(library.as_ref(), &text)?.size[0]) >> 1
                    } else {
                        0
                    };
                    let at = [pen.at[0] + wait, pen.at[1]];
                    let end = font.draw(library.as_ref(), &mut self.fonts.glyphs, surface, at, &text, pen.alpha)?;
                    pen.at[0] += pen.spacing + if centred { font.height } else { end[0] - pen.at[0] };
                }
            }
        }
        self.pen = Some(pen);
        Ok(true)
    }
    fn pen_home(&mut self) {
        if let Some(pen) = &mut self.pen {
            pen.at = pen.start;
        }
    }
    /// Goes over `count` tags and stops from the start of the message, all of
    /// them with -1: 2 is its end, 1 a page, 3 a picture, 4 a size, 8 data.
    fn pen_seek(&mut self, h: &mut dyn HostServices, mut count: i32, draw: bool) -> Answer {
        self.text.cursor = 0;
        if draw && self.pen.is_none() || self.text.now.message.is_empty() {
            return Ok(-1);
        }
        self.pen_home();
        let code = loop {
            let Some(item) = self.text.next() else { return Ok(-1) };
            let code = match item {
                Item::End => 2,
                Item::Page => 1,
                Item::Picture => 3,
                Item::Size => 4,
                Item::Data => 8,
                Item::Glyph(_) | Item::Line | Item::Wait(_) => continue,
            };
            if code <= 2 {
                self.mark_read();
                break code;
            }
            if count == 0 {
                break code;
            }
            count -= 1;
        };
        if draw {
            self.pen_run(h, 0, self.text.cursor)?;
        }
        Ok(code)
    }
    fn pen_step(&mut self) -> Option<i32> {
        let code = match self.text.next()? {
            Item::Glyph(_) | Item::Line => 0,
            Item::Wait(kind) => kind.into(),
            Item::Page => 4,
            Item::End => 5,
            Item::Picture => 6,
            Item::Size => 7,
            Item::Data => 8,
        };
        if matches!(code, 3..=5) {
            self.mark_read();
        }
        Some(code)
    }
    /// Writes a text of its own: 1 nowhere to write, 2 no text.
    fn pen_text(&mut self, h: &mut dyn HostServices, text: Option<Vec<u8>>, a: &[i32]) -> Answer {
        let kind = a[3] & 255;
        let (font, surface) = (if kind == 0xFF { 0 } else { a[4] }, a[2]);
        let target = if surface == 0 { 0 } else { self.widget_surface(surface) };
        if surface != 0 && !self.stage.surfaces.contains_key(&target) {
            return Ok(-1);
        }
        if font != 0 && !self.fonts.list.contains_key(&font) {
            return Ok(-2);
        }
        let target = if target == 0 { self.pen.map_or(0, |pen| pen.surface) } else { target };
        let font = if font == 0 { self.pen.map_or(0, |pen| pen.font) } else { font };
        let alpha = if kind == 0xFF { self.pen.is_some_and(|pen| pen.alpha) } else { kind != 0 };
        let Some(font) = self.pen_font(font) else { return Ok(1) };
        let library = h.font_library(self.client)?;
        let Some(surface) = self.stage.bitmap(target) else { return Ok(1) };
        let Some(text) = text else { return Ok(2) };
        font.draw(library.as_ref(), &mut self.fonts.glyphs, surface, [a[0], a[1]], &decode(&text), alpha)?;
        Ok(0)
    }

    /// Native functions 0x1CC, 0x1D0, 0x1D2 to 0x1D6, 0x1F2 and 0x1F3.
    pub fn pen_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let one = a[0];
        match id {
            0x1CC => {
                self.text.limit = (one & 255) as usize;
                self.text.log.clear();
                self.text.place = 0;
                Ok(0)
            }
            0x1D0 => {
                let surface = self.widget_surface(one);
                if !self.stage.surfaces.contains_key(&surface) {
                    return Ok(1);
                }
                if !self.fonts.list.contains_key(&a[4]) {
                    return Ok(2);
                }
                let at = [a[2], a[3]];
                let (alpha, centred) = (a[5] & 255 != 0, a[6] & 255 != 0);
                self.pen = Some(Pen { surface, start: at, at, font: a[4], alpha, centred, spacing: a[7] });
                Ok(0)
            }
            0x1D2 => {
                let name = self.text.name(a[2].max(0) as usize).map(<[u8]>::to_vec);
                self.pen_text(h, name, &[a[0], a[1], a[3], a[4], a[5]])
            }
            0x1D3 => {
                if self.pen.is_none() || self.text.now.message.is_empty() {
                    return Ok(1);
                }
                let from = self.text.cursor;
                let Some(mut code) = self.pen_step() else { return Ok(-1) };
                if code != 0 {
                    if matches!(code, 4 | 5) {
                        self.pen_home();
                    }
                    return Ok(code);
                }
                // Goes on to the next stop.
                while one & 255 != 0 && code == 0 {
                    let Some(next) = self.pen_step() else {
                        code = -1;
                        break;
                    };
                    code = next;
                }
                self.pen_run(h, from, self.text.cursor)?;
                Ok(code)
            }
            0x1D4 => Ok(i32::from(self.pen_seek(h, -1, true)? >= 0)),
            0x1D5 => self.pen_seek(h, one, a[1] & 255 != 0),
            0x1D6 => {
                self.pen_home();
                Ok(self.pen_run(h, 0, self.text.cursor)?.into())
            }
            0x1F2 => {
                let text = usize::try_from(one).ok().and_then(|n| self.text.choices.get(n)).cloned();
                self.pen_text(h, text, &a[1..6])
            }
            0x1F3 => {
                if self.text.choices.is_empty() {
                    return Ok(2);
                }
                let text = usize::try_from(one).ok().and_then(|n| self.text.choices.get(n)).cloned();
                let Some(text) = text else { return Ok(1) };
                if given(a[2]).is_some_and(|room| room <= text.len() as i32) {
                    return Ok(3);
                }
                self.machine.memory.set_raw(a[1], &text)?;
                Ok(0)
            }
            _ => Err(unhandled(id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_tags_are_left_out() {
        let sign = |text| Stroke::Sign(text);
        assert_eq!(
            strokes(b"a<\"x.elg\">\\b$\\<4>@12@@\x82\xa0&"),
            [sign(b"a"), sign(b"b"), Stroke::Line, sign(b"@12"), sign(b"@@"), sign(b"\x82\xa0")]
        );
    }
}
