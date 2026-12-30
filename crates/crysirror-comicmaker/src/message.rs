// SPDX-License-Identifier: MPL-2.0
//! Messages: tags in the text, breaking it into lines and pages, and letting
//! it appear. All three generations take a text apart in the same way.
use crate::{
    fonts::{Fonts, Letter, Style, colour},
    sheet::{Art, Rect},
};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Way {
    /// At once; what does not fit is left out.
    Cut,
    /// At once, page by page.
    #[default]
    Page,
    LinePage,
    LineScroll,
    CharPage,
    CharScroll,
}
impl Way {
    pub const NAMES: [(&str, Self); 6] = [
        ("None", Self::Cut),
        ("KeyWait", Self::Page),
        ("Line-KeyWait", Self::LinePage),
        ("Line-Scroll", Self::LineScroll),
        ("Char-KeyWait", Self::CharPage),
        ("Char-Scroll", Self::CharScroll),
    ];
    pub fn by_char(self) -> bool {
        matches!(self, Self::CharPage | Self::CharScroll)
    }
    pub fn by_line(self) -> bool {
        matches!(self, Self::LinePage | Self::LineScroll)
    }
    pub fn scrolls(self) -> bool {
        matches!(self, Self::LineScroll | Self::CharScroll)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Form {
    pub font: String,
    pub style: Style,
    pub shadow: Option<[u8; 3]>,
    /// Width and height of the area.
    pub size: [i32; 2],
    pub way: Way,
    /// Milliseconds of `<NORMAL>`, `<FAST>` and `<SLOW>`, and the first one.
    pub speeds: [u64; 3],
    pub speed: u64,
    /// Waits for a key at each `#` and after everything.
    pub wait_breaks: bool,
    pub wait_end: bool,
    /// Lines may be as wide as the area and tags set an absolute size.
    pub third: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Height(i32),
    /// Down by the line before.
    Down,
    /// An empty page.
    Clear,
    Scroll,
    /// Letters from the top of a line, and the height of their font.
    Text(Vec<Letter>, i32),
    Tick(u64),
    Pause(u64),
    Key { x: i32, page: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mark {
    pub at: [i32; 2],
    /// Height of the line it stands in.
    pub height: i32,
    pub style: Style,
    /// The rest follows on an empty page.
    pub page: bool,
}

/// A text that appears.
#[derive(Clone, Debug)]
pub(crate) struct Show {
    form: Form,
    nodes: VecDeque<Node>,
    letters: Vec<Letter>,
    y: i32,
    height: i32,
    before: i32,
    until: u64,
    mark: Option<Mark>,
    scrolled: bool,
    /// Counted in characters: where the last page begins.
    pub last_page: usize,
    /// In the third generation, the text from the start of each page on, with
    /// tags for the letters it begins with.
    pages: Vec<String>,
    page: usize,
}

fn tag(name: &str, form: &Form, style: &mut Style, speed: &mut u64) -> Option<Node> {
    let number = |text: &str| text.trim().parse::<i32>().unwrap_or(0);
    let first = name.chars().next()?;
    let rest = &name[first.len_utf8()..];
    match (first, name) {
        ('+', _) => style.points += number(rest),
        ('-', _) => style.points -= number(rest),
        ('*', _) if form.third => style.points = number(rest),
        (_, "B") => (style.bold, style.italic) = (true, form.third && style.italic),
        (_, "I") => (style.bold, style.italic) = (form.third && style.bold, true),
        (_, "N") => (style.bold, style.italic) = (false, false),
        (_, "NORMAL") => *speed = form.speeds[0],
        (_, "FAST") => *speed = form.speeds[1],
        (_, "SLOW") => *speed = form.speeds[2],
        (_, "KEY") => return Some(Node::Key { x: 0, page: false }),
        ('W', _) => return Some(Node::Pause(number(rest).max(0) as u64 * 100)),
        _ if name.starts_with("cl") || name.starts_with("0x") => style.colour = colour(name).unwrap_or(style.colour),
        _ => {}
    }
    style.points = style.points.max(1);
    None
}

impl Show {
    pub fn new(text: &str, form: Form, fonts: &mut Fonts) -> Self {
        let text: Vec<char> = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
        let font = form.font.clone();
        let mut style = form.style;
        let mut speed = form.speed;
        let mut nodes = VecDeque::new();
        let mut last_page = 0;
        let mut pages = vec![text.iter().collect::<String>()];
        let (mut at, mut total, mut end_of_last) = (0, 0, 0);
        while at < text.len() {
            let (begin, begins) = (at, style);
            let (mut x, mut height) = (0, 0);
            let mut line: Vec<Node> = vec![];
            let mut run = vec![];
            let mut cell = fonts.height(&font, style);
            let mut any = false;
            while at < text.len() {
                let c = text[at];
                if c == '#' {
                    // Nothing is measured on an empty line of the third generation.
                    if !form.third {
                        height = height.max(cell);
                    }
                    at += 1;
                    if form.wait_breaks {
                        flush(&mut line, &mut run, cell);
                        line.push(Node::Key { x, page: false });
                    }
                    break;
                }
                let close = if c == '<' { text[at..].iter().position(|c| *c == '>') } else { None };
                if let Some(close) = close {
                    let name: String = text[at + 1..at + close].iter().collect();
                    flush(&mut line, &mut run, cell);
                    at += close + 1;
                    match tag(&name, &form, &mut style, &mut speed) {
                        Some(Node::Key { page, .. }) => line.push(Node::Key { x, page }),
                        Some(node) => line.push(node),
                        None => cell = fonts.height(&font, style),
                    }
                    any = true;
                    continue;
                }
                let advance = fonts.advance(&font, style, c);
                let over = if form.third { x + advance > form.size[0] } else { x + advance >= form.size[0] };
                if over && any {
                    break;
                }
                height = height.max(cell);
                run.push(Letter { c, x, y: 0, style });
                if form.way.by_char() {
                    line.push(Node::Tick(speed));
                    flush(&mut line, &mut run, cell);
                }
                any = true;
                x += advance;
                at += 1;
            }
            flush(&mut line, &mut run, cell);
            if form.way.by_line() {
                line.push(Node::Tick(speed));
            }
            if form.third {
                height = height.max(1);
            } else if height == 0 {
                height = if any { 0 } else { cell };
            }
            let first = total == 0 && begin == 0;
            nodes.push_back(Node::Height(height));
            if total + height > form.size[1] && !first {
                if form.way == Way::Cut {
                    nodes.pop_back();
                    break;
                }
                if form.way.scrolls() {
                    nodes.push_back(Node::Scroll);
                    total = (form.size[1] - height).max(0);
                } else {
                    nodes.push_back(Node::Key { x: end_of_last, page: true });
                    nodes.push_back(Node::Clear);
                    (total, last_page) = (0, begin);
                    pages.push(tags(begins) + &text[begin..].iter().collect::<String>());
                }
            } else if !first {
                nodes.push_back(Node::Down);
            }
            nodes.extend(line);
            total += height;
            end_of_last = x;
        }
        if form.wait_end {
            nodes.push_back(Node::Key { x: end_of_last, page: false });
        }
        Self {
            form,
            nodes,
            letters: vec![],
            y: 0,
            height: 0,
            before: 0,
            until: 0,
            mark: None,
            scrolled: false,
            last_page,
            pages,
            page: 0,
        }
    }

    /// Height of everything on the present page.
    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }
    /// The text from the start of the present page on.
    pub fn rest(&self) -> &str {
        &self.pages[self.page]
    }
    pub fn mark(&self) -> Option<Mark> {
        self.mark
    }
    pub fn done(&self) -> bool {
        self.nodes.is_empty() && self.mark.is_none()
    }
    /// Lets it go on after a key, or shows the rest up to the next wait.
    pub fn press(&mut self, now: u64) {
        if self.mark.take().is_none() {
            self.run(now, true);
        } else {
            self.until = now;
            self.run(now, false);
        }
    }
    pub fn advance(&mut self, now: u64) {
        self.run(now, false);
    }
    /// Everything up to the next key, without waiting for time.
    fn run(&mut self, now: u64, hurry: bool) {
        self.until = if self.until == 0 { now } else { self.until };
        while self.mark.is_none() && (hurry || self.until <= now) {
            let Some(node) = self.nodes.pop_front() else { return };
            match node {
                Node::Height(height) => (self.before, self.height) = (self.height, height),
                Node::Down => self.y += self.before,
                Node::Clear => {
                    self.letters.clear();
                    (self.y, self.scrolled) = (0, false);
                    self.page = (self.page + 1).min(self.pages.len() - 1);
                }
                Node::Scroll => {
                    let to = (self.form.size[1] - self.height).max(0);
                    let by = self.y + self.before - to;
                    self.letters.iter_mut().for_each(|letter| letter.y -= by);
                    self.letters.retain(|letter| letter.y > -2 * self.form.size[1].max(64));
                    (self.y, self.scrolled) = (to, true);
                }
                Node::Text(letters, cell) => {
                    let y = self.y + self.height - cell;
                    self.letters.extend(letters.into_iter().map(|letter| Letter { y: letter.y + y, ..letter }));
                }
                Node::Tick(ms) | Node::Pause(ms) => {
                    if !hurry {
                        self.until += ms;
                    }
                }
                Node::Key { x, page } => {
                    let style = self.letters.last().map_or(self.form.style, |letter| letter.style);
                    self.mark = Some(Mark { at: [x, self.y], height: self.height, style, page });
                }
            }
        }
        self.until = self.until.max(if hurry { now } else { 0 });
    }

    /// What shows now, in an area of a bitmap.
    pub fn art(&self, fonts: &mut Fonts, at: [i32; 2], canvas: [i32; 2]) -> Option<Art> {
        let letters: Vec<Letter> =
            self.letters.iter().map(|letter| Letter { x: letter.x + at[0], y: letter.y + at[1], ..*letter }).collect();
        let whole: Rect = [0, 0, canvas[0], canvas[1]];
        let art = fonts.draw(&self.form.font, &letters, whole, self.form.shadow)?;
        if self.scrolled { art.cut([at[0], at[1], self.form.size[0], self.form.size[1]]) } else { Some(art) }
    }
    /// The sign at the place where a key is waited for.
    pub fn sign(&self, fonts: &mut Fonts, text: &str, at: [i32; 2], canvas: [i32; 2]) -> Option<Art> {
        let mark = self.mark?;
        let y = at[1] + mark.at[1] + mark.height - fonts.height(&self.form.font, mark.style);
        let letters = fonts.letters(&self.form.font, mark.style, text, [at[0] + mark.at[0], y]);
        fonts.draw(&self.form.font, &letters, [0, 0, canvas[0], canvas[1]], None)
    }
}

/// Tags that give letters this look.
fn tags(style: Style) -> String {
    let [r, g, b] = style.colour;
    let mut out = format!("<*{}><0x{b:02X}{g:02X}{r:02X}>", style.points);
    out += if style.bold { "<B>" } else { "" };
    out + if style.italic { "<I>" } else { "" }
}

fn flush(line: &mut Vec<Node>, run: &mut Vec<Letter>, cell: i32) {
    if !run.is_empty() {
        line.push(Node::Text(std::mem::take(run), cell));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str, way: Way, size: [i32; 2]) -> Show {
        let form = Form {
            font: "ＭＳ ゴシック".into(),
            style: Style { points: 12, ..Style::default() },
            size,
            way,
            speeds: [60, 20, 120],
            speed: 60,
            wait_end: way != Way::Cut,
            ..Form::default()
        };
        Show::new(text, form, &mut Fonts::new(None, None))
    }
    fn text(show: &Show) -> String {
        show.letters.iter().map(|letter| letter.c).collect()
    }

    #[test]
    fn what_does_not_fit_is_cut_or_follows_after_a_key() {
        // Two letters a line and two lines a page.
        let mut own = show("あいうえおか", Way::Cut, [33, 32]);
        own.advance(1);
        assert_eq!((text(&own), own.done()), ("あいうえ".into(), true));
        let mut own = show("あいうえおか", Way::Page, [33, 32]);
        own.advance(1);
        assert_eq!((text(&own), own.last_page), ("あいうえ".into(), 4));
        assert_eq!(own.mark().map(|m| (m.at, m.page)), Some(([32, 16], true)));
        own.press(2);
        assert_eq!((text(&own), own.letters[1].y), ("おか".into(), 0));
        assert!(!own.done());
        own.press(3);
        assert!(own.done());
    }

    #[test]
    fn letters_come_one_by_one_until_a_key_is_pressed() {
        let mut own = show("あ<FAST>い<W5>う", Way::CharPage, [100, 32]);
        own.advance(1000);
        assert_eq!(text(&own), "");
        own.advance(1060);
        assert_eq!(text(&own), "あ");
        own.advance(1080);
        assert_eq!(text(&own), "あい");
        own.advance(1599);
        assert_eq!(text(&own), "あい");
        own.press(1599);
        assert_eq!((text(&own), own.mark().map(|m| m.at)), ("あいう".into(), Some([48, 0])));
    }

    #[test]
    fn lines_scroll_and_tags_change_letters() {
        let mut own = show("あ#い#<+12><clRed>う", Way::LineScroll, [100, 32]);
        own.press(1);
        assert_eq!(own.letters.iter().map(|l| l.y).collect::<Vec<_>>(), [-32, -16, 0]);
        assert_eq!(own.letters[2].style, Style { points: 24, colour: [255, 0, 0], ..Style::default() });
        assert!(own.scrolled);
    }

    #[test]
    fn a_page_of_the_third_generation_is_known_with_its_look() {
        let form = Form {
            font: "ＭＳ ゴシック".into(),
            style: Style { points: 12, ..Style::default() },
            size: [32, 33],
            way: Way::CharPage,
            third: true,
            ..Form::default()
        };
        let mut own = Show::new("あい#う#<clRed><B>えおか", form, &mut Fonts::new(None, None));
        own.press(1);
        // Two letters fill a line, and the third line does not fit.
        assert_eq!((text(&own), own.rest()), ("あいう".into(), "あい#う#<clRed><B>えおか"));
        assert_eq!(own.mark().map(|m| (m.at, m.height)), Some(([16, 16], 16)));
        own.press(2);
        assert_eq!((text(&own), own.rest()), ("えおか".into(), "<*12><0x000000><clRed><B>えおか"));
        assert!(own.done());
        let form = Form { size: [32, 100], third: true, ..own.form.clone() };
        let mut own = Show::new("#あ", form, &mut Fonts::new(None, None));
        own.press(1);
        assert_eq!((own.letters[0].y, own.bottom()), (1, 17));
    }
}
