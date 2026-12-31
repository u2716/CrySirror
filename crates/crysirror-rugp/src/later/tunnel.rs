// SPDX-License-Identifier: MPL-2.0
//! Tunnels, corridors and halls that the program builds by itself around the
//! pictures of a list.
use super::{
    model::{Model, SIDE, Strip},
    scene::Point,
};

type Quad = [[i32; 3]; 4];

/// The six sides of a tunnel, one part long.
const SIX: [Quad; 6] = [
    [[-4000, 0, 6928], [4000, 0, 6928], [4000, 8000, 6928], [-4000, 8000, 6928]],
    [[4000, 0, 6928], [8000, 0, 0], [8000, 8000, 0], [4000, 8000, 6928]],
    [[8000, 0, 0], [4000, 0, -6928], [4000, 8000, -6928], [8000, 8000, 0]],
    [[4000, 0, -6928], [-4000, 0, -6928], [-4000, 8000, -6928], [4000, 8000, -6928]],
    [[-4000, 0, -6928], [-8000, 0, 0], [-8000, 8000, 0], [-4000, 8000, -6928]],
    [[-8000, 0, 0], [-4000, 0, 6928], [-4000, 8000, 6928], [-8000, 8000, 0]],
];
/// How its two ends lie on their picture, in pixels.
const ENDS: [[[f32; 2]; 4]; 2] =
    [[[88.0, 0.0], [275.0, 0.0], [366.0, 158.0], [0.0, 158.0]], [[275.0, 318.0], [88.0, 318.0], [0.0, 158.0], [366.0, 158.0]]];
/// Walls beside a way, a low and a high one.
const WALLS: [Quad; 2] = [
    [[0, -2150, 1800], [3200, -2150, 1800], [3200, -100, 1800], [0, -100, 1800]],
    [[0, -2800, 1800], [3200, -2800, 1800], [3200, -100, 1800], [0, -100, 1800]],
];
const ROAD: Quad = [[-8000, 0, 8000], [8000, 0, 8000], [8000, 0, 0], [-8000, 0, 0]];
/// Shafts that lead up and away.
const WIDE: [Quad; 6] = [
    [[-10000, -12000, 12000], [10000, -12000, 12000], [10000, 0, 0], [-10000, 0, 0]],
    [[-10000, -6000, -6000], [-10000, -18000, 6000], [-10000, -12000, 12000], [-10000, 0, 0]],
    [[-6500, -11000, -11000], [-6500, -23000, 1000], [-10000, -18000, 6000], [-10000, -6000, -6000]],
    [[10000, -18000, 6000], [10000, -6000, -6000], [10000, 0, 0], [10000, -12000, 12000]],
    [[6500, -23000, 1000], [6500, -11000, -11000], [10000, -6000, -6000], [10000, -18000, 6000]],
    [[6500, -23000, 1000], [-6500, -23000, 1000], [-6500, -11000, -11000], [6500, -11000, -11000]],
];
const NARROW: [Quad; 8] = [
    [[-8000, -10000, 10000], [8000, -10000, 10000], [8000, 0, 0], [-8000, 0, 0]],
    [[-8000, -8000, -8000], [-8000, -18000, 2000], [-8000, -10000, 10000], [-8000, 0, 0]],
    [[8000, -18000, 2000], [8000, -8000, -8000], [8000, 0, 0], [8000, -10000, 10000]],
    [[8000, -18000, 2000], [-8000, -18000, 2000], [-8000, -8000, -8000], [8000, -8000, -8000]],
    [[-600, -8000, -8000], [600, -8000, -8000], [600, 0, 0], [-600, 0, 0]],
    [[-600, -8600, -7400], [-600, -8000, -8000], [-600, 0, 0], [-600, -600, 600]],
    [[600, -8000, -8000], [600, -8600, -7400], [600, -600, 600], [600, 0, 0]],
    [[600, -8600, -7400], [-600, -8600, -7400], [-600, -600, 600], [600, -600, 600]],
];
const TURN: f64 = std::f64::consts::TAU;

struct Dice(u32);
impl Dice {
    fn below(&mut self, n: i32) -> i32 {
        self.0 = self.0.wrapping_mul(1_566_083_941).wrapping_add(26_926);
        ((i64::from(n) * i64::from(self.0 & 0xFFF_FFFF)) >> 28) as i32
    }
}

/// What a tube out of numbers is like.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tube {
    pub radius: i32,
    pub length: i32,
    pub rows: i32,
    pub columns: i32,
    /// How it turns at first and with every part, in 4096ths.
    pub turn: [i32; 3],
    pub bend: [i32; 3],
    /// The first part that bends, and how many do; nothing means all.
    pub bends: [i32; 2],
    pub at: [i32; 3],
    pub seed: i32,
    pub rough: i32,
    /// Four parts have one picture together.
    pub shared: bool,
}

/// Builds with the pictures of a list and how large they are.
pub(crate) struct Builder<'a> {
    pub pictures: &'a [String],
    pub size: &'a dyn Fn(usize) -> [f32; 2],
    strips: Vec<Strip>,
}
impl<'a> Builder<'a> {
    pub fn new(pictures: &'a [String], size: &'a dyn Fn(usize) -> [f32; 2]) -> Self {
        Self { pictures, size, strips: vec![] }
    }
    fn quad(&mut self, n: usize, points: Quad, uv: [[f32; 2]; 4]) {
        let points = points.map(|p| p.map(|n| n as f32)).into();
        self.strips.push(Strip { picture: self.pictures.get(n).cloned(), points, uv: uv.into(), around: true, colour: None });
    }
    /// One side without a picture. Half of a colour is all of it there.
    fn plain(&mut self, colour: u32, points: Quad) {
        let [_, r, g, b] = colour.to_be_bytes().map(|n| n.saturating_mul(2));
        let points = points.map(|p| p.map(|n| n as f32)).into();
        self.strips.push(Strip { picture: None, points, uv: SIDE.into(), around: true, colour: Some([r, g, b]) });
    }

    /// The one with a number; false when the program has none.
    pub fn build(&mut self, id: i32) -> bool {
        match id {
            1 => self.six(true, true),
            2 | 3 => self.six(false, id == 3),
            22 | 23 => self.narrow(id == 23),
            67 | 68 => {
                let (wall, count) = (WALLS[(id - 67) as usize], if id == 68 { 14 } else { 17 });
                for i in 0..count {
                    let points = wall.map(|[x, y, z]| [x - 28_800 + 3200 * i, y, z]);
                    self.quad(usize::from(i & 7 == 4), points, SIDE);
                }
            }
            90 | 91 => self.wide(id == 91),
            100 => {
                for i in 0..13 {
                    self.quad(usize::from(i & 7 == 4), ROAD.map(|[x, y, z]| [x, y, z + 8000 * i]), SIDE);
                }
            }
            1022 | 1023 => self.hall(id == 1023),
            _ => return false,
        }
        true
    }
    /// A tunnel with six sides, along the way or up.
    fn six(&mut self, lies: bool, pictures: bool) {
        let (parts, end) = if lies { (4, 32_000) } else { (15, 120_000) };
        let turned = |[x, y, z]: [i32; 3]| if lies { [x, -z, y] } else { [x, y, z] };
        let cap = |side: usize, y: i32| -> Quad {
            // Half of the end: one side and the middle.
            let [a, b, ..] = SIX[side];
            let ends = if a[2] > 0 { [[8000, y, 0], [-8000, y, 0]] } else { [[-8000, y, 0], [8000, y, 0]] };
            [[a[0], y, a[2]], [b[0], y, b[2]], ends[0], ends[1]].map(turned)
        };
        if !lies {
            // The near end is looked at from the other side.
            for side in [3, 0] {
                self.plain(0x8008_3353, cap(side, 0));
            }
        }
        for (side, uv) in [0, 3].into_iter().zip(ENDS) {
            if pictures {
                let [w, h] = (self.size)(10);
                self.quad(10, cap(side, end), uv.map(|[u, v]| [u / w, v / h]));
            } else {
                self.plain(0x8008_3353, cap(side, end));
            }
        }
        for i in 0..parts {
            let odd = i as usize & 1;
            let own = [5 * odd, 3 + odd, 5 - 3 * odd, 3 + odd, 5 - 4 * odd, 3 + odd];
            for (side, n) in SIX.into_iter().zip(own) {
                self.quad(n, side.map(|[x, y, z]| turned([x, y + 8000 * i, z])), SIDE);
            }
        }
    }
    fn wide(&mut self, opens: bool) {
        let up = |points: Quad, by: i32| points.map(|[x, y, z]| [x, y - by, z + by]);
        for (colour, by) in [(0x800A_141E, 0), (0x804D_6988, 168_000)] {
            let (left, right) = (WIDE[1][0], WIDE[3][1]);
            let (roof_left, roof_right) = (WIDE[2][0], WIDE[4][1]);
            self.plain(colour, up([roof_left, roof_right, right, left], by));
            self.plain(colour, up([left, right, WIDE[3][2], WIDE[1][3]], by));
        }
        // Their pictures of the sides are 160 pixels high up to an edge.
        let edge = 160.0 / (self.size)(1)[1];
        for i in 0..14 {
            let by = 12_000 * i;
            for (n, side) in WIDE.into_iter().enumerate() {
                let mut points = up(side, by);
                if opens && n == 0 && by >= 120_000 {
                    for p in &mut points[..2] {
                        (p[1], p[2]) = (p[1] - 12_000, p[2] + 12_000);
                    }
                }
                let top = if matches!(n, 1 | 3) { edge } else { 0.0 };
                let foot = if matches!(n, 2 | 4) { edge } else { 1.0 };
                self.quad([0, 1, 1, 1, 1, 2][n], points, [[0.0, top], [1.0, top], [1.0, foot], [0.0, foot]]);
            }
        }
    }
    fn narrow(&mut self, back: bool) {
        // The near end has two doors with a picture, the far one is plain.
        let [low, high, foot, down] = [[-8000, -8000, -8000], [8000, -8000, -8000], [8000, 0, 0], [-8000, 0, 0]];
        self.quad(12, [high, [0, -8000, -8000], [0, 0, 0], foot], SIDE);
        self.quad(12, [[0, -8000, -8000], low, down, [0, 0, 0]], SIDE);
        self.plain(0x804D_6988, [low, high, foot, down].map(|[x, y, z]| [x, y - 150_000, z + 150_000]));
        for i in 0..15 {
            let by = 10_000 * if back { 14 - i } else { i };
            for (side, n) in NARROW.into_iter().zip([0, 8, 8, 2, 4, 5, 6, 4]) {
                self.quad(n, side.map(|[x, y, z]| [x, y - by, z + by]), SIDE);
            }
        }
    }
    /// A round hall with uneven ground.
    fn hall(&mut self, other: bool) {
        const AROUND: i32 = 24;
        let mut dice = Dice(3714);
        let side = |i: i32| (f64::from(i) * TURN / f64::from(AROUND)).sin_cos();
        let (ground, sky) = (2 + usize::from(other), 4 + usize::from(other));
        let mut inner = vec![([0.0, -600.0, 0.0], [0.5, 0.5]); AROUND as usize + 1];
        for ring in 1..=6 {
            let radius = 25_000 * ring / 6;
            let mut outer: Vec<(Point, [f32; 2])> = (0..AROUND)
                .map(|i| {
                    let (sin, cos) = side(i);
                    let x = f64::from(dice.below(600) + radius - 300) * sin;
                    let y = dice.below(600) - 300;
                    let z = f64::from(dice.below(600) + radius - 300) * cos;
                    let far = f64::from(ring) / 12.0;
                    ([x as f32, y as f32, z as f32], [(0.5 + sin * far) as f32, (0.5 + cos * far) as f32])
                })
                .collect();
            outer.push(outer[0]);
            let both = || inner.iter().zip(&outer).flat_map(|(a, b)| [*a, *b]);
            let (points, uv) = (both().map(|own| own.0).collect(), both().map(|own| own.1).collect());
            self.strips.push(Strip { picture: self.pictures.get(ground).cloned(), points, uv, around: false, colour: None });
            inner = outer;
        }
        for i in 0..AROUND {
            let [(s1, c1), (s2, c2)] = [side(i), side(i + 1)];
            let at = |(sin, cos): (f64, f64), y: i32| [(25_000.0 * sin) as i32, y, (25_000.0 * cos) as i32];
            let [a, b] = [(s1, c1), (s2, c2)];
            let (left, right) = ((i % 4) as f32 / 4.0, (i % 4 + 1) as f32 / 4.0);
            let wall = 6 + (i as usize / 4 + 3) % 6;
            self.quad(wall, [at(a, -20_000), at(b, -20_000), at(b, 0), at(a, 0)], [[left, 0.0], [right, 0.0], [right, 1.0], [left, 1.0]]);
            let on = |(sin, cos): (f64, f64)| [(0.5 + 0.5 * sin) as f32, (0.5 + 0.5 * cos) as f32];
            let middle = [0, -20_000, 0];
            self.quad(sky, [at(b, -20_000), at(a, -20_000), middle, middle], [on(b), on(a), [0.5; 2], [0.5; 2]]);
        }
    }
    /// A tube that bends.
    pub fn tube(&mut self, own: &Tube) {
        let (radius, length) = (own.radius.clamp(1000, 50_000), own.length.clamp(1000, 50_000));
        let (rows, columns) = (own.rows.clamp(5, 20), own.columns.clamp(12, 32));
        let rough = own.rough.clamp(0, 5000);
        let mut dice = Dice(if own.seed == 0 { 26_926 } else { own.seed as u32 });
        let first = own.turn.map(|n| 16 * n);
        let (mut turn, mut at) = (first, own.at.map(f64::from));
        let until = if own.bends[1] == 0 { rows } else { own.bends[0] + own.bends[1] };
        let [w, h] = (self.size)(if own.shared { 3 } else { 5 });
        let (wide, high) = ((w - 2.0) / w, (h - 1.0) / h);
        let mut before: Vec<Point> = vec![];
        let mut ends: Vec<Vec<Point>> = vec![];
        for row in 0..rows {
            let whole = matrix(turn);
            let mut ring = |z: i32| -> Vec<Point> {
                let mut all: Vec<Point> = (0..columns)
                    .map(|i| {
                        let (sin, cos) = (f64::from(i) * TURN / f64::from(columns)).sin_cos();
                        let x = sin * f64::from(radius + dice.below(rough) - rough / 2);
                        let y = cos * f64::from(radius + dice.below(rough) - rough / 2) - f64::from(radius);
                        let z = f64::from(z + dice.below(rough) - rough / 2);
                        let p = through(&whole, [x.trunc(), y.trunc(), z]);
                        std::array::from_fn(|k| (p[k] + at[k]) as f32)
                    })
                    .collect();
                all.push(all[0]);
                all
            };
            if row == 0 {
                before = ring(0);
                ends.push(before.clone());
            }
            let after = ring(length);
            let part = row & 3;
            let (n, u) = if own.shared {
                (12 + (row as usize / 4 & 3), [4 - part, 3 - part].map(|n| wide * n as f32 / 4.0))
            } else {
                (20 + part as usize, [0.0, wide])
            };
            let uv = (0..=columns).flat_map(|i| u.map(|u| [u, high * (columns - i) as f32 / columns as f32])).collect();
            let points = before.iter().zip(&after).flat_map(|(a, b)| [*a, *b]).collect();
            self.strips.push(Strip { picture: self.pictures.get(n).cloned(), points, uv, around: false, colour: None });
            let step = through(&whole, [0.0, 0.0, f64::from(length)]);
            at = std::array::from_fn(|k| at[k] + step[k]);
            before = after;
            if row + 1 == rows {
                ends.push(before.clone());
            }
            if (own.bends[0]..until).contains(&row) {
                turn = std::array::from_fn(|k| turn[k] + 16 * own.bend[k]);
            }
        }
        for (n, (ring, turn)) in ends.into_iter().zip([first, turn]).enumerate() {
            self.lid(&ring, matrix(turn), n == 0);
        }
    }
    /// Closes an end of a tube with a side that lies across it.
    fn lid(&mut self, ring: &[Point], whole: [[f64; 3]; 3], near: bool) {
        let back = std::array::from_fn(|i| std::array::from_fn(|k| whole[k][i]));
        let all: Vec<[f64; 3]> = ring.iter().map(|p| through(&back, p.map(f64::from))).collect();
        let least = |k: usize| all.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let most = |k: usize| all.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
        let (mut left, mut right, z) = (least(0), most(0), if near { most(2) } else { least(2) });
        if near {
            std::mem::swap(&mut left, &mut right);
        }
        let points = [[left, least(1), z], [right, least(1), z], [right, most(1), z], [left, most(1), z]];
        self.plain(0x801C_3F37, points.map(|p| through(&whole, p).map(|n| n as i32)));
    }
    /// Puts it into a model, once.
    pub fn enter(self, model: &mut Model) {
        model.strips.retain(|own| !self.strips.contains(own));
        model.strips.extend(self.strips);
    }
}

/// A turn by angles of which 65536 are a whole one.
fn matrix(turn: [i32; 3]) -> [[f64; 3]; 3] {
    let [(sa, ca), (sb, cb), (sc, cc)] = turn.map(|n| (f64::from(n) * TURN / 65_536.0).sin_cos());
    [
        [cc * ca, -sc * ca, sa],
        [sb * cc * sa + sc * cb, cc * cb - sb * sc * sa, -ca * sb],
        [sc * sb - cb * cc * sa, cb * sc * sa + cc * sb, ca * cb],
    ]
}
fn through(own: &[[f64; 3]; 3], p: [f64; 3]) -> [f64; 3] {
    own.map(|row| row.iter().zip(p).map(|(a, b)| a * b).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        (0..24).map(|n| n.to_string()).collect()
    }
    fn built(id: i32) -> Vec<Strip> {
        let names = names();
        let size = |_: usize| [640.0, 480.0];
        let mut own = Builder::new(&names, &size);
        assert!(own.build(id), "{id}");
        own.strips
    }

    #[test]
    fn every_number_builds_its_room() {
        let counts = [1, 2, 3, 22, 23, 67, 68, 90, 91, 100, 1022, 1023].map(|id| built(id).len());
        assert_eq!(counts, [26, 94, 94, 123, 123, 17, 14, 88, 88, 13, 54, 54]);
        let size = |_: usize| [1.0; 2];
        assert!(!Builder::new(&[], &size).build(1024));
        for id in [1, 2, 3, 22, 23, 67, 68, 90, 91, 100, 1022, 1023] {
            assert!(built(id).iter().all(|own| own.points.len() == own.uv.len() && own.picture.is_some() != own.colour.is_some()), "{id}");
        }
    }
    #[test]
    fn a_tunnel_ends_where_its_sides_end() {
        let own = built(1);
        assert_eq!(own[0].points, [[-4000.0, -6928.0, 32_000.0], [4000.0, -6928.0, 32_000.0], [8000.0, 0.0, 32_000.0], [-8000.0, 0.0, 32_000.0]]);
        assert_eq!(own[2].points[..2], [[-4000.0, -6928.0, 0.0], [4000.0, -6928.0, 0.0]]);
        assert_eq!(own.iter().skip(2).take(12).map(|own| own.picture.clone().unwrap()).collect::<Vec<_>>().join(" "), "0 3 5 3 5 3 5 4 2 4 1 4");
        let own = built(2);
        assert_eq!(own[0].points, [[4000.0, 0.0, -6928.0], [-4000.0, 0.0, -6928.0], [-8000.0, 0.0, 0.0], [8000.0, 0.0, 0.0]]);
        assert_eq!(own[0].colour, Some([16, 102, 166]));
    }
    #[test]
    fn a_shaft_opens_at_its_end() {
        let [shut, open] = [built(90), built(91)];
        assert_eq!(shut[0].points, [[-6500.0, -11_000.0, -11_000.0], [6500.0, -11_000.0, -11_000.0], [10_000.0, -6000.0, -6000.0], [-10_000.0, -6000.0, -6000.0]]);
        assert_eq!(shut[1].points[2..], [[10_000.0, 0.0, 0.0], [-10_000.0, 0.0, 0.0]]);
        assert_eq!(shut.iter().zip(&open).filter(|(a, b)| a != b).count(), 4);
    }
    #[test]
    fn a_tube_goes_on_where_its_parts_meet() {
        let names = names();
        let size = |_: usize| [512.0, 256.0];
        let mut own = Builder::new(&names, &size);
        let tube = Tube { radius: 5000, length: 8000, rows: 6, columns: 12, bend: [64, 0, 0], rough: 200, ..Tube::default() };
        own.tube(&tube);
        assert_eq!(own.strips.len(), 6 + 2);
        for pair in own.strips[..6].windows(2) {
            let ends = pair[0].points.iter().skip(1).step_by(2);
            assert!(ends.eq(pair[1].points.iter().step_by(2)));
        }
        assert_eq!((own.strips[5].picture.as_deref(), own.strips[0].points.len()), (Some("21"), 26));
        // It bends to one side, and the ground of it lies at nothing.
        let last = own.strips[5].points[1];
        assert!(last[0] > 1000.0 && last[1].abs() < 300.0, "{last:?}");
        let mut model = Model::default();
        own.enter(&mut model);
        let mut again = Builder::new(&names, &size);
        again.tube(&tube);
        again.enter(&mut model);
        assert_eq!(model.strips.len(), 8);
    }
    #[test]
    fn the_hall_is_closed_all_around() {
        let own = built(1022);
        assert_eq!(own[0].points[0], [0.0, -600.0, 0.0]);
        assert_eq!(own[5].uv.iter().flatten().fold(0.0f32, |a, b| a.max(*b)), 1.0);
        let walls: Vec<_> = own[6..].iter().step_by(2).collect();
        assert!(walls.windows(2).all(|pair| pair[0].points[1] == pair[1].points[0]));
        assert_eq!((walls[0].picture.as_deref(), walls[12].picture.as_deref()), (Some("9"), Some("6")));
    }
}
