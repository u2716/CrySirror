// SPDX-License-Identifier: MPL-2.0
//! Letters of the message window, of text sprites and of the log.
use crate::value::{decode, lead};
use crysirror_core::service::TextMeasurement;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// Part of the em above the baseline in the games' own faces.
const ASCENT: f64 = 0.859;

/// What a line break is written as in texts kept for later.
pub(crate) const BREAK: u8 = 0x0c;
/// Half a letter of space, likewise.
pub(crate) const BLANK: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Glyph {
    /// In the units of scripts.
    pub at: [f64; 2],
    pub size: f64,
    pub sign: char,
    /// Of a reading: how many letters come before it.
    pub ruby: Option<usize>,
}

/// How letters are drawn: the native bits, and the colours of their upper
/// end, their lower end and what lies around them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Style {
    pub bits: i32,
    pub colors: [i32; 3],
}
const BOLD: i32 = 1;
const SHADOW: i32 = 2;
const OUTLINE: i32 = 4;
const GRADIENT: i32 = 8;

/// The engine's font and what its half-width letters advance, in ems.
#[derive(Default)]
pub(crate) struct Pen {
    narrow: BTreeMap<char, f32>,
}

fn rgb(color: i32) -> [u8; 3] {
    let [blue, green, red, _] = color.to_le_bytes();
    [red, green, blue]
}

impl Pen {
    const FACE: &'static str = "default";
    pub fn new(text: Option<&dyn TextMeasurement>) -> Self {
        const SIZE: f32 = 64.0;
        let advance = |c: char| {
            let extent = text?.measure_simple(Self::FACE, SIZE, c.encode_utf8(&mut [0; 4])).ok()?;
            (extent.advance > 0.0).then_some((c, extent.advance / SIZE))
        };
        Self { narrow: ('!'..='~').chain('\u{ff61}'..='\u{ff9f}').filter_map(advance).collect() }
    }
    /// Layers of a text whose corner is `at`. `alpha` tells how far a letter
    /// has come, by its number. Sizes are in pixels from here on.
    pub fn draw(
        &self,
        glyphs: &[Glyph],
        at: [f64; 2],
        extent: [f64; 2],
        scale: f64,
        style: Style,
        alpha: impl Fn(usize) -> u8,
    ) -> Vec<Json> {
        let mut sizes: BTreeMap<u32, Vec<Json>> = BTreeMap::new();
        for (n, glyph) in glyphs.iter().enumerate() {
            let alpha = alpha(n);
            if alpha == 0 || glyph.sign.is_whitespace() {
                continue;
            }
            let size = (glyph.size * scale + 0.5).floor().max(1.0);
            let around = f64::from(style.bits >> 2 & 1);
            let corner = glyph.at.map(|n| (n * scale + around).round());
            let baseline = [corner[0], corner[1] + (size * ASCENT).round()];
            let mut one = json!({"character": glyph.sign, "baseline": baseline});
            if let Some(em) = self.narrow.get(&glyph.sign) {
                let cell = ((size / 2.0) as u16).max(1);
                one["cell_width"] = json!(cell);
                let stretch = f64::from(cell) / (f64::from(*em) * size);
                if stretch < 0.99 {
                    one["horizontal_scale"] = json!(stretch as f32);
                }
            }
            let [r, g, b] = rgb(style.colors[0]);
            one["color"] = json!([r, g, b, alpha]);
            let mut drawn = json!({"bold": style.bits & BOLD != 0});
            let [r, g, b] = rgb(style.colors[2]);
            if style.bits & SHADOW != 0 {
                // One further out when it lies under an outline.
                drawn["shadow"] = json!({"offset": [2.0, 2.0], "color": [r, g, b, alpha]});
            }
            if style.bits & OUTLINE != 0 {
                drawn["outline"] = json!({"kernel": "square", "radius": 1, "color": [r, g, b, alpha]});
            }
            if style.bits & GRADIENT != 0 && glyph.ruby.is_none() && style.colors[0] != style.colors[1] {
                let colors = [rgb(style.colors[0]), rgb(style.colors[1])];
                drawn["gradient"] = json!({"axis": "vertical", "colors": colors, "cell_size": size as u16});
            }
            one["style"] = drawn;
            sizes.entry(size as u32).or_default().push(one);
        }
        let rect = [at[0], at[1], extent[0], extent[1]].map(|n| (n * scale).round());
        let run = |(size, glyphs)| {
            json!({"rect": rect, "paint": {
                "kind": "glyph_run", "font": Self::FACE, "size": size, "color": [255, 255, 255, 255], "glyphs": glyphs,
            }})
        };
        sizes.into_iter().map(run).collect()
    }
}

/// Sizes of a line of letters that stand in half-width cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub size: [i32; 2],
    pub gap: [i32; 2],
}
impl Grid {
    pub fn step(&self) -> [i32; 2] {
        [self.size[0] + self.gap[0], self.size[1] + self.gap[1]]
    }
    pub fn place(&self, column: i32, line: i32) -> [i32; 2] {
        [self.step()[0] * column >> 1, self.step()[1] * line]
    }
}

/// How many columns a text takes; the marks for readings do not count.
pub(crate) fn columns(text: &[u8]) -> i32 {
    text.len() as i32
}

/// A reading over `count` letters that begin at `from` and end at `to`.
pub(crate) fn reading(text: &[u8], from: i32, to: i32, count: i32, top: i32, grid: Grid, order: usize) -> Vec<Glyph> {
    let step = grid.step()[0];
    let width = step * text.len() as i32 >> 2;
    let letters = {
        let (mut n, mut at) = (0, 0);
        while at < text.len() {
            at += if lead(text[at]) { 2 } else { 1 };
            n += 1;
        }
        n.max(1)
    };
    let room = to - from;
    let (gap, mut x) = if room == 2 * width {
        (step >> 1, from + (step >> 2))
    } else if room >= width {
        let gap = (room - width) / (letters + 1).max(1);
        (gap, from + gap)
    } else {
        (0, from - (width - room >> 1))
    };
    let _ = count;
    let mut out = vec![];
    let mut at = 0;
    while at < text.len() {
        let wide = lead(text[at]);
        let end = (at + if wide { 2 } else { 1 }).min(text.len());
        for sign in decode(&text[at..end]).chars().take(1) {
            let size = f64::from(grid.size[0]) / 2.0;
            out.push(Glyph { at: [x.into(), top.into()], size, sign, ruby: Some(order) });
        }
        x += gap + if wide { step >> 1 } else { step >> 2 };
        at = end;
    }
    out
}

/// A text of one or more lines as sprites and the log show it.
pub(crate) fn lay(text: &[u8], grid: Grid) -> Vec<Glyph> {
    let mut out = vec![];
    let (mut at, mut column, mut line) = (0, 0, 0);
    let mut ruby: Option<(i32, usize)> = None;
    let top = grid.gap[1].max(0);
    while at < text.len() {
        let place = |column: i32, line: i32| {
            let [x, y] = grid.place(column, line);
            [f64::from(x), f64::from(y + top)]
        };
        let b = text[at];
        let mut sign = |bytes: &[u8], column: i32| {
            for sign in decode(bytes).chars().take(1) {
                out.push(Glyph { at: place(column, line), size: grid.size[0].into(), sign, ruby: None });
            }
        };
        match b {
            _ if lead(b) => {
                sign(&text[at..(at + 2).min(text.len())], column);
                column += 2;
                at += 1;
            }
            BREAK => (column, line) = (0, line + 1),
            BLANK | b' ' => column += 1,
            b'{' => ruby = Some((column, out.len())),
            b'}' => ruby = None,
            b'/' if ruby.is_some() => {
                let (from, first) = ruby.take().unwrap_or_default();
                let end = text[at..].iter().position(|b| *b == b'}').map_or(text.len(), |n| at + n);
                let [from, to] = [from, column].map(|column| grid.place(column, line)[0]);
                let y = grid.place(0, line)[1] + top - grid.size[1] / 2;
                let count = (out.len() - first) as i32;
                let order = out.len();
                out.extend(reading(&text[at + 1..end], from, to, count, y, grid, order));
                at = end;
            }
            _ => {
                sign(&text[at..=at], column);
                column += 1;
            }
        }
        at += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::encode;

    #[test]
    fn readings_stand_over_the_middle_of_their_words() {
        let grid = Grid { size: [24, 24], gap: [0, 12] };
        let glyphs = lay(&encode("あ{漢字/かんじ}\x0c\x01い"), grid);
        let ruby: Vec<_> = glyphs.iter().filter(|glyph| glyph.ruby.is_some()).collect();
        assert_eq!(ruby.len(), 3);
        // Twelve pixels are left over for three letters.
        assert_eq!(ruby[0].at, [27.0, 0.0]);
        let last = glyphs.last().unwrap();
        assert_eq!((last.at, last.sign), ([12.0, 48.0], 'い'));
    }
}
