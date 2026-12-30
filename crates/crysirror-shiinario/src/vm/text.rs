// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The text system: 38 records in guest memory that read a string with
//! control codes and draw it into a surface one character at a time. Records
//! 18 to 37 are copies that measure a line before it is aligned. The layout
//! is the original's, because scripts and snapshots copy whole records.

use std::collections::HashMap;
use std::rc::Rc;

use super::surfaces::COUNT;
use super::{FAIL, FontRequest, Glyph, NEXT, R, SLOTS, Table, Vm};

pub const RECORDS: i32 = 38;
const SCRATCH: i32 = 18;
const REGION: i32 = 0x0900_0000;
const SIZE: i32 = 0x161c;
const SNAPSHOTS: i32 = 0x0910_0000;
const SNAPSHOT_SIZE: i32 = 0x2c48;
const SNAPSHOT_LIMIT: i32 = 0x2c44;
const MACROS: i32 = 0x0920_0000;

// Fields, in words.
const INDEX: i32 = 0;
const FONT: i32 = 1;
const STATE: i32 = 2;
const HEIGHT: i32 = 3;
const WIDTH: i32 = 4;
const WEIGHT: i32 = 7;
const ITALIC: i32 = 8;
const UNDERLINE: i32 = 9;
const STRIKE_OUT: i32 = 10;
const QUALITY: i32 = 0xb;
const BACK_SURFACE: i32 = 0x4c;
const BACK_MODE: i32 = 0x4d;
const ALPHA: i32 = 0x4e;
const BACK_ALPHA: i32 = 0x4f;
const SHADOW_ALPHA: i32 = 0x50;
const SHADOW_X: i32 = 0x54;
const SHADOW_Y: i32 = 0x55;
const EDGE_X: i32 = 0x56;
const EDGE_Y: i32 = 0x57;
const PTR: i32 = 0x58;
const LEFT: i32 = 0x59;
const X: i32 = 0x5a;
const Y: i32 = 0x5b;
const PREV_X: i32 = 0x5c;
const PREV_Y: i32 = 0x5d;
const PITCH: i32 = 0x5e;
const LINE_HEIGHT: i32 = 0x5f;
const WIDE_PITCH: i32 = 0x60;
const SPACING: i32 = 0x61;
const WAITS: i32 = 0x62;
const CHAR_TIME: i32 = 0x63;
const CHAR_DELAY: i32 = 0x64;
const WAIT_START: i32 = 0x65;
const WAIT: i32 = 0x66;
const RIGHT: i32 = 0x67;
const CODE_L: i32 = 0x68;
const LINE_START: i32 = 0x69;
const INDENT: i32 = 0x6a;
const WRAPPED: i32 = 0x6b;
const SKIP_KEYS: i32 = 0x6c;
const KINSOKU: i32 = 0x6d;
const ZENKAKU: i32 = 0x16e;
const ZENKAKU_SPACE: i32 = 0x16f;
const KATAKANA: i32 = 0x170;
const AFTER_CHAR: i32 = 0x171;
const BEFORE_CHAR: i32 = 0x172;
const EFFECTS: i32 = 0x173;
const FONT_DIRTY: i32 = 0x174;
const ANTIALIAS: i32 = 0x175;
const COLOUR_DIRTY: i32 = 0x176;
const ALIGN: i32 = 0x17f;
const ALIGNED: i32 = 0x180;
const MEASURING: i32 = 0x181;
const FONT_MADE: i32 = 0x182;
const CHAR: i32 = 0x183;
const RECT: i32 = 0x184;
const PIXELS: i32 = 0x188;
const SURFACE_WIDTH: i32 = 0x189;
const SURFACE_HEIGHT: i32 = 0x18a;
const SURFACE_PITCH: i32 = 0x18b;
const TEXT_R: i32 = 0x18c;
const DEPTH: i32 = 0x18f;
const RETURNS: i32 = 0x190;
const CHARS: i32 = 0x578;
const CHARS_MARK: i32 = 0x579;
const MEASURED: i32 = 0x57a;
const LAYER: i32 = 0x57b;
const LAYER_FRAME: i32 = 0x57c;
const GLYPH_W: i32 = 0x57d;
const GLYPH_H: i32 = 0x57e;
const OFFSET_X: i32 = 0x57f;
const OFFSET_Y: i32 = 0x580;
const GLYPHS_DIRTY: i32 = 0x581;
const RUBY_W: i32 = 0x582;
const RUBY_H: i32 = 0x583;
const FIXED_W: i32 = 0x584;
const FIXED_H: i32 = 0x585;
const CONTEXT: i32 = 0x586;

// Offsets of strings and colours, in bytes.
const FACE: i32 = 0x30;
const COLOUR: i32 = 0x144;
const EDGE_COLOUR: i32 = 0x147;
const SHADOW_COLOUR: i32 = 0x14a;
const BACK_COLOUR: i32 = 0x14d;
/// Characters that may not begin a line, may not end one, and may hang.
const NOT_FIRST: i32 = 0x1b8;
const NOT_LAST: i32 = 0x2b8;
const HANGING: i32 = 0x3b8;
const INDENTS: i32 = 0x4b8;

/// "ＭＳ ゴシック"
const DEFAULT_FACE: &[u8] = b"\x82\x6c\x82\x72\x20\x83\x53\x83\x56\x83\x62\x83\x4e\0";

struct Font {
    request: Rc<FontRequest>,
    ascent: i32,
}

pub struct State {
    /// Glyphs of every record, which go with its font.
    glyphs: Vec<HashMap<i32, Rc<Glyph>>>,
    fonts: HashMap<i32, Font>,
    next_font: i32,
    /// Glyphs of every font that was made, because records make theirs
    /// again each frame while text fades in.
    made: HashMap<(Rc<FontRequest>, i32), Rc<Glyph>>,
    /// Pictures that stand for characters in 2.50, by record and index.
    pictures: std::collections::BTreeMap<(i32, i32), (i32, Rc<Glyph>)>,
    saved: [(i32, i32); 19],
    ruby: i32,
    indent_scratch: i32,
    /// Text went on in this round without a wait for time.
    pub went_on: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            glyphs: vec![HashMap::new(); RECORDS as usize],
            fonts: HashMap::new(),
            next_font: 0x0100_0000,
            made: HashMap::new(),
            pictures: Default::default(),
            saved: [(0, 0); 19],
            ruby: 16,
            indent_scratch: 0,
            went_on: false,
        }
    }
}

/// What a byte of the text does.
enum Token {
    End,
    Skip,
    Char,
    Stop,
}

impl Vm {
    fn record(n: i32) -> i32 {
        REGION + n.clamp(0, RECORDS - 1) * SIZE
    }
    #[inline]
    fn g(&self, rec: i32, field: i32) -> i32 {
        self.mem.i32(rec.wrapping_add(4 * field))
    }
    #[inline]
    fn p(&mut self, rec: i32, field: i32, v: i32) {
        self.mem.set32(rec.wrapping_add(4 * field), v);
    }
    fn glyph_index(&self, rec: i32) -> usize {
        self.g(rec, INDEX).rem_euclid(RECORDS) as usize
    }

    pub(crate) fn reset_records(&mut self) {
        for n in 0..RECORDS {
            let rec = Self::record(n);
            self.mem.fill(rec, SIZE, 0);
            for (field, v) in [
                (INDEX, n),
                (HEIGHT, 0x10),
                (WEIGHT, 400),
                (BACK_SURFACE, -1),
                (BACK_MODE, 1),
                (ALPHA, 0x100),
                (BACK_ALPHA, 0x100),
                (SHADOW_ALPHA, 0x100),
                (SHADOW_X, 1),
                (SHADOW_Y, 1),
                (EDGE_X, 1),
                (EDGE_Y, 1),
                (PITCH, 8),
                (WIDE_PITCH, 0x10),
                (LINE_HEIGHT, 0x10),
                (WAITS, 1),
                (RIGHT, 0x280),
                (LINE_START, 1),
                (ZENKAKU, 1),
                (AFTER_CHAR, -1),
                (BEFORE_CHAR, -1),
                (FONT_DIRTY, 1),
                (0x178, 0xffff),
                (LAYER, -1),
            ] {
                self.p(rec, field, v);
            }
            for field in 0x179..=0x17e {
                self.p(rec, field, 0xff);
            }
            self.mem.write(rec + FACE, DEFAULT_FACE);
            self.mem.fill(rec + COLOUR, 6, 0xff);
        }
    }

    fn set_text(&mut self, rec: i32, text: i32) {
        let (x, y) = (self.g(rec, X), self.g(rec, Y));
        for (field, v) in [
            (PREV_X, x),
            (PREV_Y, y),
            (PTR, text),
            (STATE, 1),
            (WAITS, 1),
            (WAIT, 0),
            (MEASURED, 0),
            (CHARS, 0),
            (KINSOKU, 0),
            (ALIGNED, 0),
        ] {
            self.p(rec, field, v);
        }
        if self.mem.u8(rec + INDENTS + 1) != 0 {
            self.p(rec, INDENT, 0);
        }
    }

    // Fonts.

    fn clear_glyphs(&mut self, rec: i32) {
        let n = self.glyph_index(rec);
        self.text.glyphs[n].clear();
    }
    /// Delete the font of a record. False for a handle that is dead already,
    /// which leaves the record as it is.
    fn drop_font(&mut self, rec: i32) -> bool {
        let font = self.g(rec, FONT);
        if font != 0 {
            if self.text.fonts.remove(&font).is_none() {
                return false;
            }
            self.p(rec, FONT, 0);
            self.p(rec, FONT_DIRTY, 1);
        }
        true
    }
    fn release_font(&mut self, rec: i32) {
        if self.drop_font(rec) {
            self.clear_glyphs(rec);
        }
    }
    fn renew_font(&mut self, rec: i32) {
        if !self.drop_font(rec) {
            return;
        }
        self.clear_glyphs(rec);
        let mut face = self.mem.cstr(rec + FACE);
        face.truncate(31);
        let request = FontRequest {
            height: self.g(rec, HEIGHT),
            width: self.g(rec, WIDTH),
            weight: self.g(rec, WEIGHT),
            italic: self.g(rec, ITALIC) & 0xff != 0,
            underline: self.g(rec, UNDERLINE) & 0xff != 0,
            strike_out: self.g(rec, STRIKE_OUT) & 0xff != 0,
            quality: self.g(rec, QUALITY),
            face: self.page.decode(&face),
        };
        let ascent = self.host.ascent(Some(&request));
        self.text.next_font += 1;
        let font = self.text.next_font;
        self.text.fonts.insert(font, Font { request: Rc::new(request), ascent });
        self.p(rec, FONT, font);
        self.p(rec, FONT_DIRTY, 0);
        self.p(rec, FONT_MADE, 1);
        self.p(rec, GLYPHS_DIRTY, 0);
    }
    fn request(&self, rec: i32) -> Option<Rc<FontRequest>> {
        self.text.fonts.get(&self.g(rec, FONT)).map(|f| f.request.clone())
    }
    fn extent(&mut self, rec: i32, text: &[u8]) -> (i32, i32) {
        let font = self.request(rec);
        self.host.text_extent(font.as_deref(), text)
    }
    /// Size of a character, which "_p" can fix.
    fn cell(&mut self, rec: i32, ch: &[u8]) -> (i32, i32) {
        match self.g(rec, FIXED_W) {
            0 => self.extent(rec, ch),
            w => (w, self.g(rec, FIXED_H)),
        }
    }

    // Numbers and strings in control codes.

    /// Take the next byte of the text.
    fn next_byte(&mut self, rec: i32) -> u8 {
        let at = self.g(rec, PTR);
        self.p(rec, PTR, at.wrapping_add(1));
        self.mem.u8(at)
    }
    fn step_back(&mut self, rec: i32) {
        let at = self.g(rec, PTR);
        self.p(rec, PTR, at.wrapping_sub(1));
    }

    /// A signed number, decimal or after "0x" hexadecimal, that a comma, a
    /// point or a space ends.
    fn number(&mut self, rec: i32) -> R {
        let mut b = self.next_byte(rec);
        while b == b' ' {
            b = self.next_byte(rec);
        }
        if b == 0 {
            self.step_back(rec);
            return Ok(0);
        }
        if b == b'{' {
            return self.named_number(rec);
        }
        let negative = b == b'-';
        if !negative && b != b'+' {
            self.step_back(rec);
        }
        let (mut v, mut hex) = (0i32, false);
        loop {
            b = self.next_byte(rec);
            if b == b'x' {
                hex = true;
                continue;
            }
            let digit = match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' | b'A'..=b'F' if hex => Some((b & 0xdf) - b'A' + 10),
                _ => None,
            };
            let Some(d) = digit else {
                if !matches!(b, b'.' | b',' | b' ') {
                    self.step_back(rec);
                }
                return Ok(if negative { v.wrapping_neg() } else { v });
            };
            v = v.wrapping_mul(if hex { 16 } else { 10 }).wrapping_add(d.into());
        }
    }
    /// "{name}" is the value of a variable of the task.
    fn named_number(&mut self, rec: i32) -> R {
        let mut name = Vec::new();
        loop {
            match self.next_byte(rec) {
                0 => {
                    self.step_back(rec);
                    break;
                }
                b'}' => break,
                b => name.push(b),
            }
        }
        let c = self.g(rec, CONTEXT).clamp(0, SLOTS as i32) as usize;
        let at = self.named(c, &self.page.decode(&name))?;
        if self.next_byte(rec) != b',' {
            self.step_back(rec);
        }
        Ok(self.mem.i32(at))
    }
    /// Up to a slash or the end, with a zero after it.
    fn string_field(&mut self, rec: i32, to: i32) {
        let mut n = 0;
        while n < 0xfe {
            match self.next_byte(rec) {
                b'/' => break,
                0 => {
                    self.step_back(rec);
                    break;
                }
                b => self.mem.set8(to + n, b),
            }
            n += 1;
        }
        self.mem.set8(to + n, 0);
    }
    /// The number that was read last ended with a comma.
    fn more(&self, rec: i32) -> bool {
        self.mem.u8(self.g(rec, PTR).wrapping_sub(1)) == b','
    }
    fn number_to(&mut self, rec: i32, field: i32) -> R<()> {
        let v = self.number(rec)?;
        self.p(rec, field, v);
        Ok(())
    }
    fn colour_to(&mut self, rec: i32, offset: i32) -> R<()> {
        for k in 0..3 {
            let v = self.number(rec)? as u8;
            self.mem.set8(rec + offset + k, v);
        }
        Ok(())
    }
    fn font_changed(&mut self, rec: i32) {
        self.p(rec, FONT_DIRTY, 1);
        self.p(rec, GLYPHS_DIRTY, 1);
    }
    fn use_colour(&mut self, rec: i32, offset: i32) {
        for k in 0..3 {
            let v = self.mem.u8(rec + offset + k);
            self.p(rec, TEXT_R + k, v.into());
        }
    }
    /// Whether a list of characters has this one.
    fn listed(&self, list: i32, ch: &[u8]) -> bool {
        let mut at = list;
        loop {
            let b = self.mem.u8(at);
            if b == 0 {
                return false;
            }
            let n = if self.page.lead(b) && self.mem.u8(at + 1) != 0 { 2 } else { 1 };
            if (0..ch.len() as i32).all(|k| self.mem.u8(at + k) == ch[k as usize]) {
                return true;
            }
            at += n;
        }
    }

    fn new_line(&mut self, rec: i32) {
        let (left, indent) = (self.g(rec, LEFT), self.g(rec, INDENT));
        let y = self.g(rec, Y).wrapping_add(self.g(rec, LINE_HEIGHT));
        self.p(rec, X, left.wrapping_add(indent));
        self.p(rec, Y, y);
    }

    fn control(&mut self, rec: i32, surface: i32) -> R<()> {
        let code = self.next_byte(rec);
        let next = self.mem.u8(self.g(rec, PTR));
        // Skip the second letter of a code.
        let second = |vm: &mut Self| {
            vm.next_byte(rec);
        };
        match code {
            b'(' => {
                let n = self.number(rec)?;
                let at = (self.g(rec, X), self.g(rec, Y));
                if let Some(s) = usize::try_from(n).ok().and_then(|n| self.text.saved.get_mut(n)) {
                    *s = at;
                }
            }
            b')' => {
                let n = self.number(rec)?;
                let saved = usize::try_from(n).ok().and_then(|n| self.text.saved.get(n));
                if let Some(&(x, y)) = saved {
                    self.p(rec, X, x);
                    self.p(rec, Y, y);
                }
            }
            b'A' => self.p(rec, ZENKAKU, 0),
            b'B' => self.number_to(rec, BACK_SURFACE)?,
            b'E' => {
                self.colour_to(rec, EDGE_COLOUR)?;
                self.number_to(rec, EDGE_X)?;
                self.number_to(rec, EDGE_Y)?;
            }
            b'F' => {
                self.font_changed(rec);
                self.string_field(rec, rec + FACE);
            }
            b'G' => {
                for field in 0x178..=0x17e {
                    self.number_to(rec, field)?;
                }
            }
            b'H' => {
                self.font_changed(rec);
                self.number_to(rec, HEIGHT)?;
            }
            b'I' | b'f' | b'h' | b'o' => {
                let field = match code {
                    b'I' => ITALIC,
                    b'f' => WEIGHT,
                    b'h' => WIDTH,
                    _ => STRIKE_OUT,
                };
                self.number_to(rec, field)?;
                self.font_changed(rec);
            }
            b'K' => self.p(rec, KATAKANA, 1),
            b'k' => self.p(rec, KATAKANA, 0),
            b'L' => self.number_to(rec, CODE_L)?,
            b'O' => self.p(rec, BACK_MODE, 2),
            b'T' => self.p(rec, BACK_MODE, 1),
            b'P' => {
                self.string_field(rec, rec + NOT_FIRST);
                for list in [NOT_LAST, HANGING] {
                    if self.mem.u8(self.g(rec, PTR)) == b'/' {
                        second(self);
                        self.string_field(rec, rec + list);
                    }
                }
            }
            b'R' | b'Y' => self.number_to(rec, LINE_HEIGHT)?,
            b'S' if next == b'a' => {
                second(self);
                self.number_to(rec, SHADOW_ALPHA)?;
            }
            b'S' => {
                self.colour_to(rec, SHADOW_COLOUR)?;
                self.number_to(rec, SHADOW_X)?;
                self.number_to(rec, SHADOW_Y)?;
                if self.more(rec) {
                    self.number_to(rec, SHADOW_ALPHA)?;
                }
            }
            b'W' => {
                self.number_to(rec, WAIT)?;
                let now = self.clock() as i32;
                self.p(rec, WAIT_START, now);
            }
            b'X' if next == b'Z' => {
                second(self);
                self.number_to(rec, WIDE_PITCH)?;
            }
            b'X' => {
                let pitch = self.number(rec)?;
                self.p(rec, PITCH, pitch);
                self.p(rec, WIDE_PITCH, pitch.wrapping_mul(2));
                if self.more(rec) {
                    self.number_to(rec, SPACING)?;
                }
            }
            b'Z' | b'z' => {
                self.p(rec, ZENKAKU, 1);
                self.p(rec, ZENKAKU_SPACE, (code == b'z').into());
            }
            b'a' => {
                self.number_to(rec, ALIGN)?;
                if self.g(rec, MEASURING) != 0 {
                    self.p(rec, MEASURING, 0);
                } else {
                    self.p(rec, ALIGNED, 0);
                    self.align(rec, surface)?;
                }
            }
            b'b' if next == b'a' => {
                second(self);
                self.number_to(rec, BACK_ALPHA)?;
            }
            b'b' => {
                self.colour_to(rec, BACK_COLOUR)?;
                if self.more(rec) {
                    self.number_to(rec, BACK_ALPHA)?;
                }
            }
            b'c' if next == b'a' => {
                second(self);
                self.number_to(rec, ALPHA)?;
            }
            b'c' => {
                self.colour_to(rec, COLOUR)?;
                if self.more(rec) {
                    self.number_to(rec, ALPHA)?;
                }
                if surface != -1 {
                    self.use_colour(rec, COLOUR);
                }
            }
            b'd' => {
                self.number_to(rec, GLYPH_W)?;
                if self.more(rec) {
                    self.number_to(rec, GLYPH_H)?;
                }
            }
            b'e' => self.number_to(rec, EFFECTS)?,
            b'g' => {
                self.number_to(rec, LAYER)?;
                if self.more(rec) {
                    self.number_to(rec, LAYER_FRAME)?;
                }
            }
            b'i' if next != b'/' => {
                self.mem.fill(rec + INDENTS, 0x100, 0);
                self.number_to(rec, INDENT)?;
            }
            b'i' => {
                second(self);
                if self.mem.u8(self.g(rec, PTR)) == b'/' {
                    second(self);
                    self.mem.fill(rec + INDENTS, 0x100, 0);
                    return Ok(());
                }
                // One more string that wrapped lines are indented after.
                let list = rec + INDENTS;
                let mut at = 0;
                while at < 0xfe && self.mem.u16(list + at) != 0 {
                    at += 1;
                }
                if self.text.indent_scratch == 0 {
                    self.text.indent_scratch = self.alloc(0x100)?;
                }
                let scratch = self.text.indent_scratch;
                self.string_field(rec, scratch);
                let mut s = self.mem.cstr(scratch);
                s.truncate((0xfe - at).max(0) as usize);
                self.mem.write_cstr(list + at + 1, &s);
            }
            b'l' => self.number_to(rec, RIGHT)?,
            b'n' => self.host.note("text code _n is not known"),
            b'p' => {
                self.number_to(rec, FIXED_W)?;
                if self.more(rec) {
                    self.number_to(rec, FIXED_H)?;
                }
            }
            b'q' if matches!(next, b'+' | b'-') => {
                second(self);
                self.p(rec, ANTIALIAS, (next == b'+').into());
            }
            b'q' => {
                self.number_to(rec, QUALITY)?;
                self.font_changed(rec);
            }
            b'r' => {
                if self.g(rec, MEASURING) != 0 {
                    self.p(rec, MEASURING, 0);
                    return Ok(());
                }
                if next == b'!' {
                    second(self);
                    self.p(rec, LINE_START, 0);
                }
                // A line that has just wrapped needs no break.
                if self.g(rec, LINE_START) == 0 {
                    self.new_line(rec);
                }
                self.p(rec, ALIGNED, 0);
                self.align(rec, surface)?;
            }
            b's' => {
                let v = self.number(rec)? & 0xff;
                self.p(rec, SKIP_KEYS, v);
            }
            b't' if next == b'/' => {
                second(self);
                self.number_to(rec, BEFORE_CHAR)?;
            }
            b't' if next == b'!' => {
                second(self);
                let slot = self.number(rec)?;
                self.char_slot(rec, slot, self.g(rec, MEASURING) == 0)?;
            }
            b't' => self.number_to(rec, AFTER_CHAR)?,
            b'u' => {
                self.text.ruby = self.number(rec)?;
                let ruby = Self::record(self.text.ruby);
                let (w, h) = (self.number(rec)?, self.number(rec)?);
                self.p(ruby, RUBY_W, w);
                self.p(ruby, RUBY_H, h);
            }
            b'w' => {
                self.number_to(rec, CHAR_DELAY)?;
                let now = self.clock() as i32;
                self.p(rec, CHAR_TIME, now);
            }
            // The original skips the sign, so both move to the right.
            b'x' | b'y' => {
                let relative = matches!(next, b'+' | b'-');
                if relative {
                    second(self);
                }
                let field = if code == b'x' { X } else { Y };
                let mut v = self.number(rec)?;
                if relative {
                    v = v.wrapping_add(self.g(rec, field));
                }
                self.p(rec, field, v);
                if code == b'x' {
                    self.p(rec, LEFT, v);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Run a slot that the text calls, and give its result.
    fn char_slot(&mut self, rec: i32, slot: i32, run: bool) -> R {
        let Some(s) = usize::try_from(slot).ok().filter(|s| *s < SLOTS) else { return Ok(0) };
        self.slots[s].text_record = self.g(rec, INDEX);
        if run { self.run_slot(s) } else { Ok(0) }
    }

    // Alignment.

    /// Measure the rest of the line in the copy, then centre it or move it
    /// to the left of its position.
    fn align(&mut self, rec: i32, surface: i32) -> R<()> {
        if surface == -1 || self.g(rec, ALIGN) == 0 || self.g(rec, ALIGNED) != 0 {
            return Ok(());
        }
        let index = self.g(rec, INDEX);
        let copy = Self::record(index + SCRATCH);
        self.mem.copy(copy, rec, SIZE);
        self.p(copy, INDEX, index + SCRATCH);
        self.p(copy, FONT_MADE, 0);
        self.p(copy, X, 0);
        self.measure(copy)?;
        let (count, width) = (self.g(copy, CHARS), self.g(copy, X));
        self.p(copy, INDEX, index);
        self.release_font(copy);
        self.p(rec, CHARS, count);
        self.p(rec, MEASURED, width);
        let left = self.g(rec, LEFT);
        match self.g(rec, ALIGN) & 0xf {
            1 => self.p(rec, X, left.wrapping_sub((width as u32 >> 1) as i32)),
            2 => self.p(rec, X, left.wrapping_sub(width)),
            _ => {}
        }
        self.p(rec, ALIGNED, 1);
        Ok(())
    }

    fn measure(&mut self, rec: i32) -> R<()> {
        self.p(rec, MEASURING, 1);
        loop {
            match self.token(rec, 0, true)? {
                Token::End => {
                    self.p(rec, MEASURING, 0);
                    return Ok(());
                }
                Token::Stop => return Ok(()),
                Token::Skip => continue,
                Token::Char => {}
            }
            if self.g(rec, FONT_DIRTY) != 0 {
                self.renew_font(rec);
            }
            let ch = self.take_char(rec);
            let n = ch.len() as i32;
            let step = if self.g(rec, PITCH) == -1 {
                match self.g(rec, FIXED_W) {
                    0 => self.extent(rec, &ch).0,
                    w => w,
                }
            } else {
                self.pitch(rec, n)
            };
            let x = self.g(rec, X).wrapping_add(step);
            self.p(rec, X, x);
            let chars = self.g(rec, CHARS).wrapping_add(n);
            self.p(rec, CHARS, chars);
        }
    }
    fn pitch(&self, rec: i32, n: i32) -> i32 {
        let pitch = self.g(rec, if n == 2 { WIDE_PITCH } else { PITCH });
        pitch.wrapping_add(self.g(rec, SPACING).wrapping_mul(n))
    }

    /// Handle what stands at the text pointer, up to a character.
    fn token(&mut self, rec: i32, surface: i32, measuring: bool) -> R<Token> {
        let at = self.g(rec, PTR);
        let b = self.next_byte(rec);
        if b == 0 {
            let depth = self.g(rec, DEPTH);
            if depth == 0 {
                return Ok(Token::End);
            }
            self.p(rec, DEPTH, depth - 1);
            let back = self.g(rec, RETURNS + depth - 1);
            self.p(rec, PTR, back);
            return Ok(Token::Skip);
        }
        if !b"$*+@_{}|~".contains(&b) {
            self.p(rec, PTR, at);
            return Ok(Token::Char);
        }
        let next = self.mem.u8(at.wrapping_add(1));
        // A sign twice stands for itself.
        if next == b {
            return Ok(Token::Char);
        }
        match b {
            b'$' if !measuring => {
                let (x, y) = (self.g(rec, X), self.g(rec, Y));
                self.globals.insert(0x5e_3aa8, x);
                self.globals.insert(0x5e_3af4, y);
                let n = self.g(rec, CHARS);
                self.p(rec, CHARS_MARK, n);
            }
            b'*' => {
                let n = self.number(rec)?;
                let depth = self.g(rec, DEPTH);
                if (0..=0x100).contains(&n) && depth < 1000 {
                    let back = self.g(rec, PTR);
                    self.p(rec, RETURNS + depth, back);
                    self.p(rec, DEPTH, depth + 1);
                    self.p(rec, PTR, MACROS + n * 0x100);
                }
            }
            b'+' => {
                let n = self.number(rec)?;
                if !(0..=0x100).contains(&n) {
                    let c = self.g(rec, CONTEXT).clamp(0, SLOTS as i32) as usize;
                    return Err(self.error(c, format!("Text macro {n}")));
                }
                self.string_field(rec, MACROS + n * 0x100);
            }
            b'@' | b'|' => {
                let field = if b == b'@' { KATAKANA } else { ZENKAKU };
                let v = self.g(rec, field) == 0;
                self.p(rec, field, v.into());
            }
            b'_' => {
                self.control(rec, surface)?;
                if measuring && self.g(rec, MEASURING) == 0 {
                    return Ok(Token::Stop);
                }
                if !measuring && self.g(rec, WAIT) != 0 {
                    return Ok(Token::Stop);
                }
            }
            // The small text over a line. Its layout is not known, so it is
            // left out; the line itself has the same width without it.
            b'{' => {
                if !measuring {
                    self.host.note("small text over a line is left out");
                }
                while !matches!(self.next_byte(rec), b'}' | 0) {}
                if self.mem.u8(self.g(rec, PTR).wrapping_sub(1)) == 0 {
                    self.step_back(rec);
                }
            }
            b'~' => {
                let mut v = 0;
                if matches!(next, b'+' | b'-') {
                    self.next_byte(rec);
                    v = self.global(0x5e_3b00);
                }
                v = v.wrapping_add(self.number(rec)?);
                self.globals.insert(0x5e_3b00, v);
            }
            _ => {}
        }
        Ok(Token::Skip)
    }

    /// Take a character, made full-width where the record asks for it.
    fn take_char(&mut self, rec: i32) -> Vec<u8> {
        let at = self.g(rec, PTR);
        let b = self.mem.u8(at);
        let n = if self.page.lead(b) { 2 } else { 1 };
        self.p(rec, PTR, at.wrapping_add(n));
        let mut ch = self.mem.vec(at, n as usize);
        if n == 1
            && self.g(rec, ZENKAKU) != 0
            && (self.g(rec, ZENKAKU_SPACE) != 0 || b != b' ')
        {
            ch = self.page.wide(b, self.g(rec, KATAKANA) != 0);
        }
        self.p(rec, CHAR, 0);
        self.mem.write(rec + 4 * CHAR, &ch);
        ch
    }

    // Drawing.

    /// One step: the codes up to the next character and that character.
    fn text_step(&mut self, rec: i32, surface: i32, invalidate: bool) -> R<()> {
        self.align(rec, surface)?;
        self.p(rec, STATE, 2);
        let keys = self.g(rec, SKIP_KEYS);
        if keys != 0 {
            let held = self.buttons();
            let held = self.repeat(0x100, held);
            if keys & 1 != 0 && held & 0x20 != 0
                || keys & 2 != 0 && held & 0x10 != 0
                || keys & 4 != 0 && held & 0x100 != 0
                || keys & 8 != 0 && self.global(0x13b_52b4) != 0
            {
                self.p(rec, WAITS, 0);
            }
        }
        if self.g(rec, WAITS) != 0 && self.g(rec, WAIT) != 0 {
            let gone = self.clock().wrapping_sub(self.g(rec, WAIT_START) as u32);
            if gone < self.g(rec, WAIT) as u32 {
                return Ok(());
            }
            self.p(rec, WAIT, 0);
        }
        if surface != -1 {
            self.use_colour(rec, COLOUR);
            let s = self.surface(surface);
            self.p(rec, PIXELS, s.pixels);
            self.p(rec, SURFACE_WIDTH, s.width);
            self.p(rec, SURFACE_HEIGHT, s.height);
            self.p(rec, SURFACE_PITCH, s.pitch);
        }
        loop {
            match self.token(rec, surface, false)? {
                Token::End => {
                    self.p(rec, STATE, 0);
                    return Ok(());
                }
                Token::Stop => return Ok(()),
                Token::Skip => {}
                Token::Char => {
                    if !self.draw_char(rec, surface, invalidate)? {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Draw a character and move on. False when a wait follows it.
    fn draw_char(&mut self, rec: i32, surface: i32, invalidate: bool) -> R<bool> {
        if self.g(rec, WAITS) != 0 && self.g(rec, CHAR_DELAY) != 0 {
            let now = self.clock();
            let gone = now.wrapping_sub(self.g(rec, CHAR_TIME) as u32);
            if gone < self.g(rec, CHAR_DELAY) as u32 {
                return Ok(false);
            }
            self.p(rec, CHAR_TIME, now as i32);
        }
        let visible = surface != -1;
        if visible && self.g(rec, FONT_DIRTY) != 0 {
            self.renew_font(rec);
        }
        let dirty = self.g(rec, COLOUR_DIRTY);
        if dirty & 1 != 0 {
            self.use_colour(rec, COLOUR);
        }
        self.p(rec, COLOUR_DIRTY, dirty & !3);
        if self.g(rec, INDENT) == 0 {
            self.find_indent(rec, visible);
        }
        let ch = self.take_char(rec);
        let n = ch.len() as i32;
        let measured = self.g(rec, PITCH) == -1 && visible;
        let step = if measured { self.cell(rec, &ch).0 } else { self.pitch(rec, n) };

        // A character that may not end a line goes to the next one.
        let end = self.g(rec, X).wrapping_add(step) as u32;
        if self.g(rec, RIGHT) as u32 <= end && self.listed(rec + NOT_LAST, &ch) {
            self.wrap(rec);
        }
        // One that may not begin a line goes back to the end of the last.
        if self.g(rec, KINSOKU) != 0 {
            self.p(rec, KINSOKU, 0);
        } else if (self.g(rec, X) == self.g(rec, LEFT) || self.g(rec, WRAPPED) != 0)
            && self.g(rec, LINE_START) != 0
        {
            let at = self.g(rec, PTR);
            let following = self.mem.vec(at, if self.page.lead(self.mem.u8(at)) { 2 } else { 1 });
            let back = if self.listed(rec + HANGING, &ch) {
                self.listed(rec + HANGING, &following) || !self.listed(rec + NOT_FIRST, &following)
            } else {
                self.listed(rec + NOT_FIRST, &ch)
            };
            if back {
                let (x, y) = (self.g(rec, PREV_X), self.g(rec, PREV_Y));
                self.p(rec, X, x);
                self.p(rec, Y, y);
                self.p(rec, KINSOKU, 1);
            }
            self.p(rec, WRAPPED, 0);
        }

        if visible {
            self.draw_with_effects(rec, surface, invalidate, &ch)?;
        }
        let after = self.g(rec, AFTER_CHAR);
        if after != -1 {
            self.char_slot(rec, after, true)?;
        }

        let measured = self.g(rec, PITCH) == -1 && visible;
        let step = if measured { self.cell(rec, &ch).0 } else { self.pitch(rec, n) };
        let x = self.g(rec, X).wrapping_add(step);
        self.p(rec, X, x);
        let chars = self.g(rec, CHARS).wrapping_add(n);
        self.p(rec, CHARS, chars);
        self.p(rec, LINE_START, 0);
        if self.g(rec, RIGHT) as u32 <= x as u32 {
            self.wrap(rec);
            self.p(rec, WRAPPED, 1);
        }
        let waits = self.g(rec, WAIT) != 0 || self.g(rec, CHAR_DELAY) != 0;
        Ok(!(visible && self.g(rec, WAITS) != 0 && waits))
    }

    fn wrap(&mut self, rec: i32) {
        let (x, y) = (self.g(rec, X), self.g(rec, Y));
        self.p(rec, PREV_X, x);
        self.p(rec, PREV_Y, y);
        self.new_line(rec);
        self.p(rec, LINE_START, 1);
    }

    /// The first "_i/" string in the rest of the text sets the indent.
    fn find_indent(&mut self, rec: i32, visible: bool) {
        let mut at = rec + INDENTS + 1;
        while self.mem.u8(at) != 0 {
            let needle = self.mem.cstr(at);
            let rest = self.mem.cstr(self.g(rec, PTR));
            let n = needle.len() as i32;
            if super::core::find(&rest, &needle).is_some() {
                let w = if self.g(rec, PITCH) != -1 {
                    n / 2 * self.g(rec, WIDE_PITCH)
                } else if self.g(rec, FIXED_W) != 0 {
                    self.g(rec, FIXED_W)
                } else if visible {
                    self.extent(rec, &needle).0
                } else {
                    0
                };
                let indent = self.g(rec, SPACING) * n - self.g(rec, LEFT) + self.g(rec, X) + w;
                self.p(rec, INDENT, indent);
                return;
            }
            at += n + 1;
        }
    }

    /// Background, shadow, edges and then the character.
    fn draw_with_effects(&mut self, rec: i32, surface: i32, invalidate: bool, ch: &[u8]) -> R<()> {
        let (w, h) = self.cell(rec, ch);
        let (x, y) = (self.g(rec, X), self.g(rec, Y));
        let effects = self.g(rec, EFFECTS);
        let (sx, sy) = (self.g(rec, SHADOW_X), self.g(rec, SHADOW_Y));
        let (ex, ey) = (self.g(rec, EDGE_X), self.g(rec, EDGE_Y));
        // Bit, and direction of the edge.
        const EDGES: [(i32, i32, i32); 8] = [
            (0x40, -1, -1),
            (0x80, 0, -1),
            (0x100, 1, -1),
            (0x10, -1, 0),
            (0x20, 1, 0),
            (0x02, -1, 1),
            (0x04, 0, 1),
            (0x08, 1, 1),
        ];
        let mut r = [x, y, x + w, y + h];
        if effects & 1 != 0 {
            r = [r[0].min(x + sx), r[1].min(y + sy), r[2].max(r[2] + sx), r[3].max(r[3] + sy)];
        }
        let mut grow = |dx: i32, dy: i32| {
            r[if dx < 0 { 0 } else { 2 }] += dx * ex;
            r[if dy < 0 { 1 } else { 3 }] += dy * ey;
        };
        for (bit, dx, dy) in EDGES {
            if effects & bit != 0 {
                grow(dx, dy);
            }
        }
        if effects & 0xc00 != 0 {
            grow(-1, -1);
            grow(1, 1);
        }
        for (k, v) in r.into_iter().enumerate() {
            self.p(rec, RECT + k as i32, v);
        }

        let before = self.g(rec, BEFORE_CHAR);
        let skip = if before != -1 { self.char_slot(rec, before, true)? } else { 0 };
        let back = self.g(rec, BACK_SURFACE);
        if skip & 2 == 0 && back != -1 {
            self.bit_blt(surface, r[0], r[1], r[2] - r[0], r[3] - r[1], back, r[0], r[1]);
        }
        if skip & 1 != 0 {
            return Ok(());
        }
        if self.g(rec, BACK_MODE) == 2 {
            self.fill_cell(rec, [x, y, x + w, y + h]);
        }
        if effects & 1 != 0 {
            self.use_colour(rec, SHADOW_COLOUR);
            // The original leaves the alpha of the shadow in the record.
            let alpha = self.g(rec, SHADOW_ALPHA);
            self.p(rec, ALPHA, alpha);
            self.draw_glyph(rec, x + sx, y + sy, ch, false);
        }
        if effects & 0xdfe != 0 {
            self.use_colour(rec, EDGE_COLOUR);
        }
        for (bit, dx, dy) in EDGES {
            if effects & bit != 0 {
                self.draw_glyph(rec, x + dx * ex, y + dy * ey, ch, false);
            }
        }
        if effects & 0x400 != 0 {
            for dx in -ex..=ex {
                for dy in -ey..=ey {
                    self.draw_glyph(rec, x + dx, y + dy, ch, false);
                }
            }
        }
        if effects & 0x800 != 0 {
            self.draw_glyph(rec, x, y, ch, true);
        }
        if effects & 0xdff != 0 {
            self.use_colour(rec, COLOUR);
        }
        self.draw_glyph(rec, x, y, ch, false);
        if invalidate && self.g(rec, LAYER) == -1 {
            let [l, t, r, b] = [0, 1, 2, 3].map(|k| self.g(rec, RECT + k));
            self.invalidate(l, t, r, b);
            self.shown = true;
        }
        Ok(())
    }

    /// The opaque background of "_O".
    fn fill_cell(&mut self, rec: i32, cell: [i32; 4]) {
        let (w, h) = (self.g(rec, SURFACE_WIDTH), self.g(rec, SURFACE_HEIGHT));
        let mut r = cell;
        if self.g(rec, LAYER) != -1 || !Self::clip(&mut r, &mut [], w, h) {
            return;
        }
        let c = [2, 1, 0].map(|k| i32::from(self.mem.u8(rec + BACK_COLOUR + k)));
        let alpha = self.g(rec, BACK_ALPHA).clamp(0, 0x100);
        for y in r[1]..r[3] {
            let at = self.g(rec, PIXELS) + y * self.g(rec, SURFACE_PITCH) + r[0] * 3;
            let Some(row) = self.mem.get_mut(at, ((r[2] - r[0]) * 3) as usize) else { continue };
            for (k, d) in row.iter_mut().enumerate() {
                let v = i32::from(*d);
                *d = (v + ((c[k % 3] - v) * alpha >> 8)) as u8;
            }
        }
    }

    fn find_glyph(&mut self, rec: i32, code: i32) -> Rc<Glyph> {
        let index = self.g(rec, INDEX);
        if let Some((_, glyph)) = self
            .text
            .pictures
            .range((index, i32::MIN)..=(index, i32::MAX))
            .map(|(_, v)| v)
            .find(|(c, _)| *c == code)
        {
            return glyph.clone();
        }
        let n = self.glyph_index(rec);
        if let Some(g) = self.text.glyphs[n].get(&code) {
            return g.clone();
        }
        let glyph = match self.request(rec) {
            None => Rc::new(self.host.glyph(None, code)),
            Some(font) => {
                let key = (font, code);
                if let Some(g) = self.text.made.get(&key) {
                    g.clone()
                } else {
                    let g = Rc::new(self.host.glyph(Some(&key.0), code));
                    if self.text.made.len() >= 16384 {
                        self.text.made.clear();
                    }
                    self.text.made.insert(key, g.clone());
                    g
                }
            }
        };
        self.text.glyphs[n].insert(code, glyph.clone());
        glyph
    }

    /// Blend a glyph into the surface, or into a picture for "_g". `blocks`
    /// draws every pixel as large as the edges are wide.
    fn draw_glyph(&mut self, rec: i32, mut x: i32, mut y: i32, ch: &[u8], blocks: bool) {
        let code = match ch {
            [a] => i32::from(i16::from(*a as i8) as u16),
            [a, b, ..] => i32::from(*a) << 8 | i32::from(*b),
            [] => return,
        };
        let glyph = self.find_glyph(rec, code);
        let ascent = match self.text.fonts.get(&self.g(rec, FONT)) {
            Some(f) => f.ascent,
            None => self.host.ascent(None),
        };
        let layer = self.g(rec, LAYER) != -1;
        if layer {
            x += self.g(rec, OFFSET_X);
            y += self.g(rec, OFFSET_Y);
        }
        let left = glyph.origin_x + x;
        let top = glyph.origin_y.map_or(y, |o| ascent - o + y);
        let (width, height) = (self.g(rec, SURFACE_WIDTH), self.g(rec, SURFACE_HEIGHT));
        let mut r = [left, top, left + glyph.width, top + glyph.height];
        if !Self::clip(&mut r, &mut [], width, height) {
            return;
        }
        let alpha = self.g(rec, ALPHA) as u32;
        // Without smoothing GDI draws whole pixels.
        let smooth = self.g(rec, ANTIALIAS) != 0;
        let coverage = |gx: i32, gy: i32| -> u32 {
            let v = glyph.bits.get(((gy - top) * glyph.pitch + gx - left) as usize);
            let v = u32::from(v.copied().unwrap_or(0));
            if smooth { v } else if v >= 32 { 64 } else { 0 }
        };
        let colour = [2, 1, 0].map(|k| self.g(rec, TEXT_R + k) as u32);
        if layer && !blocks {
            self.glyph_on_layer(rec, r, coverage, colour, alpha);
            return;
        }
        let (pixels, pitch) = (self.g(rec, PIXELS), self.g(rec, SURFACE_PITCH));
        let (ex, ey) = if blocks { (self.g(rec, EDGE_X), self.g(rec, EDGE_Y)) } else { (0, 0) };
        let Some(all) = self.mem.get_mut(pixels, (pitch * height).max(0) as usize) else { return };
        for gy in r[1]..r[3] {
            for gx in r[0]..r[2] {
                let v = coverage(gx, gy);
                if v == 0 {
                    continue;
                }
                let a = (v * 0xff >> 6).wrapping_mul(alpha) >> 8;
                for dy in -ey..=ey {
                    for dx in -ex..=ex {
                        let at = pitch * (gy + dy) + (gx + dx) * 3;
                        let Ok(at) = usize::try_from(at) else { continue };
                        let Some(p) = all.get_mut(at..at + 3) else { continue };
                        for (d, c) in p.iter_mut().zip(colour) {
                            let v = u32::from(*d);
                            *d = (c.wrapping_sub(v).wrapping_mul(a) >> 8).wrapping_add(v) as u8;
                        }
                    }
                }
            }
        }
    }

    fn glyph_on_layer(
        &mut self,
        rec: i32,
        r: [i32; 4],
        coverage: impl Fn(i32, i32) -> u32,
        [b, g, red]: [u32; 3],
        alpha: u32,
    ) {
        let picture = self.picture(self.g(rec, LAYER));
        let Some(f) = self.frame(picture, self.g(rec, LAYER_FRAME), false) else { return };
        let opaque = red << 24 | g << 16 | b << 8 | 0xff;
        for y in r[1].max(0)..r[3].min(f.height) {
            for x in r[0].max(0)..r[2].min(f.width) {
                let v = coverage(x, y);
                if v == 0 {
                    continue;
                }
                let a = (v * 0xff >> 6).wrapping_mul(alpha) & 0xff00;
                let at = self.pixel(&f, x, y, 4);
                if a == 0xff00 {
                    self.mem.set32(at, opaque as i32);
                    continue;
                }
                let d = self.mem.i32(at) as u32;
                let (share, sum) = layer_share(d & 0xff, a >> 8);
                let rb = d >> 8 & 0x00ff_00ff;
                let mixed = ((red << 16 | b).wrapping_sub(rb).wrapping_mul(share) >> 8)
                    .wrapping_add(rb)
                    & 0x00ff_00ff;
                let green = d & 0x00ff_0000;
                let green = ((g << 16).wrapping_sub(green).wrapping_mul(share) >> 8)
                    .wrapping_add(green)
                    & 0x00ff_0000;
                let v = (mixed << 8).wrapping_add(green).wrapping_add(sum);
                self.mem.set32(at, v as i32);
            }
        }
    }

    /// One step of the text that a task draws over frames.
    pub(crate) fn step_text(&mut self, c: usize) -> R<()> {
        let rec = Self::record(self.slots[c].text_record);
        let surface = self.slots[c].text_surface;
        self.p(rec, CONTEXT, c as i32);
        let at = self.g(rec, PTR);
        let target = if (0..COUNT).contains(&surface) { surface } else { -1 };
        self.text_step(rec, target, surface == self.display())?;
        if self.g(rec, PTR) != at {
            self.text.went_on = true;
        }
        if self.g(rec, STATE) == 0 {
            self.slots[c].flags &= !8;
            self.text.went_on = true;
        }
        Ok(())
    }
}

/// Share of the source in the result, and the alpha of the result.
fn layer_share(da: u32, sa: u32) -> (u32, u32) {
    let sum = 0xff - (0xff - da) * (0xff - sa) / 0xff;
    if da == 0 {
        return (0xff, sum);
    }
    let (a, b) = (f64::from(sa) * (1. / 255.), f64::from(da) * (1. / 255.));
    let q = a / b;
    (((q / (1. - a + q) * 255.) as u32).min(0xff), sum)
}

pub fn register(t: &mut Table) {
    // The record of the task, whose font is made again.
    t.on(0x0096, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if !(0..RECORDS).contains(&n) {
            return Ok(FAIL);
        }
        vm.slots[c].text_record = n;
        let rec = Vm::record(n);
        vm.p(rec, FONT_DIRTY, 1);
        vm.p(rec, GLYPHS_DIRTY, 0);
        Ok(NEXT)
    });
    // Draw a whole text now.
    t.on(0x0084, |vm, c, i| {
        let [surface, text] = vm.vs(c, i)?;
        let rec = Vm::record(vm.slots[c].text_record);
        vm.set_text(rec, text);
        let invalidate = surface == vm.display();
        let surface = if (0..COUNT).contains(&surface) { surface } else { -1 };
        vm.p(rec, CONTEXT, c as i32);
        // Waits inside such a text take their time in the original too. The
        // clock of a frame stands still here, so they are passed over.
        while vm.g(rec, STATE) != 0 {
            let at = vm.g(rec, PTR);
            vm.text_step(rec, surface, invalidate)?;
            if vm.g(rec, PTR) == at && vm.g(rec, STATE) != 0 {
                vm.p(rec, WAITS, 0);
            }
        }
        Ok(NEXT)
    });
    // Draw a text over the next frames. The task waits.
    t.on(0x0083, |vm, c, i| {
        let [surface, text] = vm.vs(c, i)?;
        vm.slots[c].text_surface = surface;
        let rec = Vm::record(vm.slots[c].text_record);
        vm.set_text(rec, text);
        vm.slots[c].flags |= 8;
        vm.text.went_on = true;
        if vm.g(rec, SKIP_KEYS) & 8 != 0 {
            vm.globals.insert(0x13b_52b4, 0);
        }
        Ok(NEXT)
    });
    t.on(0x0078, |vm, c, i| {
        let [x, y] = vm.vs(c, i)?;
        let rec = Vm::record(vm.slots[c].text_record);
        vm.p(rec, X, x);
        vm.p(rec, LEFT, x);
        vm.p(rec, Y, y);
        Ok(NEXT)
    });
    // The same with another start of the following lines.
    t.on(0x007a, |vm, c, i| {
        let [x, y, left] = vm.vs(c, i)?;
        let rec = Vm::record(vm.slots[c].text_record);
        vm.p(rec, X, x);
        vm.p(rec, LEFT, left);
        vm.p(rec, Y, y);
        Ok(NEXT)
    });
    // The number that the control code ~ sets.
    t.on(0x0069, |vm, c, i| vm.set(c, i, 0, vm.global(0x5e_3b00)));
    t.on(0x0079, |vm, c, i| {
        let rec = Vm::record(vm.slots[c].text_record);
        vm.set(c, i, 0, vm.g(rec, X))?;
        vm.set(c, i, 1, vm.g(rec, Y))
    });
    // The next character, which the text moves past.
    t.on(0x0066, |vm, c, i| {
        let rec = Vm::record(vm.slots[c].text_record);
        let at = vm.g(rec, PTR);
        let wide = vm.page.lead(vm.mem.u8(at));
        let v = if wide { vm.mem.u16(at) } else { vm.mem.u8(at).into() };
        vm.p(rec, PTR, at.wrapping_add(if wide { 2 } else { 1 }));
        vm.set(c, i, 0, v)
    });
    t.on(0x00b4, |vm, c, i| pair(vm, c, i, LAYER));
    t.on(0x00b6, |vm, c, i| pair(vm, c, i, OFFSET_X));
    t.on(0x00b5, |vm, c, i| get_pair(vm, c, i, LAYER));
    t.on(0x00b7, |vm, c, i| get_pair(vm, c, i, OFFSET_X));
    // Keep a copy of the record to draw the text again from.
    t.on(0x00a0, |vm, c, i| {
        let text = vm.v(c, i, 0)?;
        let n = vm.slots[c].text_record;
        let rec = Vm::record(n);
        vm.set_text(rec, text);
        let snapshot = SNAPSHOTS + n * SNAPSHOT_SIZE;
        vm.mem.set32(snapshot + SNAPSHOT_LIMIT, text);
        vm.mem.copy(snapshot, rec, SIZE);
        Ok(NEXT)
    });
    // Draw what was shown before at once, and go on from there.
    t.on(0x00a1, |vm, c, i| {
        let owner = vm.v(c, i, 0)?;
        let n = vm.slots[c].text_record;
        let (rec, snapshot) = (Vm::record(n), SNAPSHOTS + n * SNAPSHOT_SIZE);
        vm.mem.copy(rec, snapshot, SIZE);
        let waits = vm.g(rec, WAITS);
        vm.p(rec, CONTEXT, c as i32);
        let surface = usize::try_from(owner)
            .ok()
            .and_then(|s| vm.slots.get(s))
            .map(|s| s.text_surface)
            .filter(|s| (0..COUNT).contains(s))
            .unwrap_or(-1);
        let limit = vm.mem.i32(snapshot + SNAPSHOT_LIMIT);
        if (vm.g(rec, PTR) as u32) < limit as u32 {
            let saved = vm.mem.u8(limit);
            vm.mem.set8(limit, 0);
            vm.p(rec, WAITS, 0);
            vm.text_step(rec, surface, false)?;
            vm.mem.set8(limit, saved);
            vm.step_back(rec);
            if saved != 0 {
                vm.p(rec, STATE, 2);
            }
        }
        vm.p(rec, WAITS, waits);
        vm.release_font(rec);
        if vm.g(rec, STATE) != 0 {
            vm.p(rec, FONT_DIRTY, 1);
            vm.text_step(rec, surface, false)?;
            vm.release_font(rec);
        }
        let at = vm.g(rec, PTR);
        vm.mem.set32(snapshot + SNAPSHOT_LIMIT, at);
        for field in [CHAR_TIME, WAIT_START, WAITS] {
            let v = vm.g(rec, field);
            vm.p(snapshot, field, v);
        }
        vm.set(c, i, 1, vm.g(rec, STATE))
    });
    // 2.50: a picture that stands for a character.
    t.on(0x009c, |vm, c, i| {
        let [index, text] = vm.vs(c, i)?;
        let key = (vm.slots[c].text_record, index);
        if text == 0 {
            vm.text.pictures.remove(&key);
            return Ok(NEXT);
        }
        let code = i32::from(vm.mem.u8(text)) << 8 | i32::from(vm.mem.u8(text + 1));
        let (w, h, at) = (vm.v(c, i, 2)?, vm.v(c, i, 3)?, vm.v(c, i, 4)?);
        let size = i64::from(w) * i64::from(h);
        if w < 0 || h < 0 || size > 0x100_0000 {
            return Ok(FAIL);
        }
        let glyph = Glyph {
            width: w,
            height: h,
            origin_x: 0,
            origin_y: None,
            advance: w,
            pitch: w,
            bits: vm.mem.vec(at, size as usize),
        };
        vm.text.pictures.insert(key, (code, Rc::new(glyph)));
        Ok(NEXT)
    });
    // The fixed pitch Japanese faces: 32 bytes each, an empty one last.
    t.on(0x006f, |vm, c, i| {
        vm.v(c, i, 0)?;
        let faces = vm.host.faces();
        let block = vm.alloc((faces.len() as i32 + 1) * 32)?;
        for (k, face) in faces.iter().enumerate() {
            vm.mem.write(block + 32 * k as i32, &face[..face.len().min(31)]);
        }
        vm.set(c, i, 1, block)
    });
}

fn get_pair(vm: &mut Vm, c: usize, i: &super::Instruction, field: i32) -> R {
    let rec = Vm::record(vm.slots[c].text_record);
    vm.set(c, i, 0, vm.g(rec, field))?;
    vm.set(c, i, 1, vm.g(rec, field + 1))
}
fn pair(vm: &mut Vm, c: usize, i: &super::Instruction, field: i32) -> R {
    let [a, b] = vm.vs(c, i)?;
    let rec = Vm::record(vm.slots[c].text_record);
    vm.p(rec, field, a);
    vm.p(rec, field + 1, b);
    Ok(NEXT)
}
