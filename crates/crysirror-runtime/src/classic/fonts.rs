// SPDX-License-Identifier: MPL-2.0
//! Fonts as programs ask Windows for them, over the shared font library.
use super::sheet::{Art, overlap};
use crysirror_core::service::{FontLibrary, TextMeasurement};
use serde_json::{Value as Json, json};
use std::{collections::HashMap, sync::Arc};

/// Ascent of the MS Gothic and MS Mincho families over their em. Their cell is
/// their em.
const ASCENT: f32 = 0.859;
/// About how wide kana are in the proportional MS faces, which most scripts
/// are laid out for. Their table of widths is part of those fonts, so a face
/// that stands in for them only comes near.
const KANA: f32 = 0.8125;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub points: i32,
    /// Dots of an inch in the third generation, or nothing for what Windows
    /// makes of the size.
    pub dpi: i32,
    pub bold: bool,
    pub italic: bool,
    pub colour: [u8; 3],
}

#[derive(Clone, Debug)]
struct Face {
    alias: String,
    /// Size for the engine's glyphs over the em.
    scale: f32,
    ascent: f32,
    cell: f32,
    stands_in: bool,
    proportional: bool,
}

/// One drawn character: its place from the left of its line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter {
    pub c: char,
    pub x: i32,
    /// Top of its cell.
    pub y: i32,
    pub style: Style,
}

pub struct Fonts {
    library: Option<Arc<dyn FontLibrary>>,
    text: Option<Arc<dyn TextMeasurement>>,
    faces: HashMap<String, Face>,
    advances: HashMap<(String, char), f32>,
    /// Left and right edge of what is drawn, over the em.
    inks: HashMap<(String, char), [f32; 2]>,
}

fn folded(name: &str) -> String {
    let wide = |c: char| match c {
        '\u{3000}' => ' ',
        '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    };
    name.chars().map(wide).collect::<String>().trim().to_lowercase()
}

impl Fonts {
    pub fn new(library: Option<Arc<dyn FontLibrary>>, text: Option<Arc<dyn TextMeasurement>>) -> Self {
        Self { library, text, faces: HashMap::new(), advances: HashMap::new(), inks: HashMap::new() }
    }
    fn face(&mut self, name: &str) -> &Face {
        if !self.faces.contains_key(name) {
            let face = self.make(name);
            self.faces.insert(name.to_owned(), face);
        }
        &self.faces[name]
    }
    fn make(&self, name: &str) -> Face {
        let library = self.library.as_deref();
        let own = library.and_then(|l| l.resolve_alias(name.trim_start_matches('@')).ok().flatten());
        let stands_in = own.is_none();
        let alias = own.unwrap_or_else(|| "default".into());
        let folded = folded(name);
        let metrics = library.and_then(|l| l.outline_em_metrics(&alias, 100.0).ok());
        let scale = library.and_then(|l| l.line_height_for_em(&alias, 100.0).ok()).map_or(1.0, |size| size / 100.0);
        let (ascent, cell) = match metrics {
            Some(m) if !stands_in => (m.cell_ascent / 100.0, (m.cell_ascent + m.cell_descent.abs()) / 100.0),
            _ => (ASCENT, 1.0),
        };
        let proportional = !["ms ゴシック", "ms 明朝", "ms gothic", "ms mincho"].contains(&folded.as_str());
        Face { alias, scale, ascent, cell, stands_in, proportional }
    }
    /// Pixels of an em at 96 dots an inch.
    fn em(style: Style) -> i32 {
        let points = style.points.clamp(1, 1000);
        // Windows rounds, but a program that knows the dots itself does not.
        if style.dpi > 0 { (points * style.dpi.min(1000) / 72).max(1) } else { ((points * 96 + 36) / 72).max(1) }
    }
    pub fn height(&mut self, name: &str, style: Style) -> i32 {
        (self.face(name).cell * Self::em(style) as f32).round() as i32
    }
    /// What a character advances, how much narrower it is drawn, and how far
    /// it moves to the left, all over the em.
    fn fit(&mut self, name: &str, c: char) -> (f32, f32, f32) {
        let face = self.face(name).clone();
        let key = (face.alias.clone(), c);
        let own = match self.advances.get(&key) {
            Some(own) => *own,
            None => {
                const SIZE: f32 = 64.0;
                let extent = self.text.as_ref().and_then(|t| {
                    t.measure_simple(&face.alias, SIZE * face.scale, c.encode_utf8(&mut [0; 4])).ok()
                });
                let narrow = c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c);
                let own = extent.map_or(if narrow { 0.5 } else { 1.0 }, |e| e.advance / SIZE);
                self.advances.insert(key, own);
                own
            }
        };
        if !face.stands_in {
            return (own, 1.0, 0.0);
        }
        let narrow = c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c);
        let to = |want: f32| (want, if own > want { want / own } else { 1.0 }, 0.0);
        match c {
            _ if !face.proportional => to(if narrow { 0.5 } else { 1.0 }),
            _ if narrow => (own, 1.0, 0.0),
            '、' | '。' | '，' | '．' | '」' | '』' | '）' => (0.5, 1.0, 0.0),
            '「' | '『' | '（' => (0.5, 1.0, 0.5),
            '\u{3041}'..='\u{30fa}' | 'ー' => to(KANA),
            _ => to(1.0),
        }
    }
    pub fn width(&mut self, name: &str, style: Style, text: &str) -> i32 {
        text.chars().map(|c| self.advance(name, style, c)).sum()
    }
    pub fn advance(&mut self, name: &str, style: Style, c: char) -> i32 {
        (self.fit(name, c).0 * Self::em(style) as f32).round() as i32
    }
    /// Where the drawn part of a character begins, from the place of its
    /// [`Letter`], and how wide it is, for programs that set the boxes of
    /// glyphs side by side. Nothing for one that draws nothing.
    pub fn ink(&mut self, name: &str, style: Style, c: char) -> Option<(i32, i32)> {
        let (_, stretch, left) = self.fit(name, c);
        let face = self.face(name).clone();
        let key = (face.alias.clone(), c);
        let own = match self.inks.get(&key) {
            Some(own) => *own,
            None => {
                const SIZE: f32 = 128.0;
                let bounds = self.text.as_ref().and_then(|t| {
                    let text = c.encode_utf8(&mut [0; 4]).to_owned();
                    t.ink_bounds_simple(&face.alias, SIZE * face.scale, &text, false, false, false).ok()
                });
                let own = bounds.map_or([0.0, 0.9], |b| [b[0] as f32 / SIZE, b[2] as f32 / SIZE]);
                self.inks.insert(key, own);
                own
            }
        };
        if own[1] <= own[0] {
            return None;
        }
        let em = Self::em(style) as f32;
        let edge = |own: f32| (own * stretch - left) * em;
        let from = edge(own[0]).floor() as i32;
        Some((from, edge(own[1]).ceil() as i32 - from))
    }
    /// A run of text as letters from a place on.
    pub fn letters(&mut self, name: &str, style: Style, text: &str, [mut x, y]: [i32; 2]) -> Vec<Letter> {
        let mut out = vec![];
        for c in text.chars() {
            out.push(Letter { c, x, y, style });
            x += self.advance(name, style, c);
        }
        out
    }

    /// Letters as one drawing in an area they are cut to, with a shadow where
    /// the program draws the text twice.
    pub fn draw(&mut self, name: &str, letters: &[Letter], area: [i32; 4], shadow: Option<[u8; 3]>) -> Option<Art> {
        let mut glyphs = vec![];
        // The part of the area that the letters take.
        let reach = |letter: &Letter| (Self::em(letter.style) * 3 / 2 + 4, Self::em(letter.style) / 2 + 4);
        let from = letters.iter().fold([i32::MAX; 2], |at, l| [at[0].min(l.x - reach(l).1), at[1].min(l.y - 4)]);
        let to = letters.iter().fold([i32::MIN; 2], |at, l| [at[0].max(l.x + reach(l).0), at[1].max(l.y + reach(l).0)]);
        if letters.is_empty() {
            return None;
        }
        let area = overlap(area, [from[0], from[1], to[0] - from[0], to[1] - from[1]])?;
        for letter in letters.iter().filter(|l| !l.c.is_whitespace() && !l.c.is_control()) {
            let (_, stretch, left) = self.fit(name, letter.c);
            let face = self.face(name);
            let em = Self::em(letter.style) as f32;
            let [r, g, b] = letter.style.colour;
            let mut style = json!({"bold": letter.style.bold, "italic": letter.style.italic});
            if let Some([r, g, b]) = shadow {
                let by = (letter.style.points / 24 + 1).min(4);
                style["shadow"] = json!({"offset": [by, by], "color": [r, g, b, 255]});
            }
            let mut glyph = json!({
                "character": letter.c,
                "baseline": [
                    (letter.x - area[0]) as f32 - left * em,
                    (letter.y - area[1]) as f32 + (face.ascent * em).round(),
                ],
                "size": em * face.scale,
                "color": [r, g, b, 255],
                "style": style,
            });
            if stretch < 0.995 {
                glyph["horizontal_scale"] = json!(stretch);
            }
            glyphs.push(glyph);
        }
        if glyphs.is_empty() {
            return None;
        }
        let paint = json!({
            "kind": "glyph_run", "font": self.face(name).alias, "size": 16.0,
            "color": [0, 0, 0, 255], "glyphs": Json::Array(glyphs),
        });
        Some(Art::new(area, paint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_points() {
        let mut fonts = Fonts::new(None, None);
        let style = Style { points: 12, ..Style::default() };
        assert_eq!((fonts.height("ＭＳ ゴシック", style), fonts.width("ＭＳ ゴシック", style, "あa")), (16, 24));
        assert_eq!(fonts.width("ＭＳ Ｐゴシック", style, "漢あ「"), 16 + 13 + 8);
    }
}
