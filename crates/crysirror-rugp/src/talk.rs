// SPDX-License-Identifier: MPL-2.0
//! The window of the messages: pages of text that appear letter by letter,
//! what waits for a key and choices within the text.
use crysirror_runtime::classic::{
    fonts::{Fonts, Letter, Style},
    sheet::{Art, Rect},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;

pub(crate) const FONT: &str = "ＭＳ Ｐゴシック";
/// Size of the letters, the free space around the text and between lines.
const SIZE: i32 = 24;
const MARGIN: i32 = 8;
const ROW: i32 = 4;
const BLANK: i32 = 3;
const READING: i32 = 11;
/// What a line with readings is lower.
const RAISE: i32 = 8;
const HIGHLIGHT: [u8; 3] = [0xE0, 0x40, 0x40];

/// How messages of the two versions differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Manner {
    #[default]
    First,
    /// A page that is full waits for a key and goes on with a new one.
    Second,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Token {
    Letter(char),
    Reading(char),
    Line,
    /// Waits for a key, and then begins a new page if told so.
    Key(bool),
    Page,
    Pause,
    /// Begin and end of a choice.
    From(usize),
    To(usize),
}

/// What it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Caret {
    /// A key, and the page goes on.
    More,
    /// A key, and a new page begins.
    Page,
    /// The page is full.
    Full,
    Choice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Cell {
    c: char,
    x: i32,
    y: i32,
    reading: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Item {
    pub text: String,
    /// What it answers and where it leads.
    pub answer: i32,
    pub target: Option<String>,
    /// 1 and others cannot be chosen.
    pub style: u32,
    from: [i32; 2],
    to: [i32; 2],
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Talk {
    manner: Manner,
    /// Size of the window within its frame.
    size: [i32; 2],
    queue: VecDeque<Token>,
    page: Vec<Cell>,
    pen: [i32; 2],
    /// It begins a line.
    fresh: bool,
    /// The line has readings.
    raised: bool,
    /// How far the page has moved up, from where and since when.
    risen: i32,
    rose: i32,
    moved: u64,
    pub caret: Option<Caret>,
    pub items: Vec<Item>,
    pub chosen: Option<usize>,
    /// Milliseconds for a letter, or less than nothing for the setting.
    pub speed: i32,
    next: u64,
}

/// Characters that never begin a line.
fn hangs(c: char) -> bool {
    "。、，」』）ー".contains(c)
}
fn blank(c: char) -> bool {
    matches!(c, ' ' | '\u{3000}')
}
fn style(size: i32) -> Style {
    Style { points: size, dpi: 72, colour: [255; 3], ..Style::default() }
}
/// What a character takes of a line: its box, one more for the edge and the
/// space between two.
fn width(fonts: &mut Fonts, c: char) -> i32 {
    match (c, fonts.ink(FONT, style(SIZE), c)) {
        (' ', _) => SIZE / 2 + BLANK,
        ('\u{3000}', _) | (_, None) => SIZE + BLANK,
        ('─', Some((_, width))) => width - 1,
        (_, Some((_, width))) => width + 1 + BLANK,
    }
}

impl Talk {
    pub fn new(manner: Manner) -> Self {
        let mut out = Self { manner, speed: -1, ..Self::default() };
        out.turn();
        out
    }
    pub fn resize(&mut self, size: [i32; 2]) {
        self.size = size;
    }
    fn turn(&mut self) {
        self.page.clear();
        self.pen = [MARGIN; 2];
        self.fresh = true;
        self.raise();
        (self.risen, self.rose) = (0, 0);
    }
    /// Makes room for readings when the line that begins has some.
    fn raise(&mut self) {
        let line = self.queue.iter().take_while(|t| !matches!(t, Token::Line | Token::Page | Token::Key(true)));
        self.raised = line.clone().any(|token| matches!(token, Token::Reading(_)));
        if self.raised {
            self.pen[1] += RAISE;
        }
    }
    /// Adds a text in the codes of the scripts.
    pub fn say(&mut self, text: &str) {
        let empty = self.queue.is_empty();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            let token = match c {
                '\0' => break,
                '\u{1}' => Token::Key(true),
                '\u{2}' => Token::Key(false),
                '\u{3}' => Token::Pause,
                '\u{5}' => Token::Page,
                '\n' => Token::Line,
                '\u{11}' => match chars.next() {
                    Some(c) => Token::Reading(c),
                    None => break,
                },
                c if c < ' ' => continue,
                c => Token::Letter(c),
            };
            self.queue.push_back(token);
        }
        if empty && self.page.is_empty() && self.fresh && !self.raised {
            self.raise();
        }
    }
    pub fn add(&mut self, text: String, answer: i32, target: Option<String>) {
        let text = match self.manner {
            Manner::First => text,
            Manner::Second => format!("{}、{text}", self.items.len() + 1),
        };
        self.items.push(Item { text, answer, target, style: 0, from: [0; 2], to: [0; 2] });
    }
    /// Shows the choices at once.
    pub fn ask(&mut self, fonts: &mut Fonts, now: u64) {
        self.finish(fonts, now);
        for i in 0..self.items.len() {
            self.queue.push_back(Token::From(i));
            let text = self.items[i].text.clone();
            self.say(&text);
            self.queue.push_back(Token::To(i));
            if self.manner == Manner::First || i + 1 < self.items.len() {
                self.queue.push_back(Token::Line);
            }
        }
        self.caret = None;
        self.finish(fonts, now);
        self.caret = Some(Caret::Choice);
        self.chosen = None;
        // All of them are to be seen.
        self.risen = self.risen.max(self.pen[1] + MARGIN - self.size[1]).max(0);
        self.rose = self.risen;
    }
    /// The choices are gone and so is their page.
    pub fn answered(&mut self) {
        self.items.clear();
        self.caret = None;
        self.chosen = None;
        self.turn();
    }
    fn line(&mut self) {
        self.pen = [MARGIN, self.pen[1] + SIZE + ROW];
        self.fresh = true;
        self.raise();
    }
    /// Whether another line would not fit.
    fn full(&self) -> bool {
        let line = SIZE + ROW;
        self.manner == Manner::Second && self.pen[1] + 2 * line >= self.size[1]
    }
    fn rise(&mut self, now: u64) {
        let low = self.pen[1] + SIZE + MARGIN - self.size[1];
        if low > self.risen {
            self.rose = self.shift(now);
            self.risen = low;
            self.moved = now;
        }
    }
    /// How far the page is up now.
    fn shift(&self, now: u64) -> i32 {
        let past = now.saturating_sub(self.moved).min(300) as i32;
        self.rose + (self.risen - self.rose) * past / 300
    }
    /// Does one token. False when it waits for a key instead.
    fn put(&mut self, fonts: &mut Fonts, now: u64, choosing: bool) -> bool {
        let Some(token) = self.queue.front().copied() else { return true };
        match token {
            Token::Letter(c) => {
                let limit = self.size[0] - MARGIN - 13 * SIZE / 8;
                let x = self.pen[0];
                let hung = hangs(c) && x < if self.manner == Manner::First { limit + SIZE } else { self.size[0] - MARGIN };
                if x >= limit && x > MARGIN && !hung {
                    if self.full() && !choosing {
                        self.caret = Some(Caret::Full);
                        return false;
                    }
                    self.line();
                    self.rise(now);
                }
                self.queue.pop_front();
                if self.manner == Manner::Second && self.fresh && blank(c) {
                    return true;
                }
                self.fresh = false;
                let wide = width(fonts, c);
                if !blank(c) {
                    self.page.push(Cell { c, x: self.pen[0], y: self.pen[1], reading: false });
                }
                self.pen[0] += wide;
                return true;
            }
            Token::Reading(c) => {
                let x = self.pen[0] - 8 - SIZE / 2;
                self.page.push(Cell { c, x, y: self.pen[1] - RAISE, reading: true });
            }
            Token::Line => {
                if self.full() && !choosing {
                    self.queue.pop_front();
                    self.caret = Some(Caret::Full);
                    return false;
                }
                self.queue.pop_front();
                self.line();
                if self.queue.front().is_some_and(|next| !matches!(next, Token::Key(_) | Token::Page)) {
                    self.rise(now);
                }
                return true;
            }
            Token::Key(page) => {
                self.queue.pop_front();
                self.caret = Some(if page { Caret::Page } else { Caret::More });
                return false;
            }
            Token::Page => {
                self.queue.pop_front();
                self.turn();
                return true;
            }
            Token::Pause => {}
            Token::From(i) => self.items[i].from = self.pen,
            Token::To(i) => self.items[i].to = self.pen,
        }
        self.queue.pop_front();
        true
    }
    fn finish(&mut self, fonts: &mut Fonts, now: u64) {
        while !self.queue.is_empty() {
            if !self.put(fonts, now, true) {
                self.pass();
            }
        }
    }
    /// Goes on after a key.
    fn pass(&mut self) {
        match self.caret.take() {
            Some(Caret::Page | Caret::Full) => self.turn(),
            Some(Caret::More) | None => {}
            Some(Caret::Choice) => self.caret = Some(Caret::Choice),
        }
    }
    /// Whether all of it was shown and read.
    pub fn done(&self) -> bool {
        self.queue.is_empty() && self.caret.is_none()
    }
    /// A step of the text. `setting` is the time for a letter that the player
    /// likes, `quick` 1 shows all at once and 2 waits for no key, as `auto`
    /// does.
    pub fn step(&mut self, fonts: &mut Fonts, now: u64, key: bool, setting: i32, quick: i32, auto: bool) {
        let fixed = self.speed <= -10;
        let quick = if fixed { 0 } else { quick };
        let passes = quick >= 2 || auto && !fixed;
        let speed = match self.speed {
            own if own <= -10 => -own,
            -2 => 0,
            own if own < 0 => setting,
            own => own,
        };
        let speed = speed.clamp(0, if self.manner == Manner::First { 600 } else { 3000 }) as u64;
        if self.caret.is_some_and(|caret| caret != Caret::Choice) {
            if !key && !passes {
                return;
            }
            self.pass();
            self.next = now;
        } else if key && !fixed {
            // The rest of the page at once.
            while !self.queue.is_empty() && self.put(fonts, now, false) {}
            return;
        }
        self.next = self.next.max(now.saturating_sub(100));
        while !self.queue.is_empty() && self.next <= now {
            let token = self.queue[0];
            if !self.put(fonts, now, false) {
                if !passes {
                    return;
                }
                self.pass();
                continue;
            }
            if quick < 1 {
                self.next += match token {
                    Token::Letter(_) | Token::Page => speed,
                    Token::Pause => speed + 250,
                    _ => 0,
                };
            }
        }
    }
    /// Draws the page. The place is that of the window within its frame.
    pub fn draw(&self, fonts: &mut Fonts, place: Rect, now: u64, carets: &dyn Fn(Caret) -> Option<Art>) -> Vec<Art> {
        let mut out = vec![];
        let up = self.shift(now);
        let at = [place[0], place[1] - up];
        if self.caret == Some(Caret::Choice)
            && let Some([x, y, w, h]) = self.chosen.and_then(|i| self.frame(i))
        {
            let rect = [at[0] + x, at[1] + y, w, h];
            // The ground at half its light, and the colour on it.
            out.push(Art::solid(rect, [0; 3], 128));
            out.push(Art::solid(rect, HIGHLIGHT.map(|n| (u32::from(n) * 200 / 256) as u8), 255).with("blend", json!("add")));
        }
        for (reading, size) in [(false, SIZE), (true, READING)] {
            let letters: Vec<Letter> = self
                .page
                .iter()
                .filter(|cell| cell.reading == reading)
                .map(|cell| {
                    let left = fonts.ink(FONT, style(size), cell.c).map_or(0, |(left, _)| left);
                    Letter { c: cell.c, x: at[0] + cell.x - left, y: at[1] + cell.y, style: style(size) }
                })
                .collect();
            out.extend(fonts.draw(FONT, &letters, place, Some([0; 3])));
        }
        if let Some(caret) = self.caret.filter(|caret| *caret != Caret::Choice)
            && let Some(art) = carets(caret)
        {
            out.push(art.moved([at[0] + self.pen[0], at[1] + self.pen[1]]));
        }
        out.into_iter().filter_map(|art| art.cut(place)).collect()
    }
    /// The place of a choice on the page.
    fn frame(&self, i: usize) -> Option<Rect> {
        let own = self.items.get(i)?;
        let rows = own.to[1] - own.from[1];
        let wide = if rows > 0 { self.size[0] - own.from[0] } else { own.to[0] - own.from[0] };
        Some([own.from[0], own.from[1], wide, rows + SIZE + if self.manner == Manner::Second { 2 } else { 0 }])
    }
    /// The choice under a place in the window.
    pub fn under(&self, [x, y]: [i32; 2], now: u64) -> Option<usize> {
        let y = y + self.shift(now);
        let inside = |[l, t, w, h]: Rect| x >= l && x < l + w && y >= t && y < t + h;
        (0..self.items.len()).find(|i| self.items[*i].style & 0xB == 0 && self.frame(*i).is_some_and(inside))
    }
    #[cfg(test)]
    fn text(&self) -> String {
        self.page.iter().map(|cell| cell.c).collect()
    }
}

/// The turning triangle that waits for a key, as pixels. `size` is the size
/// of the letters and `turn` the angle.
pub(crate) fn caret(kind: Caret, turn: f32) -> ([u32; 2], Vec<u8>) {
    let size = SIZE as f32;
    let (sine, cosine) = ((turn.sin() * 4.0).trunc(), (turn.cos() * size * 0.5).trunc());
    let half = size / 2.0;
    let (front, back) = if kind == Caret::More {
        let near = [[sine + 4.0, half + cosine], [4.0 - sine, half - cosine], [size, half]];
        let shade = [
            [(sine / 2.0).trunc() + 6.0, half + cosine - sine + 3.0],
            [6.0 - (sine / 2.0).trunc(), half + sine - cosine + 3.0],
            [size + 2.0, half + 2.0],
        ];
        (near, shade)
    } else {
        let near = [[half + cosine, sine + 4.0], [half - cosine, 4.0 - sine], [half, size]];
        let shade = [
            [half + cosine - sine + 3.0, (sine / 2.0).trunc() + 6.0],
            [half + sine - cosine + 3.0, 6.0 - (sine / 2.0).trunc()],
            [half + 2.0, size + 2.0],
        ];
        (near, shade)
    };
    let all = SIZE as u32 + 8;
    let inside = |[a, b, c]: [[f32; 2]; 3], x: f32, y: f32| {
        let side = |p: [f32; 2], q: [f32; 2]| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
        let sides = [side(a, b), side(b, c), side(c, a)];
        sides.iter().all(|n| *n >= 0.0) || sides.iter().all(|n| *n <= 0.0)
    };
    let mut out = Vec::with_capacity((all * all * 4) as usize);
    for y in 0..all {
        for x in 0..all {
            let cover = |shape| {
                let points = [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]];
                points.iter().filter(|[u, v]| inside(shape, x as f32 + u, y as f32 + v)).count() as u32
            };
            let (white, black) = (cover(front), cover(back));
            let part = (white + black * (4 - white) / 4).min(4);
            let light = if part == 0 { 0 } else { (white * 255 / part).min(255) as u8 };
            out.extend([light, light, light, (part * 255 / 4) as u8]);
        }
    }
    ([all; 2], out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn talk(manner: Manner) -> (Talk, Fonts) {
        let mut talk = Talk::new(manner);
        talk.resize([320, 120]);
        (talk, Fonts::new(None, None))
    }

    #[test]
    fn letters_come_one_by_one_until_a_key_is_waited_for() {
        let (mut talk, mut fonts) = talk(Manner::First);
        talk.next = 1000;
        talk.say("あい\u{3}う\u{1}\0えお");
        talk.step(&mut fonts, 1000, false, 60, 0, false);
        assert_eq!(talk.text(), "あ");
        talk.step(&mut fonts, 1060, false, 60, 0, false);
        talk.step(&mut fonts, 1120, false, 60, 0, false);
        assert_eq!(talk.text(), "あい");
        for now in 1121..1500 {
            talk.step(&mut fonts, now, false, 60, 0, false);
        }
        assert_eq!((talk.text().as_str(), talk.caret), ("あいう", Some(Caret::Page)));
        talk.step(&mut fonts, 1501, true, 60, 0, false);
        assert!(talk.done() && talk.page.is_empty());
    }

    #[test]
    fn a_key_shows_the_rest_and_quick_reading_waits_for_none() {
        let (mut talk, mut fonts) = talk(Manner::First);
        talk.say("一二三\u{2}四五\u{1}");
        talk.step(&mut fonts, 0, true, 60, 0, false);
        assert_eq!((talk.text().as_str(), talk.caret), ("一二三", Some(Caret::More)));
        talk.step(&mut fonts, 0, false, 60, 2, false);
        assert!(talk.done());
    }

    #[test]
    fn a_full_page_of_the_second_version_goes_on_with_a_new_one() {
        let (mut talk, mut fonts) = talk(Manner::Second);
        talk.say("一\n二\n三\n四\n五\u{1}");
        talk.step(&mut fonts, 0, true, 60, 0, false);
        assert_eq!(talk.caret, Some(Caret::Full));
        let first = talk.text();
        talk.step(&mut fonts, 0, true, 0, 0, false);
        assert!(!first.contains(talk.text().chars().next().unwrap()));
        let (mut talk, mut fonts) = self::talk(Manner::First);
        talk.say("一\n二\n三\n四\n五\u{1}");
        talk.step(&mut fonts, 0, true, 60, 0, false);
        assert_eq!((talk.caret, talk.page.len()), (Some(Caret::Page), 5));
        assert!(talk.shift(0) == 0 && talk.shift(400) > 0);
    }

    #[test]
    fn choices_are_found_under_the_pointer() {
        let (mut talk, mut fonts) = talk(Manner::Second);
        talk.say("どう？\n");
        talk.step(&mut fonts, 0, true, 60, 0, false);
        talk.add("はい".into(), 0, None);
        talk.add("いいえ".into(), 1, Some("x".into()));
        talk.ask(&mut fonts, 10);
        assert_eq!((talk.caret, talk.items[1].text.as_str()), (Some(Caret::Choice), "2、いいえ"));
        let y = talk.items[1].from[1] + 3 - talk.shift(1000);
        assert_eq!((talk.under([20, y], 1000), talk.under([300, 0], 1000)), (Some(1), None));
        talk.answered();
        assert!(talk.done());
    }

    #[test]
    fn the_triangle_is_white_with_a_dark_edge() {
        let ([w, _], rgba) = caret(Caret::Page, 0.0);
        let at = |x: u32, y: u32| ((y * w + x) * 4) as usize;
        assert_eq!(rgba[at(12, 10)..at(13, 10)], [255; 4]);
        assert_eq!(rgba[at(0, 30)..at(1, 30)], [0; 4]);
    }
}
