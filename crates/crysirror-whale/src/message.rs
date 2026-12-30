// SPDX-License-Identifier: MPL-2.0
//! The message window: how a line of the story is broken, what it waits for,
//! how its letters appear, and the pages kept of it.
use crate::{
    letters::{BLANK, BREAK, Glyph, Grid, Pen, Style, lay, reading},
    script::arguments,
    stage::Kept,
    value::{decode, lead},
};
use anyhow::Result;
use serde_json::Value as Json;
use std::collections::VecDeque;

/// Pages that are kept.
pub(crate) const PAGES: usize = 200;
/// Milliseconds in which a letter fades in.
const FADE: u64 = 256;

/// What a text waits for once it is all there.
pub(crate) mod wait {
    pub const NONE: i32 = 0;
    /// A click, and it goes on behind the last letter.
    pub const CLICK: i32 = 1;
    /// A new page.
    pub const PAGE: i32 = 2;
}

/// How letters stand and how fast they come. Scripts change all of it.
#[derive(Clone, Debug)]
pub(crate) struct Shape {
    pub at: [i32; 2],
    /// Moves the text up or down without the window.
    pub shift: i32,
    pub grid: Grid,
    pub columns: i32,
    pub rows: i32,
    pub log: Grid,
    pub log_columns: i32,
    pub log_rows: i32,
    /// What a line and one before an empty line wait for.
    pub ends: [i32; 2],
    /// Whether quotes, and other texts, are indented.
    pub indents: [i32; 2],
}
impl Default for Shape {
    fn default() -> Self {
        Self {
            at: [0; 2],
            shift: 0,
            grid: Grid { size: [24; 2], gap: [0, 12] },
            columns: 25,
            rows: 3,
            log: Grid { size: [24; 2], gap: [0, 12] },
            log_columns: 27,
            log_rows: 3,
            ends: [0, 2],
            indents: [1, 0],
        }
    }
}

/// One page of the log.
#[derive(Clone, Debug, Default)]
pub(crate) struct Page {
    pub text: Vec<u8>,
    pub tag: Vec<u8>,
    pub lines: i32,
    /// Where it stands: the script's hash and the line.
    pub at: (u64, i32),
    /// How many states were pushed before it, and what a script noted.
    pub pushed: i32,
    pub flag: i32,
    pub sprites: Vec<Kept>,
}

/// Speeds of the settings the window follows.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Pace {
    pub letter: i32,
    pub auto: i32,
    pub auto_letter: i32,
    /// Rests at the end of a sentence, in letters.
    pub rest: i32,
    pub fade: bool,
    /// All at once.
    pub moment: bool,
    /// Without waiting for the player.
    pub fast: bool,
}

#[derive(Default)]
pub(crate) struct Message {
    pub shape: Shape,
    glyphs: Vec<Glyph>,
    /// When letters began to show; those after them do not yet.
    shown: Vec<u64>,
    /// Letters there were when the present ones began to come.
    start: usize,
    since: u64,
    rests: VecDeque<usize>,
    /// Bytes of the line that were set on pages before.
    pub rest: usize,
    column: i32,
    indent: i32,
    line: i32,
    fresh: bool,
    pub wait: i32,
    /// When a text goes on by itself.
    pub due: u64,
    pub pages: VecDeque<Page>,
    /// How many pages the log may go back.
    pub count: i32,
    /// Somebody is told when a text waits.
    pub waits: bool,
    pub flag: i32,
}

/// Letters that may stand past the end of a line.
const HANGS: [[u8; 2]; 5] = [[0x81, 0x41], [0x81, 0x42], [0x81, 0x6a], [0x81, 0x76], [0x81, 0x78]];
const OPENS: [[u8; 2]; 3] = [[0x81, 0x75], [0x81, 0x69], [0x81, 0x77]];

impl Message {
    pub fn new() -> Self {
        let mut own = Self { fresh: false, count: 1, ..Self::default() };
        own.pages.push_back(Page::default());
        own
    }
    pub fn page(&mut self) -> &mut Page {
        if self.pages.is_empty() {
            self.pages.push_back(Page::default());
        }
        let last = self.pages.len() - 1;
        &mut self.pages[last]
    }
    /// A page counted back from the present one.
    pub fn past(&self, n: i32) -> Option<&Page> {
        let at = self.pages.len().checked_sub(1 + usize::try_from(n).ok()?)?;
        self.pages.get(at)
    }
    pub fn name(&self) -> &[u8] {
        self.pages.back().map_or(&[], |page| &page.tag)
    }
    pub fn begun(&self) -> bool {
        self.pages.back().is_some_and(|page| !page.text.is_empty())
    }
    fn write(&mut self, text: &[u8]) {
        let page = self.page();
        if page.text.len() + text.len() < 1024 {
            page.text.extend(text);
        }
    }
    fn new_line(&mut self) {
        let mut text = vec![BREAK];
        text.extend(vec![BLANK; self.indent as usize]);
        self.write(&text);
        self.line += 1;
        self.column = self.indent;
        self.fresh = true;
    }
    fn put(&mut self, sign: &[u8], pace: Pace, jump: bool) {
        if !jump && !matches!(sign, b" " | [0x81, 0x40]) {
            let [x, y] = self.shape.grid.place(self.column, self.line);
            for one in decode(sign).chars().take(1) {
                let size = self.shape.grid.size[0].into();
                self.glyphs.push(Glyph { at: [x.into(), y.into()], size, sign: one, ruby: None });
            }
            if matches!(sign, [0x81, 0x41 | 0x42]) {
                let now = self.glyphs.len();
                self.rests.extend(std::iter::repeat_n(now, pace.rest.max(0) as usize));
            }
        }
        self.fresh = false;
        self.column += sign.len() as i32;
        self.due += (pace.letter + pace.auto_letter).max(0) as u64;
    }

    /// Sets a line of the story from where it was left. `next` has the
    /// lengths of the two lines after it. Tags are handed to `tag`.
    pub fn lay(
        &mut self,
        text: &[u8],
        next: [usize; 2],
        pace: Pace,
        jump: bool,
        now: u64,
        mut tag: impl FnMut(&str, &[Vec<u8>]) -> Result<()>,
    ) -> Result<()> {
        let limit = 2 * self.shape.columns;
        let own = &text[self.rest.min(text.len())..];
        if self.column == 0 {
            let mut first = own;
            if own.first() == Some(&b'[')
                && let Some(end) = own.iter().position(|b| *b == b']')
            {
                first = &own[end + 1..];
            }
            if first.len() > 1 && OPENS.iter().any(|sign| first.starts_with(sign)) {
                self.indent = if self.shape.indents[0] != 0 { 2 } else { 0 };
            } else if self.shape.indents[1] == 0 {
                self.indent = 0;
            } else {
                self.indent = 2;
                if !self.fresh {
                    self.write(&[BLANK; 2]);
                }
                self.column = 2;
            }
        }
        let mut at = self.rest;
        let mut from = at;
        let mut ruby: Option<(i32, usize)> = None;
        self.wait = wait::NONE;
        let wait = loop {
            let Some(&b) = text.get(at) else {
                self.write(&text[from.min(text.len())..]);
                self.rest = text.len();
                let kind = if self.shape.ends[1] == 0 || next[0] != 0 {
                    self.shape.ends[0]
                } else if self.shape.ends[1] & 4 != 0 {
                    2 - i32::from(next[1] != 0)
                } else {
                    self.shape.ends[1]
                };
                if kind == 0 || !self.waits {
                    if !self.fresh {
                        self.indent = 0;
                        self.new_line();
                    }
                    (self.indent, self.column, self.rest) = (0, 0, 0);
                    return Ok(());
                }
                break kind;
            };
            match b {
                b'@' | b'\\' => {
                    self.write(&text[from..at]);
                    self.rest = at + 1;
                    if self.waits {
                        break if b == b'@' { wait::CLICK } else { wait::PAGE };
                    }
                    from = at + 1;
                }
                b'[' => {
                    self.write(&text[from..at]);
                    let end = text[at..].iter().position(|b| *b == b']').map_or(text.len(), |n| at + n);
                    let inside = &text[at + 1..end];
                    let name = inside.iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
                    let args = arguments(&inside[name..]);
                    match &inside[..name] {
                        b"n" => self.new_line(),
                        b"i" => self.column = args.first().map_or(0, |arg| crate::value::number(arg) as i32),
                        name => tag(&decode(name), &args)?,
                    }
                    (at, from) = (end, end + 1);
                    self.rest = from;
                }
                b'{' => ruby = Some((self.column, self.glyphs.len())),
                b'}' => ruby = None,
                b'/' if ruby.is_some() => {
                    let (column, first) = ruby.take().unwrap_or_default();
                    let end = text[at..].iter().position(|b| *b == b'}').map_or(text.len(), |n| at + n);
                    if !jump {
                        let grid = self.shape.grid;
                        let [from, to] = [column, self.column].map(|column| grid.place(column, self.line)[0]);
                        let y = grid.place(0, self.line)[1] - grid.size[1] / 2;
                        let order = self.glyphs.len();
                        let count = (order - first) as i32;
                        self.glyphs.extend(reading(&text[at + 1..end], from, to, count, y, grid, order));
                    }
                    at = end;
                }
                _ => {
                    let size = if lead(b) && at + 1 < text.len() { 2 } else { 1 };
                    let sign = &text[at..at + size];
                    if self.column > limit {
                        let hangs = |sign: Option<&[u8]>| sign.is_some_and(|sign| HANGS.iter().any(|own| own == sign));
                        if !hangs(Some(sign)) || hangs(text.get(at + 2..at + 4)) {
                            self.write(&text[from..at]);
                            (from, self.rest) = (at, at);
                            self.new_line();
                            continue;
                        }
                    }
                    self.put(sign, pace, jump);
                    at += size - 1;
                }
            }
            at += 1;
        };
        let lines = self.line + 1;
        self.page().lines = lines;
        self.due += (pace.letter + pace.auto).max(0) as u64 + now;
        if self.rest >= text.len() {
            self.rest = 0;
            if wait & 1 == 0 {
                self.fresh = false;
                (self.indent, self.column) = (0, 0);
            }
        }
        self.wait = wait;
        Ok(())
    }

    /// Letters of the text itself; those of readings follow them.
    fn letters(&self) -> usize {
        self.glyphs.len()
    }
    pub fn begin(&mut self, now: u64) {
        self.since = now;
        self.shown.truncate(self.start);
    }
    /// Lets letters appear. True while some do not show yet.
    pub fn appear(&mut self, now: u64, pace: Pace) -> bool {
        let all = self.letters();
        let done = |own: &Self| {
            own.shown.len() >= all && (!pace.fade || own.shown.last().is_none_or(|at| now >= at + FADE))
        };
        if done(self) {
            return false;
        }
        if pace.letter <= 0 || pace.moment {
            self.shown.resize(all, 0);
            self.shown.fill(0);
            return false;
        }
        let gone = now.saturating_sub(self.since) / pace.letter as u64;
        let mut count = (self.start + gone as usize).min(all);
        while self.rests.front().is_some_and(|rest| *rest <= self.shown.len()) && self.shown.len() < self.start {
            self.rests.pop_front();
        }
        if let Some(rest) = self.rests.front().copied()
            && rest < count
        {
            count = rest;
            self.rests.pop_front();
            self.since += pace.letter as u64;
        }
        while self.shown.len() < count {
            self.shown.push(now);
        }
        !pace.fast
    }
    /// Sets the page again after its letters or their places changed.
    pub fn relay(&mut self) {
        let grid = self.shape.grid;
        let text = self.pages.back().map_or(&[][..], |page| &page.text);
        self.glyphs = lay(text, grid);
        let top = f64::from(grid.gap[1].max(0));
        self.glyphs.iter_mut().for_each(|glyph| glyph.at[1] -= top);
        self.start = 0;
        self.finish();
    }
    pub fn finish(&mut self) {
        let all = self.letters();
        self.shown.clear();
        self.shown.resize(all, 0);
        self.start = if self.wait & 1 != 0 { all } else { 0 };
        self.rests.clear();
    }
    /// Begins a new page. The letters stay until `clear`.
    pub fn turn(&mut self, sprites: Vec<Kept>) {
        self.page().sprites = sprites;
        self.pages.push_back(Page::default());
        if self.pages.len() > PAGES {
            self.pages.pop_front();
        }
        self.count = (self.count + 1).min(PAGES as i32);
        (self.due, self.wait) = (0, wait::NONE);
    }
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.shown.clear();
        self.rests.clear();
        (self.start, self.line, self.column, self.indent) = (0, 0, 0, 0);
        self.fresh = false;
    }
    /// Forgets everything that was said.
    pub fn format(&mut self) {
        self.pages.clear();
        self.pages.push_back(Page::default());
        self.count = 1;
        (self.due, self.wait, self.rest) = (0, wait::NONE, 0);
        self.clear();
    }
    /// Place of the last letter, in the window.
    pub fn last(&self) -> [i32; 2] {
        let last = self.glyphs.iter().rev().find(|glyph| glyph.ruby.is_none());
        last.map_or([0; 2], |glyph| [glyph.at[0] as i32 + self.shape.grid.size[0], glyph.at[1] as i32])
    }
    pub fn layers(&self, pen: &Pen, style: Style, scale: f64, now: u64, fade: bool) -> Vec<Json> {
        let Shape { at, shift, grid, .. } = &self.shape;
        let at = [f64::from(at[0]), f64::from(at[1] + shift)];
        let extent = [0, 1].map(|i| self.glyphs.iter().fold(1.0, |most: f64, glyph| most.max(glyph.at[i])));
        let extent = [0, 1].map(|i| extent[i] + 2.0 * f64::from(grid.size[i]));
        pen.draw(&self.glyphs, at, extent, scale, style, |n| match self.shown.get(n) {
            Some(since) if fade && *since > 0 => (now.saturating_sub(*since) * 255 / FADE).min(255) as u8,
            Some(_) => 255,
            None => 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::encode;

    fn window() -> Message {
        let mut own = Message::new();
        own.shape.columns = 4;
        own.waits = true;
        own
    }

    #[test]
    fn lines_break_and_wait_as_the_scripts_say() {
        let mut own = window();
        let text = encode("「一二三四五六七@八九\\十");
        let pace = Pace { letter: 20, ..Pace::default() };
        own.lay(&text, [0, 0], pace, false, 0, |_, _| Ok(())).unwrap();
        assert_eq!(own.wait, wait::CLICK);
        // Five letters fit, and the next line is indented for the quote.
        assert_eq!(own.glyphs[5].at, [24.0, 36.0]);
        own.finish();
        own.lay(&text, [0, 0], pace, false, 0, |_, _| Ok(())).unwrap();
        assert_eq!((own.wait, own.rest), (wait::PAGE, encode("「一二三四五六七@八九\\").len()));
        assert_eq!(own.start, 8);
        own.begin(1000);
        assert!(own.appear(1040, pace));
        assert_eq!(own.shown.len(), 10);
        own.turn(vec![]);
        own.clear();
        own.lay(&text, [0, 0], pace, false, 0, |_, _| Ok(())).unwrap();
        assert_eq!((own.wait, own.rest, own.glyphs.len()), (wait::PAGE, 0, 1));
        assert_eq!(decode(&own.pages[0].text), "「一二三四\x0c\x01\x01五六七八\x0c\x01\x01九");
    }

    #[test]
    fn a_line_before_an_empty_one_ends_the_page() {
        let mut own = window();
        own.lay(&encode("一"), [2, 0], Pace::default(), false, 0, |_, _| Ok(())).unwrap();
        assert_eq!((own.wait, own.line), (wait::NONE, 1));
        own.lay(&encode("二[n]三"), [0, 0], Pace::default(), false, 0, |_, _| Ok(())).unwrap();
        assert_eq!((own.wait, own.glyphs[2].at), (wait::PAGE, [0.0, 72.0]));
    }
}
