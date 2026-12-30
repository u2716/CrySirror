// SPDX-License-Identifier: MPL-2.0
//! Subtract convex obstacle prisms in the baked surface's local frame.
//! Each replacement retains its parent polygon until its exits are rebuilt.
use super::{Polygon, Surface};
use glam::{DVec3, Vec3};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    /// Convex XZ footprint, either winding, already expanded for the agent.
    pub outline: Vec<Vec3>,
    pub min_y: f32,
    pub max_y: f32,
}

const EPS: f64 = 1e-6;
type Ring = Vec<DVec3>;
type Segment = (Vec3, Vec3);

fn edges<T: Copy>(v: &[T]) -> impl Iterator<Item = (T, T)> + '_ {
    v.iter().copied().zip(v.iter().copied().cycle().skip(1))
}

fn normal(a: DVec3, b: DVec3) -> DVec3 {
    DVec3::new(a.z - b.z, 0., b.x - a.x)
}

// Twice the signed projected area, relative to a nearby origin.
fn area(v: &[DVec3]) -> f64 {
    if v.len() < 3 { return 0.; }
    edges(v).map(|(a, b)| normal(v[0], a).dot(b - v[0])).sum()
}

struct Prism {
    lo: Vec3,
    hi: Vec3,
    // Inward unit normals with a point on each plane.
    planes: Vec<(DVec3, DVec3)>,
}

impl Prism {
    fn new(cut: &Cut) -> Option<Self> {
        if !cut.min_y.is_finite() || !cut.max_y.is_finite() || cut.min_y > cut.max_y
            || cut.outline.iter().any(|p| !p.x.is_finite() || !p.z.is_finite())
        {
            return None;
        }
        let ring: Ring = cut.outline.iter().map(|v| v.with_y(0.).as_dvec3()).collect();
        let signed = area(&ring);
        if signed.abs() <= EPS { return None; }
        let mut lo = cut.outline[0];
        let mut hi = lo;
        let mut planes = Vec::with_capacity(ring.len() + 2);
        for (a, b) in edges(&ring) {
            lo = lo.min(a.as_vec3());
            hi = hi.max(a.as_vec3());
            let Some(n) = normal(a, b).try_normalize() else { continue };
            let inward = n * signed.signum();
            if ring.iter().any(|p| inward.dot(*p - a) < -EPS) { return None; }
            planes.push((inward, a));
        }
        lo.y = cut.min_y;
        hi.y = cut.max_y;
        planes.push((DVec3::Y, lo.as_dvec3()));
        planes.push((DVec3::NEG_Y, hi.as_dvec3()));
        Some(Self { lo, hi, planes })
    }

    fn intersects(&self, p: &Polygon) -> bool {
        p.bounds.0.cmple(self.hi).all() && p.bounds.1.cmpge(self.lo).all()
    }

    /// Peel off the exterior of each half-space. Only the interior passes
    /// to the next plane, so even overlapping cuts never duplicate area.
    /// Commit the pieces only if the final intersection has positive area.
    fn subtract(&self, subject: &[DVec3]) -> Option<Vec<Ring>> {
        let mut current = std::borrow::Cow::Borrowed(subject);
        let mut pieces = Vec::new();
        for &(n, origin) in &self.planes {
            let side = |p: DVec3| {
                let d = n.dot(p - origin);
                if d.abs() <= EPS { 0. } else { d }
            };
            if current.iter().all(|&v| side(v) >= 0.) { continue; }
            if current.iter().all(|&v| side(v) <= 0.) { return None; }
            let (mut inside, mut outside) = (Vec::new(), Vec::new());
            for (a, b) in edges(&current) {
                let (da, db) = (side(a), side(b));
                if da >= 0. { inside.push(a); }
                if da <= 0. { outside.push(a); }
                if da * db < 0. {
                    // Interpolate in 3D, even for a vertical clipping plane.
                    let point = a.lerp(b, da / (da - db));
                    inside.push(point);
                    outside.push(point);
                }
            }
            if area(&outside).abs() > EPS { pieces.push(outside); }
            current = std::borrow::Cow::Owned(inside);
        }
        (area(&current).abs() > EPS).then_some(pieces)
    }
}

fn fragment(vertices: Ring, area_mask: u32) -> Polygon {
    let outline: Vec<_> = vertices.into_iter().map(|p| p.as_vec3()).collect();
    let bounds = outline.iter().fold((outline[0], outline[0]), |(lo, hi), &v| {
        (lo.min(v), hi.max(v))
    });
    let detail = outline[1..].windows(2).map(|pair| [outline[0], pair[0], pair[1]]).collect();
    Polygon { area_mask, bounds, detail, outline, exits: Vec::new() }
}

fn faces(p: &Polygon) -> Vec<Ring> {
    // A level simple floor needs no extra diagonal portals. Otherwise
    // subtract on each original detail triangle so height on either side
    // of a crease, including where the Y slab ends, stays piecewise linear.
    if p.bounds.0.y == p.bounds.1.y && p.detail.len() + 2 == p.outline.len() {
        vec![p.outline.iter().map(|v| v.as_dvec3()).collect()]
    } else {
        p.detail.iter().map(|tri| tri.iter().map(|v| v.as_dvec3()).collect()).collect()
    }
}

fn replace(p: &Polygon, cuts: &[Prism]) -> Option<Vec<Polygon>> {
    if p.detail.is_empty() || !cuts.iter().any(|c| c.intersects(p)) { return None; }
    let mut pieces = faces(p);
    let mut changed = false;
    for cut in cuts.iter().filter(|c| c.intersects(p)) {
        let mut next = Vec::new();
        for piece in pieces {
            if let Some(exterior) = cut.subtract(&piece) {
                changed = true;
                next.extend(exterior);
            } else {
                next.push(piece);
            }
        }
        pieces = next;
        if pieces.is_empty() { break; }
    }
    changed.then(|| pieces.into_iter()
        .filter(|r| area(r).abs() > EPS)
        .map(|r| fragment(r, p.area_mask)).collect())
}

// The common XZ interval, keeping the first segment's direction and
// heights. Original directed exits can connect floors a step apart.
fn overlap((a, b): Segment, (c, d): Segment, same_face: bool) -> Option<Segment> {
    let (a, b, c, d) = (a.as_dvec3(), b.as_dvec3(), c.as_dvec3(), d.as_dvec3());
    let axis = (b - a).with_y(0.);
    let length = axis.length();
    if length <= EPS { return None; }
    let n = normal(a, b) / length;
    // A baked tile or a generated cell run can round the same portal
    // position independently. Only relax collinearity for an existing exit.
    let tolerance = if same_face { EPS } else { 1e-4 };
    if n.dot(c - a).abs() > tolerance || n.dot(d - a).abs() > tolerance { return None; }
    let t = |p: DVec3| axis.dot(p - a) / axis.length_squared();
    let (u, v) = (t(c), t(d));
    let (lo, hi) = (u.min(v).max(0.), u.max(v).min(1.));
    if (hi - lo) * length <= EPS { return None; }
    if same_face && [lo, hi].into_iter().any(|s| {
        (a.lerp(b, s).y - c.lerp(d, (s - u) / (v - u)).y).abs() > 1e-5
    }) {
        return None;
    }
    Some((a.lerp(b, lo).as_vec3(), a.lerp(b, hi).as_vec3()))
}

fn connect_siblings(polys: &mut [Polygon], ids: Range<usize>) {
    for i in ids.clone() {
        for j in i + 1..ids.end {
            let (left, right) = polys.split_at_mut(j);
            let (a, b) = (&mut left[i], &mut right[0]);
            if !a.bounds.0.cmple(b.bounds.1).all() || !b.bounds.0.cmple(a.bounds.1).all() {
                continue;
            }
            for first in edges(&a.outline) {
                for second in edges(&b.outline) {
                    if let Some((l, r)) = overlap(first, second, true) {
                        a.exits.push((j, l, r));
                        b.exits.push((i, r, l));
                    }
                }
            }
        }
    }
}

impl Surface {
    /// An overlapping bounding box alone does not change a polygon. Use the
    /// same detail triangles and positive area rule as the actual subtraction.
    pub(crate) fn intersects_cut(&self, cut: &Cut) -> bool {
        let Some(prism) = Prism::new(cut) else { return false };
        self.polygons.iter().any(|p| {
            !p.detail.is_empty() && prism.intersects(p)
                && faces(p).iter().any(|face| prism.subtract(face).is_some())
        })
    }

    /// Return a new surface only when a cut removes walkable area. Reapply
    /// the current set to the original when obstacles move or disappear.
    pub fn carved(&self, cuts: &[Cut]) -> Option<Self> {
        let cuts: Vec<_> = cuts.iter().filter_map(Prism::new).collect();
        if cuts.is_empty() { return None; }
        let mut changed = Vec::new();
        for (id, p) in self.polygons.iter().enumerate() {
            if let Some(parts) = replace(p, &cuts) { changed.push((id, parts)); }
        }
        if changed.is_empty() { return None; }
        let mut changed = changed.into_iter().peekable();
        let mut groups = Vec::with_capacity(self.polygons.len());
        let mut polygons = Vec::with_capacity(self.polygons.len());
        for (id, p) in self.polygons.iter().enumerate() {
            let first = polygons.len();
            let split = changed.peek().is_some_and(|(i, _)| *i == id);
            if split {
                polygons.extend(changed.next().unwrap().1);
                let end = polygons.len();
                connect_siblings(&mut polygons, first..end);
            } else {
                polygons.push(Polygon {
                    area_mask: p.area_mask, bounds: p.bounds,
                    outline: p.outline.clone(), detail: p.detail.clone(),
                    exits: Vec::with_capacity(p.exits.len()),
                });
            }
            groups.push((first..polygons.len(), split));
        }
        // Never infer a connection between different original faces.
        // Intersect each directed portal with both surviving boundaries.
        for (id, p) in self.polygons.iter().enumerate() {
            let (from, src_split) = &groups[id];
            for &(other, l, r) in &p.exits {
                let (to, dst_split) = &groups[other];
                for i in from.clone() {
                    let mut gate = (l, r);
                    if *src_split {
                        let Some(s) = edges(&polygons[i].outline).find_map(|e| overlap(gate, e, false)) else { continue };
                        gate = s;
                    }
                    for j in to.clone() {
                        let span = if *dst_split {
                            edges(&polygons[j].outline).find_map(|e| overlap(gate, e, false))
                        } else { Some(gate) };
                        if let Some((a, b)) = span { polygons[i].exits.push((j, a, b)); }
                    }
                }
            }
        }
        Some(Self { polygons })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, z: f32, w: f32, h: f32) -> Cut {
        Cut {
            outline: vec![
                Vec3::new(x, 0., z), Vec3::new(x + w, 0., z),
                Vec3::new(x + w, 0., z + h), Vec3::new(x, 0., z + h),
            ],
            min_y: -1.,
            max_y: 1.,
        }
    }

    fn floor(x: f32, size: f32, mask: u32) -> Polygon {
        fragment(rect(x, 0., size, size).outline.iter().map(|p| p.as_dvec3()).collect(), mask)
    }

    fn projected_area(s: &Surface, mask: u32) -> f64 {
        s.polygons.iter().filter(|p| p.area_mask == mask).flat_map(|p| &p.detail)
            .map(|t| area(&t.map(|p| p.as_dvec3())).abs() * 0.5).sum()
    }

    #[test]
    fn carve_detour_blocks_raycast_and_repeated_cuts_are_idempotent() {
        let base = Surface { polygons: vec![floor(0., 10., 8)] };
        let cut = rect(4., 4., 2., 2.);
        let mut reverse = cut.clone();
        reverse.outline.reverse();
        let s = base.carved(&[cut.clone(), reverse.clone()]).unwrap();
        assert!(s.carved(&[reverse]).is_none());
        assert_eq!(s.triangulation(), base.carved(&[cut]).unwrap().triangulation());
        assert_eq!(projected_area(&s, 8), 96.);
        assert!(s.triangulation().2.iter().all(|&index| index == 3));
        assert!(s.sample(Vec3::new(5., 0., 5.), 0.9, 8).is_none());
        let a = Vec3::new(1., 0., 5.);
        let b = Vec3::new(9., 0., 5.);
        let start = s.sample_polygon(a, 0.01, 8).unwrap().0;
        let (_, hit, normal) = s.walk(start, a, b, 8, 32);
        assert_eq!(normal, Some(Vec3::NEG_X));
        assert!(hit.abs_diff_eq(Vec3::new(4., 0., 5.), 1e-5));
        let (route, complete) = s.corners(a, b, 0.01, 8).unwrap();
        assert!(complete && route.iter().any(|v| (v.z - 5.).abs() >= 1.), "{route:?}");
        assert!(s.path(b, a, 0.01).is_some());
        assert!(s.corners(a, b, 0.01, 1).is_none());
    }

    #[test]
    fn carve_wall_separates_islands_and_removal_restores_the_source() {
        let base = Surface { polygons: vec![floor(0., 10., 1)] };
        let (a, b) = (Vec3::new(2., 0., 3.), Vec3::new(8., 0., 3.));
        let s = base.carved(&[rect(4., -1., 2., 12.)]).unwrap();
        assert!(s.path(a, b, 0.01).is_none());
        assert!(!s.corners(a, b, 0.01, 1).unwrap().1);
        assert!(base.carved(&[]).is_none());
        assert!(base.carved(&[rect(10., 2., 1., 2.)]).is_none());
        assert_eq!(base.path(a, b, 0.01).unwrap(), [a, b]);
        let all = base.carved(&[rect(-1., -1., 12., 12.)]).unwrap();
        assert_eq!(all.polygon_count(), 0);
        assert!(all.sample(a, 10., 1).is_none());
    }

    #[test]
    fn carve_preserves_directed_partial_portals_and_unchanged_islands() {
        let mut base = Surface { polygons: vec![floor(0., 4., 1), floor(4., 4., 2), floor(8., 4., 4)] };
        base.polygons[0].exits.push((1, Vec3::new(4., 0., 1.), Vec3::new(4., 0., 3.)));
        let s = base.carved(&[rect(3., 1.75, 2., 0.5)]).unwrap();
        let a = Vec3::new(1., 0., 1.5);
        let b = Vec3::new(7., 0., 1.5);
        assert!(s.path(a, b, 0.01).is_some());
        assert!(s.path(b, a, 0.01).is_none());
        assert!(s.path(a, Vec3::new(9., 0., 1.5), 0.01).is_none());
        let start = s.sample_polygon(a, 0.01, 1).unwrap().0;
        let (_, point, hit) = s.walk_masked(start, a, b, 1, 32);
        assert_eq!(point.x, 4.);
        assert_eq!(hit, Some((Vec3::NEG_X, 2)));
        assert!(s.walk(start, a, b, 3, 32).2.is_none());
        let (_, p, wall) = s.walk(start, a.with_z(0.5), b.with_z(0.5), 3, 32);
        assert_eq!((p.x, wall), (4., Some(Vec3::NEG_X)));
        let through = Vec3::new(2., 0., 2.);
        let start = s.sample_polygon(through, 0.01, 1).unwrap().0;
        let (_, p, wall) = s.walk(start, through, through + Vec3::X * 4., 3, 32);
        assert_eq!((p.x, wall), (3., Some(Vec3::NEG_X)));
    }

    #[test]
    fn carve_height_slab_follows_detail_crease_without_cutting_upper_storey() {
        // Two sloping triangles describe y=max(x,z). A horizontal slab
        // intersects the lower sheet in an L, not its entire footprint.
        let ramp = fragment(vec![
            DVec3::ZERO, DVec3::new(4., 4., 0.),
            DVec3::splat(4.), DVec3::new(0., 4., 4.),
        ], 2);
        let top = fragment(rect(0., 0., 4., 4.).outline.iter()
            .map(|v| v.with_y(6.).as_dvec3()).collect(), 4);
        let base = Surface { polygons: vec![ramp, top] };
        let footprint = rect(-1., -1., 6., 6.);
        let cut = Cut { min_y: 1.5, max_y: 2.5, ..footprint.clone() };
        let s = base.carved(&[cut]).unwrap();
        assert_eq!(projected_area(&s, 2), 12.);
        assert_eq!(projected_area(&s, 4), 16.);
        assert!(s.sample(Vec3::new(2., 2., 1.), 0.1, 2).is_none());
        for p in [Vec3::new(1., 1., 0.25), Vec3::new(1., 3., 3.), Vec3::new(2., 6., 1.)] {
            let hit = s.sample(p, 0.01, !0).unwrap();
            assert!(p.abs_diff_eq(hit.point, 1e-5));
        }
        assert!(base.carved(&[Cut { min_y: 4.1, max_y: 5.9, ..footprint }]).is_none());
    }
}
