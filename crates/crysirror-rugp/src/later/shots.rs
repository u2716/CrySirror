//! Tracers of guns: each is a line of light from where it was to where it is
//! now, and bursts into sparks at the end of its way.
use super::scene::{Point, SIZE};
use crysirror_runtime::classic::sheet::Art;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// What the original has room for.
const MOST: usize = 144;
/// How many steps one flies, and how many its sparks do.
const LIFE: (u32, u32) = (128, 7);
const STEP: f32 = 1000.0 / 60.0;

/// One gun.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Gun {
    /// Tells this order to fire from the one before.
    pub run: i32,
    /// The boxes that it fires from and at.
    pub from: Option<String>,
    pub to: Option<String>,
    /// Which room the points belong to; nothing for that of the box.
    pub rooms: [i32; 2],
    pub start: Point,
    pub aim: Point,
    /// It flies to its aim, and not by the angles that are given instead.
    pub aimed: bool,
    /// How much its speed varies, and how fast it is, in metres in a second.
    pub shakes: f32,
    pub speed: f32,
    /// Shots of one burst, how many come in a second, the time between two
    /// bursts and how many bursts there are.
    pub shots: i32,
    pub rate: f32,
    pub rest: i32,
    pub bursts: i32,
}
/// Everything that one effect fires.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Guns {
    pub ground: f32,
    pub near: f32,
    pub far: f32,
    pub core: [u8; 3],
    pub flare: [u8; 3],
    /// How thick one is, and how far its light goes around it.
    pub size: f32,
    pub glare: f32,
    pub gravity: f32,
    pub scale: f32,
    pub guns: BTreeMap<i32, Gun>,
}
impl Default for Guns {
    fn default() -> Self {
        let (ground, near, far) = (0.0, 0.0, 0.0);
        Self { ground, near, far, core: [0; 3], flare: [0; 3], size: 0.0, glare: 0.0, gravity: 9.8, scale: 0.1, guns: BTreeMap::new() }
    }
}

/// Where a gun and its aim are in the world.
pub(crate) type Aim = (Point, Point);

#[derive(Clone, Copy, Debug)]
struct Shot {
    at: Point,
    before: Point,
    speed: Point,
    /// How fast its sparks fly.
    burst: f32,
    age: u32,
    spark: bool,
}
#[derive(Clone, Debug, Default)]
struct Burst {
    run: i32,
    due: f32,
    rest: f32,
    shots: i32,
    bursts: i32,
    over: bool,
}
struct Flight {
    seed: u32,
    shots: Vec<Shot>,
    bursts: BTreeMap<i32, Burst>,
    since: u64,
    used: u64,
}
impl Flight {
    fn new(seed: u32, now: u64) -> Self {
        Self { seed: seed | 1, shots: vec![], bursts: BTreeMap::new(), since: now, used: now }
    }
    /// A number from half under to half over nothing.
    fn random(&mut self, n: f32) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed as f32 / u32::MAX as f32 - 0.5) * n
    }
    fn fire(&mut self, gun: &Gun, (start, aim): Aim) {
        let way: Point = std::array::from_fn(|i| aim[i] - start[i]);
        let speed = if gun.aimed {
            let long = way.iter().map(|n| n * n).sum::<f32>().sqrt().max(1.0);
            way.map(|n| n / long * gun.speed)
        } else {
            let [yaw, pitch] = [gun.aim[0], gun.aim[1]].map(|n| (n / 4096.0 * std::f32::consts::TAU).sin_cos());
            [yaw.1 * pitch.1 * gun.speed, pitch.0 * gun.speed, yaw.0 * pitch.1 * gun.speed]
        };
        let speed = speed.map(|n| n + self.random(gun.shakes));
        self.shots.push(Shot { at: start, before: start, speed, burst: gun.speed, age: 0, spark: false });
    }
    fn step(&mut self, own: &Guns, aims: &BTreeMap<i32, Aim>) {
        for (id, gun) in &own.guns {
            let fresh = Burst { run: gun.run, shots: gun.shots, bursts: gun.bursts, ..Burst::default() };
            let mut burst = self.bursts.remove(id).filter(|old| old.run == gun.run).unwrap_or(fresh);
            if burst.rest > 0.0 {
                burst.rest -= STEP;
                if burst.rest <= 0.0 {
                    burst.bursts -= 1;
                    burst.shots = gun.shots;
                    burst.over = burst.bursts <= 0 && gun.bursts != 0;
                }
            }
            if !burst.over {
                burst.due += if gun.rate == 0.0 { 2.0 } else { gun.rate * STEP / 1000.0 };
                while burst.due >= 1.0 {
                    burst.due -= 1.0;
                    let Some(aim) = aims.get(id).filter(|_| burst.rest <= 0.0 && self.shots.len() < MOST) else { continue };
                    self.fire(gun, *aim);
                    burst.shots -= 1;
                    if burst.shots <= 0 {
                        burst.rest = gun.rest.max(1) as f32;
                    }
                }
            }
            self.bursts.insert(*id, burst);
        }
        let mut shots = std::mem::take(&mut self.shots);
        shots.retain_mut(|shot| {
            shot.before = shot.at;
            for i in 0..3 {
                shot.at[i] += shot.speed[i] * STEP * own.scale;
            }
            shot.speed[1] += own.gravity * own.scale;
            shot.age += 1;
            if shot.spark {
                return shot.age < LIFE.1;
            }
            let near = if own.near == 0.0 { f32::MIN } else { own.near * own.scale };
            let far = if own.far == 0.0 { f32::MAX } else { own.far * own.scale };
            let hits = shot.at[2] < near || shot.at[2] >= far || shot.at[1] > own.ground * own.scale;
            if hits || shot.age >= LIFE.0 {
                let n = shot.burst / 2.0;
                shot.speed = [self.random(n), self.random(n) - n / 2.0, self.random(n)];
                (shot.age, shot.spark, shot.before) = (0, true, shot.at);
            }
            true
        });
        self.shots = shots;
    }
    fn go_on(&mut self, own: &Guns, aims: &BTreeMap<i32, Aim>, now: u64) {
        let past = now.saturating_sub(self.since);
        let steps = ((past as f32 / STEP) as u64).min(6);
        self.since = if steps == 6 { now } else { self.since + (steps as f32 * STEP) as u64 };
        self.used = now;
        for _ in 0..steps {
            self.step(own, aims);
        }
    }
}

/// All that is in the air on the screens that are to be seen.
#[derive(Default)]
pub(crate) struct Volleys(BTreeMap<i32, Flight>);
impl Volleys {
    /// What an effect shows now. The view gives the place of a point on the
    /// screen, how far away it is, and how large the world is there.
    pub fn draw(
        &mut self, run: i32, own: &Guns, aims: &BTreeMap<i32, Aim>, view: impl Fn(Point) -> Option<(Point, f32)>, now: u64,
    ) -> Option<Art> {
        if own.size <= 0.0 {
            return None;
        }
        self.0.retain(|_, own| own.used + 1000 >= now);
        let flight = self.0.entry(run).or_insert_with(|| Flight::new(run as u32 ^ 0x5EED, now));
        flight.go_on(own, aims, now);
        let mut mesh = Mesh::default();
        for shot in &flight.shots {
            let (Some((a, near)), Some((b, far))) = (view(shot.before), view(shot.at)) else { continue };
            let width = |z: f32, scale: f32, n: f32, most: f32| ((n + z / 256.0) * scale * own.scale).clamp(0.0, most);
            let ends = [(a, shot.before[2], near), (b, shot.at[2], far)];
            let core = ends.map(|(_, z, scale)| width(z, scale, own.size.min(10_000.0), 32.0));
            let flare = ends.map(|(_, z, scale)| width(z, scale, own.glare, 40.0).floor());
            mesh.tracer([[a[0], a[1]], [b[0], b[1]]], core, flare, own.core, own.flare);
        }
        mesh.art()
    }
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Json>,
    indices: Vec<usize>,
}
impl Mesh {
    fn quad(&mut self, corners: [([f32; 2], [u8; 3]); 4]) {
        let first = self.vertices.len();
        for ([x, y], colour) in corners {
            let [r, g, b] = colour.map(|n| (f32::from(n) / 255.0).powf(2.2));
            self.vertices.push(json!({"position": [x, y, 0.5, 1.0], "uv": [0.0, 0.0], "color": [r, g, b, 1.0]}));
        }
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|n| first + n));
    }
    fn tracer(&mut self, [a, b]: [[f32; 2]; 2], core: [f32; 2], flare: [f32; 2], inside: [u8; 3], light: [u8; 3]) {
        let way = [b[0] - a[0], b[1] - a[1]];
        let long = way[0].hypot(way[1]);
        let along = if long > 0.01 { [way[0] / long, way[1] / long] } else { [1.0, 0.0] };
        let off = |p: [f32; 2], side: f32, on: f32| [p[0] - along[1] * side + along[0] * on, p[1] + along[0] * side + along[1] * on];
        let full = [core[0] + flare[0], core[1] + flare[1]];
        self.quad([(off(a, -core[0], 0.0), inside), (off(b, -core[1], 0.0), inside), (off(b, core[1], 0.0), inside), (off(a, core[0], 0.0), inside)]);
        for side in [-1.0, 1.0] {
            self.quad([(a, light), (b, light), (off(b, side * full[1], 0.0), [0; 3]), (off(a, side * full[0], 0.0), [0; 3])]);
        }
        for (p, i, on) in [(a, 0, -1.0), (b, 1, 1.0)] {
            // The middle comes first, so that both halves have its light.
            self.quad([(p, light), (off(p, -full[i], 0.0), [0; 3]), (off(p, 0.0, on * flare[i]), [0; 3]), (off(p, full[i], 0.0), [0; 3])]);
        }
    }
    fn art(self) -> Option<Art> {
        if self.indices.is_empty() {
            return None;
        }
        let parts = json!([{"vertices": self.vertices, "indices": self.indices, "texture": null}]);
        let paint = json!({"kind": "projected_mesh", "frame": {"size": SIZE.map(|n| n as f32), "parts": parts}});
        Some(Art::new([0, 0, SIZE[0], SIZE[1]], paint).with("blend", crate::stage::added()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guns(gun: Gun) -> Guns {
        Guns { ground: 10_000.0, size: 20.0, glare: 512.0, guns: BTreeMap::from([(0, gun)]), ..Guns::default() }
    }
    fn gun() -> Gun {
        Gun {
            run: 1, from: None, to: None, rooms: [0; 2], start: [0.0; 3], aim: [0.0, 0.0, 1000.0], aimed: true,
            shakes: 0.0, speed: 300.0, shots: 3, rate: 60.0, rest: 100, bursts: 2,
        }
    }
    #[test]
    fn a_gun_fires_its_bursts_and_stops() {
        let own = guns(gun());
        let aims = BTreeMap::from([(0, ([0.0; 3], [0.0, 0.0, 1000.0]))]);
        let mut flight = Flight::new(1, 0);
        let mut most = 0;
        for _ in 0..40 {
            flight.step(&own, &aims);
            most = most.max(flight.shots.len());
        }
        assert_eq!(most, 6);
        for _ in 0..200 {
            flight.step(&own, &aims);
        }
        assert!(flight.shots.is_empty());
    }
    #[test]
    fn a_shot_flies_to_its_aim_and_bursts_on_the_ground() {
        let own = Guns { ground: 0.0, ..guns(Gun { shots: 1, bursts: 1, rate: 90.0, ..gun() }) };
        let aims = BTreeMap::from([(0, ([0.0, -100.0, 0.0], [0.0, -100.0, 5000.0]))]);
        let mut flight = Flight::new(7, 0);
        flight.step(&own, &aims);
        assert!((flight.shots[0].at[2] - 500.0).abs() < 1.0);
        let mut steps = 0;
        while !flight.shots[0].spark {
            flight.step(&own, &aims);
            steps += 1;
        }
        assert!((5..60).contains(&steps), "{steps}");
        assert!(flight.shots[0].speed[1] <= 0.0);
    }
}
