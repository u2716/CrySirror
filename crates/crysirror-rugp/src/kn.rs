// SPDX-License-Identifier: MPL-2.0
//! What was made for one game only: the effects of 君が望む永遠.
use crate::{
    files::{Answer, Image},
    kn_movie::Movie,
    kn_roll::ROLL,
    machine::{Machine, Wait},
    model::{Given, Object},
    shape::{ONE, Shape},
    sound::FULL,
    stage::{FIT, HIDDEN, LOCKED, SPRITE, filtered, stretched},
};
use anyhow::{Context, Result, anyhow, ensure};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::{
    fonts::Style,
    sheet::{Art, Rect, Sheet, overlap},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Steps of a circle, and the length of a sine.
const CIRCLE: i32 = 4096;
const DROPS: usize = 511;
const SPLASHES: usize = 512;
const FACE: &str = "ＭＳ Ｐ明朝";

/// What an effect waits for.
#[derive(Clone, Debug)]
pub(crate) enum Scene {
    /// What was there goes away over what is there now.
    Blend { since: u64, length: u64, old: Art },
    Roll(Roll),
    Movie(Movie),
    /// A date over what goes on behind it.
    Day { since: u64, behind: Art, date: Art },
}

#[derive(Clone, Debug)]
pub(crate) struct Roll {
    since: u64,
    length: u64,
    skip: bool,
    /// Pictures beside it by name, and how many.
    name: String,
    count: u64,
    /// Lines with their places and widths.
    lines: Vec<(String, [i32; 2], bool)>,
    height: i32,
    left: i32,
    width: i32,
    /// The last picture that was there.
    image: Option<(u64, Image)>,
}

/// A text of the same build at its place.
const KNOWN: (u32, &str) = (0x69a8c, "Data/25特殊背景/デモ/ops/ops101.rip");

fn text(library: &[u8], at: u32) -> Option<String> {
    let rest = library.get(at as usize..)?;
    let end = rest.iter().take(256).position(|b| *b == 0)?;
    Some(encoding_rs::SHIFT_JIS.decode(&rest[..end]).0.into_owned())
}

fn sine(angle: i32) -> i32 {
    ((f64::from((angle & 0xFFC) >> 2) * std::f64::consts::TAU / 1024.0).sin() * f64::from(CIRCLE)) as i32
}
fn cosine(angle: i32) -> i32 {
    sine(angle + CIRCLE / 4)
}

/// Random numbers.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Chance(u32);
impl Chance {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_566_083_941).wrapping_add(0x3619);
        self.0
    }
    /// From nothing up to a number, which may be less than nothing.
    fn upto(&mut self, n: i32) -> i32 {
        ((i64::from(n) * i64::from(self.next() & 0xFF_FFFF) + (1 << 23) * i64::from(n.signum())) / (1 << 24)) as i32
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Weather {
    angle: i32,
    mask: Option<String>,
    level: i32,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Drop {
    /// In the room; the last is how far away.
    at: [i16; 3],
    /// On the screen before and now, in sixteenths.
    old: [i16; 2],
    new: [i16; 2],
    fresh: bool,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Splash {
    at: [i16; 2],
    size: i16,
    life: i16,
}

/// Rain that falls over everything, in a room behind the screen.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Rain {
    falls: bool,
    now: Weather,
    from: Weather,
    to: Weather,
    since: u64,
    length: u64,
    last: u64,
    /// The place: 1 is a window, 2 and 3 have no ground, 3 and 4 wind.
    place: i32,
    chance: Chance,
    drops: Vec<Drop>,
    splashes: Vec<Splash>,
}

/// One bit for a square of pixels.
struct Plane<'a> {
    kind: u16,
    row: usize,
    shift: u32,
    bits: &'a [u8],
}
impl Plane<'_> {
    fn has(&self, x: i32, y: i32) -> bool {
        let (x, y) = ((x >> self.shift) as usize, (y >> self.shift) as usize);
        self.bits.get(y * self.row + x / 8).is_some_and(|byte| byte & (128 >> (x & 7)) != 0)
    }
}
/// The planes of a mask: where nothing falls (0), what drops hit at three
/// distances (1 to 3), and where there is no ground (16).
fn planes(data: &[u8]) -> Option<Vec<Plane<'_>>> {
    let mut at = 4;
    let mut take = |count: usize| {
        let own = data.get(at..at + count)?;
        at += count;
        Some(own)
    };
    let word = |own: &[u8]| u16::from_le_bytes([own[0], own[1]]);
    let count = word(take(2)?);
    let mut out = vec![];
    for _ in 0..count {
        let kind = word(&take(4)?[2..]);
        let name = usize::from(take(1)?[0]);
        take(name)?;
        let wide = usize::from(word(take(4)?));
        let shift = u32::from(take(2)?[1]);
        take(2)?;
        let size = take(4)?;
        let bits = take(u32::from_le_bytes([size[0], size[1], size[2], size[3]]) as usize)?;
        out.push(Plane { kind, row: (wide.div_ceil(1 << shift)).div_ceil(8), shift, bits });
    }
    Some(out)
}

/// The two pictures of the rain: light that is added, and gray that covers
/// one half.
struct Canvas {
    size: [i32; 2],
    light: Vec<u8>,
    foam: Vec<u8>,
    foams: bool,
}
impl Canvas {
    fn new(size: [i32; 2]) -> Self {
        let all = (size[0] * size[1] * 4) as usize;
        Self { size, light: vec![0; all], foam: vec![0; all], foams: false }
    }
    fn add(&mut self, x: i32, y: i32, value: u8) {
        let i = ((y * self.size[0] + x) * 4) as usize;
        for own in &mut self.light[i..i + 3] {
            *own = own.saturating_add(value);
        }
        self.light[i + 3] = 255;
    }
    fn cover(&mut self, x: i32, y: i32, value: u8) {
        let i = ((y * self.size[0] + x) * 4) as usize;
        self.foam[i..i + 4].copy_from_slice(&[value, value, value, 128]);
        self.foams = true;
    }
}

impl Rain {
    fn begin(&mut self, to: Weather, length: u64, place: i32, now: u64) {
        if self.falls {
            self.from = self.now.clone();
        } else {
            *self = Self {
                falls: true,
                from: Weather { angle: 0, mask: to.mask.clone(), level: 0 },
                last: now,
                chance: Chance(now as u32),
                splashes: vec![Splash::default(); SPLASHES],
                drops: vec![Drop::default(); DROPS],
                ..Self::default()
            };
        }
        (self.to, self.place, self.length, self.since) = (to, place, length, now);
        if length == 0 {
            self.now = self.to.clone();
        }
    }
    fn stop(&mut self) {
        *self = Self::default();
    }
    /// A new drop for a view of a size.
    fn renew(chance: &mut Chance, angle: i32, place: i32, [w, h]: [i32; 2]) -> Drop {
        let (sin, cos) = (sine(angle), cosine(angle));
        let deep = (h * cos) >> 8;
        let high = (3 * h * sin) >> 9;
        let mut z = (chance.next() & 0x1FFF) as i32 + 3072;
        let part = if angle < 0 { 256 } else { (2 * sin + 4096) >> 4 };
        let mut wide = (part * ((w * z) >> 4)) >> 12;
        if place == 4 {
            wide *= 2;
        }
        let mut x = chance.upto(wide) - wide / 2;
        if place == 3 || place == 4 {
            x -= 6720;
        }
        let mut y = deep / -2 - high / 2 + chance.upto(high);
        if sin.abs() < 3072 {
            y -= 16 * (h / 4 + h / 8);
        }
        if angle < 0 {
            z -= sin;
        }
        while z < 1024 {
            z += 4096;
        }
        Drop { at: [x as i16, y as i16, z as i16], fresh: true, ..Drop::default() }
    }
    /// Goes on, and draws what fell since the last time.
    fn fall(&mut self, now: u64, mask: &[Plane], size: [i32; 2]) -> Option<Canvas> {
        if self.length > 0 {
            let part = (now.saturating_sub(self.since) * 4096 / self.length).min(4096) as i32;
            let between = |a: i32, b: i32| a + part * (b - a) / 4096;
            self.now.angle = between(self.from.angle, self.to.angle);
            self.now.level = between(self.from.level, self.to.level);
            if part >= 4096 {
                self.length = 0;
                self.now.mask = self.to.mask.clone();
            }
        }
        if self.now.level == 0 {
            if self.to.level == 0 {
                self.stop();
            }
            return None;
        }
        let mut past = now.saturating_sub(self.last).min(100) as i32;
        self.last = now;
        let angle = self.now.angle;
        let level = self.now.level;
        let count = ((level >> 3).max(0) as usize).min(DROPS);
        // The part of the view, and the point that all drops fly from.
        let (left, top, [w, h], centre) = match self.place {
            1 => (280, 82, [488, 372], [400, 300]),
            _ => (0, 0, size, size.map(|n| n / 2)),
        };
        let [w, h] = [w.min(size[0]), h.min(size[1])];
        let inside = |x: i32, y: i32| (left..w).contains(&x) && (top..h).contains(&y);
        let ground = !(2..=3).contains(&self.place);
        let side = match self.place {
            3 => 39 * past,
            4 => 56 * past,
            _ => 0,
        };
        if self.drops.iter().all(|own| own.at == [0; 3]) {
            for own in &mut self.drops[..count] {
                *own = Self::renew(&mut self.chance, angle, self.place, [w, h]);
            }
            past = 50;
        }
        let find = |kind: u16| mask.iter().find(|plane| plane.kind == kind);
        let (dry, bare) = (find(0), find(16));
        let walls = [find(1), find(2), find(3)];
        let any = walls.iter().any(Option::is_some);
        let fall = (past * cosine(angle)) >> 6;
        let toward = (past * sine(angle)) >> 6;
        let mut out = Canvas::new(size);
        let light = 2 * (3 * level + 6000);
        for i in 0..count {
            let mut own = self.drops[i];
            let far = |z: i16| !(1024..0x4000).contains(&z);
            let place = |at: [i16; 3]| {
                [0, 1].map(|n| (16 * centre[n] + (i32::from(at[n]) << 12) / i32::from(at[2])) as i16)
            };
            let renew = |chance: &mut Chance| Self::renew(chance, angle, self.place, [w, h]);
            if own.fresh {
                if far(own.at[2]) {
                    self.drops[i] = renew(&mut self.chance);
                    continue;
                }
                own.fresh = false;
                own.new = place(own.at);
            }
            own.old = own.new;
            let [x, y] = own.old.map(|n| i32::from(n) >> 4);
            let hit = if any {
                let far = (i32::from(own.at[2]) - 2048) / 4096;
                far >= 0 && walls[far.min(2) as usize].is_some_and(|wall| inside(x, y) && wall.has(x, y))
            } else {
                i32::from(own.at[1]) >= 16 * (h - h / 4)
            };
            if hit {
                let wet = match (bare, dry) {
                    (Some(plane), _) | (None, Some(plane)) => inside(x, y) && !plane.has(x, y),
                    _ => true,
                };
                if ground && wet {
                    let size = (0x8000 / i32::from(own.at[2])).clamp(3, 12) as i16;
                    self.splashes[i] = Splash { at: own.old, size, life: 64 };
                }
                self.drops[i] = renew(&mut self.chance);
                continue;
            }
            for (at, by) in own.at.iter_mut().zip([side, fall, toward]) {
                *at = at.wrapping_add(by as i16);
            }
            if far(own.at[2]) {
                self.drops[i] = renew(&mut self.chance);
                continue;
            }
            own.new = place(own.at);
            let by = [0, 1].map(|n| i32::from(own.new[n].wrapping_sub(own.old[n])));
            let z = i32::from(own.at[2]);
            let wide = level * (6144 - z) / 4096 > 0;
            let steps = (by[0].abs() + by[1].abs()).min(64);
            let value = (((light - z / 2) / 1024) & 0x7E) as u8;
            let mut at = own.old.map(|n| i32::from(n) << 12);
            self.drops[i] = own;
            for _ in 0..steps {
                let [x, y] = at.map(|n| n >> 16);
                let gone = y >= h && by[1] >= 0 || y < top && by[1] <= 0 || x < left && by[0] < 0 || x >= w && by[0] > 0;
                if gone {
                    self.drops[i] = renew(&mut self.chance);
                    break;
                }
                if inside(x, y) && !dry.is_some_and(|plane| plane.has(x, y)) {
                    out.add(x, y, value);
                    if wide && x < w - 1 {
                        out.add(x + 1, y, value);
                    }
                }
                (at[0], at[1]) = (at[0] + by[0] * (4096 / steps), at[1] + by[1] * (4096 / steps));
            }
        }
        if ground {
            // On the walls it splashes by itself.
            for (n, wall) in walls.iter().enumerate() {
                let Some(wall) = wall else { continue };
                for own in self.splashes.iter_mut().rev().skip(n * 170).take(170).filter(|own| own.life == 0) {
                    for _ in 0..4 {
                        let [x, y] = [w, h].map(|n| self.chance.upto(n).min(n - 1));
                        if wall.has(x, y) {
                            *own = Splash { at: [(16 * x) as i16, (16 * y) as i16], size: 12 - 4 * n as i16, life: 255 };
                            break;
                        }
                    }
                }
            }
        }
        for own in self.splashes.iter_mut().filter(|own| own.life != 0) {
            own.life = (own.life - (past / 8 + 1) as i16).max(0);
            let size = i32::from(own.size);
            for _ in 0..size.max(1) {
                let x = self.chance.upto(2 * size) + (i32::from(own.at[0]) >> 4) - 4;
                let y = self.chance.upto(size) + (i32::from(own.at[1]) >> 4);
                if (0..w).contains(&x) && (0..h).contains(&y) {
                    out.cover(x, y, (self.chance.next() & 0x7F) as u8 * 2);
                    if x < w - 1 {
                        out.cover(x + 1, y, (self.chance.next() & 0x7F) as u8 * 2);
                    }
                }
            }
        }
        Some(out)
    }
}

/// Rings of light that grow out of a point, one after the other.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Eye {
    centre: [i32; 2],
    /// The time from one to the next.
    every: u64,
    /// When each began; the last one that did.
    rings: Vec<Option<u64>>,
    last: usize,
}
impl Eye {
    fn new(centre: [i32; 2], every: u64) -> Self {
        Self { centre, every, rings: vec![None; 8], last: 0 }
    }
    /// The light to be added.
    fn look(&mut self, now: u64, size: [i32; 2]) -> Option<Vec<u8>> {
        let mut since = *self.rings.get_mut(self.last)?.get_or_insert(now);
        while now.saturating_sub(since) > self.every {
            let next = (self.last + 1) % self.rings.len();
            if self.rings[next].is_some() {
                break;
            }
            since += self.every;
            self.rings[next] = Some(since);
            self.last = next;
        }
        let mut light = vec![0; (size[0] * size[1] * 4) as usize];
        for ring in &mut self.rings {
            let Some(since) = *ring else { continue };
            let radius = 0x8000 / (1088 - (now.saturating_sub(since) / 2).min(1024) as i32);
            if radius >= 512 {
                *ring = None;
            } else {
                Self::ring(&mut light, size, self.centre, radius);
            }
        }
        Some(light)
    }
    fn ring(light: &mut [u8], size: [i32; 2], centre: [i32; 2], radius: i32) {
        for row in 0..3328 * radius / 4096 {
            // The height above the middle, in parts of the radius.
            let high = f64::from((row * (0x40_0000 / radius)) >> 14);
            let wide = (65536.0 - high * high).max(0.0).sqrt() * 128.0 + 64.0;
            let slope = (256.0 / wide.atan2(high * 128.0).sin()) as i32;
            let from = ((wide as i32 * radius) >> 15) + 1;
            let count = (((slope * radius) >> 13) + 2).min(64);
            let steps = [192, 192, 384].map(|all| (all, (count / 2 + all) / count));
            for n in 0..count {
                let value = steps.map(|(all, step)| (all - (n + 1) * step).clamp(0, 255) as u8);
                for x in [centre[0] + from + n + 1, centre[0] - from - n] {
                    for y in [centre[1] + row + 1, centre[1] - row] {
                        if (0..size[0]).contains(&x) && (0..size[1]).contains(&y) {
                            let i = ((y * size[0] + x) * 4) as usize;
                            (0..3).for_each(|c| light[i + c] = light[i + c].saturating_add(value[c]));
                            light[i + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

/// How long a date is there.
const DAY: i32 = 8000;
/// A date that comes out of a ripple, over a picture that comes nearer.
fn day(past: i32, behind: &Art, date: &Art) -> Vec<Art> {
    let whole = [0, 0, 800, 600];
    let near = Shape {
        kind: "StretchAnti".into(),
        places: [whole, whole, [0; 4]],
        more: [whole, [112, 84, 576, 432]].concat(),
        ..Shape::default()
    };
    let mut arts = vec![Art::solid(whole, [0; 3], 255)];
    if let Some([from, to]) = near.stretch((past * ONE / DAY).clamp(0, ONE)) {
        arts.extend(stretched(behind.clone(), [800, 600], from, to, [0; 2], whole));
    }
    let mut dark = (1000 - past).max(0) * 255 / 1000;
    if past > 1000 {
        let power = ((4000 - past) * ONE / 3000).clamp(0, ONE);
        let ripple = Shape {
            kind: "SdtCircleRaster".into(),
            more: vec![200, 60, 160, 0, 0, 4, 1, 400, 96],
            ..Shape::default()
        };
        let program = ripple.program(power, [date.rect[2], date.rect[3]], past as u64).filter(|_| power > 0);
        arts.push(filtered(date.clone(), program));
    }
    if past > 6000 {
        dark = 255 - (DAY - past).max(0) * 255 / 2000;
    }
    if dark > 0 {
        arts.push(Art::solid(whole, [0; 3], dark as u8));
    }
    arts
}

fn union(a: Rect, b: Rect) -> Rect {
    if a[2] <= 0 || a[3] <= 0 {
        return b;
    }
    if b[2] <= 0 || b[3] <= 0 {
        return a;
    }
    let at = [a[0].min(b[0]), a[1].min(b[1])];
    [at[0], at[1], (a[0] + a[2]).max(b[0] + b[2]) - at[0], (a[1] + a[3]).max(b[1] + b[3]) - at[1]]
}

impl Machine {
    pub fn send_kn(&mut self, name: &str, given: &Given) -> Answer {
        let number = |name: &str| self.given_number(given, name);
        let board = |name: &str| -> Result<usize> {
            let key = self.given_object(given, name);
            key.and_then(|key| self.stage.find(&key)).with_context(|| format!("no box for {name}"))
        };
        match name {
            "OM_EXCL_KnHumanIn" => {
                let i = board("対象ウインドウ")?;
                let time = number("フェード時間");
                let at = [number("グリッドＸ"), number("グリッドＹ")];
                let keys = ["ベース画像", "表情画像"].map(|name| self.given_object(given, name));
                let mut images = [None, None];
                for (image, key) in images.iter_mut().zip(keys) {
                    if let Some(key) = key {
                        *image = self.files.image(&key)?;
                    }
                }
                let [base, look] = images;
                let screen = self.stage.boards[0].sheet.clone();
                let own = &mut self.stage.boards[i];
                let old = own.place;
                own.style |= LOCKED;
                if let Some(image) = &base {
                    own.own |= FIT;
                    self.stage.load(i, Some(image), [0; 2], false, false);
                }
                if let Some(image) = &look {
                    self.stage.draw(i, vec![Art::picture(&image.picture, image.at)]);
                }
                let place = self.grid(i, at);
                self.put_box(i, place);
                self.stage.boards[i].style = self.stage.boards[i].style & !(HIDDEN | LOCKED) | SPRITE;
                if time == -1 {
                    return Ok(());
                }
                let area = union(old, place);
                self.stage.invalidate(area, i);
                if time > 0 && self.quick() < 1 {
                    self.blend(&screen, area, time as u64);
                }
            }
            "OM_EXCL_KnHumanOut" => {
                let i = board("対象ウインドウ")?;
                let time = number("フェード時間");
                let screen = self.stage.boards[0].sheet.clone();
                let own = &mut self.stage.boards[i];
                let place = own.place;
                own.style &= !LOCKED;
                self.stage.restyle(i, HIDDEN, 0);
                if time != 0 && self.quick() < 1 {
                    self.stage.boards[i].style |= SPRITE;
                    self.blend(&screen, place, time.max(0) as u64);
                }
            }
            "OM_EXCL_KnLE2dRain" => {
                let place = number("個別環境指定値");
                if place as i16 & i16::MIN != 0 {
                    self.rain.stop();
                    return Ok(());
                }
                let to = Weather {
                    angle: number("仰角"),
                    mask: self.given_object(given, "３Ｄ当たり判定画像"),
                    level: number("雨の強さ"),
                };
                let length = number("変化時間").max(0) as u64;
                let modal = number("特殊同期モード") == 1;
                self.rain.begin(to, length, place, self.now);
                if modal {
                    self.wait = Some(Wait::Time { until: Some(self.now + length), skip: false });
                }
            }
            "OM_EXCL_KnStaffRoll" => {
                let i = board("背景ウインドウ")?;
                let id = number("キャラID");
                let length = number("尺ID").max(1) as u64;
                let count = number("画像数").max(0) as u64;
                let name = self.given_text(given, "画像名サフィックス");
                let roll = self.roll(id, length, name, count)?;
                self.stage.boards[i].style |= HIDDEN | LOCKED;
                self.wait = Some(Wait::Own(Scene::Roll(roll)));
            }
            "OM_EXCL_KnOpTrigger" => {
                let boxes = [board("ワークウインドウ")?, board("背景ウインドウ")?];
                let trial = number("IDコード") == 2;
                for i in boxes {
                    self.stage.boards[i].style |= HIDDEN | LOCKED;
                }
                let own = Movie { since: self.now, trial, old: self.stage.boards[0].sheet.arts.clone(), boxes };
                let key = own.music();
                let world = self.world.clone();
                match world.object(key) {
                    Some(Object::Media(media)) => {
                        let file = media.file.as_ref().map(|refer| world.key(refer));
                        self.sounds.play(key, media, file, [FULL, FULL, 0], self.now);
                    }
                    _ => log::warn!("rUGP: no music {key}"),
                }
                self.wait = Some(Wait::Own(Scene::Movie(own)));
            }
            "OM_EXCL_KnDayDisp" => {
                let (behind, own) = (board("背景ウインドウ")?, board("スプライトウインドウ")?);
                let key = self.given_object(given, "画像").context("no picture of a date")?;
                let Some(image) = self.files.image(&key)? else { return Err(anyhow!("no picture {key}").into()) };
                let own = &self.stage.boards[own];
                let mut date = Sheet { size: image.size, arts: vec![] };
                own.sheet.arts.iter().for_each(|art| date.draw(art.clone()));
                let mut under = Sheet::filled([800, 600], [0; 3]);
                self.stage.boards[behind].sheet.arts.iter().for_each(|art| under.draw(art.clone()));
                self.wait = Some(Wait::Own(Scene::Day {
                    since: self.now,
                    behind: under.snapshot([0; 2]),
                    date: date.snapshot([own.place[0], own.place[1]]),
                }));
            }
            // Other kinds do nothing.
            "OM_EXCL_BeginEffectKiminozoEtc" => {
                if number("エフェクト種別") == 0 {
                    let at = [number("中心Ｘ"), number("中心Ｙ")].map(|n| i32::from(n as i16));
                    self.eye = Eye::new(at, number("パーティクル量").max(0) as u64);
                }
            }
            _ => return Err(anyhow!("{name} is not known").into()),
        }
        Ok(())
    }
    fn opened(&mut self, boxes: [usize; 2]) {
        for i in boxes {
            self.stage.boards[i].style |= LOCKED;
            self.stage.resize(i, [800, 600]);
            self.stage.place(i, [0, 0, 800, 600]);
            self.stage.boards[i].style &= !(SPRITE | LOCKED);
        }
    }
    fn blend(&mut self, screen: &Sheet, area: Rect, length: u64) {
        let Some(area) = overlap(area, screen.whole()) else { return };
        let mut part = Sheet { size: [area[2], area[3]], arts: vec![] };
        for art in &screen.arts {
            part.draw(art.clone().moved([-area[0], -area[1]]));
        }
        let old = part.snapshot([area[0], area[1]]);
        self.over = vec![old.clone()];
        self.wait = Some(Wait::Own(Scene::Blend { since: self.now, length, old }));
    }
    fn roll(&mut self, id: i32, length: u64, name: String, count: u64) -> Result<Roll> {
        let library = self.world.library.clone().context("the list of names is in Vm60.dll, which is not there")?;
        ensure!(text(&library, KNOWN.0).as_deref() == Some(KNOWN.1), "Vm60.dll is of another build");
        let short = id & 0xFF != 0;
        let mut roll = Roll {
            since: self.now,
            length,
            skip: id & 0x100 != 0,
            name,
            count,
            lines: vec![],
            height: 0,
            left: 0,
            width: 0,
            image: None,
        };
        let mut y = 0;
        for (at, by, below) in &ROLL[if short { 40 } else { 0 }..] {
            let line = text(&library, *at).unwrap_or_default();
            let wide = self.fonts.width(FACE, roll_style(*below), &line);
            roll.width = roll.width.max(wide);
            y += i32::from(*by);
            roll.lines.push((line, [180 - wide / 2, y], *below));
        }
        roll.height = y + 648;
        roll.left = 180 - roll.width / 2;
        Ok(roll)
    }
    /// One frame of an effect. True when it is over.
    pub fn scene(&mut self, _: &mut dyn HostServices, scene: &mut Scene) -> Answer<bool> {
        match scene {
            Scene::Blend { since, length, old } => {
                let past = self.now.saturating_sub(*since);
                let over = past >= *length || self.quick() >= 1;
                let part = 255 - (past * 255 / (*length).max(1)).min(255);
                self.over = if over { vec![] } else { vec![old.clone().with("opacity", json!(part))] };
                Ok(over)
            }
            Scene::Movie(own) => {
                let skip = self.quick() >= 2;
                let arts = own.frame(&mut self.files, self.now)?;
                if skip {
                    self.sounds.fade(own.music(), [FULL, 0, 500], true, self.now);
                }
                let over = skip || arts.is_none();
                if let Some(arts) = arts {
                    self.stage.boards[0].sheet.arts = arts;
                }
                if over {
                    self.opened(own.boxes);
                }
                Ok(over)
            }
            Scene::Day { since, behind, date } => {
                let past = self.now.saturating_sub(*since) as i32;
                let over = past >= DAY || self.quick() >= 2;
                if !over {
                    self.stage.boards[0].sheet.arts = day(past, behind, date);
                }
                Ok(over)
            }
            Scene::Roll(own) => {
                let past = self.now.saturating_sub(own.since).min(own.length);
                let mut arts = vec![Art::solid([0, 0, self.stage.size[0], self.stage.size[1]], [255; 3], 255)];
                if own.count > 0 {
                    let each = (own.length / own.count).max(1);
                    let n = (past / each).min(own.count - 1);
                    if own.image.as_ref().is_none_or(|(old, _)| *old != n) {
                        let key = format!("{}{n:03}.rip", own.name);
                        if let Some(image) = self.files.image(&key)? {
                            own.image = Some((n, image));
                        }
                    }
                    let gone = past - n * each;
                    let level = if gone < 4000 {
                        gone * 256 / 4000
                    } else if gone <= each.saturating_sub(4000) || n == own.count - 1 {
                        256
                    } else {
                        (each - gone.min(each)) * 256 / 4000
                    };
                    if let Some((_, image)) = &own.image {
                        let at = [344 + image.at[0], 150 + image.at[1]];
                        let art = Art::picture(&image.picture, at).cut([344, 150, 400, 300]);
                        let level = (level * 255 / 256) as u8;
                        arts.extend(art.map(|art| if level < 255 { art.with("opacity", json!(level)) } else { art }));
                    }
                }
                let top = (own.height as u64 * past / own.length) as i32 - 600;
                let area = [own.left, 0, own.width, 600];
                for (line, [x, y], below) in &own.lines {
                    let y = y - top;
                    if (-40..600).contains(&y) {
                        let letters = self.fonts.letters(FACE, roll_style(*below), line, [*x, y]);
                        arts.extend(self.fonts.draw(FACE, &letters, area, None));
                    }
                }
                self.stage.boards[0].sheet.arts = arts;
                Ok(past >= own.length || own.skip && self.quick() >= 2)
            }
        }
    }
    /// The rain and the rings as they are now, to be laid over the whole screen.
    pub fn rains(&mut self, h: &mut dyn HostServices) -> Result<Vec<Art>> {
        let mut out = vec![];
        if let Some(light) = self.eye.look(self.now, self.stage.size) {
            let light = self.files.upload(h, self.stage.size.map(|n| n as u32), light)?;
            out.push(Art { opaque: false, ..Art::picture(&light, [0; 2]) }.with("blend", crate::stage::added()));
        }
        if !self.rain.falls {
            return Ok(out);
        }
        let world = self.world.clone();
        let mask = self.rain.now.mask.as_ref().and_then(|key| match world.object(key) {
            Some(Object::Bytes(data)) => planes(data),
            _ => None,
        });
        let canvas = self.rain.fall(self.now, &mask.unwrap_or_default(), self.stage.size);
        if let Some(own) = canvas {
            let size = own.size.map(|n| n as u32);
            let light = self.files.upload(h, size, own.light)?;
            out.push(Art { opaque: false, ..Art::picture(&light, [0; 2]) }.with("blend", crate::stage::added()));
            if own.foams {
                out.push(Art::picture(&self.files.upload(h, size, own.foam)?, [0; 2]));
            }
        }
        Ok(out)
    }
}

fn roll_style(below: bool) -> Style {
    Style { points: if below { 19 } else { 14 }, dpi: 72, ..Style::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(kind: u16, bits: &[u8]) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 0, 1, 0, 1, 0];
        out.extend(kind.to_le_bytes());
        out.extend([1, b'x', 16, 0, 2, 0, 0, 3, 0, 0]);
        out.extend((bits.len() as u32).to_le_bytes());
        out.extend(bits);
        out
    }

    #[test]
    fn a_mask_has_a_bit_for_a_square() {
        // Sixteen pixels in squares of eight are two bits.
        let data = mask(0, &[0x40]);
        let planes = planes(&data).unwrap();
        assert_eq!((planes.len(), planes[0].kind, planes[0].row), (1, 0, 1));
        assert!(!planes[0].has(7, 1) && planes[0].has(8, 7));
    }
    #[test]
    fn rain_falls_splashes_and_ends() {
        let mut rain = Rain::default();
        rain.begin(Weather { level: 4096, ..Weather::default() }, 0, 0, 1000);
        let mut splashed = false;
        for n in 0..200 {
            let canvas = rain.fall(1000 + n * 16, &[], [640, 480]).unwrap();
            assert!(n == 0 || canvas.light.iter().any(|b| *b > 0));
            splashed |= canvas.foams;
        }
        assert!(splashed);
        rain.begin(Weather::default(), 100, 0, 5000);
        assert!(rain.fall(5050, &[], [640, 480]).is_some());
        assert!(rain.fall(5100, &[], [640, 480]).is_none() && !rain.falls);
    }
    #[test]
    fn rings_grow_one_after_the_other_and_go() {
        let mut eye = Eye::new([200, 160], 500);
        let lit = |light: &[u8], x: i32, y: i32| light[((y * 400 + x) * 4 + 2) as usize];
        // At first it is thirty wide, and brightest inside.
        let light = eye.look(1000, [400, 320]).unwrap();
        assert_eq!((lit(&light, 200, 160), lit(&light, 200 - 31, 160)), (0, 192));
        assert!(lit(&light, 200 - 32, 160) < 200 && light[((160 * 400 + 231) * 4) as usize] <= 192);
        eye.look(1501, [400, 320]).unwrap();
        assert_eq!(eye.rings.iter().flatten().count(), 2);
        // The first is gone when it is as large as the screen.
        eye.look(3100, [400, 320]).unwrap();
        assert!(eye.rings[0].is_none() && eye.rings[1] == Some(1500));
        assert!(Eye::default().look(5, [400, 320]).is_none());
    }
    #[test]
    fn a_date_comes_out_of_a_ripple_and_goes_dark() {
        let behind = Art::solid([0, 0, 800, 600], [9; 3], 255);
        let date = Art::solid([50, 60, 200, 80], [200; 3], 255);
        let count = |past| day(past, &behind, &date).len();
        // Ground, what is behind, the date, the dark.
        assert_eq!([0, 1000, 2000, 5000, 7000].map(count), [3, 2, 3, 3, 4]);
        let filter = |past| day(past, &behind, &date)[2].json()["filter"].is_object();
        assert!(filter(2000) && !filter(5000));
    }
    #[test]
    fn nothing_falls_where_it_is_dry() {
        let data = mask(0, &[0xFF]);
        let planes = planes(&data).unwrap();
        let mut rain = Rain::default();
        rain.begin(Weather { level: 4096, ..Weather::default() }, 0, 0, 0);
        for n in 0..100 {
            let canvas = rain.fall(n * 16, &planes, [16, 2]).unwrap();
            assert!(canvas.light.iter().all(|b| *b == 0));
        }
    }
}
