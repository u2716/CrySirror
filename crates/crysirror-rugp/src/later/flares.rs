// SPDX-License-Identifier: MPL-2.0
//! Lines of light that shoot out of a point of the screen, and breath in cold
//! air.
use super::scene::{Point, SIZE};
use crysirror_runtime::classic::sheet::Art;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// Lines that one effect has at most, and points of a breath.
const LINES: usize = 4096;
const POINTS: usize = 256;

/// Angles are parts of 4096 and widths of 256.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lines {
    pub run: i32,
    pub at: [i32; 2],
    pub spread: [i32; 2],
    /// How many come in a second, how many there are, and how fast they go.
    pub rate: i32,
    pub most: i32,
    pub speed: i32,
    /// The part of the circle that they come from.
    pub arc: [i32; 2],
    /// Where they are to be seen.
    pub clip: [i32; 2],
    pub length: [i32; 2],
    pub width: [i32; 2],
    pub widens: i32,
    pub opens: [i32; 2],
    pub flare: i32,
    pub core: [u8; 3],
    pub light: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Breath {
    pub run: i32,
    pub on: String,
    /// Where it comes from, seen from its box.
    pub at: Point,
    /// How thick it is, up to 2048, how far it spreads and how large a point is.
    pub amount: f32,
    pub spread: f32,
    pub grain: f32,
    pub weight: f32,
    pub colour: [u8; 3],
    pub heat: f32,
    /// Seconds from one breath to the next, and how long one is.
    pub cycle: f32,
    pub length: f32,
    pub shakes: f32,
    /// Its amount changes since then for so long, from what it was.
    pub since: u64,
    pub time: u64,
    pub before: f32,
}
impl Breath {
    pub fn thick(&self, now: u64) -> f32 {
        if self.time == 0 || self.since == u64::MAX {
            return self.amount;
        }
        let t = (now.saturating_sub(self.since) as f32 / self.time as f32).min(1.0);
        self.before + (self.amount - self.before) * t
    }
}

struct Dice(u32);
impl Dice {
    /// From nothing to under a number.
    fn below(&mut self, n: f32) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1 << 24) as f32 * n
    }
    fn between(&mut self, [a, b]: [i32; 2]) -> f32 {
        a as f32 + self.below((b - a).max(0) as f32)
    }
    fn around(&mut self, n: f32) -> f32 {
        self.below(2.0 * n) - n
    }
}

#[derive(Clone, Copy, Debug)]
struct Line {
    at: [f32; 2],
    reach: [f32; 2],
    speed: f32,
    turn: [f32; 2],
    width: f32,
    age: f32,
}
#[derive(Clone, Copy, Debug)]
struct Puff {
    at: Point,
    speed: Point,
    size: f32,
    life: f32,
}
struct Run {
    dice: Dice,
    lines: Vec<Line>,
    puffs: Vec<Puff>,
    due: f32,
    since: u64,
    used: u64,
}
impl Run {
    fn shoot(&mut self, own: &Lines) {
        let dice = &mut self.dice;
        let at = [0, 1].map(|i| own.at[i] as f32 - own.spread[i] as f32 / 2.0 + dice.below(own.spread[i] as f32));
        let long = dice.between(own.length);
        let [near, far] = own.clip.map(|n| n as f32);
        let reach = if own.speed >= 0 { [near - long, near] } else { [far, far + long] };
        let speed = own.speed as f32 / 1000.0;
        let turn = dice.between(own.arc);
        let turn = [turn, turn + dice.between(own.opens)];
        let speed = speed + dice.below((speed / 2.0).abs()) * speed.signum();
        self.lines.push(Line { at, reach, speed, turn, width: dice.between(own.width), age: 0.0 });
    }
    fn lines(&mut self, own: &Lines, ms: f32) {
        let most = own.most.clamp(0, LINES as i32) as usize;
        // Without a rate all of them are there at once.
        self.due = if own.rate > 0 { self.due + own.rate as f32 * 0.001 * ms } else { most as f32 };
        while self.due >= 1.0 && self.lines.len() < most {
            self.due -= 1.0;
            self.shoot(own);
        }
        self.due = self.due.fract();
        let [near, far] = own.clip.map(|n| n as f32);
        self.lines.retain_mut(|line| {
            line.reach = line.reach.map(|n| n + line.speed * ms);
            line.width = (line.width + ms * own.widens as f32 / 4.0).clamp(0.0, 65280.0);
            line.age += ms;
            line.age < 1000.0 && if own.speed >= 0 { line.reach[0] < far } else { line.reach[1] > near }
        });
    }
    /// The wind is in metres in a second along the three axes.
    fn breathe(&mut self, own: &Breath, from: Point, wind: Point, ms: f32, now: u64) {
        let thick = own.thick(now).clamp(0.0, 2048.0);
        let cycle = (own.cycle * 1000.0).max(1.0);
        let past = (now as f64 % f64::from(cycle)) as f32;
        let part = past / cycle * 256.0;
        if thick > 0.0 && past > 0.0 && past < own.length * 1000.0 {
            for _ in 0..((ms / 8.0).ceil() as usize) {
                if self.puffs.len() >= POINTS || self.puffs.len() as f32 >= 90.0 * part / 256.0 + 2.0 {
                    break;
                }
                let dice = &mut self.dice;
                let at = from.map(|n| n + dice.around(own.spread));
                let speed = wind.map(|n| n + dice.around(own.shakes));
                self.puffs.push(Puff { at, speed, size: own.grain, life: 2880.0 + dice.below(4672.0) });
            }
        }
        // Warm air goes up in cold one, and heavy air less so.
        let rise = (own.heat / 273.15 * 0.001 + 0.001_207_172_9) * (1.0 - own.weight.clamp(0.0, 1.0));
        self.puffs.retain_mut(|own| {
            own.speed[1] -= rise * ms;
            own.at = std::array::from_fn(|i| own.at[i] + own.speed[i] * ms);
            own.size += ms / 8.0;
            own.life -= 5.0 * ms;
            own.life > 0.0
        });
    }
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Json>,
    indices: Vec<usize>,
}
impl Mesh {
    fn corner(&mut self, [x, y]: [f32; 2], colour: [u8; 3], alpha: f32) {
        let [r, g, b] = colour.map(|n| (f32::from(n) / 255.0).powf(2.2));
        self.vertices.push(json!({"position": [x, y, 0.5, 1.0], "uv": [0.0, 0.0], "color": [r, g, b, alpha]}));
    }
    fn quad(&mut self, corners: [([f32; 2], [u8; 3]); 4]) {
        let first = self.vertices.len();
        corners.into_iter().for_each(|(at, colour)| self.corner(at, colour, 1.0));
        self.indices.extend([0, 1, 2, 1, 2, 3].map(|n| first + n));
    }
    fn disc(&mut self, [x, y]: [f32; 2], size: f32, colour: [u8; 3], alpha: f32) {
        const SIDES: usize = 10;
        let first = self.vertices.len();
        self.corner([x, y], colour, alpha);
        for i in 0..SIDES {
            let (sin, cos) = (i as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
            self.corner([x + cos * size, y + sin * size], colour, 0.0);
            self.indices.extend([first, first + 1 + i, first + 1 + (i + 1) % SIDES]);
        }
    }
    fn art(self) -> Option<Art> {
        if self.indices.is_empty() {
            return None;
        }
        let parts = json!([{"vertices": self.vertices, "indices": self.indices}]);
        let frame = json!({"size": SIZE.map(|n| n as f32), "parts": parts});
        Some(Art::new([0, 0, SIZE[0], SIZE[1]], json!({"kind": "projected_mesh", "frame": frame})))
    }
}

/// The corners of a line: its thin end on both sides, then the other one.
fn corners(own: &Line, clip: [f32; 2]) -> [[f32; 2]; 4] {
    let way = |turn: f32| (turn / 4096.0 * std::f32::consts::TAU).sin_cos();
    let [inner, outer] = own.reach.map(|n| n.clamp(clip[0], clip[1]));
    let middle = (own.turn[0] + own.turn[1]) / 2.0;
    let (m, side) = (way(middle), way(middle + 1024.0));
    let half = own.width / 256.0;
    let side = [side.1 * half, side.0 * half];
    let (a, b) = (way(own.turn[0]), way(own.turn[1]));
    let [x, y] = own.at;
    [
        [x + m.1 * inner - side[0], y + m.0 * inner - side[1]],
        [x + a.1 * outer - side[0], y + a.0 * outer - side[1]],
        [x + m.1 * inner + side[0], y + m.0 * inner + side[1]],
        [x + b.1 * outer + side[0], y + b.0 * outer + side[1]],
    ]
}

/// Those that are on the screens now.
#[derive(Default)]
pub(crate) struct Flares(BTreeMap<i32, Run>);
impl Flares {
    fn run(&mut self, run: i32, now: u64) -> (&mut Run, f32) {
        self.0.retain(|_, own| own.used + 1000 >= now);
        let seed = (run as u32).wrapping_mul(0x9E37_79B9) | 1;
        let fresh = || Run { dice: Dice(seed), lines: vec![], puffs: vec![], due: 0.0, since: now, used: now };
        let own = self.0.entry(run).or_insert_with(fresh);
        let ms = now.saturating_sub(own.since).min(100) as f32;
        (own.since, own.used) = (now, now);
        (own, ms)
    }
    pub fn lines(&mut self, own: &Lines, now: u64) -> Option<Art> {
        let (run, ms) = self.run(own.run, now);
        run.lines(own, ms);
        let mut mesh = Mesh::default();
        let clip = [own.clip[0], own.clip[1].max(own.clip[0])].map(|n| n as f32);
        for line in &run.lines {
            let [a, b, c, d] = corners(line, clip);
            mesh.quad([a, b, c, d].map(|at| (at, own.core)));
            for (from, to, turn) in [(a, b, line.turn[0] - 1024.0), (c, d, line.turn[1] + 1024.0)] {
                let (sin, cos) = (turn / 4096.0 * std::f32::consts::TAU).sin_cos();
                let by = |p: [f32; 2]| [p[0] + cos * own.flare as f32, p[1] + sin * own.flare as f32];
                mesh.quad([(from, own.light), (to, own.light), (by(from), [0; 3]), (by(to), [0; 3])]);
            }
        }
        mesh.art().map(|art| art.with("blend", crate::stage::added()))
    }
    pub fn breath(&mut self, own: &Breath, from: Point, wind: Point, view: impl Fn(Point) -> Option<(Point, f32)>, now: u64) -> Option<Art> {
        let (run, ms) = self.run(own.run, now);
        run.breathe(own, from, wind, ms, now);
        let mut mesh = Mesh::default();
        let thick = own.thick(now).clamp(0.0, 2048.0) / 2048.0;
        for puff in &run.puffs {
            let Some(([x, y, _], scale)) = view(puff.at) else { continue };
            let size = (puff.size * scale).clamp(0.5, 512.0);
            mesh.disc([x, y], size, own.colour, thick * (puff.life / 2880.0).min(1.0));
        }
        mesh.art()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Lines {
        Lines { run: 1, at: [640, 360], rate: 100, most: 8, speed: 1000, arc: [0, 4096], clip: [100, 900], length: [50, 60], width: [256, 512], opens: [4, 8], flare: 3, core: [255; 3], ..Lines::default() }
    }
    #[test]
    fn lines_come_by_their_rate_and_go_at_the_edge() {
        let mut own = Flares::default();
        assert!(own.lines(&lines(), 1000).is_none());
        own.lines(&lines(), 1050);
        assert_eq!(own.0[&1].lines.len(), 5);
        for i in 1..40 {
            own.lines(&lines(), 1050 + i * 50);
        }
        let all = &own.0[&1].lines;
        assert!(!all.is_empty() && all.len() <= 8 && all.iter().all(|own| own.reach[0] < 900.0 && own.age < 1000.0));
    }
    #[test]
    fn a_line_goes_away_from_the_middle() {
        let line = Line { at: [0.0; 2], reach: [50.0, 300.0], speed: 1.0, turn: [0.0, 0.0], width: 512.0, age: 0.0 };
        let [a, b, c, _] = corners(&line, [100.0, 200.0]);
        assert_eq!((a[0].round(), b[0].round()), (100.0, 200.0));
        assert_eq!((a[1].round(), c[1].round()), (-2.0, 2.0));
    }
    #[test]
    fn breath_comes_in_turns_and_ends() {
        let mut own = Breath {
            run: 2, on: String::new(), at: [0.0; 3], amount: 1024.0, spread: 5.0, grain: 10.0, weight: 0.0,
            colour: [255; 3], heat: 30.0, cycle: 4.0, length: 1.0, shakes: 0.01, since: 0, time: 0, before: 0.0,
        };
        let mut all = Flares::default();
        let see = |p: Point| Some((p, 1.0));
        let mut most = 0;
        for i in 0..60 {
            all.breath(&own, [0.0, 0.0, 500.0], [0.0; 3], see, 4000 + i * 16);
            most = most.max(all.0[&2].puffs.len());
        }
        assert!(most > 5);
        assert!(all.0[&2].puffs.iter().any(|own| own.at[1] < -5.0));
        own.amount = 0.0;
        for i in 0..120 {
            all.breath(&own, [0.0, 0.0, 500.0], [0.0; 3], see, 5000 + i * 16);
        }
        assert!(all.0[&2].puffs.is_empty());
        (own.before, own.amount, own.since, own.time) = (0.0, 100.0, 1000, 100);
        assert_eq!(own.thick(1050), 50.0);
    }
}
