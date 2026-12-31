// SPDX-License-Identifier: MPL-2.0
//! SYS4443 42f530/42f720/42f9a0/42fb60 use GDI winding regions. A hit
//! requires a shared integer pixel, even for tangent or degenerate shapes.
use super::*;

#[cfg(test)]
#[path = "age_geometry_tests.rs"]
mod tests;

pub(super) fn step(script: &Script, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
    // The normal instruction decoder has resolved references. Read both
    // shapes before writing the result, which can alias an input cell.
    let out = script.key(a[0], false)?;
    // SYS4443 vm_operand_fetch (41b2a0) truncates float pointers. The
    // DISPOSE point tests also read float locals directly.
    let n = |i: usize| -> Result<i32> {
        let v = script.float(s, a[i])?.trunc();
        Ok(if (i32::MIN as f64..=i32::MAX as f64).contains(&v) {
            v as i32
        } else {
            i32::MIN
        })
    };
    let base = |i: usize, len: u32| -> Result<u32> {
        let Arg(kind, index) = a[i];
        let start = script.key(a[i], false)?;
        let end = index
            .checked_add(len.saturating_sub(1))
            .context("AGE region cell overflow")?;
        script.key(Arg(kind, end), false)?;
        Ok(start)
    };
    let cell = |k: u32, offset: i32| s.ints.get(&k).copied().unwrap_or(0).wrapping_add(offset);
    let ellipse = |i: usize| -> Result<[i32; 4]> {
        let k = base(i, 4)?;
        let (dx, dy) = (n(i + 1)?, n(i + 2)?);
        Ok([
            cell(k, dx),
            cell(k + 1, dx),
            cell(k + 2, dy),
            cell(k + 3, dy),
        ])
    };
    let polygon = |i: usize| -> Result<Region> {
        let count = n(i + 2)?;
        ensure!(
            (0..=262_144).contains(&count),
            "invalid AGE polygon point count {count}"
        );
        let count = count as u32;
        let (xs, ys) = (base(i, count)?, base(i + 1, count)?);
        let (dx, dy) = (n(i + 3)?, n(i + 4)?);
        if count < 2 {
            eprintln!("AGE {op:#x}: 多角形リージョン作成に失敗しました．");
        }
        Ok(Region(
            (0..count)
                .map(|j| {
                    [
                        i64::from(cell(xs + j, dx)) * 16,
                        i64::from(cell(ys + j, dy)) * 16,
                    ]
                })
                .collect(),
        ))
    };
    let hit = match op {
        0x2ef => polygon(1)?.overlap(&polygon(6)?)?,
        0x2f0 => {
            let rect = ellipse(1)?;
            let poly = polygon(4)?;
            Region::ellipse(rect).overlap(&poly)?
        }
        0x2f1 => {
            let (r, t) = (ellipse(1)?, ellipse(4)?);
            Region::ellipse(r).overlap(&Region::ellipse(t))?
        }
        0x2f2 => {
            let (x, y, r) = (n(1)?, n(2)?, ellipse(3)?);
            Region::ellipse(r).contains(i64::from(x), i64::from(y))
        }
        _ => unreachable!(),
    };
    s.put(out, i32::from(hit))?;
    Ok(Output::Continue)
}

// Widen the 28.4 coordinates before scaling. Even integer polygons retain
// their full signed 32-bit range, including after a wrapping script offset.
type Point = [i64; 2];
struct Region(Vec<Point>);

fn pixel(v: i64) -> i64 {
    (v + 15) >> 4
}

impl Region {
    fn ellipse([l, r, t, b]: [i32; 4]) -> Self {
        if [l, r, t, b]
            .into_iter()
            .any(|x| !(-(1 << 27)..(1 << 27)).contains(&x))
        {
            eprintln!("AGE: 楕円形リージョン作成に失敗しました．");
            return Self(Vec::new());
        }
        // GDI normalizes twice. The second normalization matters for
        // rectangles with a width or height of zero or one.
        let axis = |a: i32, b: i32| {
            let low = i64::from(a.min(b)) * 16 - 4;
            let high = i64::from(a.max(b)) * 16 - 28;
            ((low + high) / 2, (high - low).abs() / 2)
        };
        let (x, rx) = axis(l, r);
        let (y, ry) = axis(t, b);
        // At 1024 px per quarter Windows switches to a two-stage 36.28
        // flattener. The widened single-stage path is approximate there.
        if rx.max(ry) >= 0x4000 {
            static LARGE: std::sync::Once = std::sync::Once::new();
            LARGE.call_once(|| eprintln!("AGE: approximate GDI large ellipse subdivision"));
        }
        let k = 4.0 * (std::f64::consts::SQRT_2 - 1.0) / 3.0;
        let h = (rx as f64 * k).ceil() as i64;
        let v = (ry as f64 * k).floor() as i64;
        let (left, right, top, bottom) = (x - rx, x + rx, y - ry, y + ry);
        let mut points = Vec::with_capacity(8);
        for quarter in [
            [[right, y], [right, y - v], [x + h, top], [x, top]],
            [[x, top], [x - h, top], [left, y - v], [left, y]],
            [[left, y], [left, y + v], [x - h, bottom], [x, bottom]],
            [[x, bottom], [x + h, bottom], [right, y + v], [right, y]],
        ] {
            flatten(quarter, &mut points);
        }
        Self(points)
    }

    // Each directed edge is active on [top, bottom). Round its exact
    // crossing up to the first integer pixel on or to its right.
    fn crossings(&self, y: i64) -> impl Iterator<Item = (i64, i32)> + '_ {
        let row = y * 16;
        self.0
            .iter()
            .zip(self.0.iter().cycle().skip(1))
            .filter_map(move |(&a, &b)| {
                let ([x0, y0], [x1, y1], sign) = if a[1] < b[1] { (a, b, 1) } else { (b, a, -1) };
                if row < y0 || row >= y1 {
                    return None;
                }
                let dy = i128::from(y1 - y0);
                let numerator = i128::from(x0) * dy + i128::from(x1 - x0) * i128::from(row - y0);
                Some(((-(-numerator).div_euclid(16 * dy)) as i64, sign))
            })
    }

    fn contains(&self, x: i64, y: i64) -> bool {
        self.crossings(y)
            .filter(|&(at, _)| at <= x)
            .map(|(_, sign)| sign)
            .sum::<i32>()
            != 0
    }

    fn bounds(&self) -> [i64; 4] {
        let [x, y] = self.0[0];
        self.0
            .iter()
            .fold([x, x, y, y], |[l, r, t, b], &[x, y]| {
                [l.min(x), r.max(x), t.min(y), b.max(y)]
            })
            .map(pixel)
    }

    fn overlap(&self, other: &Self) -> Result<bool> {
        if self.0.len() < 3 || other.0.len() < 3 {
            return Ok(false);
        }
        let [l, r, t, b] = self.bounds();
        let [ll, rr, tt, bb] = other.bounds();
        let (top, bottom) = (t.max(tt), b.min(bb));
        if l.max(ll) >= r.min(rr) || top >= bottom {
            return Ok(false);
        }
        // Only visit common rows. No bitmap allocation keyed by script
        // coordinates and no clipping against the current display.
        ensure!(
            bottom - top <= 1 << 24,
            "AGE region exceeds shared row limit"
        );
        let mut budget = 1usize << 27;
        let mut events = Vec::new();
        for y in top..bottom {
            budget = budget
                .checked_sub(self.0.len() + other.0.len())
                .context("AGE region edge budget")?;
            events.clear();
            events.extend(self.crossings(y).map(|(x, d)| (x, d, 0)));
            events.extend(other.crossings(y).map(|(x, d)| (x, 0, d)));
            events.sort_unstable_by_key(|e| e.0);
            let (mut a, mut b, mut prev) = (0, 0, 0);
            for &(x, da, db) in &events {
                // Edges coincident at this pixel take effect together.
                if x > prev && a != 0 && b != 0 {
                    return Ok(true);
                }
                a += da;
                b += db;
                prev = x;
            }
        }
        Ok(false)
    }
}

// GDI's adaptive cubic forward differences. e1 is the displacement to the
// next point, e2 and e3 the second derivatives at that point and this one.
#[derive(Clone, Copy)]
struct Basis {
    e0: i64,
    e1: i64,
    e2: i64,
    e3: i64,
}
impl Basis {
    fn new([a, b, c, d]: [i64; 4]) -> Self {
        Self {
            e0: a << 10,
            e1: (d - a) << 10,
            e2: 6 * (b - 2 * c + d) << 10,
            e3: 6 * (a - 2 * b + c) << 10,
        }
    }
    fn error(&self) -> i64 {
        self.e2.abs().max(self.e3.abs())
    }
    fn advance(&mut self) -> i64 {
        self.e0 += self.e1;
        self.e1 += self.e2;
        (self.e2, self.e3) = (2 * self.e2 - self.e3, self.e2);
        (self.e0 + 0x1000) >> 13
    }
}

fn flatten(points: [Point; 4], out: &mut Vec<Point>) {
    let mut axes = [0, 1].map(|i| Basis::new(points.map(|p| p[i])));
    let mut shift = 0;
    let mut steps = 1;
    // Lazy halving in 18.14 preserves low bits through initialization.
    while axes.iter().any(|a| a.error() > (0xffc0_i64 << shift)) {
        shift += 2;
        steps *= 2;
        for a in &mut axes {
            a.e2 = (a.e2 + a.e3) >> 1;
            a.e1 = (a.e1 - (a.e2 >> shift)) >> 1;
        }
    }
    for a in &mut axes {
        a.e0 <<= 3;
        a.e1 <<= 3;
        a.e2 = (a.e2 << 3) >> shift;
        a.e3 = (a.e3 << 3) >> shift;
    }
    loop {
        out.push([axes[0].advance(), axes[1].advance()]);
        steps -= 1;
        if steps == 0 {
            break;
        }
        if axes.iter().any(|a| a.error() > 0x7fe00) {
            for a in &mut axes {
                a.e2 = (a.e2 + a.e3) >> 3;
                a.e3 >>= 2;
                a.e1 = (a.e1 - a.e2) >> 1;
            }
            steps *= 2;
        }
        while steps % 2 == 0
            && axes
                .iter()
                .all(|a| a.e3.abs().max((2 * a.e2 - a.e3).abs()) <= 0x1ff80)
        {
            for a in &mut axes {
                a.e1 = 2 * a.e1 + a.e2;
                a.e2 = (2 * a.e2 - a.e3) << 2;
                a.e3 <<= 2;
            }
            steps /= 2;
        }
    }
}
