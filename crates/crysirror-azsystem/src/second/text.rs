// SPDX-License-Identifier: MPL-2.0
//! Text of this generation: tags for size and colour, readings, and lines
//! that only end where the native ones do.
use super::script::number;
use crate::{
    stage::Art,
    text::{Edge, Glyph, Look, Sign},
};

const SPACE: char = '\u{3000}';
/// What must not begin a line.
const CLOSERS: &str = "。、」）』！？，．】］゛゜〉》〕｝：；ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶー’”′″％`\
                       ｡､｣)!?,.]}ﾞﾟ:;･ｧｨｩｪｫｬｭｮｯｰ\"'%";

pub(crate) fn wide(c: char) -> bool {
    !(c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c))
}
fn width(c: char, size: i32) -> i32 {
    if wide(c) { size } else { size / 2 }
}
/// Its length as the program counts it, in half-width cells.
pub(crate) fn cells(text: &str) -> i32 {
    text.chars().map(|c| 1 + i32::from(wide(c))).sum()
}
pub(crate) fn closer(c: char) -> bool {
    CLOSERS.contains(c)
}
/// Letters as they are, in one row.
pub(crate) fn plain(area: Area, text: &str) -> Vec<Mark> {
    let mut at = area.at;
    let mark = |c| {
        let glyph = Glyph { at, size: area.size, sign: Sign::Letter(c) };
        at[0] += width(c, area.size);
        Mark { glyph, colour: None }
    };
    text.chars().map(mark).collect()
}

/// Where a text may stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub at: [i32; 2],
    pub columns: i32,
    pub rows: i32,
    pub size: i32,
    pub pitch: i32,
    /// Size of the readings over a line, or 0 without room for them.
    pub ruby: i32,
}

/// A letter and the colour a tag gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mark {
    pub glyph: Glyph,
    pub colour: Option<i32>,
}

/// `RRGGBB` to the order of the native colours, and back.
pub(crate) fn swapped(colour: i32) -> i32 {
    (colour.swap_bytes() as u32 >> 8) as i32
}

enum Tag {
    Size(i32),
    Colour(Option<i32>),
}

/// A tag at the start of `text` and the letters it takes.
fn tag(text: &[char]) -> Option<(Tag, usize)> {
    let end = text.iter().position(|c| *c == '>')?;
    let body: String = text.get(1..end)?.iter().collect();
    let (name, value) = body.split_once('=')?;
    let tag = match name.trim() {
        "size" => Tag::Size(number(value)),
        "color" if value.trim() == "-1" => Tag::Colour(None),
        "color" => Tag::Colour(i32::from_str_radix(value.trim(), 16).ok().map(swapped)),
        _ => return None,
    };
    Some((tag, end + 1))
}

/// `[base:reading]` at the start of `text` and the letters it takes.
fn reading(text: &[char]) -> Option<(&[char], &[char], usize)> {
    let end = text.iter().position(|c| *c == ']')?;
    let middle = text[..end].iter().position(|c| *c == ':')?;
    Some((&text[1..middle], &text[middle + 1..end], end + 1))
}

/// Places a text. `rich` texts have tags and readings; in others only the
/// base of a reading is left.
pub(crate) fn place(area: Area, text: &str, rich: bool) -> Vec<Mark> {
    let text: Vec<char> = text.chars().collect();
    let Area { at: [left, top], columns, rows, size: usual, pitch, ruby } = area;
    let limit = left + usual * ((columns + 3) / 2);
    let line = usual + pitch + ruby;
    let last = top + rows * line + usual + 2 - if ruby > 0 { 0 } else { line };
    let (mut x, mut bottom, mut size, mut colour) = (left, top + usual + ruby, usual, None);
    let mut out = vec![];
    // The rest of a quote stands one letter in, but not its end.
    let close = match text.first() {
        Some('「') => Some('」'),
        Some('（') => Some('）'),
        _ => None,
    };
    let mut i = 0;
    let (mut fresh, mut begin) = (false, 0);
    while i < text.len() {
        let rest = &text[i..];
        if fresh {
            (fresh, begin) = (false, out.len());
            let ends = rest.len() == 1 && Some(rest[0]) == close;
            if close.is_some() && !ends && !matches!(rest[0], SPACE | ' ' | '「' | '（' | '\\' | '\n') {
                x += size;
            }
        }
        let feed = |x: &mut i32, bottom: &mut i32| (*x, *bottom) = (left, *bottom + line);
        if rest.starts_with(&['\\', 'n']) || rest[0] == '\n' {
            i += if rest[0] == '\n' { 1 } else { 2 };
            feed(&mut x, &mut bottom);
            fresh = true;
        } else if rest[0] == '<'
            && let Some((tag, taken)) = tag(rest)
        {
            i += taken;
            match tag {
                _ if !rich => {}
                Tag::Size(n) => {
                    let n = if n < 0 { usual } else { n };
                    let more = (n - size).max(0);
                    out[begin..].iter_mut().for_each(|mark: &mut Mark| mark.glyph.at[1] += more);
                    bottom += more;
                    size = n;
                }
                Tag::Colour(own) => colour = own,
            }
        } else if rest[0] == '['
            && let Some((base, read, taken)) = reading(rest)
        {
            let small = if ruby > 0 { ruby } else { size / 2 };
            let sum = |text: &[char], size| text.iter().map(|c| width(*c, size)).sum::<i32>();
            let (wide, high) = (sum(base, size), if rich { sum(read, small) } else { 0 });
            let whole = wide.max(high);
            if x + whole >= limit && x > left {
                feed(&mut x, &mut bottom);
                fresh = true;
                continue;
            }
            i += taken;
            let mut put = |text: &[char], mut x: i32, y: i32, size: i32, gap: i32, ruby: bool| {
                for c in text {
                    let sign = if ruby { Sign::Ruby(*c) } else { Sign::Letter(*c) };
                    out.push(Mark { glyph: Glyph { at: [x, y], size, sign }, colour });
                    x += width(*c, size) + if self::wide(*c) { gap } else { gap / 2 };
                }
            };
            put(base, x + (whole - wide) / 2, bottom - size, size, 0, false);
            if rich && !read.is_empty() {
                let count = read.iter().map(|c| 1 + i32::from(self::wide(*c))).sum::<i32>().max(1);
                let gap = 2 * (whole - high) / count;
                put(read, x + gap / 2, bottom - size - small - 1, small, gap, true);
            }
            x += whole;
        } else {
            let mut taken = 1;
            let mut c = rest[0];
            if c == '\\' && rest.len() > 1 {
                (c, taken) = (rest[1], 2);
            }
            let end = x + width(c, size);
            let hangs = closer(c) && !rest.get(taken).is_some_and(|next| closer(*next));
            if x > left && (end > limit || end == limit && !hangs) {
                feed(&mut x, &mut bottom);
                fresh = true;
                continue;
            }
            i += taken;
            if !rich && x == left && out.is_empty() && (c == SPACE || c == ' ') {
                continue;
            }
            out.push(Mark { glyph: Glyph { at: [x, bottom - size], size, sign: Sign::Letter(c) }, colour });
            x = end;
        }
        if bottom > last {
            break;
        }
    }
    out
}

/// How letters stand out from what is under them.
pub(crate) fn edge(shadow: bool, outline: bool) -> Edge {
    match (shadow, outline) {
        (true, true) => Edge::Both,
        (true, false) => Edge::Shadow,
        (false, true) => Edge::Outline,
        _ => Edge::Plain,
    }
}

/// The native mode numbers.
pub(crate) fn mode(mode: i32) -> Edge {
    edge(mode & 1 != 0, mode & 2 != 0)
}

pub(crate) fn draw(look: &Look, marks: &[Mark], extent: [i32; 2], colours: [i32; 2], edge: Edge) -> Vec<Art> {
    let mut groups: Vec<(i32, Vec<Glyph>)> = vec![];
    for mark in marks {
        let colour = mark.colour.unwrap_or(colours[0]);
        match groups.iter_mut().find(|(own, _)| *own == colour) {
            Some((_, group)) => group.push(mark.glyph),
            None => groups.push((colour, vec![mark.glyph])),
        }
    }
    groups.iter().flat_map(|(colour, group)| look.draw(group, extent, [*colour, colours[1]], edge)).collect()
}

/// A name of two letters gets a space between them.
pub(crate) fn speaker(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    match letters[..] {
        [a, b] if wide(a) && wide(b) => format!("{a} {b}"),
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Area {
        Area { at: [10, 20], columns: 8, rows: 3, size: 20, pitch: 2, ruby: 10 }
    }
    fn tops(text: &str) -> Vec<[i32; 2]> {
        place(area(), text, true).iter().map(|mark| mark.glyph.at).collect()
    }

    #[test]
    fn a_line_ends_after_its_columns_and_closers_hang() {
        assert_eq!(tops("ああああい")[4], [10, 62]);
        assert_eq!(tops("ああああ。い")[4..], [[90, 30], [10, 62]]);
    }
    #[test]
    fn the_rest_of_a_quote_is_indented() {
        assert_eq!(tops("「あ\\nい」")[2], [30, 62]);
    }
    #[test]
    fn tags_change_letters() {
        let marks = place(area(), "<color=ff0000>あ<color=-1><size=30>い", true);
        assert_eq!((marks[0].colour, marks[1].colour), (Some(0xff), None));
        assert_eq!((marks[1].glyph.size, marks[1].glyph.at[1]), (30, 30));
    }
}
