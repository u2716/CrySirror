// SPDX-License-Identifier: MPL-2.0
//! Snow and rain that fall through the room of a screen: some two thousand
//! pieces that wind and gusts carry along, the near ones before the figures
//! and the far ones behind them.
use super::scene::{EYES, SIZE};
use crate::files::{Answer, Facts, Files, Halt, Image};
use anyhow::Result;
use crysirror_core::service::HostServices;
use crysirror_tasks::{Task, TaskPool};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// The pictures are half as large as the screen.
const CELLS: [usize; 2] = [SIZE[0] as usize / 2, SIZE[1] as usize / 2];
const MOST: usize = 2047;
const NEAREST: f32 = 128.0;

/// The air of a screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Air {
    pub wind: f32,
    /// Where it blows to, in parts of 4096.
    pub angle: f32,
    pub gusts: f32,
}

/// What falls, as the scripts describe it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Fall {
    pub strength: i32,
    /// In parts of 256.
    pub light: i32,
    /// How heavy it is: rain is one or more.
    pub weight: f32,
    /// How far under the ordinary ground it goes on.
    pub ground: f32,
    pub near: f32,
    pub far: f32,
    /// From where on figures cover it, and what splashes on the ground.
    pub cover: [f32; 2],
    /// A camera of its own, its angles and how large it shows things.
    pub camera: Option<[f32; 4]>,
    pub air: Air,
}

/// The camera that looks at it: roll, pitch, bank and zoom.
type Eye = [f32; 4];

#[derive(Clone, Copy, Debug, Default)]
struct Piece {
    at: [f32; 3],
    /// Where it was on the screen before.
    old: [f32; 2],
    group: u8,
    look: u8,
    falls: bool,
    /// It just came, and leaves no line yet.
    fresh: bool,
}
#[derive(Clone, Copy, Debug)]
struct Splash {
    at: [f32; 2],
    radius: i32,
    light: i32,
    left: i32,
    behind: bool,
}

struct Storm {
    pieces: Vec<Piece>,
    splashes: Vec<Splash>,
    chance: u32,
    time: u64,
    looks: Vec<[u8; 256]>,
}

fn wave(n: u64, time: u64) -> f32 {
    ((n * time % 65536) as f32 / 65536.0 * TAU).sin() * 4096.0
}
/// How far each group of pieces is off its way now.
fn off(time: u64) -> [[f32; 3]; 8] {
    let s = |n| wave(n, time);
    let a = [s(27) / 64.0, s(34) / 128.0, (3.0 * s(18) + 5.0 * s(3)) / 512.0];
    let b = [s(21) / 32.0, s(17) / 128.0, 3.0 * (s(30) + 2.0 * s(5)) / 512.0];
    let c = [s(16) / 32.0, s(28) / 64.0, s(15) / 128.0];
    let d = [s(9) / 64.0, 3.0 * s(13) / 64.0, s(11) / 128.0];
    let and = |own: [f32; 3], x: f32, y: f32| [own[0] + x / 128.0, own[1] + y / 128.0, own[2]];
    [
        a,
        b,
        c,
        d,
        and(a, 5.0 * s(11), 2.0 * s(6)),
        and(b, 3.0 * s(7), 7.0 * s(2)),
        and(c, 3.0 * s(8), 4.0 * s(14)),
        and(d, 4.0 * s(3), 5.0 * s(2)),
    ]
}

/// Sixteen by sixteen points of a flake, four kinds at four brightnesses.
fn look(kind: usize, light: f32) -> [u8; 256] {
    // Spots: how bright, where, and how wide. The first is how strong the
    // soft disc under them is.
    const SPOTS: [(f32, &[[f32; 4]]); 4] = [
        (0.0, &[]),
        (0.35, &[[0.55, 2.0, 3.0, 8.0], [0.38, -4.0, -1.0, 8.0], [0.46, -3.0, 3.0, 8.0], [0.6, 1.0, 0.0, 8.0]]),
        (0.35, &[[0.58, 1.0, -1.0, 8.0], [0.56, -2.0, 3.0, 10.0], [0.46, 2.0, 0.0, 8.0], [0.5, -2.0, -2.0, 8.0]]),
        (
            0.33,
            &[
                [0.38, 0.0, 4.0, 6.0],
                [0.45, 1.0, 3.0, 6.0],
                [0.42, -3.0, 2.0, 6.0],
                [0.5, 2.0, 0.0, 6.0],
                [0.45, -1.0, -1.0, 6.0],
                [0.4, 2.0, -3.0, 6.0],
            ],
        ),
    ];
    std::array::from_fn(|i| {
        let [x, y] = [(i % 16) as f32 - 8.0, (i / 16) as f32 - 8.0];
        let r = ((x - 1.0).powi(2) + y * y).sqrt() * 1.94 / 16.0;
        let n = if kind == 0 {
            match 1.0 - r {
                t if t <= 0.0 => 0.0,
                t if t < 0.6 => t * 0.352_333,
                _ => 1.0 - (r * 2.22).powi(2),
            }
        } else {
            let (disc, spots) = SPOTS[kind];
            let sum: f32 = spots.iter().map(|[n, a, b, wide]| n * (1.0 - ((x - a).powi(2) + (y - b).powi(2)) * 4.0 / (wide * wide)).max(0.0)).sum();
            sum + (1.0 - r).max(0.0).powi(2) * disc * (light + 64.0) / light
        };
        (n * light).ceil().clamp(0.0, 255.0) as u8
    })
}

/// Light in two pictures, before the figures and behind them.
struct Canvas([Vec<u8>; 2]);
impl Canvas {
    fn add(&mut self, behind: bool, x: i32, y: i32, value: i32) {
        if x < 0 || y < 0 || x >= CELLS[0] as i32 || y >= CELLS[1] as i32 {
            return;
        }
        let own = &mut self.0[usize::from(behind)][y as usize * CELLS[0] + x as usize];
        *own = own.saturating_add(value.clamp(0, 255) as u8);
    }
}

/// What does not change during one step.
struct Step {
    fall: [f32; 3],
    off: [[f32; 3]; 8],
    zoom: f32,
    pitch: (f32, f32),
    ground: f32,
    near: f32,
    far: f32,
}
impl Step {
    fn shown(&self, own: &Piece) -> [f32; 3] {
        let by = self.off[own.group as usize];
        let z = own.at[2] + by[2];
        let far = z.max(1.0);
        let x = (own.at[0] + by[0]) * self.zoom / far + SIZE[0] as f32 / 2.0;
        let y = (own.at[1] + by[1]) * self.zoom / far + SIZE[1] as f32 / 2.0;
        [x, y, z]
    }
    /// How far under the eye it is, whatever the eye looks at.
    fn depth(&self, own: &Piece) -> f32 {
        let by = self.off[own.group as usize];
        (own.at[1] + by[1]) * self.pitch.1 - (own.at[2] + by[2]) * self.pitch.0
    }
}

impl Storm {
    fn new() -> Self {
        let looks = [124.0, 82.0, 56.0, 48.0].into_iter().flat_map(|light| (0..4).map(move |kind| look(kind, light)));
        Self { pieces: vec![], splashes: vec![], chance: 26926, time: 0, looks: looks.collect() }
    }
    fn some(&mut self) -> f32 {
        self.chance = self.chance.wrapping_mul(1_566_083_941).wrapping_add(0x3619_2F2D);
        (self.chance >> 8) as f32 / (1 << 24) as f32
    }
    /// A new piece: anywhere to be seen, or where it comes in.
    fn piece(&mut self, step: &Step, anywhere: bool) -> Piece {
        let mut own = Piece { group: (self.some() * 8.0) as u8 & 7, look: (self.some() * 4.0) as u8 & 3, falls: true, fresh: true, ..Piece::default() };
        // The farther, the more there are.
        let z = step.near + self.some().max(self.some()) * (step.far - step.near).max(1.0);
        let half = [0, 1].map(|i| SIZE[i] as f32 / 2.0 * z / step.zoom);
        own.at = [(self.some() * 2.0 - 1.0) * half[0], (self.some() * 2.0 - 1.0) * half[1], z];
        if !anywhere {
            // Back along its way until it leaves the screen.
            let [vx, vy, vz] = step.fall;
            let edge = |p: f32, v: f32, k: f32| {
                let v = v + if v > 0.0 { k * vz } else { -k * vz };
                let room = if v > 0.0 { p + k * z } else { k * z - p };
                if v.abs() < 1e-6 { f32::MAX } else { room / v.abs() }
            };
            let t = edge(own.at[0], vx, half[0] / z).min(edge(own.at[1], vy, half[1] / z)).max(0.0);
            let from: [f32; 3] = std::array::from_fn(|i| own.at[i] - step.fall[i] * t);
            if t < 1e6 && from[2] > NEAREST && from[2] < step.far + 500.0 {
                own.at = from;
            } else {
                own.falls = false;
            }
        }
        let [x, y, _] = step.shown(&own);
        own.old = [x, y];
        own
    }
    /// All of it so many milliseconds later, as two pictures of light.
    fn go_on(&mut self, own: &Fall, eye: Eye, ms: u64) -> Canvas {
        let first = self.pieces.is_empty();
        let ms = ms.min(100);
        self.time += ms;
        let (time, dt) = (self.time, ms as f32);
        let rains = own.weight >= 1.0;
        let [roll, pitch, bank, zoom] = own.camera.unwrap_or(eye).map(|n| n / 65536.0 * TAU);
        let zoom = (zoom / TAU * 65536.0).max(1.0);
        let wind = own.air.angle / 4096.0 * TAU + roll;
        let far = own.air.wind / 256.0 * dt;
        let slow = |n: f32| (time as f32 / 262_144.0 * n).fract() * TAU;
        let gust = own.air.gusts * 16.0 * (slow(3.0).sin() + slow(7.0).sin() + slow(16.0).sin());
        let down = if rains { 12.0 * dt } else { own.weight * 100.0 * dt };
        let tiny = (time as f64 * 0.000_269_6).cos() as f32 * dt * gust / 1_048_576.0;
        let across = far * wind.cos() + (time as f64 * 0.000_401_5).sin() as f32 * dt * gust / 16384.0;
        let fall = [
            across * bank.cos() + down * bank.sin(),
            down * pitch.cos() * bank.cos() - across * bank.sin() + tiny,
            far * wind.sin() + down * pitch.sin() + tiny,
        ];
        let near = own.near.max(NEAREST);
        let step = Step { fall, off: off(time), zoom, pitch: pitch.sin_cos(), ground: EYES + own.ground, near, far: own.far.max(near + 1.0) };
        let count = (own.strength.clamp(0, 4096) as usize / 2).min(MOST);
        self.pieces.truncate(count);
        while self.pieces.len() < count {
            let piece = self.piece(&step, true);
            self.pieces.push(piece);
        }
        let mut canvas = Canvas([vec![0; CELLS[0] * CELLS[1]], vec![0; CELLS[0] * CELLS[1]]]);
        let mut fresh = if rains { 24 * ms } else { 2 * ms };
        let large = 2.0 * zoom * ((16 * (own.strength.clamp(0, 4096) + 1024)) >> 12) as f32;
        for i in 0..count {
            let mut piece = self.pieces[i];
            if piece.falls && !first {
                (0..3).for_each(|n| piece.at[n] += fall[n]);
            }
            let [x, y, z] = step.shown(&piece);
            let [u, v] = piece.old;
            let ends = piece.falls && step.depth(&piece) >= step.ground;
            if ends && rains && !piece.fresh && self.splashes.len() < 512 {
                let light = ((8 * own.strength + 20000) as f32 - 2.0 * z) / 1024.0;
                let radius = ((24000.0 / z) as i32).min(12);
                if radius >= 3 {
                    self.splashes.push(Splash { at: [x, y], radius, light: light as i32, left: 100, behind: z >= own.cover[1] });
                }
            }
            let [w, h] = SIZE.map(|n| n as f32);
            let gone = x < 0.0 && x < u || x > w && x > u || y < 0.0 && y < v || y > h && y > v;
            if !piece.falls || ends || z <= NEAREST || z >= step.far + 500.0 || gone {
                piece = Piece { falls: false, ..piece };
                if fresh > 0 {
                    fresh -= 1;
                    piece = self.piece(&step, false);
                }
                self.pieces[i] = piece;
                continue;
            }
            let behind = z >= own.cover[0];
            if !rains {
                let level = (z as usize / 1024 + 1).min(4);
                let size = large / (z + 64.0) + 3.0;
                let light = own.light.clamp(0, 256);
                if level < 4 {
                    self.flake(&mut canvas, behind, [(x + u) / 2.0, (y + v) / 2.0], size, (level - 1) * 4 + piece.look as usize, light);
                }
                self.flake(&mut canvas, behind, piece.old, size, level.min(3) * 4 + piece.look as usize, light);
            } else if !piece.fresh {
                let light = (((8 * own.strength + 20000) as f32 - 2.0 * z) / 1024.0).max(3.0) as i32 * own.light >> 8;
                let n = (((x - u).abs() + (y - v).abs()) / 2.0).clamp(1.0, 127.0) as i32;
                for i in 0..n {
                    let t = i as f32 / n as f32;
                    canvas.add(behind, ((u + (x - u) * t) / 2.0) as i32, ((v + (y - v) * t) / 2.0) as i32, light);
                }
            }
            (piece.old, piece.fresh) = ([x, y], false);
            self.pieces[i] = piece;
        }
        let mut splashes = std::mem::take(&mut self.splashes);
        for own_splash in &mut splashes {
            own_splash.left -= ms as i32 + 1;
            let r = own_splash.radius as f32;
            for _ in 0..own_splash.radius {
                let (dx, dy) = ((self.some() * 2.0 - 1.0) * r, self.some() * r);
                let [x, y] = own_splash.at;
                canvas.add(own_splash.behind, ((x + dx) / 2.0) as i32, ((y + dy) / 2.0) as i32, own_splash.light * own.light >> 8);
            }
        }
        splashes.retain(|own| own.left > 0);
        self.splashes = splashes;
        canvas
    }
    fn flake(&self, canvas: &mut Canvas, behind: bool, [x, y]: [f32; 2], size: f32, look: usize, light: i32) {
        let look = &self.looks[look.min(15)];
        let (left, top, size) = ((x - size / 2.0) / 2.0, (y - size / 2.0) / 2.0, size / 2.0);
        let (first, last) = ((left - 0.5).ceil() as i32, (left + size - 0.5).ceil() as i32);
        let rows = ((top - 0.5).ceil() as i32)..((top + size - 0.5).ceil() as i32);
        for row in rows {
            let v = (((row as f32 + 0.5 - top) / size * 16.0) as usize).min(15);
            for column in first..last {
                let u = (((column as f32 + 0.5 - left) / size * 16.0) as usize).min(15);
                canvas.add(behind, column, row, i32::from(look[v * 16 + u]) * light >> 8);
            }
        }
    }
}

struct Run {
    want: (Fall, Eye),
    storm: Option<Storm>,
    task: Option<Task<(Storm, Canvas)>>,
    shown: Option<[Image; 2]>,
    since: u64,
    used: u64,
}

/// What falls on all screens that are to be seen.
#[derive(Default)]
pub(crate) struct Storms(Vec<Run>);
impl Storms {
    /// How it looks now, before the figures and behind them.
    pub fn image(&mut self, own: &Fall, eye: Eye, now: u64) -> Answer<[Image; 2]> {
        if let Some(found) = self.0.iter_mut().find(|run| run.want.0 == *own) {
            (found.want.1, found.used) = (eye, now);
            return found.shown.clone().ok_or(Halt::Wait);
        }
        let run = Run { want: (*own, eye), storm: Some(Storm::new()), task: None, shown: None, since: now, used: now };
        self.0.push(run);
        Err(Halt::Wait)
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, files: &mut Files, pool: &TaskPool, now: u64) -> Result<()> {
        self.0.retain(|own| own.used + 1000 >= now);
        for own in &mut self.0 {
            if let Some(task) = &mut own.task {
                let Some((storm, canvas)) = task.poll_owner()? else { continue };
                (own.task, own.storm) = (None, Some(storm));
                let size = CELLS.map(|n| n as i32);
                let mut images = vec![];
                for light in canvas.0 {
                    let rgba = light.iter().flat_map(|n| [*n, *n, *n, if *n > 0 { 255 } else { 0 }]).collect();
                    let picture = files.upload(h, CELLS.map(|n| n as u32), rgba)?;
                    images.push(Image { size, at: [0; 2], picture, facts: Facts::flat(size) });
                }
                own.shown = images.try_into().ok();
            }
            let ms = now.saturating_sub(own.since);
            if own.shown.is_some() && ms < 16 {
                continue;
            }
            let Ok(room) = pool.reserve() else { break };
            let Some(mut storm) = own.storm.take() else { continue };
            own.since = now;
            let (fall, eye) = own.want;
            own.task = Some(room.spawn(move |cancel| {
                let canvas = storm.go_on(&fall, eye, ms.max(16));
                cancel.check()?;
                Ok((storm, canvas))
            })?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fall(weight: f32) -> Fall {
        let air = Air { wind: 100.0, angle: 0.0, gusts: 100.0 };
        Fall { strength: 3000, light: 256, weight, ground: 600.0, near: 256.0, far: 5500.0, cover: [1000.0, 65535.0], camera: None, air }
    }

    #[test]
    fn snow_falls_slowly_before_and_behind_the_figures() {
        let mut own = Storm::new();
        let eye = [0.0, 0.0, 0.0, 720.0];
        let canvas = own.go_on(&fall(0.01), eye, 16);
        assert_eq!(own.pieces.len(), 1500);
        let lit = |canvas: &Canvas, i: usize| canvas.0[i].iter().filter(|n| **n > 0).count();
        assert!(lit(&canvas, 0) > 100 && lit(&canvas, 1) > lit(&canvas, 0) / 4);
        let old = own.pieces.clone();
        own.go_on(&fall(0.01), eye, 100);
        let fell = own.pieces.iter().zip(&old).filter(|(a, b)| a.falls && !a.fresh && (a.at[1] - b.at[1] - 100.0).abs() < 1.0).count();
        assert!(fell > 1000, "{fell}");
    }

    #[test]
    fn it_never_runs_out() {
        for weight in [0.01, 1.0] {
            let mut own = Storm::new();
            for _ in 0..300 {
                own.go_on(&fall(weight), [0.0, 0.0, 0.0, 720.0], 33);
            }
            assert!(own.pieces.iter().filter(|own| own.falls).count() > 1100);
        }
    }

    #[test]
    fn rain_splashes() {
        let mut own = Storm::new();
        for _ in 0..30 {
            own.go_on(&fall(1.0), [0.0, 0.0, 0.0, 420.0], 16);
        }
        assert!(!own.splashes.is_empty());
    }
}
