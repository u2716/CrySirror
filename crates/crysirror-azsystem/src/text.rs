// SPDX-License-Identifier: MPL-2.0
//! Text on a grid of half-width cells: the native line breaking, ruby,
//! drawings and names in the text, and its drawing by the engine's glyphs.
use crate::{
    data::{Data, at, lead},
    script::decode,
    stage::Art,
};
use crysirror_core::service::TextMeasurement;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// Characters that may hang over the end of a line.
const CLOSERS: &str = "、。」！？）っぁぃぅぇぉゃゅょ』，．】］゛゜〉》〕｝";
const SPACE: char = '\u{3000}';

/// Place and size of a text field: 8 numbers as scripts and saves keep them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Field {
    pub at: [i32; 2],
    pub columns: i32,
    pub rows: i32,
    pub size: i32,
    /// From one line to the next.
    pub pitch: i32,
    pub colour: i32,
    pub shade: i32,
}

impl Field {
    pub fn from_native(n: [i32; 8]) -> Self {
        let [x, y, columns, rows, size, pitch, colour, shade] = n;
        Self { at: [x, y], columns, rows, size, pitch, colour, shade }
    }
    pub fn extent(&self) -> [i32; 2] {
        [self.size * ((self.columns + 3) / 2), self.pitch * (self.rows - 1).max(0) + self.size]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sign {
    Letter(char),
    /// A small letter over the line.
    Ruby(char),
    /// One of the drawings `extfnt00.cpb` and on.
    Drawing(i32),
    /// The field is full; the rest follows on an empty one.
    Page,
    /// Where the text ends.
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Glyph {
    pub at: [i32; 2],
    pub size: i32,
    pub sign: Sign,
}

/// A CP932 text taken apart character by character.
pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn wide(&self) -> bool {
        self.0.first().is_some_and(|b| lead(*b))
    }
    fn next(&mut self) -> Option<char> {
        let size = usize::from(self.wide()) + 1;
        let (one, rest) = self.0.split_at_checked(size).unwrap_or((self.0, &[]));
        self.0 = rest;
        decode(one).chars().next()
    }
    fn peek(&self) -> Option<char> {
        Reader(self.0).next()
    }
    /// The bytes before a one-byte character, which is passed over.
    fn until(&mut self, stop: u8) -> Option<&'a [u8]> {
        let mut at = 0;
        while at < self.0.len() {
            if self.0[at] == stop {
                let found = &self.0[..at];
                self.0 = &self.0[at + 1..];
                return Some(found);
            }
            at += usize::from(lead(self.0[at])) + 1;
        }
        None
    }
    fn skip(&mut self, prefix: &[u8]) -> bool {
        let rest = self.0.strip_prefix(prefix);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }
}

pub(crate) enum Piece {
    Letter(char),
    /// Base and its reading.
    Ruby(Vec<u8>, Vec<u8>),
    Drawing(i32),
    Break,
}

impl Reader<'_> {
    pub fn piece(&mut self) -> Option<Piece> {
        if self.0.is_empty() {
            return None;
        }
        if self.wide() {
            return self.next().map(Piece::Letter);
        }
        let mut ahead = Reader(self.0);
        if ahead.skip(b"[")
            && let (Some(base), Some(reading)) = (ahead.until(b':'), ahead.until(b']'))
        {
            self.0 = ahead.0;
            return Some(Piece::Ruby(base.to_vec(), reading.to_vec()));
        }
        if ahead.skip(b"<EXT:")
            && let Some(number) = ahead.until(b'>')
        {
            self.0 = ahead.0;
            return Some(Piece::Drawing(decode(number).trim().parse().unwrap_or(0)));
        }
        if self.skip(b"\\n") {
            return Some(Piece::Break);
        }
        if self.0.len() > 1 && self.0[0] == b'\\' && !lead(self.0[1]) {
            self.0 = &self.0[1..];
        }
        self.next().map(Piece::Letter)
    }
}

/// Whether a text begins with a character that may stand after the last
/// column. Of two in a row only the second does.
pub(crate) fn hangs(text: &[u8]) -> bool {
    let closes = |c: Option<char>| c.is_some_and(|c| CLOSERS.contains(c));
    let mut reader = Reader(text);
    closes(reader.next()) && !(reader.wide() && closes(reader.peek()))
}

/// Puts letters in a row with a gap between them.
pub(crate) fn spread(out: &mut Vec<Glyph>, text: &[u8], mut at: [i32; 2], size: i32, gap: i32, ruby: bool) {
    let mut reader = Reader(text);
    while !reader.0.is_empty() {
        let step = if reader.wide() { size } else { size / 2 };
        let Some(c) = reader.next() else { break };
        let sign = if ruby { Sign::Ruby(c) } else { Sign::Letter(c) };
        out.push(Glyph { at, size, sign });
        at[0] += gap + step;
    }
}

/// A base with its reading above, from `x` on. Returns the columns it takes.
pub(crate) fn ruby(out: &mut Vec<Glyph>, base: &[u8], reading: &[u8], [x, y]: [i32; 2], size: i32) -> i32 {
    let (n, m, half) = (base.len() as i32, reading.len() as i32, size / 2);
    if 2 * n < m {
        let columns = (m + 1) / 2;
        let width = size * columns / 2;
        spread(out, base, [x + (width - size * n / 2) / 2, y], size, 0, false);
        spread(out, reading, [x + (width - size * m / 4) / 2, y - half], half, 0, true);
        columns
    } else {
        spread(out, base, [x, y], size, 0, false);
        if m > 0 {
            let gap = 2 * (size * n / 2 - half * m / 2) / m;
            spread(out, reading, [x + gap / 2, y - half], half, gap, true);
        }
        n
    }
}

/// How the next text joins what is on the field.
pub(crate) mod flag {
    pub const NEW_LINE: i32 = 1;
    pub const APPEND: i32 = 2;
    pub const NO_WAIT: i32 = 4;
    pub const LAST_NAME: i32 = 0x100;
    pub const FIRST_NAME: i32 = 0x200;
    pub const STRING: i32 = 0x800;
    pub const READING: i32 = 0x1000;
}

/// Where a field is being filled.
#[derive(Clone, Debug)]
pub(crate) struct Pen {
    pub field: Field,
    row: i32,
    column: i32,
    flags: i32,
    /// Every line leaves room for readings.
    roomy: bool,
    /// Inside a quote its further lines start with a space.
    quoted: bool,
}

impl Pen {
    pub fn new(field: Field) -> Self {
        Self { field, row: 0, column: 0, flags: 0, roomy: false, quoted: false }
    }
    /// Continues, breaks the line or starts over, as the flags say.
    pub fn begin(&mut self, flags: i32) {
        if flags & flag::NEW_LINE != 0 {
            self.row += 1;
            self.column = 0;
        } else if flags & flag::APPEND == 0 {
            let row = 0;
            (self.row, self.column, self.roomy, self.quoted) = (row, 0, false, false);
        }
        self.flags = flags;
    }

    pub fn write(&mut self, text: &[u8]) -> Vec<Glyph> {
        let Field { columns, size, pitch, .. } = self.field;
        let [width, height] = self.field.extent();
        let mut out = vec![];
        self.roomy |= self.flags & flag::READING != 0;
        let room = if self.roomy { size / 2 } else { 0 };
        let line = pitch + room;
        if !self.quoted && decode(text).starts_with('「') {
            self.quoted = true;
        }
        let mut top = if size + room + self.row * line > height { self.row } else { 0 };
        let mut reader = Reader(text);
        while !reader.0.is_empty() {
            let place = [self.column * size / 2, room + line * (self.row - top)];
            let put = |out: &mut Vec<Glyph>, sign| out.push(Glyph { at: place, size, sign });
            let mut broken = false;
            if reader.wide() {
                let first = reader.peek();
                if self.column >= columns && !hangs(reader.0) || place[0] + size > width {
                    broken = true;
                } else if self.quoted && self.column == 0 && self.row > 0 && first != Some(SPACE) {
                    put(&mut out, Sign::Letter(SPACE));
                    self.column += 2;
                } else {
                    if first == Some('」') {
                        self.quoted = false;
                    }
                    if let Some(c) = reader.next() {
                        put(&mut out, Sign::Letter(c));
                    }
                    self.column += 2;
                }
            } else if self.column >= columns {
                broken = true;
            } else if self.quoted && self.column == 0 && self.row > 0 {
                put(&mut out, Sign::Letter(SPACE));
                self.column = 2;
            } else {
                match reader.piece() {
                    Some(Piece::Letter(c)) => {
                        put(&mut out, Sign::Letter(c));
                        self.column += 1;
                    }
                    Some(Piece::Drawing(n)) => {
                        put(&mut out, Sign::Drawing(n));
                        self.column += 2;
                    }
                    Some(Piece::Ruby(base, reading)) => {
                        self.column += ruby(&mut out, &base, &reading, place, size);
                    }
                    Some(Piece::Break) => broken = true,
                    None => break,
                }
            }
            if broken {
                self.row += 1;
                self.column = 0;
                if size + room + line * (self.row - top) > height {
                    top = self.row;
                    out.push(Glyph { at: place, size, sign: Sign::Page });
                }
            }
        }
        let at = [self.column * size / 2, room + line * (self.row - top)];
        out.push(Glyph { at, size, sign: Sign::End });
        out
    }
}

/// Puts the player's names and named strings in.
pub(crate) fn expand(data: &Data, text: &[u8], flags: i32) -> Vec<u8> {
    let mut text = text.to_vec();
    if flags & flag::LAST_NAME != 0 {
        text = replace(&text, b"<LN>", data.raw(at::LAST_NAME, 28));
    }
    if flags & flag::FIRST_NAME != 0 {
        text = replace(&text, b"<FN>", data.raw(at::FIRST_NAME, 28));
    }
    if flags & flag::STRING != 0
        && let Some(from) = text.windows(5).position(|part| part == b"<STR:")
        && let Some(length) = text[from..].iter().position(|b| *b == b'>')
        && let Ok(number) = decode(&text[from + 5..from + length]).trim().parse()
        && number != 0
    {
        let whole = text[from..=from + length].to_vec();
        text = replace(&text, &whole, data.name(number).unwrap_or_default());
    }
    text
}

/// A name of two letters gets a space between them.
pub(crate) fn speaker(data: &Data, name: &[u8]) -> Vec<u8> {
    let name = replace(name, b"<FN>", data.raw(at::FIRST_NAME, 28));
    let name = replace(&name, b"<LN>", data.raw(at::LAST_NAME, 28));
    if name.len() == 4 && lead(name[0]) && lead(name[2]) {
        [&name[..2], b" ", &name[2..]].concat()
    } else {
        name
    }
}

fn replace(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(first) = rest.first() {
        if let Some(after) = rest.strip_prefix(from) {
            out.extend(to);
            rest = after;
        } else {
            let size = (usize::from(lead(*first)) + 1).min(rest.len());
            out.extend(&rest[..size]);
            rest = &rest[size..];
        }
    }
    out
}

/// Part of the em above the baseline in the games' own faces.
const ASCENT: f32 = 0.859;

/// How letters are drawn.
pub(crate) struct Look {
    /// The engine's font and what its half-width letters advance, in ems.
    pub face: String,
    pub narrow: BTreeMap<char, f32>,
}

pub(crate) fn rgb(colour: i32) -> [u8; 3] {
    let [red, green, blue, _] = colour.to_le_bytes();
    [red, green, blue]
}

/// The three ways of drawing a letter; the twelve native numbers differ else
/// only in how finely they smooth.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Edge {
    Plain,
    Shadow,
    Outline,
    Both,
}

impl Edge {
    pub fn of(style: i32) -> Self {
        match style.rem_euclid(3) {
            0 => Self::Plain,
            1 => Self::Shadow,
            _ => Self::Outline,
        }
    }
}

impl Look {
    pub fn new(face: &str, text: Option<&dyn TextMeasurement>) -> Self {
        const SIZE: f32 = 64.0;
        let advance = |c: char| {
            let extent = text?.measure_simple(face, SIZE, c.encode_utf8(&mut [0; 4])).ok()?;
            (extent.advance > 0.0).then_some((c, extent.advance / SIZE))
        };
        let narrow = ('!'..='~').chain('\u{ff61}'..='\u{ff9f}').filter_map(advance).collect();
        Self { face: face.to_owned(), narrow }
    }

    /// Letters as one drawing, placed from the corner of their field.
    pub fn draw(&self, glyphs: &[Glyph], extent: [i32; 2], [colour, shade]: [i32; 2], edge: Edge) -> Vec<Art> {
        let [r, g, b] = rgb(shade);
        let shade = [r, g, b, 255];
        let mut sizes: BTreeMap<i32, Vec<Json>> = BTreeMap::new();
        for glyph in glyphs {
            let (Sign::Letter(c) | Sign::Ruby(c)) = glyph.sign else { continue };
            if c.is_whitespace() {
                continue;
            }
            let size = glyph.size as f32;
            let baseline = [glyph.at[0] as f32, glyph.at[1] as f32 + (size * ASCENT).round()];
            let mut one = json!({"character": c, "baseline": baseline});
            if let Some(em) = self.narrow.get(&c) {
                let cell = (glyph.size / 2).max(1);
                one["cell_width"] = json!(cell);
                let stretch = (cell as f32 / (em * size)).min(1.0);
                if stretch < 0.99 {
                    one["horizontal_scale"] = json!(stretch);
                }
            }
            let mut style = json!({"bold": glyph.size <= 22});
            if matches!(edge, Edge::Shadow | Edge::Both) {
                style["shadow"] = json!({"offset": [2.0, 2.0], "color": shade});
            }
            if matches!(edge, Edge::Outline | Edge::Both) {
                let radius = if glyph.size < 20 { 1 } else { 2 };
                style["outline"] = json!({"kernel": "square", "radius": radius, "color": shade});
            }
            one["style"] = style;
            sizes.entry(glyph.size).or_default().push(one);
        }
        let run = |(size, glyphs)| {
            let [r, g, b] = rgb(colour);
            Art {
                at: [0; 2],
                size: extent,
                paint: json!({
                    "kind": "glyph_run", "font": self.face, "size": size,
                    "color": [r, g, b, 255], "glyphs": glyphs,
                }),
                source: None,
                whole: extent,
                opaque: false,
            }
        };
        sizes.into_iter().map(run).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_reading_widens_its_base() {
        let base = [0x8e, 0xe9];
        let mut out = vec![];
        assert_eq!(ruby(&mut out, &base, &[0x82, 0xa0, 0x82, 0xa9], [0, 0], 22), 2);
        assert_eq!(out.len(), 3);
        let mut out = vec![];
        assert_eq!(ruby(&mut out, &base, &[0x82, 0xa0].repeat(4), [0, 0], 22), 4);
        assert_eq!(out[0].at, [11, 0]);
    }
}
