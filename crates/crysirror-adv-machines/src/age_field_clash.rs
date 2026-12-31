// SPDX-License-Identifier: MPL-2.0
//! SYS4415 AGERC.DLL (ZERO), RVAs 1610 and 1650. The movement segment
//! persists between calls. Only a direct crossing shortens it.
use super::Wall;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

type Point = [i32; 2];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Character {
    from: Point,
    to: Point,
    radius: i32,
}

fn delta(a: Point, b: Point) -> Point {
    [a[0].wrapping_sub(b[0]), a[1].wrapping_sub(b[1])]
}

fn dot(a: Point, b: Point) -> i32 {
    a[0].wrapping_mul(b[0])
        .wrapping_add(a[1].wrapping_mul(b[1]))
}

fn cross(a: Point, b: Point) -> i32 {
    a[0].wrapping_mul(b[1])
        .wrapping_sub(a[1].wrapping_mul(b[0]))
}

// 45e0 compares the two signed products, without subtracting them. Points
// on the line are on the negative side, so endpoint order matters.
fn positive(a: Point, b: Point, p: Point) -> bool {
    let [dx, dy] = delta(b, a);
    let [px, py] = delta(p, a);
    dx.wrapping_mul(py) > dy.wrapping_mul(px)
}

pub(super) fn crosses(a: Point, b: Point, c: Point, d: Point) -> bool {
    positive(a, b, c) != positive(a, b, d) && positive(c, d, a) != positive(c, d, b)
}

// 1815..18ed. The dot products are integer operations *before* the conversion
// to single precision. Round after each operation and truncate before testing
// the squared distance. Equality at either end still uses the projected point.
fn nearest(a: Point, b: Point, edge: Point, to: Point) -> (Point, bool) {
    let length2 = dot(edge, edge) as f32;
    let projection = dot(delta(a, to), edge) as f32;
    if -projection < 0.0 {
        return (a, true);
    }
    if length2 < -projection {
        return (b, true);
    }
    let ratio = projection / length2;
    let project = |i: usize| {
        let value = a[i] as f32 - edge[i] as f32 * ratio;
        // _ftol2 uses cvttsd2si, including its indefinite result on overflow.
        if value.is_finite() && value < 2147483648.0 {
            value as i32
        } else {
            i32::MIN
        }
    };
    ([project(0), project(1)], false)
}

impl Character {
    pub(super) fn set(&mut self, cells: &[i32]) -> Result<i32> {
        ensure!(cells.len() >= 5, "short AGERC character parameters");
        self.from = [cells[0], cells[1]];
        self.to = [cells[2], cells[3]];
        self.radius = cells[4];
        Ok(0)
    }

    fn reaches(&self, bounds: [i32; 4]) -> bool {
        (0..2).all(|i| {
            let [a, b] = [self.from[i], self.to[i]];
            (a.wrapping_add(self.radius) >= bounds[i] || b.wrapping_add(self.radius) >= bounds[i])
                && (a.wrapping_sub(self.radius) <= bounds[i + 2]
                    || b.wrapping_sub(self.radius) <= bounds[i + 2])
        })
    }

    pub(super) fn find(&mut self, cells: &mut [i32], walls: &[Wall<'_>]) -> Result<i32> {
        let first = usize::try_from(*cells.first().context("missing AGERC wall index")?)
            .context("negative AGERC wall index")?;
        let movement = delta(self.to, self.from);
        let radius2 = self.radius.wrapping_mul(self.radius);
        for (index, wall) in walls.iter().enumerate().skip(first) {
            if wall.cr != 1 || !self.reaches(wall.bounds) {
                continue;
            }
            let start = usize::try_from(*cells.get(1).context("missing AGERC edge index")?)
                .context("negative AGERC edge index")?;
            ensure!(
                wall.points.len() == wall.x.len() && wall.x.len() == wall.y.len(),
                "inconsistent AGERC wall coordinates"
            );
            // 1731 reloads the starting edge for *every* wall. No implicit
            // closing segment. Only the crossing predicate uses InitRect's
            // interleaved copy. Arithmetic reads the live X and Y arrays.
            for (j, pair) in wall.points.windows(2).enumerate().skip(start) {
                let a = [wall.x[j], wall.y[j]];
                let b = [wall.x[j + 1], wall.y[j + 1]];
                let edge = delta(b, a);
                let divisor = cross(movement, edge);
                if divisor == 0 {
                    continue;
                }
                let crossing = crosses(self.from, self.to, pair[0], pair[1]);
                let (point, endpoint) = if crossing {
                    // 196d: signed integer division of each displacement
                    // separately, *then* add the origin. Do not round t first.
                    let numerator = cross(delta(a, self.from), edge);
                    let contact = |i: usize| -> Result<i32> {
                        let step = movement[i]
                            .wrapping_mul(numerator)
                            .checked_div(divisor)
                            .context("AGERC contact division overflow")?;
                        Ok(self.from[i].wrapping_add(step))
                    };
                    ([contact(0)?, contact(1)?], false)
                } else {
                    let (point, endpoint) = nearest(a, b, edge, self.to);
                    let distance = delta(point, self.to);
                    if dot(distance, distance) > radius2 {
                        continue;
                    }
                    (point, endpoint)
                };
                ensure!(cells.len() >= 7, "short AGERC collision result");
                if crossing {
                    self.to = point;
                }
                cells[..7].copy_from_slice(&[
                    index as i32,
                    j as i32,
                    point[0],
                    point[1],
                    self.to[0],
                    self.to[1],
                    i32::from(endpoint),
                ]);
                return Ok(1);
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertical(x: i32) -> Wall<'static> {
        match x {
            2 => Wall {
                x: &[2, 2],
                y: &[-8, 12],
                points: &[[2, -8], [2, 12]],
                bounds: [2, -8, 2, 12],
                cr: 1,
            },
            6 => Wall {
                x: &[6, 6],
                y: &[-8, 12],
                points: &[[6, -8], [6, 12]],
                bounds: [6, -8, 6, 12],
                cr: 1,
            },
            _ => unreachable!(),
        }
    }

    #[test]
    fn crossing_truncates_displacement_and_clips_the_next_search() -> Result<()> {
        let mut c = Character::default();
        assert_eq!(c.set(&[10, 8, 0, 0, 0])?, 0);
        let mut cells = [0, 0, -1, -1, -1, -1, -1, 42];
        assert_eq!(c.find(&mut cells, &[vertical(6)])?, 1);
        // 8 + trunc(-3.2) = 5, not trunc(4.8).
        assert_eq!(cells, [0, 0, 6, 5, 6, 5, 0, 42]);
        let previous = cells;
        assert_eq!(c.find(&mut cells, &[vertical(2)])?, 0);
        assert_eq!(cells, previous);
        Ok(())
    }

    #[test]
    fn wall_order_and_edge_start_apply_across_walls() -> Result<()> {
        let mut c = Character::default();
        c.set(&[0, 1, 10, 1, 0])?;
        let mut cells = [0; 8];
        // First by table order, not the closest along the path.
        assert_eq!(c.find(&mut cells, &[vertical(6), vertical(2)])?, 1);
        assert_eq!(cells[2], 6);
        let later = Wall {
            x: &[2, 2, 6, 6],
            y: &[-8, 12, 12, -8],
            points: &[[2, -8], [2, 12], [6, 12], [6, -8]],
            bounds: [2, -8, 6, 12],
            cr: 1,
        };
        c.set(&[0, 1, 10, 1, 0])?;
        cells[1] = 1;
        assert_eq!(c.find(&mut cells, &[vertical(2), later])?, 1);
        assert_eq!(cells, [1, 2, 6, 1, 6, 1, 0, 0]);
        Ok(())
    }

    #[test]
    fn radius_contact_preserves_end_and_uses_strict_projection_limits() -> Result<()> {
        let walls = [Wall {
            x: &[0, 22],
            y: &[0, 0],
            points: &[[0, 0], [22, 0]],
            bounds: [0, 0, 22, 0],
            cr: 1,
        }];
        for (x, radius, projected, endpoint) in [
            (-1, 3, 0, 1),
            (0, 2, 0, 0),
            (22, 2, 22, 0),
            (23, 3, 22, 1),
            // Single precision (13/22)*22 rounds down to 12.999999.
            (13, 3, 12, 0),
        ] {
            let mut c = Character::default();
            c.set(&[x, 6, x, 2, radius])?;
            let mut cells = [0; 8];
            assert_eq!(c.find(&mut cells, &walls)?, 1);
            assert_eq!(cells, [0, 0, projected, 0, x, 2, endpoint, 0]);
            assert_eq!(c.to, [x, 2]);
        }
        Ok(())
    }

    #[test]
    fn disabled_parallel_and_implicit_closing_edges_are_skipped() -> Result<()> {
        let mut c = Character::default();
        c.set(&[0, 1, 10, 1, 1])?;
        let mut disabled = vertical(6);
        disabled.cr = 2;
        let open = Wall {
            x: &[2, 12, 12],
            y: &[0, 0, 12],
            points: &[[2, 0], [12, 0], [12, 12]],
            bounds: [2, 0, 12, 12],
            cr: 1,
        };
        let mut cells = [0, 0, 9, 9, 9, 9, 9, 9];
        assert_eq!(c.find(&mut cells, &[disabled, open])?, 0);
        assert_eq!(cells, [0, 0, 9, 9, 9, 9, 9, 9]);
        Ok(())
    }

    #[test]
    fn cached_crossing_and_live_intersection_use_distinct_tables() -> Result<()> {
        let mut c = Character::default();
        c.set(&[0, 1, 4, 1, 0])?;
        let mut cached = vertical(2);
        cached.x = &[6, 6];
        let mut cells = [1, 0, 0, 0, 0, 0, 0];
        assert_eq!(c.find(&mut cells, &[vertical(2), cached])?, 1);
        assert_eq!(cells, [1, 0, 6, 1, 6, 1, 0]);
        Ok(())
    }

    #[test]
    fn invalid_buffers_fail_before_mutation() -> Result<()> {
        let mut c = Character::default();
        c.set(&[0, 1, 10, 1, 0])?;
        assert!(c.set(&[1, 2, 3, 4]).is_err());
        let mut short = [0, 0, 7, 8];
        assert!(c.find(&mut short, &[vertical(2)]).is_err());
        assert_eq!(short, [0, 0, 7, 8]);
        assert_eq!(c.to, [10, 1]);
        assert!(c.find(&mut [-1, 0], &[vertical(2)]).is_err());
        assert!(c.find(&mut [0, -1], &[vertical(2)]).is_err());
        assert_eq!(c.find(&mut [1], &[vertical(2)])?, 0);
        Ok(())
    }
}
