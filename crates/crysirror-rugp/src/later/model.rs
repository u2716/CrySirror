// SPDX-License-Identifier: MPL-2.0
//! Bodies of triangles that stand in the room of a screen: those that lie in
//! the archive and those that scripts build out of numbers.
use super::scene::Point;
use crate::shapes::Mesh;
use serde::{Deserialize, Serialize};

/// Corners of a cube, each side as a polygon.
const CUBE: [[[i8; 3]; 4]; 6] = [
    [[-1, 1, 1], [1, 1, 1], [1, 1, -1], [-1, 1, -1]],
    [[-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1]],
    [[1, -1, 1], [1, -1, -1], [1, 1, -1], [1, 1, 1]],
    [[1, -1, -1], [-1, -1, -1], [-1, 1, -1], [1, 1, -1]],
    [[-1, -1, -1], [-1, -1, 1], [-1, 1, 1], [-1, 1, -1]],
    [[-1, -1, -1], [1, -1, -1], [1, -1, 1], [-1, -1, 1]],
];
/// Where the corners of a side lie on its picture.
pub(crate) const SIDE: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
/// Parts of a wall across, at most.
const MOST: i32 = 128;

/// Triangles with one picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Strip {
    pub picture: Option<String>,
    /// Every corner after the second one makes a triangle.
    pub points: Vec<Point>,
    /// In parts of the picture.
    pub uv: Vec<[f32; 2]>,
    /// The corners go around a polygon.
    pub around: bool,
    /// What it looks like without a picture.
    #[serde(default)]
    pub colour: Option<[u8; 3]>,
}
impl Strip {
    fn triangles(&self) -> impl Iterator<Item = [usize; 3]> + '_ {
        (2..self.points.len().min(self.uv.len())).map(|i| if self.around { [0, i - 1, i] } else { [i - 2, i - 1, i] })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Model {
    /// The picture for what is built next, and which way it repeats.
    pub picture: Option<String>,
    pub repeats: [bool; 2],
    /// How often its pictures go by in a second.
    pub scroll: [f32; 2],
    pub strips: Vec<Strip>,
}

/// One corner before the camera: its place and that on the picture.
pub(crate) type Corner = (Point, [f32; 2]);
/// A polygon with its picture, by its number.
pub(crate) struct Face {
    pub strip: usize,
    pub corners: Vec<Corner>,
}

/// Cuts away what is nearer than that.
fn clipped(own: &[Corner], near: f32) -> Vec<Corner> {
    let mut out = vec![];
    for (i, a) in own.iter().enumerate() {
        let b = own[(i + 1) % own.len()];
        let (da, db) = (a.0[2] - near, b.0[2] - near);
        if da >= 0.0 {
            out.push(*a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let mix = |a: f32, b: f32| a + (b - a) * t;
            out.push((std::array::from_fn(|k| mix(a.0[k], b.0[k])), std::array::from_fn(|k| mix(a.1[k], b.1[k]))));
        }
    }
    out
}

impl Model {
    /// One of the archive. The size of a picture turns its texels into parts.
    pub fn of(own: &Mesh, name: impl Fn(usize) -> Option<String>, size: impl Fn(usize) -> Option<[f32; 2]>) -> Self {
        let scale = f32::from(1u16 << (own.flags & 15));
        let half = |at: usize| own.corners.get(at..at + 2).map_or(0.0, |b| f32::from(i16::from_le_bytes([b[0], b[1]])));
        let texel = |at: usize| own.order.get(at..at + 4).map_or(0.0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 65536.0);
        let strips = own.parts.iter().enumerate().map(|(n, part)| {
            let [at, uv] = part.from.map(|n| n as usize);
            // The heaps say how many there can be at most.
            let room = (own.corners.len().saturating_sub(at) / 8).min(own.order.len().saturating_sub(uv) / 8);
            let count = (part.counts[1] as usize).saturating_add(2).min(room);
            let [w, h] = size(n).unwrap_or([1.0; 2]);
            Strip {
                picture: name(n),
                points: (0..count).map(|i| std::array::from_fn(|k| half(at + 8 * i + 2 * k) * scale + own.middle[k])).collect(),
                uv: (0..count).map(|i| [texel(uv + 8 * i) / w, texel(uv + 8 * i + 4) / h]).collect(),
                around: false,
                colour: None,
            }
        });
        Self { strips: strips.collect(), scroll: own.size.map(f32::from_bits), ..Self::default() }
    }

    /// Adds a cube; its pictures are given to its sides afterwards.
    pub fn cube(&mut self, size: f32, off: Point) {
        for side in CUBE {
            let points = side.map(|p| std::array::from_fn(|k| ((f32::from(p[k]) * size).trunc() + off[k]).trunc()));
            self.strips.push(Strip { picture: None, points: points.into(), uv: SIDE.into(), around: true, colour: None });
        }
    }
    /// Gives a side its picture.
    pub fn attach(&mut self, n: i32, picture: Option<String>) -> bool {
        let own = usize::try_from(n).ok().and_then(|n| self.strips.get_mut(n));
        own.map(|own| own.picture = picture).is_some()
    }
    /// A wall around the middle, of so many parts across and up. Its picture
    /// repeats and may be drawn together to both sides.
    pub fn wall(&mut self, [w, h]: [f32; 2], [across, up]: [i32; 2], repeats: [f32; 2], curve: f32) {
        self.scroll = [0.0; 2];
        if self.picture.is_none() {
            return;
        }
        self.strips.clear();
        if !(1..=MOST).contains(&across) || !(1..=1024).contains(&up) {
            return;
        }
        let half = f64::from(across) * 0.5;
        let column = |i: i32| {
            let i = f64::from(i);
            let bent = |i: f64| (i / half).powf(f64::from(curve)) * half;
            if curve <= 0.0 { i } else if i > half { f64::from(across) - bent(f64::from(across) - i) } else { bent(i) }
        };
        let [left, top] = [(w * -0.5).trunc(), (h * -0.5).trunc()];
        let part = |own: f32, n: i32, of: i32| (f64::from(own.trunc()) * f64::from(n) / f64::from(of)).round() as f32;
        for row in 0..up {
            let (a, b) = (row as f32 * repeats[1].abs() / up as f32, (row + 1) as f32 * repeats[1].abs() / up as f32);
            let mut strip = Strip { picture: self.picture.clone(), ..Strip::default() };
            for i in 0..=across {
                let x = left + part(w, i, across);
                let u = (column(i) * f64::from(repeats[0]) / f64::from(across)) as f32;
                for (y, v) in [(up - row, a - a.floor()), (up - row - 1, b - a.floor())] {
                    strip.points.push([x, top + part(h, y, up), 0.0]);
                    strip.uv.push([u, v]);
                }
            }
            self.strips.push(strip);
        }
    }
    /// Turns all corners for good.
    pub fn turn(&mut self, turn: Point) {
        for p in self.strips.iter_mut().flat_map(|own| &mut own.points) {
            *p = super::scene::turned(*p, turn).map(f32::floor);
        }
    }

    /// The polygons before a camera, the farthest ones first.
    pub fn faces(&self, now: u64, near: f32, seen: impl Fn(Point) -> Point) -> Vec<Face> {
        let off = self.scroll.map(|n| (f64::from(n) * now as f64 / 1000.0).rem_euclid(1.0) as f32);
        let mut out: Vec<(f32, Face)> = vec![];
        for (strip, own) in self.strips.iter().enumerate() {
            let points: Vec<Point> = own.points.iter().map(|p| seen(*p)).collect();
            for [a, b, c] in own.triangles() {
                let corners = [a, b, c].map(|i| (points[i], [own.uv[i][0] + off[0], own.uv[i][1] + off[1]]));
                let corners = clipped(&corners, near);
                if corners.len() < 3 || corners.iter().any(|(p, _)| p.iter().any(|n| !n.is_finite())) {
                    continue;
                }
                let far = [a, b, c].iter().map(|i| points[*i][2]).sum::<f32>() / 3.0;
                out.push((far, Face { strip, corners }));
            }
        }
        out.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.into_iter().map(|(_, own)| own).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::Part;

    #[test]
    fn a_model_of_the_archive_gets_its_corners() {
        let corners: Vec<u8> = [[0i16, 0, 5, 0], [10, 0, 5, 0], [0, -10, 5, 0], [10, -10, 5, 0]].iter().flatten().flat_map(|n| n.to_le_bytes()).collect();
        let order: Vec<u8> = [[0i32, 0], [64, 0], [0, 32], [64, 32]].iter().flatten().flat_map(|n| (n << 16).to_le_bytes()).collect();
        let part = Part { picture: None, colour: 0, counts: [0, 2], from: [0, 0] };
        let own = Mesh { flags: 1, middle: [0.0; 3], corners, order, parts: vec![part], picture: None, size: [0; 2] };
        let own = Model::of(&own, |_| Some("a".into()), |_| Some([64.0, 32.0]));
        assert_eq!(own.strips[0].points[3], [20.0, -20.0, 10.0]);
        assert_eq!(own.strips[0].uv, [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]);
        assert_eq!(own.faces(0, 1.0, |p| p).len(), 2);
        // Half of what is cut lies before the camera.
        assert!(own.faces(0, 11.0, |p| p).is_empty());
    }

    #[test]
    fn a_cube_has_six_sides_with_pictures() {
        let mut own = Model::default();
        own.cube(10.5, [100.0, 0.0, 50.0]);
        assert_eq!((own.strips.len(), own.strips[0].points[1]), (6, [110.0, 10.0, 60.0]));
        assert!(own.attach(5, Some("a".into())) && !own.attach(6, None));
        let faces = own.faces(0, 1.0, |p| p);
        assert_eq!(faces.len(), 12);
        // The side behind comes first.
        assert!(faces[0].corners.iter().all(|(p, _)| p[2] == 60.0));
        own.turn([0.0, 0.0, 16384.0]);
        assert!((own.strips[0].points[1][0] + 10.0).abs() <= 1.0);
    }

    #[test]
    fn a_wall_is_cut_into_rows_and_repeats() {
        let mut own = Model { picture: Some("a".into()), ..Model::default() };
        own.wall([200.0, 100.0], [4, 2], [2.0, 2.0], 2.0);
        assert_eq!((own.strips.len(), own.strips[0].points.len()), (2, 10));
        assert_eq!(own.strips[0].points[..2], [[-100.0, 50.0, 0.0], [-100.0, 0.0, 0.0]]);
        // It is closer together at the edges of the picture.
        assert_eq!(own.strips[1].uv[2..4], [[0.25, 0.0], [0.25, 1.0]]);
        assert_eq!(own.strips[1].uv[8], [2.0, 0.0]);
        own.wall([200.0, 100.0], [200, 2], [1.0; 2], 0.0);
        assert!(own.strips.is_empty());
    }

    #[test]
    fn what_reaches_behind_the_camera_is_cut() {
        let own = Strip { points: vec![[0.0, 0.0, -10.0], [0.0, 0.0, 30.0], [10.0, 0.0, 30.0]], uv: vec![[0.0; 2]; 3], ..Strip::default() };
        let own = Model { strips: vec![own], ..Model::default() };
        let faces = own.faces(0, 10.0, |p| p);
        assert_eq!(faces[0].corners.len(), 4);
        assert!(faces[0].corners.iter().all(|(p, _)| p[2] >= 10.0));
    }
}
