//! What a cockpit shows over the view: the instruments, what the weapons have
//! left and the state of the machine. Each is drawn flat into the space that
//! its box takes on the screen.
use super::scene::{Level, Looks, SIZE};
use crate::{
    files::{Answer, Image},
    model::{Gauge, Object},
};
use crysirror_runtime::classic::{
    fonts::{Fonts, Style},
    sheet::{Art, Rect},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const FACE: &str = "ＭＳ ゴシック";
/// The sizes that the games keep digits of.
const SIZES: [i32; 15] = [11, 12, 13, 15, 16, 19, 21, 24, 27, 29, 32, 35, 37, 48, 64];
/// Weapons that one side has.
const ARMS: usize = 4;
/// Where the weapons lie, from the chosen one on.
const LEFT: [[i32; 2]; ARMS] = [[278, 126], [310, 232], [246, 20], [342, 338]];
const RIGHT: [[i32; 2]; ARMS] = [[0, 126], [-32, 232], [32, 20], [-64, 338]];
/// Letters of the sixteen directions: north, east, south and west.
const POINTS: [&[usize]; 16] = [
    &[1], &[1, 1, 4], &[1, 4], &[4, 1, 4], &[4], &[4, 3, 4], &[3, 4], &[3, 3, 4],
    &[3], &[3, 3, 2], &[3, 2], &[2, 3, 2], &[2], &[2, 1, 2], &[1, 2], &[1, 1, 2],
];
/// Lines that are always there.
const FRAME: [Rect; 17] = [
    [0, 0, 0x48, 11], [0x3F, 11, 9, 0x3C2], [0x35, 11, 3, 0x3C2], [0, 0x3CD, 0x48, 11],
    [0x3B8, 0, 0x48, 11], [0x3B8, 11, 9, 0x3C2], [0x3C8, 11, 3, 0x3C2], [0x3B8, 0x3CD, 0x48, 11],
    [0xC0, 0x3C0, 0x280, 2], [0xC0, 0x3C2, 2, 0x22], [0x33E, 0x3C2, 2, 0x22], [0xC0, 0x3E6, 0x280, 2],
    [0x1FE, 0x3C6, 2, 0x1C], [0xC0, 0x3EC, 0x280, 7], [0xC0, 0x3F8, 0x280, 2], [0xC0, 0x3EE, 2, 10],
    [0x33E, 0x3EE, 2, 10],
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Arm {
    pub name: String,
    /// How much it holds, or nothing for what is never counted.
    pub most: i32,
    pub count: Level,
    pub icon: Option<String>,
    pub empty: Option<String>,
}
/// One picture of an array.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Item {
    /// The game put it there, or took it away.
    pub picture: Option<Option<String>>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub colour: [u8; 3],
    pub amount: f32,
}

/// The state of one such box, whichever it is.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Hud {
    /// The point of it that lies where it is put, and its size.
    pub place: Option<[f32; 4]>,
    pub speed: Level,
    /// What is added to the height of the view.
    pub height: Level,
    /// Heights in metres and not in feet.
    pub metric: bool,
    pub arms: [Arm; ARMS],
    pub chosen: usize,
    /// The weapon that was chosen before, until when the others move.
    pub turning: Option<(usize, u64, u64)>,
    pub frame: Option<String>,
    pub others: [Option<String>; 2],
    pub items: BTreeMap<i32, Item>,
}

/// How the view stands: heading, pitch and bank in parts of a turn, the height
/// in millimetres, and how fast that changes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Course {
    pub turn: [f32; 3],
    pub height: f32,
    pub climb: f32,
}

impl Hud {
    fn count(&self) -> usize {
        self.arms.iter().take_while(|own| !own.name.is_empty()).count()
    }
    /// The corners around the point that it is put by.
    pub fn corners(&self, class: &str) -> [[f32; 3]; 4] {
        let [mut x, mut y, mut w, mut h] = self.place.unwrap_or(match class {
            "CTWFRemainderBox" => [256.0, 256.0, 833.0, 247.0],
            _ => [256.0, 256.0, 512.0, 512.0],
        });
        if class == "CTWFRemainderBox" {
            // It grows with the weapons.
            let n = self.count().max(1);
            let (wide, low, high) = (w * 157.0 * (n / 2) as f32 / 4096.0, (n - 1) / 2, n / 2);
            let step = h * 1758.0 / 4096.0;
            x += wide / 2.0;
            y += step * low as f32;
            w += wide;
            h += step * (low + high) as f32;
        }
        [[-x, -y, 0.0], [w - x, -y, 0.0], [w - x, h - y, 0.0], [-x, h - y, 0.0]]
    }
    pub fn choose(&mut self, n: usize, time: i32, now: u64) {
        if n < ARMS && n != self.chosen {
            self.turning = (time > 0).then_some((self.chosen, now, time.max(0) as u64));
            self.chosen = n;
        }
    }
    /// Sets what a weapon has left; `None` is all of it.
    pub fn load(&mut self, n: usize, left: Option<i32>, more: bool, time: i32, now: u64) {
        let Some(arm) = self.arms.get_mut(n) else { return };
        // What is still running down is over.
        let from = arm.count.to;
        let to = left.map_or(arm.most, |n| if more { n + from as i32 } else { n });
        let to = if arm.most != 0 { to.clamp(0, arm.most.max(0)) } else { to.clamp(-1, 0) };
        arm.count = Level { from, to: to as f32, since: now, time: time.max(0) as u64 };
    }
    pub fn shift(&mut self, on: impl Fn(&mut u64)) {
        on(&mut self.speed.since);
        on(&mut self.height.since);
        self.arms.iter_mut().for_each(|own| on(&mut own.count.since));
        self.turning.iter_mut().for_each(|own| on(&mut own.1));
    }

    pub fn draw(&self, looks: &mut Looks, key: &str, area: [f32; 4], course: Course, now: u64) -> Answer<Vec<Art>> {
        let object = looks.files.object(key)?;
        let Some(Object::Frame(own)) = object.as_deref() else { return Ok(vec![]) };
        let Some(gauge) = &own.gauge else { return Ok(vec![]) };
        let mut board = Board { looks, area, arts: vec![] };
        if gauge.colours.is_empty() {
            self.array(&mut board, gauge)?;
        } else if gauge.pictures.len() == 1 {
            self.weapons(&mut board, gauge, now)?;
        } else {
            self.instruments(&mut board, gauge, course, now)?;
        }
        Ok(board.arts)
    }

    fn array(&self, board: &mut Board, gauge: &Gauge) -> Answer<()> {
        for (i, (base, at)) in gauge.pictures.iter().zip(&gauge.places).enumerate() {
            let item = self.items.get(&(i as i32)).cloned().unwrap_or_default();
            let key = item.picture.unwrap_or_else(|| base.as_ref().map(|own| board.looks.files.world.key(own)));
            let Some(image) = board.image(key.as_deref())? else { continue };
            let [x, y] = [item.x.unwrap_or(at[0]), item.y.unwrap_or(at[1])];
            let place = board.scaled([x, y, image.size[0], image.size[1]], [512, 512]);
            let mut art = stretched(&image, place);
            if item.amount > 0.0 {
                let colour = item.colour.map(|n| f32::from(n) / 255.0);
                art = art.with("filter", json!({"color_rate": item.amount.min(1.0), "color": colour}));
            }
            board.arts.push(art);
        }
        Ok(())
    }

    fn weapons(&self, board: &mut Board, gauge: &Gauge, now: u64) -> Answer<()> {
        let count = self.count();
        if count == 0 {
            return Ok(());
        }
        let (high, low) = (count as i32 / 2, (count as i32 - 1) / 2);
        let whole = [833 + 130_781 * high / 4096, 247 + 434_226 * high / 4096 + 434_226 * low / 4096];
        let shift = if gauge.mirrored { 32 * high } else { 0 };
        let base = gauge.pictures[0].as_ref().map(|own| board.looks.files.world.key(own));
        let frame = self.frame.clone().or(base);
        let x = if gauge.mirrored { shift + 509 } else { 0 };
        board.put(frame.as_deref(), [x, 56, 323, 247], whole, 256)?;
        for (i, key) in self.others.iter().enumerate() {
            let Some(key) = key else { break };
            let i = i as i32;
            let x = if gauge.mirrored { shift + 523 - 30 * i } else { 24 + 30 * i };
            board.put(Some(key), [x, 232 + 99 * i, 288, 92], whole, 256)?;
        }
        let size = (78.0 * (board.area[3] - board.area[1]) / whole[1] as f32).round() as i32;
        let slots = if gauge.mirrored { RIGHT } else { LEFT };
        for slot in (0..count).rev() {
            let n = (slot + self.chosen) % count;
            let mut at = slots[slot].map(|n| n as f32);
            if let Some((old, since, time)) = self.turning.filter(|own| now < own.1 + own.2) {
                let t = now.saturating_sub(since) as f32 / time.max(1) as f32;
                let from = slots[(n + count - old % count) % count];
                at = std::array::from_fn(|i| from[i] as f32 + (at[i] - from[i] as f32) * t);
            }
            let [x, y] = [at[0] as i32 + shift, at[1] as i32];
            let arm = &self.arms[n];
            let left = arm.count.at(now) as i32;
            let light = if slot == 0 { 256 } else { 128 };
            let gone = left < 0 || left == 0 && arm.most != 0;
            board.put(if gone { arm.empty.as_deref() } else { arm.icon.as_deref() }, [x, y, 555, 120], whole, light)?;
            let (words, colour) = if arm.most != 0 {
                (format!("{:04}", left.clamp(0, arm.most.max(0))), gauge.colours[usize::from(5 * left <= arm.most)])
            } else if left >= 0 {
                ("----".to_owned(), gauge.colours[0])
            } else {
                continue;
            };
            let to = board.scaled([x + if gauge.mirrored { 366 } else { 380 }, y, 0, 0], whole);
            board.write(&words, [to[0], to[1] + 2], size, colour, light, false);
        }
        Ok(())
    }

    fn instruments(&self, board: &mut Board, gauge: &Gauge, course: Course, now: u64) -> Answer<()> {
        let [good, low, under] = [gauge.colours[0], gauge.colours[1], gauge.colours[2]];
        for own in FRAME {
            board.bar(own, good);
        }
        let size = ((33.0 * (board.area[3] - board.area[1]) + 512.0) / 1024.0).max(1.0) as i32 + 2;
        // The horizon and what is over and under it.
        let radians = |n: f32| (n / 65536.0 * std::f32::consts::TAU + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        let [heading, pitch, bank] = course.turn.map(radians);
        let (sin, cos) = (-bank).sin_cos();
        let start = 512 - (pitch * 12672.0 / std::f32::consts::TAU) as i32;
        for i in 0..36 {
            let y = (start - 352 * i).rem_euclid(12672);
            if y >= 1024 {
                continue;
            }
            let angle = match i * 10 {
                n if n > 270 => n - 360,
                n if n > 90 => 180 - n,
                n => n,
            };
            let colour = if angle < 0 { low } else { good };
            let end = if bank.abs() < 1e-3 {
                board.bar([288, y, 448, 4], colour);
                board.gauge([736, y, 0, 0])
            } else {
                board.line([-224.0, 224.0], (y - 512) as f32, [sin, cos], colour)
            };
            board.write(&digits(angle, 2), [end[0], end[1] - size / 2], size, colour, 256, false);
        }
        self.compass(board, gauge, heading, good)?;
        self.tape(board, course, size, [good, under], now);
        // The speed.
        let speed = (self.speed.at(now) + course.climb).max(0.0);
        let y = 509 + (speed * 36.0) as i32;
        let over = if y >= 973 { (y - 973) / 36 + 1 } else { 0 };
        for i in over.. {
            let y = y - 36 * i;
            if y < 11 {
                break;
            }
            let [x, w] = match i % 10 {
                0 => [13, 40],
                5 => [21, 32],
                _ => [35, 18],
            };
            board.bar([x, y, w, 6], good);
        }
        let key = gauge.pictures[0].as_ref().map(|own| board.looks.files.world.key(own));
        let place = board.gauge([-192, 490, 188, 70]);
        if let Some(image) = board.image(key.as_deref())? {
            board.arts.push(stretched(&image, place));
        }
        let [x, y, ..] = board.gauge([-189, 493, 0, 0]);
        if speed < 10000.0 {
            board.write(&format!("{:04}", speed as i32), [x, y + 1], size, good, 256, false);
        } else {
            let words = format!("{:05}", speed as i32);
            let (first, last) = words.split_at(2);
            let style = Style { points: sized(size), dpi: 72, ..Style::default() };
            let end = x + board.looks.fonts.width(FACE, style, first);
            board.write(first, [x, y + 1], size, good, 256, false);
            board.write(last, [end - 2, y + 3], size * 3 / 4, good, 256, false);
        }
        Ok(())
    }

    fn compass(&self, board: &mut Board, gauge: &Gauge, heading: f32, colour: u32) -> Answer<()> {
        let mut letters = vec![];
        for own in &gauge.pictures[1..5] {
            let key = own.as_ref().map(|own| board.looks.files.world.key(own));
            letters.push(board.image(key.as_deref())?);
        }
        let tall = letters[0].as_ref().map_or(1, |own| own.size[1].max(1));
        let clip = board.gauge([0xC2, 0x3C0, 0x27C, 0x3A]);
        let start = 512 - (heading * 4352.0 / std::f32::consts::TAU) as i32;
        for (i, names) in POINTS.iter().enumerate() {
            let x = (start - 272 * i as i32 - 56).rem_euclid(4352) + 56;
            if x >= 872 {
                continue;
            }
            let [y, high] = if i % 2 == 0 { [0x3C3, 38] } else { [0x3CD, 20] };
            let [middle, y, _, high] = board.gauge([x, y, 0, high]);
            let width = |n: usize| letters[n - 1].as_ref().map_or(0, |own| high * own.size[0] / tall);
            let mut x = middle - names.iter().map(|n| width(*n)).sum::<i32>() / 2;
            for n in *names {
                if let Some(art) = letters[n - 1].as_ref().and_then(|own| stretched(own, [x, y, width(*n), high]).cut(clip)) {
                    board.arts.push(art);
                }
                x += width(*n);
            }
            let tick = board.gauge([start_of(start, i), 1010, 136, 8]);
            if let Some(art) = solid(tick, colour).cut(clip) {
                board.arts.push(art);
            }
        }
        Ok(())
    }

    /// The heights on both sides.
    fn tape(&self, board: &mut Board, course: Course, size: i32, [good, under]: [u32; 2], now: u64) {
        let height = f64::from(self.height.at(now)) + f64::from(course.height);
        for ([a, b], [y, half]) in marks(height, self.metric) {
            let colour = if a < 0 { under } else { good };
            let words = [b, a].map(|n| digits(n, 3));
            for (x, side) in [(98, 128), (894, 924)] {
                let top = board.gauge([x, y, 0, 2]);
                // Not all of a line is made smaller.
                let wide = ((32.0 * (board.scale()[0] * 1024.0 + 16.0)) as i32 >> 10).max(1);
                let bottom = board.gauge([x, y + half - 2, 0, 2]);
                let left = x == 98;
                board.arts.push(solid([top[0], top[1], wide, top[3]], colour));
                board.bar([if left { x } else { side }, y, 2, half - 2], colour);
                board.arts.push(solid([bottom[0], bottom[1], wide, bottom[3]], colour));
                for (words, line) in words.iter().zip([top, bottom]) {
                    let at = if left { line[0] + wide + 1 } else { line[0] - 1 };
                    board.write(words, [at, line[1] - size / 2], size, colour, 256, !left);
                }
            }
        }
    }
}

fn start_of(start: i32, i: usize) -> i32 {
    (start - 272 * i as i32 - 56).rem_euclid(4352) + 56
}
/// At least so many digits, and one more for a minus.
fn digits(n: i32, count: usize) -> String {
    if n < 0 { format!("-{:0count$}", -n) } else { format!("{n:0count$}") }
}
/// The largest kept size that is not over the one wanted.
fn sized(n: i32) -> i32 {
    SIZES.into_iter().rev().find(|own| *own <= n).unwrap_or(SIZES[0])
}
/// The two numbers of each bracket, the lower one first, with its top and how
/// high it is.
fn marks(height: f64, metric: bool) -> Vec<([i32; 2], [i32; 2])> {
    // How many each number is over the one before, in what unit; what a number
    // takes, and where zero of it begins.
    let (step, unit, room, first, back) = if metric { (10, 1000.0, 231, 396, 60) } else { (5, 3048.0, 352, 336, 20) };
    let mut from = 0;
    let mut rest = height;
    if height >= 30480.0 {
        let whole = (height / unit).floor() as i32 - back;
        from = whole - whole % (2 * step);
        rest -= unit * f64::from(from);
    }
    let scale = if metric { 0.01155 } else { 0.011_548_556_430_446_19 };
    let mut y = first + (rest * scale) as i32;
    if y >= 1024 {
        let over = (y - 1024) / room + 1;
        from += 2 * over * step;
        y -= over * room;
    }
    let half = room / 2 + i32::from(metric);
    let mut out = vec![];
    while y >= -half {
        out.push(([from, from + step], [y, half]));
        from += 2 * step;
        y -= room;
    }
    out
}

fn solid(place: Rect, colour: u32) -> Art {
    let [b, g, r, a] = colour.to_le_bytes();
    Art::solid(place, [r, g, b], (u32::from(a) * 255 / 128).min(255) as u8)
}
/// A whole picture in another size.
fn stretched(image: &Image, [x, y, w, h]: Rect) -> Art {
    let [iw, ih] = image.size.map(|n| n.max(1) as f32);
    let (kx, ky) = (w as f32 / iw, h as f32 / ih);
    let edge = |at: i32, k: f32| (at as f32 * k).round() as i32;
    let [l, t] = [edge(image.at[0], kx), edge(image.at[1], ky)];
    let [r, b] = [edge(image.at[0] + image.picture.size[0], kx), edge(image.at[1] + image.picture.size[1], ky)];
    let mut art = Art::picture(&image.picture, [x + l, y + t]);
    art.rect = [x + l, y + t, (r - l).max(1), (b - t).max(1)];
    art
}

/// The part of the screen that a box takes.
struct Board<'a, 'b> {
    looks: &'a mut Looks<'b>,
    /// Its edges.
    area: [f32; 4],
    arts: Vec<Art>,
}
impl Board<'_, '_> {
    fn image(&mut self, key: Option<&str>) -> Answer<Option<Image>> {
        match key {
            Some(key) => self.looks.files.image(key),
            None => Ok(None),
        }
    }
    /// A place in a box that counts to a size.
    fn scaled(&self, [x, y, w, h]: Rect, whole: [i32; 2]) -> Rect {
        let [l, t, r, b] = self.area;
        let (kx, ky) = ((r - l) / whole[0] as f32, (b - t) / whole[1] as f32);
        [(l + x as f32 * kx) as i32, (t + y as f32 * ky) as i32, (w as f32 * kx).round() as i32, (h as f32 * ky).round() as i32]
    }
    /// How large a unit of the instruments is.
    fn scale(&self) -> [f32; 2] {
        let [l, t, r, b] = self.area;
        [(r - l) * 54828.0 / 65536.0 / 1024.0, (b - t) / 1024.0]
    }
    /// A place among the instruments, which keep some room on their left.
    fn gauge(&self, [x, y, w, h]: Rect) -> Rect {
        let [kx, ky] = self.scale();
        let at = |n: f32| (n + 0.5).floor() as i32;
        [
            at(self.area[0] + (x + 192) as f32 * kx),
            at(self.area[1] + y as f32 * ky),
            at(w as f32 * kx).max(1),
            at(h as f32 * ky).max(1),
        ]
    }
    fn bar(&mut self, place: Rect, colour: u32) {
        let place = self.gauge(place);
        self.arts.push(solid(place, colour));
    }
    /// A line that leans, and where it ends on the right.
    fn line(&mut self, [from, to]: [f32; 2], y: f32, [sin, cos]: [f32; 2], colour: u32) -> Rect {
        let [kx, ky] = self.scale();
        let on = |x: f32, y: f32| [self.area[0] + (704.0 + x * cos - y * sin) * kx, self.area[1] + (512.0 + y * cos + x * sin) * ky];
        let (a, b) = (on(from, y), on(to, y));
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        let [w, h] = [long.round() as i32, ((8.0 * ky).round() as i32).max(1)];
        let middle = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let place = [(middle[0] - w as f32 / 2.0).round() as i32, (middle[1] - h as f32 / 2.0).round() as i32, w, h];
        let turn = json!({"rotate": (b[1] - a[1]).atan2(b[0] - a[0]), "pivot_x": w as f32 / 2.0, "pivot_y": h as f32 / 2.0});
        self.arts.push(solid(place, colour).with("transform", turn));
        [b[0] as i32, b[1] as i32, 0, 0]
    }
    fn put(&mut self, key: Option<&str>, place: Rect, whole: [i32; 2], light: i32) -> Answer<()> {
        let Some(image) = self.image(key)? else { return Ok(()) };
        let mut art = stretched(&image, self.scaled(place, whole));
        if light < 256 {
            art = art.with("opacity", json!(light));
        }
        self.arts.push(art);
        Ok(())
    }
    /// Words from a point on, or up to it.
    fn write(&mut self, words: &str, [x, y]: [i32; 2], size: i32, colour: u32, light: i32, before: bool) {
        let [b, g, r, _] = colour.to_le_bytes();
        let style = Style { points: sized(size), dpi: 72, colour: [r, g, b], ..Style::default() };
        let fonts: &mut Fonts = self.looks.fonts;
        let x = if before { x - fonts.width(FACE, style, words) } else { x };
        let letters = fonts.letters(FACE, style, words, [x, y]);
        let Some(art) = fonts.draw(FACE, &letters, [0, 0, SIZE[0], SIZE[1]], None) else { return };
        self.arts.push(if light < 256 { art.with("opacity", json!(light)) } else { art });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_height_lies_in_the_middle_of_its_tape() {
        for (metric, unit) in [(true, 1000.0), (false, 3048.0)] {
            for height in [0.0, 12.0, 500.0, 2040.0] {
                let found = marks(height * unit, metric);
                // The lower number of a bracket belongs to its lower line.
                let (numbers, [y, half]) = found.iter().find(|own| own.1[0] + own.1[1] >= 512).copied().unwrap();
                let each = f64::from(numbers[1] - numbers[0]) / f64::from(half);
                let middle = f64::from(numbers[0]) + f64::from(y + half - 512) * each;
                assert!((middle - height).abs() < 1.0, "{metric} {height}: {middle}");
            }
        }
    }
    #[test]
    fn weapons_run_down_to_nothing_and_are_filled_again() {
        let mut own = Hud::default();
        own.arms[1] = Arm { name: "a".to_owned(), most: 120, count: Level::fixed(120.0), ..Arm::default() };
        own.load(1, Some(-20), true, 1000, 50);
        assert_eq!([50, 550, 1050].map(|now| own.arms[1].count.at(now) as i32), [120, 110, 100]);
        own.load(1, Some(-500), true, 0, 60);
        assert_eq!(own.arms[1].count.at(60), 0.0);
        own.load(1, None, false, 0, 60);
        assert_eq!(own.arms[1].count.at(60), 120.0);
    }
    #[test]
    fn a_box_of_weapons_grows_with_them() {
        let mut own = Hud { place: Some([354.0, 101.0, 708.0, 201.0]), ..Hud::default() };
        let high = |own: &Hud| { let c = own.corners("CTWFRemainderBox"); c[2][1] - c[0][1] };
        assert_eq!(high(&own), 201.0);
        own.arms.iter_mut().for_each(|own| own.name = "a".to_owned());
        assert!((high(&own) - 201.0 * (1.0 + 3.0 * 1758.0 / 4096.0)).abs() < 0.01);
    }
    #[test]
    fn numbers_keep_their_digits_with_a_sign() {
        assert_eq!([digits(5, 3), digits(-10, 3), digits(-10, 2)], ["005", "-010", "-10"]);
        assert_eq!([sized(5), sized(17), sized(99)], [11, 16, 64]);
    }
}
