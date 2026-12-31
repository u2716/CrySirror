// SPDX-License-Identifier: MPL-2.0
//! Lines of text and pictures that go up over the whole screen.
use super::scene::SIZE;
use crate::{
    files::{Answer, Files},
    model::{Object, Roll as Sheet},
    world::World,
};
use crysirror_runtime::classic::{
    fonts::{Fonts, Style},
    sheet::Art,
};
use std::collections::BTreeMap;

/// How it goes up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Course {
    /// How high the screen is.
    pub height: i32,
    pub time: u64,
    /// What is added to where it begins and to how far it goes.
    pub more: [i32; 2],
}

#[derive(Debug)]
enum Item {
    Text(Option<Art>),
    Picture(String),
}
#[derive(Debug)]
struct Line {
    y: i32,
    height: i32,
    item: Item,
}
struct Roll {
    lines: Vec<Line>,
    size: i32,
    ground: Option<[u8; 3]>,
    side: u32,
    place: [i32; 4],
    course: Course,
    since: Option<u64>,
}

fn rgb(own: u32) -> [u8; 3] {
    let [b, g, r, _] = own.to_le_bytes();
    [r, g, b]
}
/// The lines that a text tells: what they are, how far they are under the one
/// before, and their text.
fn lines(text: &str) -> Vec<(i32, i32, &str)> {
    let comma = text.strip_prefix("SEP=").and_then(|own| own.chars().next()).unwrap_or(',');
    let number = |own: Option<&str>| own.and_then(|own| own.trim().parse().ok()).unwrap_or(0);
    let line = |own: &'_ str| {
        let mut parts = own.split(comma);
        (number(parts.next()), number(parts.next()))
    };
    let mut out = vec![];
    for own in text.lines() {
        // Lines that show nothing do not move the others either.
        if let Some(words) = own.split(comma).nth(2).filter(|own| !own.is_empty()) {
            let (kind, down) = line(own);
            out.push((kind, down, words));
        }
    }
    out
}
fn left(side: u32, place: [i32; 4], width: i32) -> i32 {
    match side {
        1 => 0,
        2 => place[0] + place[2] - width,
        _ => (place[0] + place[2] - width) / 2,
    }
}

/// All that go up now, by the film that they stand for.
#[derive(Default)]
pub(crate) struct Rolls(BTreeMap<String, Roll>);
impl Rolls {
    pub fn play(&mut self, fonts: &mut Fonts, world: &World, key: &str, own: &Sheet, course: Course) {
        let (mut y, mut out) = (0, vec![]);
        for (kind, down, words) in lines(&own.text) {
            y += down;
            let line = if kind == 2 {
                let found = words.trim().parse::<usize>().ok().and_then(|n| own.pictures.get(n)?.as_ref());
                Line { y, height: 0, item: found.map_or(Item::Text(None), |own| Item::Picture(world.key(own))) }
            } else {
                let (face, size) = &own.fonts[usize::from(kind != 1)];
                let style = Style { points: *size, dpi: 72, colour: rgb(own.colour), ..Style::default() };
                let x = left(own.side, own.place, fonts.width(face, style, words));
                let height = fonts.height(face, style);
                let letters = fonts.letters(face, style, words, [x, 0]);
                let art = fonts.draw(face, &letters, [0, -4, SIZE[0], height + 8], None);
                Line { y, height, item: Item::Text(art) }
            };
            out.push(line);
        }
        let size = out.last().map_or(0, |own| own.y + own.height);
        let own = Roll { lines: out, size, ground: own.ground.map(rgb), side: own.side, place: own.place, course, since: None };
        self.0.insert(key.to_owned(), own);
    }
    /// Whether it has gone all its way, for one that is there.
    pub fn over(&self, key: &str, now: u64) -> Option<bool> {
        self.0.get(key).map(|own| own.since.is_some_and(|since| now >= since + own.course.time))
    }
    /// What it shows now.
    pub fn draw(&mut self, files: &mut Files, key: &str, now: u64) -> Answer<Option<Vec<Art>>> {
        let Some(own) = self.0.get_mut(key) else { return Ok(None) };
        let mut out = vec![];
        if let Some(ground) = own.ground {
            out.push(Art::solid([0, 0, SIZE[0], SIZE[1]], ground, 255));
        }
        for line in &mut own.lines {
            if let Item::Picture(key) = &line.item {
                line.height = files.image(key)?.map_or(0, |own| own.size[1]);
            }
        }
        if let Some(Line { y, height, .. }) = own.lines.last() {
            own.size = y + height;
        }
        let up = scroll(own.course, own.size, now - *own.since.get_or_insert(now));
        for line in &own.lines {
            let y = line.y - up;
            if y + line.height <= 0 || y >= own.course.height {
                continue;
            }
            match &line.item {
                Item::Text(art) => out.extend(art.clone().map(|art| art.moved([0, y]))),
                Item::Picture(key) => {
                    if let Some(image) = files.image(key)? {
                        let x = left(own.side, own.place, image.size[0]);
                        out.push(Art::picture(&image.picture, [x, y]));
                    }
                }
            }
        }
        Ok(Some(out))
    }
}
/// How far it has gone up. It begins right under the screen.
fn scroll(own: Course, size: i32, past: u64) -> i32 {
    let all = i64::from(own.more[1] + own.height + size);
    let gone = if own.time == 0 { all } else { all * past.min(own.time) as i64 / own.time as i64 };
    own.more[0] + gone as i32 - own.height
}

/// The lines of an object, if it is one that holds some.
pub(crate) fn sheet(object: &Object) -> Option<&Sheet> {
    match object {
        Object::Roll(own) => Some(own),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_stand_below_each_other() {
        let own = lines("SEP=,\r\n0,0,one\r\n1,40,two\r\n\r\n2,54,1\r\n");
        assert_eq!(own, [(0, 0, "one"), (1, 40, "two"), (2, 54, "1")]);
        assert_eq!([left(0, [0, 0, 1280, 720], 80), left(1, [0, 0, 1280, 720], 80), left(2, [0, 0, 1280, 720], 80)], [600, 0, 1200]);
    }

    #[test]
    fn it_goes_up_from_under_the_screen() {
        let own = Course { height: 720, time: 1000, more: [0, -400] };
        assert_eq!([0, 500, 1000, 2000].map(|past| scroll(own, 1000, past)), [-720, -60, 600, 600]);
    }
}
