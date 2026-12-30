// SPDX-License-Identifier: MPL-2.0 AND MIT
//! GDI's `Ellipse` on a top-down bitmap, pixel for pixel in the compatible
//! graphics mode: four Bezier curves in 28.4 fixed point, flattened by hybrid
//! forward differencing, filled by pixel centres and outlined with the
//! diamond rule of cosmetic lines.
//!
//! Ported from OpenShiina 0.6.0 (`Platform/DibShapes.cs`, MIT, Copyright 2026
//! kagaminehaku). The flattening follows `bezier.cpp` of WPF (MIT, Copyright
//! .NET Foundation) with GDI's constants.

use std::collections::BTreeSet;

type Point = (i32, i32);

/// Colours are 0x00BBGGRR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pen {
    /// Centred on the outline, or inside of it for PS_INSIDEFRAME.
    pub width: i32,
    pub inside: bool,
    pub color: i32,
}

/// Rows of BGR or BGRX pixels, top row first.
pub struct Bitmap<'a> {
    pub pixels: &'a mut [u8],
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub bytes: usize,
}

impl Bitmap<'_> {
    fn set(&mut self, x: i32, y: i32, color: i32) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            let at = y as usize * self.stride + x as usize * self.bytes;
            if let Some(p) = self.pixels.get_mut(at..at + self.bytes) {
                let [r, g, b, _] = color.to_le_bytes();
                p[..3].copy_from_slice(&[b, g, r]);
                if let Some(x) = p.get_mut(3) {
                    *x = 0;
                }
            }
        }
    }
}

/// Draw the ellipse of a box whose right and bottom edges are left out.
pub fn draw(to: &mut Bitmap<'_>, area: [i32; 4], brush: Option<i32>, pen: Option<Pen>) {
    if !matches!(to.bytes, 3 | 4) {
        return;
    }
    let [mut l, mut t] = [area[0].min(area[2]), area[1].min(area[3])];
    let [mut r, mut b] = [area[0].max(area[2]), area[1].max(area[3])];
    if l == r || t == b {
        return;
    }
    let Some(pen) = pen else {
        if let Some(color) = brush {
            let path = path([16 * l - 8, 16 * t - 8, 16 * (r - 1) - 8, 16 * (b - 1) - 8]);
            fill(to, &path, color, &BTreeSet::new());
        }
        return;
    };
    let width = pen.width.max(1);
    if pen.inside && width > 1 {
        l += width / 2;
        t += width / 2;
        r -= (width - 1) / 2;
        b -= (width - 1) / 2;
    }
    let path = path([16 * l, 16 * t, 16 * (r - 1), 16 * (b - 1)]);
    let line = stroke(&path, to.width, to.height);
    let mut wide = BTreeSet::new();
    if width > 1 {
        // A disc on every pixel of the thin outline.
        let reach = width / 2 + 1;
        for (cx, cy) in &line {
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if 4 * (dx * dx + dy * dy) <= width * width {
                        wide.insert((cx + dx, cy + dy));
                    }
                }
            }
        }
    }
    if let Some(color) = brush {
        fill(to, &path, color, &wide);
    }
    if width > 1 {
        wide.into_iter().for_each(|(x, y)| to.set(x, y, pen.color));
    } else {
        line.into_iter().for_each(|(x, y)| to.set(x, y, pen.color));
    }
}

/// The closed polygon of a box in 28.4, without its last point.
fn path([left, top, right, bottom]: [i32; 4]) -> Vec<Point> {
    let kappa = 4. * (2f64.sqrt() - 1.) / 3.;
    let (w, h) = (right - left, bottom - top);
    let (cx, cy) = (left + w / 2, top + h / 2);
    let ox = (kappa * f64::from(w) / 2.).ceil() as i32;
    let oy = (kappa * f64::from(h) / 2.).floor() as i32;
    let control = [
        (right, cy),
        (right, cy - oy),
        (cx + ox, top),
        (cx, top),
        (cx - ox, top),
        (left, cy - oy),
        (left, cy),
        (left, cy + oy),
        (cx - ox, bottom),
        (cx, bottom),
        (cx + ox, bottom),
        (right, cy + oy),
        (right, cy),
    ];
    let mut points = vec![control[0]];
    for i in 0..4 {
        let p = [0, 1, 2, 3].map(|k| control[3 * i + k]);
        if !flatten32(p, &mut points) {
            flatten64(p, &mut points);
        }
    }
    if points.len() > 1 && points.last() == points.first() {
        points.pop();
    }
    points
}

const SHIFT: i32 = 13;
const EXTRA: i32 = 3;
const FIRST_ERROR: i32 = 6 * 0x2aa0;
const ERROR: i32 = FIRST_ERROR << EXTRA;

/// Differences of one coordinate in 32 bits.
#[derive(Clone, Copy)]
struct Basis32([i32; 4]);

impl Basis32 {
    fn new([p1, p2, p3, p4]: [i32; 4]) -> Self {
        Self([p1 << 10, (p4 - p1) << 10, 6 * (p2 - p3 - p3 + p4) << 10, 6 * (p1 - p2 - p2 + p3) << 10])
    }
    fn parent_error(&self) -> i32 {
        let [_, _, e2, e3] = self.0;
        e3.wrapping_abs().max(e2.wrapping_add(e2).wrapping_sub(e3).wrapping_abs())
    }
    fn error(&self) -> i32 {
        self.0[2].wrapping_abs().max(self.0[3].wrapping_abs())
    }
    fn value(&self) -> i32 {
        self.0[0].wrapping_add(1 << (SHIFT - 1)) >> SHIFT
    }
    fn lazy_halve(&mut self, shift: i32) {
        self.0[2] = self.0[2].wrapping_add(self.0[3]) >> 1;
        self.0[1] = self.0[1].wrapping_sub(self.0[2] >> shift) >> 1;
    }
    fn steady(&mut self, shift: i32) {
        self.0[0] <<= EXTRA;
        self.0[1] <<= EXTRA;
        let s = shift - EXTRA;
        for e in &mut self.0[2..] {
            *e = if s < 0 { *e << -s } else { *e >> s };
        }
    }
    fn halve(&mut self) {
        self.0[2] = self.0[2].wrapping_add(self.0[3]) >> 3;
        self.0[1] = self.0[1].wrapping_sub(self.0[2]) >> 1;
        self.0[3] >>= 2;
    }
    fn double(&mut self) {
        self.0[1] = self.0[1].wrapping_mul(2).wrapping_add(self.0[2]);
        self.0[3] <<= 2;
        self.0[2] = (self.0[2] << 3).wrapping_sub(self.0[3]);
    }
    fn step(&mut self) {
        self.0[0] = self.0[0].wrapping_add(self.0[1]);
        let e2 = self.0[2];
        self.0[1] = self.0[1].wrapping_add(e2);
        self.0[2] = e2.wrapping_mul(2).wrapping_sub(self.0[3]);
        self.0[3] = e2;
    }
}

/// False for curves that do not fit into 1024 pixels.
fn flatten32(p: [Point; 4], points: &mut Vec<Point>) -> bool {
    let left = p.iter().map(|p| p.0).min().unwrap_or(0) - 16;
    let top = p.iter().map(|p| p.1).min().unwrap_or(0) - 16;
    let xs = p.map(|p| p.0 - left);
    let ys = p.map(|p| p.1 - top);
    if xs.iter().chain(&ys).any(|v| v & !0x3fff != 0) {
        return false;
    }
    let (mut x, mut y) = (Basis32::new(xs), Basis32::new(ys));
    let (mut shift, mut steps) = (0, 1);
    while x.error() > FIRST_ERROR << shift || y.error() > FIRST_ERROR << shift {
        shift += 2;
        x.lazy_halve(shift);
        y.lazy_halve(shift);
        steps <<= 1;
    }
    x.steady(shift);
    y.steady(shift);
    x.step();
    y.step();
    steps -= 1;
    loop {
        points.push((x.value() + left, y.value() + top));
        if steps == 0 {
            return true;
        }
        if x.error().max(y.error()) > ERROR {
            x.halve();
            y.halve();
            steps <<= 1;
        }
        while steps & 1 == 0 && x.parent_error().max(y.parent_error()) <= ERROR >> 2 {
            x.double();
            y.double();
            steps >>= 1;
        }
        steps -= 1;
        x.step();
        y.step();
    }
}

const FRACTION: u32 = 28;
const HIGH: i64 = ((6 * (1 << 15)) >> (32 - FRACTION)) << 32;
const LOW: i64 = 4 << 32;

/// Differences in 36.28 for larger curves.
#[derive(Clone, Copy, Default)]
struct Basis64([i64; 4]);

impl Basis64 {
    fn new(p: [i32; 4]) -> Self {
        let [p1, p2, p3, p4] = p.map(i64::from);
        Self([
            p1 << FRACTION,
            (p4 - p1) << FRACTION,
            3 * (p2 - 2 * p3 + p4) << (FRACTION + 1),
            3 * (p1 - 2 * p2 + p3) << (FRACTION + 1),
        ])
    }
    fn round(v: i64) -> i32 {
        ((v + (1 << (FRACTION - 1))) >> FRACTION) as i32
    }
    fn parent_error(&self) -> i64 {
        let [_, _, e2, e3] = self.0;
        (e3 << 2).abs().max(((e2 << 3) - (e3 << 2)).abs())
    }
    fn error(&self) -> i64 {
        self.0[2].abs().max(self.0[3].abs())
    }
    fn control(&self) -> [i32; 4] {
        let [e0, e1, e2, e3] = self.0;
        let first = 6 * e1 - e2;
        let second = 2 * first - e3;
        [
            Self::round(e0),
            Self::round((first - 2 * e3) / 18 + e0),
            Self::round(second / 18 + e0),
            Self::round(e0 + e1),
        ]
    }
    fn halve(&mut self) {
        self.0[2] = (self.0[2] + self.0[3]) >> 3;
        self.0[1] = (self.0[1] - self.0[2]) >> 1;
        self.0[3] >>= 2;
    }
    fn double(&mut self) {
        self.0[1] = 2 * self.0[1] + self.0[2];
        self.0[3] <<= 2;
        self.0[2] = (self.0[2] << 3) - self.0[3];
    }
    fn step(&mut self) {
        self.0[0] += self.0[1];
        let e2 = self.0[2];
        self.0[1] += e2;
        self.0[2] += e2 - self.0[3];
        self.0[3] = e2;
    }
}

/// Fix the step size after a step.
fn adjust(x: &mut Basis64, y: &mut Basis64, steps: &mut u32, limit: i64) {
    if x.error().max(y.error()) > limit {
        *steps <<= 1;
        x.halve();
        y.halve();
    }
    while *steps & 1 == 0 && *steps != 0 && x.parent_error().max(y.parent_error()) <= limit {
        x.double();
        y.double();
        *steps >>= 1;
    }
}

fn flatten64(p: [Point; 4], points: &mut Vec<Point>) {
    let (mut xh, mut yh) = (Basis64::new(p.map(|p| p.0)), Basis64::new(p.map(|p| p.1)));
    let (mut high, mut low) = (1u32, 0u32);
    while xh.error().max(yh.error()) > HIGH {
        high <<= 1;
        xh.halve();
        yh.halve();
    }
    let (mut xl, mut yl) = (Basis64::default(), Basis64::default());
    loop {
        if low == 0 {
            xl = Basis64::new(xh.control());
            yl = Basis64::new(yh.control());
            low = 1;
            while xl.error().max(yl.error()) > LOW {
                low <<= 1;
                xl.halve();
                yl.halve();
            }
            high -= 1;
            if high != 0 {
                xh.step();
                yh.step();
                adjust(&mut xh, &mut yh, &mut high, HIGH);
            }
        }
        xl.step();
        yl.step();
        points.push((Basis64::round(xl.0[0]), Basis64::round(yl.0[0])));
        low -= 1;
        if low == 0 && high == 0 {
            return;
        }
        if low != 0 {
            adjust(&mut xl, &mut yl, &mut low, LOW);
        }
    }
}

fn floor_div(a: i64, b: i64) -> i64 {
    a / b - i64::from(a % b != 0 && (a < 0) != (b < 0))
}
fn ceil_div(a: i64, b: i64) -> i64 {
    -floor_div(-a, b)
}

/// Pixels whose centres lie between pairs of crossings, left edge included.
fn fill(to: &mut Bitmap<'_>, polygon: &[Point], color: i32, except: &BTreeSet<Point>) {
    let next = polygon.iter().cycle().skip(1);
    let edges: Vec<(Point, Point)> = polygon
        .iter()
        .zip(next)
        .filter(|(p, q)| p.1 != q.1)
        .map(|(p, q)| if p.1 < q.1 { (*p, *q) } else { (*q, *p) })
        .collect();
    let (Some(top), Some(bottom)) =
        (edges.iter().map(|e| e.0.1).min(), edges.iter().map(|e| e.1.1).max())
    else {
        return;
    };
    let mut crossings = Vec::new();
    for row in ceil_div(top.into(), 16).max(0)..i64::from(to.height) {
        let y = 16 * row;
        if y >= bottom.into() {
            break;
        }
        crossings.clear();
        for ((x0, y0), (x1, y1)) in &edges {
            let (y0, y1) = (i64::from(*y0), i64::from(*y1));
            if y0 <= y && y < y1 {
                let run = y1 - y0;
                let x = i64::from(*x0) * run + i64::from(x1 - x0) * (y - y0);
                crossings.push(ceil_div(x, 16 * run));
            }
        }
        crossings.sort_unstable();
        for pair in crossings.chunks_exact(2) {
            for x in pair[0].max(0)..pair[1].min(to.width.into()) {
                let at = (x as i32, row as i32);
                if !except.contains(&at) {
                    to.set(at.0, at.1, color);
                }
            }
        }
    }
}

/// The lines of the closed polygon, each without its last pixel.
fn stroke(polygon: &[Point], width: i32, height: i32) -> Vec<Point> {
    let mut pixels = Vec::new();
    if polygon.len() > 1 {
        for (p, q) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            if p.0.max(q.0) >= -16
                && p.0.min(q.0) <= 16 * width
                && p.1.max(q.1) >= -16
                && p.1.min(q.1) <= 16 * height
            {
                line(*p, *q, &mut pixels, width, height);
            }
        }
    }
    pixels
}

/// Pixels whose diamond a line meets, except for the one its end is in. A
/// line at 45 degrees can run along the edges of diamonds and counts as moved
/// a little then.
fn line(p: Point, q: Point, pixels: &mut Vec<Point>, width: i32, height: i32) {
    let (px, py) = (i64::from(p.0), i64::from(p.1));
    let (qx, qy) = (i64::from(q.0), i64::from(q.1));
    let (dx, dy) = (qx - px, qy - py);
    if dx == 0 && dy == 0 {
        return;
    }
    let nudge = (dx.abs() == dy.abs()).then_some(if (dx > 0) == (dy > 0) { 2 } else { -2 });
    let (cx, cy) = (floor_div(qx + 8, 16), floor_div(qy + 8, 16));
    let end = (cy - 1..=cy + 1)
        .flat_map(|y| (cx - 1..=cx + 1).map(move |x| (x, y)))
        .find(|(x, y)| in_diamond(qx - 16 * x, qy - 16 * y, nudge));
    let mut test = |x: i64, y: i64| {
        if Some((x, y)) != end && meets(px - 16 * x, py - 16 * y, dx, dy, nudge) {
            pixels.push((x as i32, y as i32));
        }
    };
    let span = |a: i64, b: i64, size: i32| {
        floor_div(a.min(b) - 8, 16).max(-1)..=ceil_div(a.max(b) + 8, 16).min(size.into())
    };
    if dx.abs() >= dy.abs() {
        for x in span(px, qx, width) {
            let y = floor_div(py + floor_div(dy * (16 * x - px), dx), 16);
            (y - 1..=y + 2).for_each(|y| test(x, y));
        }
    } else {
        for y in span(py, qy, height) {
            let x = floor_div(px + floor_div(dx * (16 * y - py), dy), 16);
            (x - 1..=x + 2).for_each(|x| test(x, y));
        }
    }
}

/// Whether a point on the edge of a diamond is inside once its line moved.
fn nudged(x: i64, y: i64, a: i64) -> bool {
    let along = if x != 0 { x.signum() * a } else { a.abs() };
    along + if y != 0 { y.signum() } else { 1 } < 0
}

fn in_diamond(x: i64, y: i64, nudge: Option<i64>) -> bool {
    match (x.abs() + y.abs(), nudge) {
        (..8, _) => true,
        (8, Some(a)) => nudged(x, y, a),
        (8, None) => matches!((x, y), (8, 0) | (0, 8)),
        _ => false,
    }
}

/// Whether the line from (x0, y0) by (dx, dy) meets the diamond at the origin.
fn meets(x0: i64, y0: i64, dx: i64, dy: i64, nudge: Option<i64>) -> bool {
    // Its closest points are the ends and where it crosses an axis.
    let inside = |n: i64, d: i64| {
        let (n, d) = if d < 0 { (-n, -d) } else { (n, d) };
        let (x, y) = (x0 * d + dx * n, y0 * d + dy * n);
        let f = x.abs() + y.abs();
        f < 8 * d || f == 8 * d && nudge.is_some_and(|a| nudged(x, y, a))
    };
    let within = |n: i64, d: i64| if d > 0 { n > 0 && n < d } else { n < 0 && n > d };
    if inside(0, 1)
        || inside(1, 1)
        || dx != 0 && within(-x0, dx) && inside(-x0, dx)
        || dy != 0 && within(-y0, dy) && inside(-y0, dy)
    {
        return true;
    }
    // The two corners that belong to the diamond.
    let on_line = |x: i64, y: i64| {
        dx * (y - y0) == dy * (x - x0)
            && (x0.min(x0 + dx)..=x0.max(x0 + dx)).contains(&x)
            && (y0.min(y0 + dy)..=y0.max(y0 + dy)).contains(&y)
    };
    nudge.is_none() && (on_line(8, 0) || on_line(0, 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(size: i32, area: [i32; 4], brush: Option<i32>, pen: Option<Pen>) -> Vec<String> {
        let mut pixels = vec![0; (size * size * 3) as usize];
        let mut to = Bitmap {
            pixels: &mut pixels,
            width: size,
            height: size,
            stride: size as usize * 3,
            bytes: 3,
        };
        draw(&mut to, area, brush, pen);
        pixels
            .chunks_exact(size as usize * 3)
            .map(|row| {
                row.chunks_exact(3)
                    .map(|p| match p {
                        [0, 0, 0] => '.',
                        [0, 0, 1] => 'o',
                        _ => '#',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_circle_is_symmetric_and_leaves_out_its_right_and_bottom_edges() {
        let pen = Pen { width: 1, inside: false, color: 0xffffff };
        let rows = picture(12, [1, 1, 11, 11], Some(1), Some(pen));
        assert!(rows[0].chars().all(|c| c == '.') && rows[11].chars().all(|c| c == '.'));
        assert!(rows.iter().all(|r| r.starts_with('.') && r.ends_with('.')));
        for (k, row) in rows.iter().enumerate() {
            assert_eq!(*row, row.chars().rev().collect::<String>(), "row {k}");
            assert_eq!(*row, rows[11 - k], "row {k}");
        }
        assert_eq!(&rows[5][1..11], "#oooooooo#");
    }

    #[test]
    fn large_curves_use_the_wide_arithmetic() {
        let mut points = Vec::new();
        assert!(!flatten32([(0, 0), (0, 20000), (20000, 20000), (20000, 0)], &mut points));
        flatten64([(0, 0), (0, 20000), (20000, 20000), (20000, 0)], &mut points);
        assert_eq!(points.last(), Some(&(20000, 0)));
        assert!(points.iter().any(|p| (14990..=15000).contains(&p.1)));
    }

    #[test]
    fn wide_pens_cover_the_brush() {
        let pen = Pen { width: 3, inside: true, color: 0xffffff };
        let rows = picture(16, [2, 2, 14, 14], Some(1), Some(pen));
        assert_eq!(rows[1], ".".repeat(16));
        assert_eq!(&rows[8][2..5], "###");
        assert!(rows[8].contains('o'));
    }
}
