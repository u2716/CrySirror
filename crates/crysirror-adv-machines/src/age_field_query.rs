// SPDX-License-Identifier: MPL-2.0
//! SYS4415 AGERC.DLL field queries (戦女神ZERO).
use super::{Polygon, clash::crosses};
use anyhow::{Context, Result};

type Point = [i32; 2];

fn contains(p: &Polygon<'_>, point: Point) -> bool {
    let [left, top, right, bottom] = p.bounds;
    let [x, y] = point;
    if x < left || x > right || y < top || y > bottom {
        return false;
    }
    // 100046D0..1000477C closes the polygon last -> first and counts
    // crossings of the finite segment from the query to (-1,-1).
    let Some(mut previous) = p.points.last().copied() else {
        return false;
    };
    let mut odd = false;
    for &next in p.points {
        odd ^= crosses(point, [-1, -1], previous, next);
        previous = next;
    }
    odd
}

fn first(cells: &[i32], polygons: &[Polygon<'_>]) -> Result<Option<usize>> {
    let point: Point = cells
        .first_chunk()
        .copied()
        .context("AGERC field query requires x,y")?;
    Ok(polygons.iter().position(|p| contains(p, point)))
}

// 10001A50..10001ACC and 10001AD0..10001B47: both return the first
// match, including a zero land value or event slot zero.
pub(super) fn get_land(cells: &[i32], polygons: &[Polygon<'_>]) -> Result<i32> {
    Ok(first(cells, polygons)?.map_or(0, |i| polygons[i].index))
}

pub(super) fn get_ev(cells: &[i32], polygons: &[Polygon<'_>]) -> Result<i32> {
    Ok(i32::try_from(first(cells, polygons)?.unwrap_or_default())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    const BOX: [Point; 4] = [[0, 0], [4, 0], [4, 4], [0, 4]];
    fn area(points: &[Point], index: i32) -> Polygon<'_> {
        Polygon {
            points,
            bounds: [0, 0, 4, 4],
            index,
        }
    }

    #[test]
    fn land_uses_table_value_and_event_uses_first_slot_even_if_zero() -> Result<()> {
        let cutout = [[0, 0], [4, 0], [4, 2], [2, 2], [2, 4], [0, 4]];
        let polygons = [area(&cutout, 0), area(&BOX, -17), area(&BOX, 999)];
        assert_eq!(get_land(&[1, 3], &polygons)?, 0);
        assert_eq!(get_ev(&[1, 3], &polygons)?, 0);
        // The first polygon's bounding box contains this point, but its
        // concave outline does not. Both later polygons contain it.
        assert_eq!(get_land(&[3, 3, 99], &polygons)?, -17);
        assert_eq!(get_ev(&[3, 3, 99], &polygons)?, 1);
        assert_eq!(get_ev(&[5, 3], &polygons)?, 0);
        assert_eq!(get_land(&[3, 3], &[])?, 0);
        assert!(get_ev(&[1], &polygons).is_err());
        assert!(get_land(&[], &polygons).is_err());
        Ok(())
    }

    #[test]
    fn closed_bounds_and_strict_side_ties_preserve_vertex_order() -> Result<()> {
        let mut reversed = BOX;
        reversed.reverse();
        let forward = [area(&BOX, 7)];
        let backward = [area(&reversed, 7)];
        for (point, a, b) in [
            ([2, 2], 7, 7),
            ([0, 2], 0, 7),
            ([4, 2], 0, 7),
            ([0, 4], 7, 7),
            ([4, 0], 0, 0),
        ] {
            assert_eq!(get_land(&point, &forward)?, a, "forward {point:?}");
            assert_eq!(get_land(&point, &backward)?, b, "backward {point:?}");
        }
        // Script changes to the input tables don't recompute InitRect's
        // cached bounds inside a query.
        let mut stale = area(&BOX, 9);
        stale.bounds[2] = 1;
        assert_eq!(get_land(&[2, 2], &[stale])?, 0);
        Ok(())
    }

    #[test]
    fn finite_probe_and_signed_low_products_match_the_field_kernel() -> Result<()> {
        let enclosing = Polygon {
            points: &[[-4, -4], [4, -4], [4, 4], [-4, 4]],
            bounds: [-4, -4, 4, 4],
            index: 12,
        };
        assert_eq!(get_land(&[2, 2], &[enclosing])?, 0);
        // 100045E0 compares low signed products, not a widened cross
        // product or a wrapped subtraction of the two products.
        for (n, expected) in [(50_000, 0), (100_000, 12)] {
            let points = [[0, 0], [n, 0], [n, n], [0, n]];
            let square = Polygon {
                points: &points,
                bounds: [0, 0, n, n],
                index: 12,
            };
            assert_eq!(get_land(&[30_000, 10_000], &[square])?, expected);
        }
        assert_eq!(
            get_land(
                &[2, 3],
                &[area(&[], 7), area(&[[2, 3]], 8), area(&[[1, 2], [3, 4]], 9)]
            )?,
            9
        );
        Ok(())
    }
}
