// SPDX-License-Identifier: MPL-2.0
//! Sprites, camera and quakes as lines of a saved state.
use super::*;
use crate::{letters::Style, value::number as int};
use std::io::Write;

/// Signs a line of a state cannot hold, and what stands for them.
const SIGNS: [(u8, u8); 4] = [(b',', 2), (b'\n', 3), (b'\r', 4), (b'|', 5)];

pub(crate) fn hide(text: &[u8]) -> Vec<u8> {
    swap(text, |b| SIGNS.iter().find(|(own, _)| *own == b).map_or(b, |(_, sign)| *sign))
}
pub(crate) fn bare(text: &[u8]) -> Vec<u8> {
    swap(text, |b| SIGNS.iter().find(|(_, sign)| *sign == b).map_or(b, |(own, _)| *own))
}
/// The second byte of a letter is left as it is.
fn swap(text: &[u8], f: impl Fn(u8) -> u8) -> Vec<u8> {
    let mut second = false;
    text.iter()
        .map(|b| {
            let keep = second;
            second = !second && crate::value::lead(*b);
            if keep { *b } else { f(*b) }
        })
        .collect()
}

/// The values of a line, one after the other.
pub(crate) struct Fields<'a>(std::slice::Split<'a, u8, fn(&u8) -> bool>);
impl<'a> Fields<'a> {
    pub fn new(line: &'a [u8]) -> Self {
        Self(line.split((|b| *b == b',') as fn(&u8) -> bool))
    }
    pub fn text(&mut self) -> Vec<u8> {
        self.0.next().map(bare).unwrap_or_default()
    }
    pub fn int(&mut self) -> i32 {
        self.0.next().map_or(0, |own| int(own) as i32)
    }
    pub fn float(&mut self) -> f64 {
        let text = self.0.next().and_then(|own| std::str::from_utf8(own.trim_ascii()).ok());
        text.and_then(|text| text.parse().ok()).filter(|n: &f64| n.is_finite()).unwrap_or(0.0)
    }
    pub fn long(&mut self) -> u64 {
        self.float() as u64
    }
    pub fn hex(&mut self) -> i32 {
        let text = self.0.next().and_then(|own| std::str::from_utf8(own.trim_ascii()).ok());
        text.and_then(|text| u32::from_str_radix(text, 16).ok()).unwrap_or(0) as i32
    }
    pub fn ints<const N: usize>(&mut self) -> [i32; N] {
        std::array::from_fn(|_| self.int())
    }
}

const TRACKS: [(&str, usize); 12] = [
    ("A", A), ("L", CELL), ("C", COLOR), ("M", MASK), ("S", IMAGE), ("X", X), ("Y", Y), ("W", W), ("H", H), ("RX", RX),
    ("RY", RY), ("RZ", RZ),
];
const STAND: i32 = 1;
const FILM: i32 = 2;
const CANVAS: i32 = 4;
const PAST: i32 = 8;
const TEXT: i32 = 16;
const CUT: i32 = 32;

type Out = Vec<u8>;
/// Writing to memory cannot fail.
macro_rules! put {
    ($out:expr, $($arg:tt)*) => { let _ = write!($out, $($arg)*); };
}

fn quake_out(out: &mut Out, quake: Option<&Quake>, now: u64) {
    let none = Quake { begin: now, time: 0, amount: 0, count: 0, ease: 0, both: false };
    let own = quake.unwrap_or(&none);
    put!(out, "{},{},{},{},{},{},", own.amount, own.count, own.ease, i32::from(own.both), now.saturating_sub(own.begin), own.time);
}
fn quake_in(own: &mut Fields, now: u64) -> Option<Quake> {
    let [amount, count, ease, both] = own.ints();
    let (gone, time) = (own.long(), own.long());
    (amount != 0 && time != 0).then(|| Quake { begin: now.saturating_sub(gone), time, amount, count, ease, both: both != 0 })
}
fn want_out(out: &mut Out, filter: &Filter) {
    let Filter { negative, gray, turn, contrast, color, hsl, blur, mosaic } = filter;
    put!(out, "{},{},{},", i32::from(*negative), i32::from(*gray), turn);
    for n in contrast.iter().chain(color).chain(hsl).chain(blur).chain(mosaic) {
        put!(out, "{n},");
    }
}
fn want_in(own: &mut Fields) -> Filter {
    Filter {
        negative: own.int() != 0,
        gray: own.int() != 0,
        turn: own.int(),
        contrast: own.ints(),
        color: own.ints(),
        hsl: own.ints(),
        blur: own.ints(),
        mosaic: own.ints(),
    }
}
fn props_out(out: &mut Out, own: &Props) {
    put!(out, "{},{},{},{},{:X},", own.layer, own.v[A], own.blend, own.op, own.color);
    for n in &own.v[..7] {
        put!(out, "{n},");
    }
    put!(out, "{},{},{},{},", own.centre[0], own.centre[1], own.cells, own.cell);
}

impl Stage {
    fn props_in(&self, own: &mut Fields, body: Body) -> Props {
        let mut props = self.plain(own.int(), body, 0);
        props.v[A] = own.float();
        [props.blend, props.op] = own.ints();
        props.color = own.hex() as u32;
        (0..7).for_each(|i| props.v[i] = own.float());
        [props.centre[0], props.centre[1], props.cells, props.cell] = own.ints();
        props
    }

    pub fn write_state(&self, out: &mut Out) {
        put!(out, "ScQ={},", self.quaking);
        self.quakes.iter().for_each(|own| quake_out(out, own.as_ref(), self.now));
        out.extend(b"\nScXYWH=");
        for lens in &self.lenses {
            let gone = self.now.saturating_sub(lens.begin);
            put!(out, "{},{gone},{},{},{},{},{},", i32::from(lens.moves), lens.time, lens.ease, lens.from, lens.delta, lens.back);
        }
        out.push(b'\n');
        for (n, own) in &self.sprites {
            let Some(props) = own.seen().filter(|props| props.layer & 8 == 0 && !own.doomed) else { continue };
            for (name, channel) in TRACKS {
                let track = &own.tracks[channel];
                for (i, step) in track.steps.iter().enumerate() {
                    // What was not begun has all of its time before it.
                    let gone = if i == track.at { self.now as i64 - step.begin as i64 } else { 0 };
                    put!(
                        out,
                        "Image{name}{n}_{i}={gone},{},{},{},{},{},{},{},{},{},",
                        i32::from(step.once) | i32::from(step.ends) << 1 | i32::from(i == track.at) << 2,
                        step.count, step.from, step.to, step.time, step.ease, step.side,
                        step.next.as_ref().map_or(0, |(_, layer)| *layer),
                        step.next.as_ref().and_then(|(want, _)| want.stand).map_or(0, |size| size[0] << 16 | size[1]),
                    );
                    out.extend(step.next.as_ref().map(|(want, _)| hide(&want.name)).unwrap_or_default());
                    out.push(b'\n');
                }
            }
            let mut kind = 0;
            let (mut words, mut five) = (vec![], [0; 5]);
            if let Some(size) = own.stand {
                kind |= STAND;
                five[..2].copy_from_slice(&size);
            }
            if let Some(cut) = own.cut {
                kind |= CUT;
                five[..4].copy_from_slice(&cut);
            }
            if let Some(film) = own.film {
                kind |= FILM;
                five[..3].copy_from_slice(&film);
            }
            if let Body::Group(size) = &props.body {
                kind |= CANVAS;
                five[..2].copy_from_slice(size);
            }
            if own.past.is_some() {
                kind |= PAST;
            }
            if let Some(label) = &own.text {
                kind |= TEXT;
                words = hide(&label.text);
                let [a, b, c] = label.style.colors;
                five = [label.size, label.style.bits, a, b, c];
            }
            put!(out, "Image{n}={kind},");
            out.extend(hide(&own.name));
            out.push(b',');
            let (mask, at) = own.masked.clone().unwrap_or_default();
            out.extend(hide(&mask));
            put!(out, ",{},{},", at[0], at[1]);
            out.extend(words);
            for n in five {
                put!(out, ",{n}");
            }
            let grid = own.text.as_ref().map_or([0; 4], |own| [own.rows, own.columns, own.gap[0], own.gap[1]]);
            for n in grid {
                put!(out, ",{n}");
            }
            out.push(b',');
            own.quakes.iter().for_each(|own| quake_out(out, own.as_ref(), self.now));
            want_out(out, &self.filters.get(n).copied().unwrap_or_default());
            props_out(out, props);
            put!(
                out,
                "{},{},{},{},{},{}\n",
                own.parent, props.mask_side, props.mask_level, props.mask_soft, own.order, i32::from(own.ending)
            );
        }
    }

    /// Takes in one line. False when it is about something else.
    pub fn read_state(&mut self, key: &str, line: &[u8]) -> bool {
        let now = self.now;
        let mut own = Fields::new(line);
        if key == "ScQ" {
            self.quaking = own.int();
            self.quakes = [quake_in(&mut own, now), quake_in(&mut own, now)];
            return true;
        }
        if key == "ScXYWH" {
            for lens in &mut self.lenses {
                let moves = own.int() != 0;
                let begin = now.saturating_sub(own.long());
                let (time, ease) = (own.long().max(1), own.int());
                let (from, delta, back) = (own.float(), own.float(), own.float());
                *lens = Lens { front: back, back, from, delta, begin, time, ease, moves };
            }
            return true;
        }
        let Some(rest) = key.strip_prefix("Image") else { return false };
        let digits = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let (name, digits) = rest.split_at(digits);
        let (n, step) = digits.split_once('_').map_or((digits, None), |(n, i)| (n, Some(i)));
        let Some(n) = n.parse().ok().filter(|n| number(*n).is_ok()) else { return false };
        if let Some(step) = step {
            let Some((_, channel)) = TRACKS.iter().find(|(own, _)| *own == name) else { return false };
            let gone = own.float() as i64;
            let [bits, count] = own.ints();
            let (from, to, time) = (own.float(), own.float(), own.long().max(2));
            let [ease, side, layer, size] = own.ints();
            let name = own.text();
            let next = (!name.is_empty()).then(|| {
                let stand = (size != 0).then_some([size >> 16, size & 0xffff]);
                (Want { stand, ..self.want(n, &name) }, layer)
            });
            let begin = now.saturating_add_signed(-gone);
            let track = &mut self.sprites.entry(n).or_default().tracks[*channel];
            if bits & 4 != 0 {
                track.at = step.parse().unwrap_or(0).min(track.steps.len());
            }
            let (once, ends) = (bits & 1 != 0, bits & 2 != 0);
            track.steps.push_back(Step { begin, once, ends, count, from, to, time, ease, side, next });
            return true;
        }
        let kind = own.int();
        let (name, mask) = (own.text(), own.text());
        let at = own.ints();
        let words = own.text();
        let five: [i32; 5] = own.ints();
        let [rows, columns, gap_x, gap_y] = own.ints();
        let quakes = [quake_in(&mut own, now), quake_in(&mut own, now)];
        let filter = want_in(&mut own);
        let body = if kind & CANVAS != 0 { Body::Group([five[0].max(1), five[1].max(1)]) } else { Body::Empty([1; 2]) };
        let mut props = self.props_in(&mut own, body);
        let [parent, side, level, soft, order, ending] = own.ints();
        (props.mask_side, props.mask_level, props.mask_soft) = (side, level, soft);
        if filter != Filter::default() {
            self.filters.insert(n, filter);
        }
        let sprite = self.sprites.entry(n).or_default();
        // A fade that had begun is over.
        if sprite.tracks[IMAGE].steps.iter().all(|step| step.next.is_none()) {
            sprite.tracks[IMAGE].clear();
        }
        (sprite.front, sprite.quakes, sprite.name) = (Some(props), quakes, name);
        (sprite.parent, sprite.order, sprite.ending) = (parent, order, ending != 0);
        sprite.stand = (kind & STAND != 0).then_some([five[0], five[1]]);
        sprite.cut = (kind & CUT != 0).then_some([five[0], five[1], five[2], five[3]]);
        sprite.film = (kind & FILM != 0).then_some([five[0], five[1], five[2]]);
        sprite.masked = (!mask.is_empty()).then_some((mask, at));
        sprite.text = (kind & TEXT != 0).then(|| Label {
            text: words,
            size: five[0],
            style: Style { bits: five[1], colors: [five[2], five[3], five[4]] },
            rows,
            columns,
            gap: [gap_x, gap_y],
        });
        true
    }
}

impl Kept {
    pub fn write(&self, out: &mut Out) {
        out.extend(hide(&self.want.name));
        let (stand, cut) = (self.want.stand.unwrap_or_default(), self.want.cut.unwrap_or_default());
        let kind = i32::from(self.want.stand.is_some()) | i32::from(self.want.cut.is_some()) << 1;
        put!(out, ",{kind},{},{},{},{},{},{},{},", stand[0], stand[1], cut[0], cut[1], cut[2], cut[3], self.order);
        want_out(out, &self.want.filter);
        props_out(out, &self.props);
    }
    pub fn read(own: &mut Fields, stage: &Stage) -> Option<Self> {
        let name = own.text();
        if name.is_empty() {
            return None;
        }
        let kind = own.int();
        let (stand, cut) = (own.ints(), own.ints());
        let order = own.int();
        let filter = want_in(own);
        let want = Want {
            stand: (kind & 1 != 0).then_some(stand),
            cut: (kind & 2 != 0).then_some(cut),
            filter,
            ..Want::plain(&name)
        };
        Some(Self { want, order, props: stage.props_in(own, Body::Empty([1; 2])) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::encode;

    #[test]
    fn a_stage_comes_back_from_its_lines() {
        let mut stage = Stage::new([1280, 720], 1.0);
        stage.now = 5000;
        stage.show(7, Body::Empty([1; 2]), 16, 2, &encode("ev/表,1.tlg")).unwrap();
        stage.commit();
        stage.set(7, X, 100.5).unwrap();
        stage.commit();
        let how = Move { to: 0.0, time: 500, ease: 3, flags: 0x110, late: 0 };
        stage.animate(7, A, 0, how).unwrap();
        stage.quake(7, 1, Some(Quake { begin: 4000, time: 800, amount: 9, count: 0, ease: 0, both: true })).unwrap();
        stage.filters.insert(7, Filter { blur: [3, 4], ..Filter::default() });
        stage.aim(2, 150, 1000, 1, 0);
        let mut out = vec![];
        stage.write_state(&mut out);
        let mut other = Stage::new([1280, 720], 1.0);
        other.now = 9000;
        for line in out.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
            let at = line.iter().position(|b| *b == b'=').unwrap();
            assert!(other.read_state(std::str::from_utf8(&line[..at]).unwrap(), &line[at + 1..]));
        }
        let own = &other.sprites[&7];
        assert_eq!((own.name.clone(), own.front.as_ref().unwrap().v[X]), (encode("ev/表,1.tlg"), 100.5));
        assert_eq!((own.tracks[A].steps[0].begin, own.tracks[A].steps[0].time), (9000, 502));
        assert_eq!(own.quakes[1].as_ref().unwrap().begin, 8000);
        assert_eq!((other.filters[&7].blur, other.aimed()), ([3, 4], [0, 0, 150, 100]));
    }
}
