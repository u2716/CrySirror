// SPDX-License-Identifier: MPL-2.0
//! Fonts as the scripts set them up, and text drawn into bitmaps.
//!
//! Outlines come from the shared font library. Steps, line height, edges and
//! the colour ramp follow the original, whose Gothic face is half and full
//! width; a wider replacement glyph is narrowed to its step.
use crate::{
    player::{Answer, Args, Player, unhandled},
    surface::{Kernel, Mapping, Place, Rect, Surface},
};
use anyhow::{Context, Result};
use crysirror_core::service::{FontLibrary, HostServices};
use std::{collections::BTreeMap, sync::Arc};

/// The engine's font, which stands in for the faces of Windows.
const ALIAS: &str = "default";
/// Of the em, above the baseline in MS Gothic.
const ASCENT: f64 = 0.859375;
/// Faces the scripts may choose from.
pub(crate) const FACES: [&str; 1] = ["ＭＳ ゴシック"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shade {
    None,
    Shadow([i32; 2]),
    Edge,
}

#[derive(Clone, Debug)]
pub(crate) struct Font {
    /// Drawn by the player itself, not by Windows.
    pub own: bool,
    pub face: String,
    pub height: i32,
    /// Tenths of a degree, counter-clockwise.
    pub angle: i32,
    pub bold: bool,
    pub italic: bool,
    /// 0 has hard edges, 1 and 2 more and more levels.
    pub quality: u8,
    pub colour: [u8; 3],
    pub shade: Shade,
    pub shade_colour: [u8; 3],
    /// Added between lines.
    pub spacing: i32,
    /// Top and bottom colour of a line.
    pub ramp: Option<[[u8; 3]; 2]>,
    /// Strength and width of an edge.
    pub edge: [i32; 2],
}

/// The fonts scripts have made, and the glyphs drawn so far.
#[derive(Default)]
pub(crate) struct Fonts {
    pub list: BTreeMap<i32, Font>,
    /// Used where a script names no font.
    pub usual: i32,
    pub glyphs: Glyphs,
    /// Memory that holds the face names for scripts.
    names: Vec<u32>,
    flags: [i32; 5],
}

impl Player {
    fn font(&mut self, id: i32) -> Option<&mut Font> {
        let id = if id == 0 { self.fonts.usual } else { id };
        self.fonts.list.get_mut(&id)
    }
    /// Draws text with a font into a bitmap. 0 when it was drawn.
    pub fn write(&mut self, h: &mut dyn HostServices, to: i32, at: [i32; 2], text: i32, font: i32, alpha: bool) -> Answer {
        let text = self.text(text)?;
        if text.is_empty() {
            return Ok(1);
        }
        let Some(font) = self.font(font).cloned() else { return Ok(2) };
        let library = h.font_library(self.client)?;
        let glyphs = &mut self.fonts.glyphs;
        let Some(to) = self.stage.bitmap(to) else { return Ok(-1) };
        font.draw(library.as_ref(), glyphs, to, at, &text, alpha)?;
        Ok(0)
    }

    /// Native functions 0xA2 to 0xC4 and 0xE8.
    pub fn font_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let missing = |yes: i32, no: i32, found: bool| Ok(if found { yes } else { no });
        match id {
            0xA2 => {
                self.fonts.list.clear();
                Ok(0)
            }
            0xA3 | 0xA4 => {
                let font = Font::new(&self.text(a[0])?, a[1], id == 0xA4);
                let handle = self.handle();
                self.fonts.list.insert(handle, font);
                Ok(handle)
            }
            0xA5 => {
                let handle = self.machine.memory.get(a[0] as u32)?;
                if self.fonts.list.remove(&handle).is_none() {
                    return Ok(1);
                }
                self.set(a[0], 0)?;
                Ok(0)
            }
            0xA6 => {
                if a[0] != 0 {
                    self.fonts.usual = a[0];
                }
                missing(1, 0, a[0] != 0)
            }
            0xB7 | 0xB8 => {
                let text = self.text(a[1])?;
                let Some(font) = self.fonts.list.get(&a[0]) else { return Ok(-1) };
                let extent = font.measure(h.font_library(self.client)?.as_ref(), &text)?;
                let values = [extent.size[0], extent.size[1], extent.at[0], extent.at[1]];
                for (at, value) in a[2..6].iter().zip(values) {
                    self.set(*at, value)?;
                }
                Ok(extent.lines)
            }
            0xBA..=0xBC => self.write(h, a[0], [a[1], a[2]], a[3], a[4], id == 0xBC),
            0xBD => Ok(FACES.len() as i32),
            0xBE | 0xBF => {
                let name = FACES.get(a[0] as usize);
                if id == 0xBE {
                    self.machine.memory.set_text(a[1], name.unwrap_or(&""))?;
                    return missing(1, 0, name.is_some());
                }
                if self.fonts.names.is_empty() {
                    for name in FACES {
                        let mut bytes = crate::memory::encode(name).into_owned();
                        bytes.push(0);
                        self.fonts.names.push(self.machine.memory.store(&bytes)?);
                    }
                }
                Ok(self.fonts.names.get(a[0] as usize).map_or(0, |at| *at as i32))
            }
            // How the text cache behaves; nothing here shows.
            0xC0 | 0xC2..=0xC4 => {
                self.fonts.flags[(id - 0xC0) as usize] = a[0];
                Ok(0)
            }
            0xC1 => Ok(self.fonts.flags[0]),
            0xE8 => {
                let text = self.text(a[0])?;
                let Some(font) = self.font(a[1]).cloned() else { return Ok(0) };
                let library = h.font_library(self.client)?;
                let extent = font.measure(library.as_ref(), &text)?;
                let Some(mut surface) = Surface::new(extent.size[0], extent.size[1], 32) else { return Ok(0) };
                surface.alpha = true;
                let at = extent.at.map(|n| -n);
                font.draw(library.as_ref(), &mut self.fonts.glyphs, &mut surface, at, &text, true)?;
                Ok(self.add_surface(surface))
            }
            _ => {
                let text = if id == 0xA7 { self.text(a[1])? } else { String::new() };
                let gone = if matches!(id, 0xAB..=0xB0 | 0xB3 | 0xB6) { 0 } else { -1 };
                let Some(font) = self.fonts.list.get_mut(&a[0]) else { return Ok(gone) };
                let colour = [a[1] as u8, a[2] as u8, a[3] as u8];
                match id {
                    0xA7 => font.face = text,
                    0xA8 => font.height = a[1].abs().clamp(1, 400),
                    0xA9 => (font.bold, font.italic) = (a[1] & 255 != 0, a[2] & 255 != 0),
                    0xAA => font.angle = a[1].rem_euclid(3600),
                    0xAB => font.quality = a[1] as u8,
                    0xAC => font.colour = colour,
                    0xAD => {
                        font.shade = match a[1] & 255 {
                            0 => Shade::None,
                            1 => Shade::Shadow([a[2], a[3]]),
                            _ => Shade::Edge,
                        }
                    }
                    0xAE => font.shade_colour = colour,
                    0xB0 => font.spacing = a[1],
                    0xB1 | 0xB2 => return Ok(if font.own { -2 } else { 0 }),
                    0xB3 => {}
                    0xB5 if !font.own => return Ok(-2),
                    0xB5 => {
                        let [from, to] = [a[2], a[3]].map(crate::surface::rgba);
                        let ends = [[from[0], from[1], from[2]], [to[0], to[1], to[2]]];
                        font.ramp = (a[1] & 255 != 0).then_some(ends);
                    }
                    0xB6 => font.edge = [a[1], a[2].abs()],
                    _ => return Err(unhandled(id)),
                }
                missing(1, 0, matches!(id, 0xAB..=0xB0 | 0xB3 | 0xB6))
            }
        }
    }
}

/// One character ready to be drawn, relative to the pen at the line's top.
pub(crate) struct Glyph {
    at: [i32; 2],
    size: [i32; 2],
    cover: Vec<u8>,
}

/// What text covers: its size, where it starts and how many lines it has.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Extent {
    pub size: [i32; 2],
    pub at: [i32; 2],
    pub lines: i32,
}

type Key = (char, i32, bool, bool, bool, u8, Option<[i32; 2]>);

#[derive(Default)]
pub(crate) struct Glyphs {
    ready: BTreeMap<Key, Arc<Glyph>>,
}

/// Rounded distance the original edge kernel works with.
fn reach(x: i32, y: i32) -> i32 {
    let (x, y) = (x.abs(), y.abs());
    let (low, high) = (x.min(y), x.max(y));
    let low = low + (low >> 1);
    (low >> 6) - (high >> 7) - (high >> 5) + high + (low >> 2)
}

/// Splits text into characters to draw; `\n` starts a line, `@` a sign of the
/// player's own set, which no font here has.
pub(crate) fn characters(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut rest = text.chars().peekable();
    std::iter::from_fn(move || {
        loop {
            let c = rest.next()?;
            if c != '@' {
                return Some(c);
            }
            if rest.next_if_eq(&'@').is_some() {
                return Some('@');
            }
            for _ in 0..7 {
                if rest.next_if(char::is_ascii_digit).is_none() {
                    break;
                }
            }
        }
    })
}

impl Font {
    pub fn new(face: &str, height: i32, own: bool) -> Self {
        Self {
            own,
            face: face.into(),
            height: height.abs().clamp(1, 400),
            angle: 0,
            bold: false,
            italic: false,
            quality: 2,
            colour: [255; 3],
            shade: Shade::None,
            shade_colour: [0; 3],
            spacing: 0,
            ramp: None,
            edge: [1024, 2],
        }
    }
    fn proportional(&self) -> bool {
        self.face.contains(['Ｐ', 'P'])
    }
    fn library_size(&self, library: &dyn FontLibrary) -> Result<f32> {
        Ok(library.line_height_for_em(ALIAS, self.height as f32)?)
    }
    /// How far the pen moves.
    pub fn step(&self, library: &dyn FontLibrary, c: char) -> Result<i32> {
        let narrow = c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c);
        let step = if self.proportional() {
            let id = library.glyph_id(ALIAS, c)?;
            library.glyph_advances(ALIAS, self.library_size(library)?, id)?[0].round() as i32
        } else if narrow {
            (self.height + 1) / 2
        } else {
            self.height
        };
        Ok(if self.bold { step + step / 50 + 1 } else { step })
    }

    /// Size of text with its shade.
    pub fn measure(&self, library: &dyn FontLibrary, text: &str) -> Result<Extent> {
        let (mut width, mut line) = (0, 0);
        let mut lines = 1;
        for c in characters(text) {
            if c == '\n' {
                width = width.max(line);
                (line, lines) = (0, lines + 1);
            } else {
                line += self.step(library, c)?;
            }
        }
        let mut out = Extent {
            size: [width.max(line), self.height + (lines - 1) * (self.height + self.spacing)],
            at: [0; 2],
            lines,
        };
        if self.italic {
            out.size[0] += self.height / 3;
        }
        for i in 0..2 {
            match self.shade {
                Shade::None => {}
                Shade::Shadow(shift) => {
                    out.size[i] += shift[i].abs();
                    out.at[i] = shift[i].min(0);
                }
                Shade::Edge => {
                    out.size[i] += 2 * self.edge[1];
                    out.at[i] = -self.edge[1];
                }
            }
        }
        Ok(out)
    }

    fn glyph(&self, library: &dyn FontLibrary, glyphs: &mut Glyphs, c: char, edge: bool) -> Result<Arc<Glyph>> {
        let edge = edge.then_some(self.edge);
        let key = (c, self.height, self.bold, self.italic, self.proportional(), self.quality, edge);
        if let Some(glyph) = glyphs.ready.get(&key) {
            return Ok(glyph.clone());
        }
        let size = self.library_size(library)?;
        let id = library.glyph_id(ALIAS, c)?;
        let cell = library.glyph_cell(ALIAS, size, id).with_context(|| format!("glyph {c}"))?;
        let step = self.step(library, c)? - i32::from(self.bold);
        let advance = library.glyph_advances(ALIAS, size, id)?[0];
        let (w, h) = (cell.width as usize, cell.height as usize);
        let level = |value: f32| -> u8 {
            let value = value.clamp(0.0, 1.0);
            match self.quality {
                0 => if value >= 0.5 { 255 } else { 0 },
                1 => ((value * 16.0).round() * 16.0).min(255.0) as u8,
                _ => (value * 255.0).round() as u8,
            }
        };
        // Columns are gathered again when the glyph is wider than its step.
        let scale = if advance > step as f32 { step as f32 / advance } else { 1.0 };
        let left = cell.origin[0] as f32 * scale;
        let left = if scale < 1.0 { left } else { left + ((step as f32 - advance) / 2.0).floor() };
        let columns = (w as f32 * scale).ceil() as usize;
        let lean = |y: usize| if self.italic { (h - 1 - y) / 4 } else { 0 };
        let extra = lean(0) + usize::from(self.bold);
        let (tw, th) = (columns + extra, h);
        let mut cover = vec![0u8; tw * th];
        for y in 0..h {
            for x in 0..columns {
                let (from, to) = (x as f32 / scale, ((x + 1) as f32 / scale).min(w as f32));
                let mut sum = 0.0;
                let mut at = from;
                while at < to - 1e-4 {
                    let next = (at.floor() + 1.0).min(to);
                    sum += cell.coverage[y * w + at as usize] * (next - at);
                    at = next;
                }
                let value = level(sum * scale);
                let at = y * tw + x + lean(y);
                cover[at] = cover[at].max(value);
                if self.bold {
                    cover[at + 1] = cover[at + 1].max(value);
                }
            }
        }
        let top = (f64::from(self.height) * ASCENT).round() as i32 + cell.origin[1];
        let mut glyph = Glyph { at: [left.round() as i32, top], size: [tw as i32, th as i32], cover };
        if let Some([strength, width]) = edge {
            glyph = glyph.edge(strength, width.clamp(0, 16));
        }
        if glyphs.ready.len() >= 8192 {
            glyphs.ready.clear();
        }
        let glyph = Arc::new(glyph);
        glyphs.ready.insert(key, glyph.clone());
        Ok(glyph)
    }

    /// Draws text; the colours go over the bitmap, and its alpha takes part
    /// when `alpha` is set. Returns the pen after the last character.
    pub fn draw(&self, library: &dyn FontLibrary, glyphs: &mut Glyphs, to: &mut Surface, at: [i32; 2], text: &str, alpha: bool) -> Result<[i32; 2]> {
        if self.angle != 0 || self.face.starts_with('@') {
            return self.draw_turned(library, glyphs, to, at, text, alpha);
        }
        let mut pen = at;
        for c in characters(text) {
            if c == '\n' {
                pen = [at[0], pen[1] + self.height + self.spacing];
                continue;
            }
            let glyph = self.glyph(library, glyphs, c, false)?;
            match self.shade {
                Shade::None => {}
                Shade::Shadow([x, y]) => {
                    glyph.stamp(to, [pen[0] + x, pen[1] + y], alpha, |_| self.shade_colour);
                }
                Shade::Edge => {
                    let edge = self.glyph(library, glyphs, c, true)?;
                    edge.stamp(to, pen, alpha, |_| self.shade_colour);
                }
            }
            glyph.stamp(to, pen, alpha, |y| self.line_colour(y));
            pen[0] += self.step(library, c)?;
        }
        Ok(pen)
    }

    /// Draws text along the font's angle. Wide characters of a face that
    /// starts with `@` lie on their left side, so that they stand upright in
    /// a column of text that runs down.
    fn draw_turned(&self, library: &dyn FontLibrary, glyphs: &mut Glyphs, to: &mut Surface, at: [i32; 2], text: &str, alpha: bool) -> Result<[i32; 2]> {
        let lying = self.face.starts_with('@');
        let flat = Self { angle: 0, face: self.face.trim_start_matches('@').into(), ..self.clone() };
        let room = self.height + 2 * self.edge[1];
        let size = flat.measure(library, text)?.size;
        let mut line = Surface::new(size[0] + 2 * room, size[1] + 2 * room, 32).context("size of turned text")?;
        line.alpha = true;
        let mut pen = [room; 2];
        for c in characters(text) {
            if c == '\n' {
                pen = [room, pen[1] + self.height + self.spacing];
                continue;
            }
            let step = self.step(library, c)?;
            let narrow = c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c);
            if lying && !narrow {
                let side = 3 * self.height;
                let mut cell = Surface::new(side, side, 32).context("size of a turned character")?;
                cell.alpha = true;
                flat.draw(library, glyphs, &mut cell, [self.height; 2], c.encode_utf8(&mut [0; 4]), true)?;
                for y in 0..side {
                    for x in 0..side {
                        let s = cell.sample(x, y);
                        if s.byte != 0 {
                            let place = [pen[0] + y - self.height, pen[1] + 2 * self.height - 1 - x];
                            line.put(place[0], place[1], s.colour);
                        }
                    }
                }
            } else {
                flat.draw(library, glyphs, &mut line, pen, c.encode_utf8(&mut [0; 4]), true)?;
            }
            pen[0] += step;
        }
        let kernel = Kernel::Mode { mode: if alpha { 3 } else { 1 }, opacity: 255, hold_alpha: false };
        let long = pen[0] - room;
        if self.angle % 900 != 0 {
            let angle = (f64::from(self.angle) * 512.0 / 3600.0).round() as i32;
            let map = Mapping::turned(at.map(f64::from), [f64::from(room); 2], angle, 1.0).context("angle of text")?;
            to.warp(&line, line.bounds(), to.bounds(), |x, y| Some(map.at(x, y)), true, kernel);
            let (sin, cos) = crate::surface::turn(angle);
            return Ok([at[0] + (f64::from(long) * cos).round() as i32, at[1] - (f64::from(long) * sin).round() as i32]);
        }
        let quarter = self.angle / 900;
        let (w, h) = (line.width, line.height);
        let (tw, th) = if quarter % 2 == 0 { (w, h) } else { (h, w) };
        let mut turned = Surface::new(tw, th, 32).context("size of turned text")?;
        turned.alpha = true;
        for y in 0..h {
            for x in 0..w {
                let [tx, ty] = match quarter {
                    0 => [x, y],
                    1 => [y, w - 1 - x],
                    2 => [w - 1 - x, h - 1 - y],
                    _ => [h - 1 - y, x],
                };
                turned.put(tx, ty, line.sample(x, y).colour);
            }
        }
        let ([left, top], end) = match quarter {
            0 => ([at[0] - room, at[1] - room], [at[0] + long, at[1]]),
            1 => ([at[0] - room, at[1] + room - w], [at[0], at[1] - long]),
            2 => ([at[0] + room - w, at[1] + room - h], [at[0] - long, at[1]]),
            _ => ([at[0] + room - h, at[1] - room], [at[0], at[1] + long]),
        };
        to.draw(&turned, Place { at: [left, top], ..Place::default() }, kernel);
        Ok(end)
    }

    /// Colour of a row of a line.
    fn line_colour(&self, y: i32) -> [u8; 3] {
        let Some([from, to]) = self.ramp else { return self.colour };
        let last = (self.height - 1).max(1);
        let y = y.clamp(0, last);
        std::array::from_fn(|i| {
            let (a, b) = (i32::from(from[i]), i32::from(to[i]));
            (a + (b - a) * y / last) as u8
        })
    }
}

impl Glyph {
    fn edge(&self, strength: i32, width: i32) -> Self {
        let size = self.size.map(|n| n + 2 * width);
        let mut sums = vec![0i64; (size[0] * size[1]) as usize];
        let mut total = 0;
        for dy in -width..=width {
            for dx in -width..=width {
                let far = reach(dx, dy);
                if far > width {
                    continue;
                }
                let weight = i64::from(width - far + 1);
                total += weight;
                for y in 0..self.size[1] {
                    for x in 0..self.size[0] {
                        let value = i64::from(self.cover[(y * self.size[0] + x) as usize]);
                        sums[((y + dy + width) * size[0] + x + dx + width) as usize] += weight * value;
                    }
                }
            }
        }
        let factor = 0x10000 / total.max(1);
        let cover = sums
            .into_iter()
            .map(|sum| ((sum * factor * i64::from(strength)) >> 24).clamp(0, 255) as u8)
            .collect();
        Self { at: self.at.map(|n| n - width), size, cover }
    }

    fn stamp(&self, to: &mut Surface, pen: [i32; 2], alpha: bool, colour: impl Fn(i32) -> [u8; 3]) {
        let [w, h] = self.size;
        let at = [pen[0] + self.at[0], pen[1] + self.at[1]];
        let area = Rect::new(at[0], at[1], at[0] + w, at[1] + h).cut(to.bounds());
        if area.empty() {
            return;
        }
        if to.depth() == 8 {
            for y in area.top..area.bottom {
                for x in area.left..area.right {
                    let cover = i32::from(self.cover[((y - at[1]) * w + x - at[0]) as usize]);
                    let ink = i32::from(colour(y - pen[1])[0]);
                    to.each_byte(Some(Rect::new(x, y, x + 1, y + 1)), |old| {
                        (i32::from(old) + (ink - i32::from(old)) * cover / 255) as u8
                    });
                }
            }
            return;
        }
        let Some(mut stamp) = Surface::new(w, h, 32) else { return };
        for y in 0..h {
            let [r, g, b] = colour(y + self.at[1]);
            for x in 0..w {
                let cover = self.cover[(y * w + x) as usize];
                stamp.put(x, y, [r, g, b, cover]);
            }
        }
        let kernel = Kernel::Mode { mode: if alpha { 3 } else { 2 }, opacity: 255, hold_alpha: !alpha };
        to.draw(&stamp, Place { at, ..Place::default() }, kernel);
    }
}
