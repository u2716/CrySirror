// SPDX-License-Identifier: MPL-2.0
//! Snow, smoke, sparks and fire: many points that fly through the room. They
//! are counted in a picture four times smaller than the screen, which is made
//! soft and gets its colours from a ramp.
use super::shots::Volleys;
use super::{
    scene::{Pose, SIZE, turned},
    snow::Storms,
};
use crate::files::{Answer, Facts, Files, Halt, Image};
use anyhow::Result;
use crysirror_core::service::HostServices;
use crysirror_tasks::{Task, TaskPool};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type Point = [f32; 3];
type Four = [f32; 4];

/// The small picture with a margin, and where the screen begins in it.
const WIDE: usize = 352;
const ROWS: usize = 190;
const MARGIN: [usize; 2] = [16, 2];
const CELLS: [usize; 2] = [SIZE[0] as usize / 4, SIZE[1] as usize / 4];
const STEP: f32 = 1.0 / 60.0;

/// One source of points, as the scripts describe it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Emitter {
    /// Tells it from the one that was there before; nothing until it runs.
    pub run: Option<i32>,
    /// 0 has been there for long, 1 bursts once, 2 ends after a life, 3 begins now.
    pub mode: i32,
    pub count: i32,
    /// Seconds in which all points come out.
    pub refill: f32,
    pub life: [f32; 2],
    pub shape: i32,
    pub radius: f32,
    pub blur: f32,
    pub aspect: f32,
    /// How much they gather around two wandering points.
    pub gather: f32,
    pub turn: Point,
    pub offset: Point,
    pub speed: Point,
    /// How different the speeds are, and whether that is a part of the speed.
    pub spread: (f32, bool),
    pub wind: Point,
    pub gusts: f32,
    /// How easily they fly on, and how different that is.
    pub ease: [f32; 2],
    pub weight: f32,
    /// How a point changes with its life, and whether near ones count more.
    pub fades: i32,
    pub nears: bool,
    /// What is taken away of the count, the factor and the most that remains.
    pub level: (i32, f32, i32),
    pub ramp: Vec<([u8; 4], i32)>,
    pub opacity: f32,
    pub tint: (f32, [u8; 3]),
    /// The box from which its places count, if it is not its own.
    pub from: Option<String>,
}
impl Default for Emitter {
    fn default() -> Self {
        Self {
            run: None,
            mode: 0,
            count: 1024,
            refill: 0.0,
            life: [1.0, 0.5],
            shape: 0,
            radius: 0.0,
            blur: 0.0,
            aspect: 0.0,
            gather: 0.0,
            turn: [0.0; 3],
            offset: [0.0; 3],
            speed: [0.0; 3],
            spread: (0.0, false),
            wind: [0.0; 3],
            gusts: 0.0,
            ease: [1e-4, 0.0],
            weight: 1.0,
            fades: 1,
            nears: true,
            level: (0, 0.0, 0),
            ramp: vec![],
            opacity: 0.0,
            tint: (0.0, [0; 3]),
            from: None,
        }
    }
}
impl Emitter {
    /// Takes a property that the scripts give, or tells that there is none.
    pub fn set(&mut self, kind: i32, [a, b, c]: [i32; 3], floats: Point) -> bool {
        let [x, y, z] = floats;
        match kind {
            2050 => self.level = (a, y, c),
            2052 => {
                if b <= 0 {
                    self.ramp.clear();
                }
                let [blue, green, red, alpha] = a.to_le_bytes();
                self.ramp.push(([red, green, blue, alpha], b));
            }
            // The way it is drawn; the scripts know only the first.
            2053 => return a == 0,
            2054 => self.opacity = x,
            2055 => self.tint = (if c != 0 { x } else { 0.0 }, super::scene::rgb(b)),
            2064 => self.gusts = x,
            2065 => self.wind = floats,
            2068 => (self.count, self.refill) = (a.clamp(256, 48000) & !63, y),
            2080 => self.offset = floats,
            2081 => (self.shape, self.radius, self.blur) = (a, y, z),
            2082 => self.turn = [a, b, c].map(|n| n as f32),
            2083 => self.aspect = x,
            2085 => self.gather = x,
            2088 => self.speed = floats,
            2089 => self.spread = (y, a != 0),
            2096 => self.life = [x, y],
            2104 => self.ease = [x, y],
            2112 => self.weight = x,
            2114 => self.fades = a,
            2115 => self.nears = a != 0,
            _ => return false,
        }
        true
    }
    /// The colours of all counts, with nothing at the first.
    fn colours(&self) -> [[u8; 4]; 256] {
        let plain = [([255, 255, 255, 0], 0), ([255; 4], 255)];
        let ramp = if self.ramp.len() < 2 { &plain[..] } else { &self.ramp[..] };
        let mut out = std::array::from_fn(|i| {
            let i = i as f32;
            let next = ramp.iter().position(|own| own.1 as f32 >= i).unwrap_or(ramp.len() - 1).max(1);
            let (a, b) = (&ramp[next - 1], &ramp[next]);
            let t = ((i - a.1 as f32) / (b.1 - a.1).max(1) as f32).clamp(0.0, 1.0);
            let mut own: Four = std::array::from_fn(|k| f32::from(a.0[k]) + (f32::from(b.0[k]) - f32::from(a.0[k])) * t);
            for (to, tint) in own.iter_mut().zip(self.tint.1) {
                *to += (f32::from(tint) - *to) * self.tint.0;
            }
            own[3] *= self.opacity;
            own.map(|n| n.clamp(0.0, 255.0) as u8)
        });
        out[0][3] = 0;
        out
    }
}

/// Where the source and the eye are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stand {
    pub body: Pose,
    pub eye: Pose,
    /// The ground under the eye.
    pub height: f32,
}

struct Dice(u32);
impl Dice {
    /// From nothing up to one.
    fn part(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 9) as f32 / 8_388_608.0
    }
    /// Half to both sides.
    fn around(&mut self, n: f32) -> f32 {
        (self.part() - 0.5) * n
    }
    fn of(&mut self, n: u32) -> u32 {
        (self.part() * n as f32) as u32
    }
}

/// Four points that come and go together.
#[derive(Clone, Copy, Default)]
struct Group {
    life: f32,
    fade: f32,
    at: [Point; 4],
    way: [Point; 4],
    speed: Four,
    drag: Four,
}
impl Group {
    fn fly(&mut self, wind: Point, steps: usize, step: f32) {
        for i in 0..4 {
            let mut far = 0.0;
            for _ in 0..steps {
                self.speed[i] -= (self.drag[i] * self.speed[i] * step).min(0.9) * self.speed[i];
                far += self.speed[i] * step;
            }
            for k in 0..3 {
                self.at[i][k] += self.way[i][k] * far + wind[k] * steps as f32 * step;
            }
        }
    }
}

/// What wanders without a rhythm that one sees.
fn wander(t: f32) -> Point {
    let sum = |parts: &[(f32, f32)]| parts.iter().map(|(strong, fast)| strong * (fast * t).sin()).sum::<f32>();
    [
        sum(&[(0.46, 7.54), (1.0, 3.267), (0.24, 11.224), (0.11, 47.49)]),
        sum(&[(0.87, 4.03), (1.0, 2.641), (0.57, 9.27), (0.24, 19.331), (0.11, 69.25)]),
        sum(&[(0.53, 8.464), (0.96, 5.113), (0.26, 13.01), (0.11, 54.97)]),
    ]
}

/// The points of one source.
struct Cloud {
    groups: Vec<Group>,
    dice: Dice,
    /// Milliseconds since it began, and those that made no step yet.
    past: u64,
    rest: u64,
    begun: bool,
}

/// A place in the shape before it is turned.
fn place(own: &Emitter, dice: &mut Dice, t: f32) -> Point {
    let r = own.radius;
    let (w, h) = match own.aspect {
        n if n <= 1e-6 => (1.0, 1.0),
        n if n < 1.0 => (n, 1.0),
        n => (1.0, (2.0 - n).clamp(0.0, 1.0)),
    };
    let size = [r * w, r * h, r];
    let to = wander(t);
    let gathered = |k: usize, dice: &mut Dice, twice: bool| {
        let n = dice.around(size[k]);
        let n = n + (to[k] * size[k] - n) * dice.part() * own.gather;
        if !twice {
            return n;
        }
        let again = wander(t * 2.7);
        n + ([again[2], again[0], again[1]][k] * size[k] - n) * dice.part() * own.gather.powi(2) * 0.667
    };
    let turn = std::f32::consts::TAU;
    match own.shape {
        1 | 2 => {
            let far = if own.shape == 1 { dice.part() } else { 1.0 };
            let (sin, cos) = (dice.part() * turn).sin_cos();
            [cos * size[0] * far, sin * size[1] * far, 0.0]
        }
        3 | 4 => {
            let far = if own.shape == 3 { dice.part() } else { 1.0 };
            let ((a, b), (c, d)) = ((dice.part() * turn).sin_cos(), (dice.part() * turn).sin_cos());
            [b * c * size[0] * far, a * c * size[1] * far, d * size[2] * far]
        }
        5 => {
            let n = dice.around(r);
            [n + (to[0] * size[0] - n) * dice.part() * own.gather, 0.0, 0.0]
        }
        6 => [gathered(0, dice, false), gathered(1, dice, false), 0.0],
        7 => match dice.of(4) {
            0 => [dice.around(size[0]), -size[1] / 2.0, 0.0],
            1 => [size[0] / 2.0, dice.around(size[1]), 0.0],
            2 => [dice.around(size[0]), size[1] / 2.0, 0.0],
            _ => [-size[0] / 2.0, dice.around(size[1]), 0.0],
        },
        8 | 9 => [gathered(0, dice, true), gathered(1, dice, true), gathered(2, dice, true)],
        10 => {
            let (a, b) = [(-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5), (0.5, -0.5)][dice.of(4) as usize];
            match dice.of(3) {
                0 => [dice.around(size[0]), a * size[1], b * r],
                1 => [a * size[0], dice.around(size[1]), b * r],
                _ => [a * size[0], b * size[1], dice.around(r)],
            }
        }
        _ => [0.0; 3],
    }
}

impl Cloud {
    fn new(seed: u32) -> Self {
        Self { groups: vec![], dice: Dice(seed), past: 0, rest: 0, begun: false }
    }
    fn born(&mut self, own: &Emitter, stand: &Stand) -> Group {
        let dice = &mut self.dice;
        let mut group = Group { life: 1.0, ..Group::default() };
        let t = self.past as f32 / 1000.0;
        let origin = turned(own.offset, stand.body.turn);
        let mean = turned(own.speed, stand.body.turn);
        let length = |p: Point| p.iter().map(|n| n * n).sum::<f32>().sqrt();
        let spread = if own.spread.1 { length(mean) * own.spread.0 } else { own.spread.0 };
        let [ease, unlike] = [own.ease[0].max(1e-12), own.ease[1]];
        let drag = 1e-10 / ease;
        let unlike = if unlike <= 0.001 { 0.0 } else { (1e-10 / (ease / unlike + ease) - 1e-10 / (ease - unlike * ease)).abs() };
        for i in 0..4 {
            // The plain cloud has no direction of its own.
            let shaped = own.shape != 0;
            let p = place(own, dice, t);
            let p = if shaped { turned(turned(p, own.turn), stand.body.turn) } else { p };
            let blur = if shaped { own.blur } else { own.blur + own.radius };
            group.at[i] = std::array::from_fn(|k| p[k] + origin[k] + stand.body.at[k] + dice.around(blur));
            let speed: Point = std::array::from_fn(|k| mean[k] + dice.around(spread));
            group.speed[i] = length(speed);
            if group.speed[i] > 0.0 {
                group.way[i] = speed.map(|n| n / group.speed[i]);
            }
            group.drag[i] = (drag + dice.around(unlike)).max(1e-9);
        }
        group.fade = -(1.0 + dice.around(own.life[1])) / own.life[0];
        group
    }
    fn go_on(&mut self, own: &Emitter, stand: &Stand, ms: u64) {
        if own.life[0] <= 1e-5 {
            return self.groups.clear();
        }
        self.past += ms;
        let time = self.rest + ms;
        let steps = ((time * 60 / 1000) as usize).min(12);
        self.rest = if steps == 12 { 0 } else { time - steps as u64 * 1000 / 60 };
        let t = self.past as f32;
        let gust = |fast: f32| (t * fast / 64.0 / 4096.0 * std::f32::consts::TAU).sin();
        let gust = (gust(16.0) + gust(7.0) + gust(3.0)) * own.gusts;
        let side = (t * 0.261_718_75 / 4096.0 * std::f32::consts::TAU).sin() * gust * 250.0;
        let up = (t * 0.175_781_25 / 4096.0 * std::f32::consts::TAU).cos() * gust * 3.906_25;
        let wind = [own.wind[0] + side, own.wind[1] + up, own.wind[2] + up];
        self.groups.resize((own.count as usize).div_ceil(4), Group::default());
        if !std::mem::replace(&mut self.begun, true) && own.mode == 0 {
            // As if it had been there all the time.
            for i in 0..self.groups.len() {
                let mut group = self.born(own, stand);
                let age = self.dice.part() * own.life[0];
                let mut steps = (age * 60.0) as usize;
                let mut step = STEP;
                for _ in 0..5 {
                    if steps >= 60 {
                        (steps, step) = (steps / 2, step * 2.0);
                    }
                }
                group.fly([0.0; 3], steps.min(120), step);
                for at in &mut group.at {
                    (0..3).for_each(|k| at[k] += wind[k] * age);
                }
                group.fade = -1.0 / own.life[0];
                group.life = 1.0 + group.fade * age;
                self.groups[i] = group;
            }
        }
        let ends = match own.mode {
            1 => Some(0),
            2 => Some((own.refill * 1000.0) as u64),
            _ => None,
        };
        let mut fresh = match ends {
            Some(end) if self.past > end + ms => 0,
            _ if own.refill < 1e-6 => self.groups.len(),
            _ => (own.count as f32 / own.refill * steps as f32 * STEP / 4.0).ceil() as usize,
        };
        let time = steps as f32 * STEP;
        for i in 0..self.groups.len() {
            let group = &mut self.groups[i];
            if group.life > 0.0 {
                group.fly(wind, steps, STEP);
                group.life += group.fade * time;
            }
            if group.life * 64.0 < 1.0 {
                self.groups[i].life = 0.0;
                if fresh > 0 && steps > 0 {
                    fresh -= 1;
                    let mut group = self.born(own, stand);
                    // Not all at the same moment.
                    let part = self.dice.part() * time;
                    group.fly(wind, 1, part);
                    group.life = (group.life + group.fade * part).max(0.0);
                    self.groups[i] = group;
                }
            }
        }
    }

    /// Counts the points on the small picture.
    fn count(&self, own: &Emitter, stand: &Stand) -> Vec<u16> {
        let mut cells = vec![0u16; WIDE * ROWS];
        let eye = &stand.eye;
        let (sin, cos) = (-eye.turn[2] / 65536.0 * std::f32::consts::TAU).sin_cos();
        let discs = discs();
        for group in self.groups.iter().filter(|own| own.life * 64.0 >= 1.0) {
            let fades = match own.fades {
                0 => 1.0,
                1 => group.life * 0.8 + 0.18,
                2 => 0.98 - (group.life * 1.6 - 0.8).abs(),
                _ => 0.0,
            };
            for at in &group.at {
                let [x, y, z] = [at[0] - eye.at[0], at[1] - eye.at[1] + stand.height, at[2] - eye.at[2]];
                let scale = eye.zoom * 0.25 / z.max(1.0);
                let (x, y) = (x * cos - y * sin, x * sin + y * cos);
                let to = |n: f32, turn: f32, half: usize| (n * scale - turn * eye.zoom / 32768.0).round() as i32 + half as i32;
                let (x, y) = (to(x, eye.turn[0], CELLS[0] / 2), to(y, eye.turn[1], CELLS[1] / 2));
                let disc = (scale * 32.0) as usize;
                if z <= 0.0 || disc > LAST || !(-12..332).contains(&x) || !(-2..185).contains(&y) {
                    continue;
                }
                let near = match (own.nears, own.fades) {
                    (false, 0) => 1.0,
                    (false, _) => 1.0,
                    (true, 0) => 144.0 * scale + 0.48,
                    (true, _) => (144.0 * scale).min(72.0) + 0.48,
                };
                let weight = (near * fades * own.weight).clamp(0.0, 255.0).round();
                for &(dx, dy, part) in &discs[disc] {
                    let (x, y) = (x + dx + MARGIN[0] as i32, y + dy + MARGIN[1] as i32);
                    if (0..WIDE as i32).contains(&x) && (0..ROWS as i32).contains(&y) {
                        let cell = &mut cells[y as usize * WIDE + x as usize];
                        *cell = (*cell + (weight * part) as u16).min(255);
                    }
                }
            }
        }
        cells
    }
}

/// The largest disc; what is nearer is not seen.
const LAST: usize = 66;
/// The dots that stand for a point, the more and wider the nearer it is.
fn discs() -> &'static [Vec<(i32, i32, f32)>] {
    static ALL: std::sync::OnceLock<Vec<Vec<(i32, i32, f32)>>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        // The last size of each, how many dots and how wide.
        let kinds: [(usize, usize, f32); 17] = [
            (7, 4, 2.2), (8, 5, 3.6), (9, 5, 5.0), (10, 6, 5.1), (11, 7, 5.4), (14, 8, 6.4), (18, 12, 9.1), (20, 12, 12.0), (23, 16, 14.0),
            (29, 24, 16.5), (34, 28, 21.8), (40, 48, 24.0), (47, 48, 27.0), (55, 72, 31.3), (59, 72, 36.2), (63, 109, 39.0), (LAST, 109, 46.0),
        ];
        (0..=LAST)
            .map(|size| match size {
                0 => vec![(0, 0, 0.75)],
                1 => vec![(0, 0, 1.0)],
                2 => vec![(0, 0, 1.0), (-1, 0, 0.75)],
                3 => vec![(0, 0, 0.75), (-1, 0, 0.75), (1, 0, 0.75)],
                4 => vec![(0, 0, 1.0), (-1, 0, 0.75), (1, 0, 0.75)],
                _ => {
                    let (_, count, wide) = *kinds.iter().find(|own| size <= own.0).unwrap_or(&kinds[16]);
                    let dot = |i: usize| {
                        let far = wide * ((i as f32 + 0.5) / count as f32).sqrt();
                        let (sin, cos) = (i as f32 * 2.399_963_2).sin_cos();
                        ((cos * far).round() as i32, (sin * far).round() as i32, 1.0)
                    };
                    (0..count).map(dot).collect()
                }
            })
            .collect()
    })
}

/// Lets every count flow over into its neighbours, down, up, right and left.
/// What is much already gains less.
fn soften(cells: &mut [u16]) {
    let short = |n: f32| n.clamp(0.0, 32767.0).round() as u16;
    let (mut old, mut state) = ([0u16; WIDE], [0f32; WIDE]);
    let across = |cells: &mut [u16], old: &mut [u16; WIDE], state: &mut [f32; WIDE], row: usize| {
        for x in 0..WIDE {
            let at = row * WIDE + x;
            let own = cells[at];
            let next = cells.get(at + 1).copied().unwrap_or(0);
            let sum = next.saturating_add(own.saturating_add(own)).saturating_add(old[x]);
            old[x] = own;
            let held = state[x];
            let n = 0.3 * f32::from(sum) + 0.96 * held - 2.355_957e-5 * held * held;
            state[x] = n * 0.88;
            cells[at] = short(1.09 * n - 7.006_836e-5 * n * n);
        }
    };
    (1..ROWS - 1).for_each(|row| across(cells, &mut old, &mut state, row));
    (old, state) = ([0; WIDE], [0.0; WIDE]);
    (2..ROWS - 1).rev().for_each(|row| across(cells, &mut old, &mut state, row));
    let along = |own: u16, mean: &mut u16, held: &mut f32| {
        *mean = ((u32::from(own) + u32::from(*mean) + 1) / 2) as u16;
        let n = f32::from(*mean) + 0.91 * *held - 1.745_605_6e-5 * *held * *held;
        *held = n * 0.93;
        short(1.05 * n - 4.565_43e-5 * n * n)
    };
    for row in cells.chunks_exact_mut(WIDE) {
        let (mut mean, mut held) = (0, 0.0);
        row.iter_mut().for_each(|own| *own = along(*own, &mut mean, &mut held));
        (mean, held) = (0, 0.0);
        row.iter_mut().rev().for_each(|own| *own = along(*own, &mut mean, &mut held));
    }
}

fn coloured(own: &Emitter, cells: &[u16]) -> Vec<u8> {
    let colours = own.colours();
    let (under, factor, most) = own.level;
    let factor = if factor == 0.0 { 1.0 } else { factor };
    let most = if most == 0 { 255.0 } else { most as f32 };
    let mut out = Vec::with_capacity(CELLS[0] * CELLS[1] * 4);
    for row in cells.chunks_exact(WIDE).skip(MARGIN[1]).take(CELLS[1]) {
        for &own in &row[MARGIN[0]..MARGIN[0] + CELLS[0]] {
            let n = (f32::from(own) - under as f32 * 16.0) * factor / 16.0;
            out.extend(colours[n.clamp(0.0, most.min(255.0)) as usize]);
        }
    }
    out
}

struct Run {
    cloud: Option<Cloud>,
    want: (Emitter, Stand),
    task: Option<Task<(Cloud, Vec<u8>)>>,
    shown: Option<Image>,
    since: u64,
    used: u64,
}

/// The clouds of all screens that are to be seen.
#[derive(Default)]
pub(crate) struct Clouds(BTreeMap<i32, Run>, pub Storms, pub Volleys, pub super::flares::Flares);
impl Clouds {
    /// How a source looks now. One that nothing asks for is forgotten.
    pub fn image(&mut self, own: &Emitter, stand: Stand, now: u64) -> Answer<Option<Image>> {
        let Some(run) = own.run else { return Ok(None) };
        let fresh = || Run {
            cloud: Some(Cloud::new(run as u32 ^ 0x5EED)),
            want: (own.clone(), stand),
            task: None,
            shown: None,
            since: now,
            used: now,
        };
        let found = self.0.entry(run).or_insert_with(fresh);
        if found.want.0 != *own {
            found.want.0 = own.clone();
        }
        (found.want.1, found.used) = (stand, now);
        found.shown.clone().map(Some).ok_or(Halt::Wait)
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, files: &mut Files, pool: &TaskPool, now: u64) -> Result<()> {
        self.1.poll(h, files, pool, now)?;
        self.0.retain(|_, own| own.used + 1000 >= now);
        for own in self.0.values_mut() {
            if let Some(task) = &mut own.task {
                let Some((cloud, rgba)) = task.poll_owner()? else { continue };
                (own.task, own.cloud) = (None, Some(cloud));
                let size = CELLS.map(|n| n as i32);
                let picture = files.upload(h, CELLS.map(|n| n as u32), rgba)?;
                own.shown = Some(Image { size, at: [0; 2], picture, facts: Facts::flat(size) });
            }
            let ms = now.saturating_sub(own.since);
            if own.shown.is_some() && ms < 16 {
                continue;
            }
            let Ok(room) = pool.reserve() else { break };
            let Some(mut cloud) = own.cloud.take() else { continue };
            own.since = now;
            let (emitter, stand) = own.want.clone();
            own.task = Some(room.spawn(move |cancel| {
                cloud.go_on(&emitter, &stand, ms.max(17));
                cancel.check()?;
                let mut cells = cloud.count(&emitter, &stand);
                soften(&mut cells);
                Ok((cloud, coloured(&emitter, &cells)))
            })?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{super::scene::EYES, *};

    fn stand() -> Stand {
        let pose = Pose { at: [0.0; 3], turn: [0.0; 3], zoom: 720.0 };
        Stand { body: Pose { at: [0.0, -EYES, 1000.0], ..pose }, eye: pose, height: EYES }
    }

    #[test]
    fn a_cloud_that_was_always_there_is_full_and_one_that_begins_is_not() {
        let mut own = Emitter { count: 1024, refill: 1.0, shape: 6, radius: 400.0, ..Emitter::default() };
        let alive = |own: &Emitter| {
            let mut cloud = Cloud::new(1);
            cloud.go_on(own, &stand(), 17);
            cloud.groups.iter().filter(|own| own.life > 0.0).count()
        };
        assert!(alive(&own) > 200);
        own.mode = 3;
        assert!((1..=5).contains(&alive(&own)));
        own.mode = 1;
        let mut cloud = Cloud::new(1);
        (0..300).for_each(|_| cloud.go_on(&own, &stand(), 17));
        assert!(cloud.groups.iter().all(|own| own.life <= 0.0));
    }

    #[test]
    fn points_are_seen_where_they_are() {
        let own = Emitter { count: 1024, shape: 6, radius: 100.0, opacity: 1.0, ..Emitter::default() };
        let mut cloud = Cloud::new(7);
        cloud.go_on(&own, &stand(), 17);
        let mut cells = cloud.count(&own, &stand());
        let at = |x: usize, y: usize| (y + MARGIN[1]) * WIDE + x + MARGIN[0];
        assert!(cells[at(160, 90)] > 0);
        assert_eq!(cells[at(20, 20)], 0);
        soften(&mut cells);
        let rgba = coloured(&own, &cells);
        assert_eq!(rgba.len(), CELLS[0] * CELLS[1] * 4);
        let alpha = |x: usize, y: usize| rgba[(y * CELLS[0] + x) * 4 + 3];
        assert!(alpha(160, 90) > 200 && alpha(5, 5) == 0);
    }

    #[test]
    fn what_flies_becomes_slower_and_the_wind_carries_it() {
        let mut own = Group { life: 1.0, way: [[1.0, 0.0, 0.0]; 4], speed: [600.0; 4], drag: [0.003; 4], ..Group::default() };
        own.fly([0.0, 60.0, 0.0], 60, STEP);
        assert!(own.speed[0] < 300.0 && own.at[0][0] > 200.0 && own.at[0][0] < 600.0);
        assert!((own.at[0][1] - 60.0).abs() < 0.1);
    }

    #[test]
    fn counts_get_the_colours_of_the_ramp() {
        let mut own = Emitter { opacity: 0.5, ..Emitter::default() };
        assert!(own.set(2052, [0, 0, 0], [0.0; 3]));
        assert!(own.set(2052, [i32::from_le_bytes([20, 40, 200, 200]), 100, 0], [0.0; 3]));
        assert_eq!(own.colours()[50], [100, 20, 10, 50]);
        assert_eq!(own.colours()[255], [200, 40, 20, 100]);
        assert!(!own.set(2099, [0; 3], [0.0; 3]));
    }
}
