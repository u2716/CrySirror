// SPDX-License-Identifier: MPL-2.0
//! Dynamic local obstruction. Steering does not change path topology.
use super::{Engine, R, Shared, host, on};
use crate::managed::Value as Field;
use crate::native::bind::{
    physics,
    props::{self, P},
    renderer,
};
use crate::native::math::f32_arg;
use crysirror_dotnet::clr::{Runtime, Value};
use glam::{Mat4, Quat, Vec2, Vec3, Vec3Swizzles};

pub(super) mod carving;

const TYPE: &str = "UnityEngine.AI.NavMeshObstacle";

fn vector(e: &Engine, id: i32, key: &str, default: Vec3) -> R<Vec3> {
    Ok(Vec3::from_slice(&props::get_floats(
        e,
        id,
        key,
        &default.to_array(),
    )?))
}

fn extents(e: &Engine, id: i32) -> R<Vec3> {
    vector(e, id, "m_Extents", Vec3::splat(0.5))
}

fn write(e: &Engine, id: i32, half: Vec3) -> R<()> {
    props::update_fields(e, id, |f| {
        props::set_field(f, "m_Extents", Field::Floats(half.to_array().to_vec()));
    })
}

// Win64 A08F00 calls 63DC90 for the Renderer on this GameObject.
// Fitting uses a millimetre grid, independently of the obstacle Transform.
// Without non-empty renderer bounds the native branches A090B6/A09228
// restore the shape's own geometry, even after an explicit size edit.
fn fitted(shape: i32, bounds: Option<(Vec3, Vec3)>) -> R<(Vec3, Vec3)> {
    let capsule = match shape {
        0 => true,
        1 => false,
        _ => return Err(host(format!("unknown NavMeshObstacle shape {shape}"))),
    };
    let Some((center, extent)) = bounds.filter(|(_, extent)| *extent != Vec3::ZERO) else {
        let half = if capsule {
            Vec3::new(0.5, 1., 0.5)
        } else {
            Vec3::splat(0.5)
        };
        return Ok((Vec3::ZERO, half));
    };
    let snap = |v: Vec3| (v / 0.001 + Vec3::splat(0.5)).floor() * 0.001;
    let mut half = snap(extent);
    if capsule {
        let radius = half.x.max(half.z);
        half = snap(Vec3::new(radius, half.y, radius));
    }
    Ok((snap(center), half))
}

fn fit(e: &Engine, vm: &mut Runtime, id: i32, shape: i32) -> R<()> {
    let ty = e.managed_type(vm, "UnityEngine.Renderer")?;
    let mut source = None;
    {
        let w = e.world()?;
        for &component in &w.go(w.owner(id)?)?.components {
            if vm.type_assignable(&w.obj(component)?.ty, &ty)? {
                source = Some(component);
                break;
            }
        }
    }
    let bounds = source
        .map(|r| renderer::local_bounds(e, vm, r))
        .transpose()?;
    let (center, half) = fitted(shape, bounds)?;
    props::update_fields(e, id, |fields| {
        props::set_field(fields, "m_Shape", Field::Int(i64::from(shape)));
        props::set_field(
            fields,
            "m_Center",
            Field::Floats(center.to_array().to_vec()),
        );
        props::set_field(fields, "m_Extents", Field::Floats(half.to_array().to_vec()));
    })
}

fn shape(e: &Engine, id: i32) -> R<i32> {
    Ok(props::get_num(e, id, "m_Shape", 1.)? as i32)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    props::table(
        vm,
        e,
        TYPE,
        &[
            ("center", "m_Center", P::Vec3([0.; 3])),
            ("velocity", "m_Velocity", P::Vec3([0.; 3])),
            ("carving", "m_Carve", P::Bool(false)),
            (
                "carveOnlyStationary",
                "m_CarveOnlyStationary",
                P::Bool(true),
            ),
            ("carvingMoveThreshold", "m_MoveThreshold", P::Float(0.1)),
            (
                "carvingTimeToStationary",
                "m_TimeToStationary",
                P::Float(0.5),
            ),
        ],
    );
    on(vm, e, TYPE, &["get_shape"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::I32(shape(e, id)?)))
    });
    on(vm, e, TYPE, &["set_shape"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let value = a[1].as_i32()?;
        // A0BBE0 only calls FitExtents when the shape changes.
        if value != shape(e, id)? {
            fit(e, vm, id, value)?;
        }
        Ok(None)
    });
    on(vm, e, TYPE, &["FitExtents"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        fit(e, vm, id, shape(e, id)?)?;
        Ok(None)
    });
    // Both Win64 getter pairs (64BEA0/A54910 and 93D7E0/93D710)
    // read the raw half extents at +58/+54. Only get_size doubles them.
    // The height setters 740C40/A0B780 clamp *before* halving.
    for (get, set, height) in [
        ("get_height", "set_height", true),
        ("get_radius", "set_radius", false),
    ] {
        on(vm, e, TYPE, &[get], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let half = extents(e, id)?;
            Ok(Some(Value::F32(if height { half.y } else { half.x })))
        });
        on(vm, e, TYPE, &[set], 1, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let mut half = extents(e, id)?;
            let value = f32_arg(&a[1])?.max(1e-5);
            if height {
                half.y = value * 0.5;
            } else {
                half.x = value;
                half.z = value;
            }
            write(e, id, half)?;
            Ok(None)
        });
    }
    on(
        vm,
        e,
        TYPE,
        &["get_size_Injected", "INTERNAL_get_size"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            e.layouts.put_vec3(vm, &a[1], extents(e, id)? * 2.)?;
            Ok(None)
        },
    );
    on(vm, e, TYPE, &["get_size"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(e.layouts.new_vec3(vm, extents(e, id)? * 2.)?))
    });
    on(
        vm,
        e,
        TYPE,
        &["set_size_Injected", "INTERNAL_set_size", "set_size"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            write(e, id, e.layouts.vec3(vm, &a[1])? * 0.5)?;
            Ok(None)
        },
    );
}

#[derive(Clone, Copy)]
pub(super) struct Obstacle {
    center: Vec3,
    axes: [Vec3; 3],
    velocity: Vec3,
    radius: f32,
}

pub(super) fn capture(e: &Engine, moving: bool, delta: f32) -> R<Vec<Obstacle>> {
    let mut cuts = Vec::new();
    let ids = e.world()?.component_ids(208).to_vec();
    let mut result = Vec::new();
    for id in ids {
        let (transform, body) = {
            let w = e.world()?;
            let crate::native::world::Kind::Component(c) = &w.obj(id)?.kind else {
                continue;
            };
            if !c.enabled
                || !w.active_in_hierarchy(c.go)
                || w.go(c.go)?.scene == crate::native::loader::ASSET_SCENE
            {
                continue;
            }
            let body = w
                .go(c.go)?
                .components
                .iter()
                .copied()
                .find(|&n| w.obj(n).is_ok_and(|o| o.class == 54));
            (w.world_matrix(w.transform_of(c.go)?)?, body)
        };
        let settings = carving::settings(e, id)?;
        if !moving && settings.is_none() {
            continue;
        }
        let mut velocity = vector(e, id, "m_Velocity", Vec3::ZERO)?;
        if let Some(body) = body
            && let Some(v) = physics::body::simulated_velocity(e, body)?
        {
            velocity = v;
        }
        let capsule = shape(e, id)? == 0;
        let center = vector(e, id, "m_Center", Vec3::ZERO)?;
        if let Some(o) = Obstacle::new(transform, center, extents(e, id)?, capsule, velocity) {
            if let Some(settings) = settings {
                cuts.push((id, o, settings));
            }
            if moving {
                result.push(o);
            }
        }
    }
    super::baked::update_carvers(e, delta, cuts)?;
    Ok(result)
}

impl Obstacle {
    pub(super) fn new(
        transform: Mat4,
        center: Vec3,
        half: Vec3,
        capsule: bool,
        velocity: Vec3,
    ) -> Option<Self> {
        if !transform.is_finite()
            || !center.is_finite()
            || !velocity.is_finite()
            || !half.is_finite()
        {
            return None;
        }
        let mut axes = [
            transform.x_axis.truncate() * half.x,
            transform.y_axis.truncate() * half.y,
            transform.z_axis.truncate() * half.z,
        ];
        let mut radius = 0.;
        if capsule {
            radius = half.x.abs()
                * transform
                    .x_axis
                    .truncate()
                    .length()
                    .max(transform.z_axis.truncate().length());
            let axis = axes[1];
            axes = [
                Vec3::ZERO,
                axis.normalize_or_zero() * (axis.length() - radius).max(0.),
                Vec3::ZERO,
            ];
        }
        Some(Self {
            center: transform.transform_point3(center),
            axes,
            velocity,
            radius,
        })
    }

    pub(super) fn project(
        &self,
        floor: Vec3,
        height: f32,
        radius: f32,
        basis: Quat,
        speed: f32,
        horizon: f32,
    ) -> Option<Footprint> {
        let inv = basis.conjugate();
        let center = inv * (self.center - floor);
        let axes = self.axes.map(|axis| inv * axis);
        let velocity = (inv * self.velocity).xz();
        let y = self.radius + axes.iter().map(|v| v.y.abs()).sum::<f32>();
        if center.y + y <= 0. || center.y - y >= height {
            return None;
        }
        let pad = radius + self.radius;
        let reach = pad
            + (speed + velocity.length()) * horizon
            + axes.iter().map(|v| v.xz().length()).sum::<f32>();
        if center.xz().length_squared() > reach * reach {
            return None;
        }
        // The orthogonal projection of a transformed box is the Minkowski
        // sum of its three projected half axes. Walking both signs in angle
        // order gives its convex boundary, also on tilted navigation surfaces.
        let mut dirs = axes.map(|v| {
            let d = v.xz();
            if d.y < 0. || (d.y == 0. && d.x < 0.) {
                -d
            } else {
                d
            }
        });
        dirs.sort_by(|a, b| a.y.atan2(a.x).total_cmp(&b.y.atan2(b.x)));
        let [x, y, z] = dirs;
        let c = center.xz();
        let points = [
            c - x - y - z,
            c + x - y - z,
            c + x + y - z,
            c + x + y + z,
            c - x + y + z,
            c - x - y + z,
        ];
        Some(Footprint {
            points,
            velocity,
            pad,
            contact: Contact::at_origin(&points, pad),
        })
    }
}

pub(super) struct Footprint {
    points: [Vec2; 6],
    velocity: Vec2,
    pad: f32,
    contact: Contact,
}

// Classify once, before trying the candidate velocities. Inside the convex
// hull, separation is the maximum signed distance to a supporting line.
// Outside, it is the distance to the nearest point of the hull. The disc
// radius subtracts the same constant from both distances.
enum Contact {
    Clear,
    Outside(Vec2),
    Inside { faces: u8 },
}

impl Contact {
    fn at_origin(points: &[Vec2; 6], pad: f32) -> Self {
        let mut nearest = points[0];
        let mut depth = f32::INFINITY;
        let mut faces = 0;
        for i in 0..6 {
            let a = points[i];
            let d = points[(i + 1) % 6] - a;
            let len2 = d.length_squared();
            if len2 == 0. {
                continue;
            }
            let side = d.perp_dot(-a) / len2.sqrt();
            if side < depth {
                depth = side;
                faces = 1 << i;
            } else if side == depth {
                faces |= 1 << i;
            }
            let p = a + d * (-a.dot(d) / len2).clamp(0., 1.);
            if p.length_squared() < nearest.length_squared() {
                nearest = p;
            }
        }
        if faces != 0 && depth >= 0. && (depth > 0. || nearest == Vec2::ZERO) {
            Self::Inside { faces }
        } else if nearest.length_squared() < pad * pad {
            Self::Outside(-nearest)
        } else {
            Self::Clear
        }
    }
}

fn distance2(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let d = b - a;
    if d == Vec2::ZERO {
        return (p - a).length_squared();
    }
    (p - a - d * ((p - a).dot(d) / d.length_squared()).clamp(0., 1.)).length_squared()
}

impl Footprint {
    fn outward(&self, i: usize) -> Vec2 {
        let d = self.points[(i + 1) % 6] - self.points[i];
        Vec2::new(d.y, -d.x)
    }

    pub(super) fn escape(&self) -> Option<Vec2> {
        match self.contact {
            Contact::Clear => None,
            Contact::Outside(normal) => normal.try_normalize(),
            Contact::Inside { faces } => self
                .outward(faces.trailing_zeros() as usize)
                .try_normalize(),
        }
    }

    pub(super) fn clear(&self, v: Vec2, horizon: f32) -> bool {
        let end = (v - self.velocity) * horizon;
        if end == Vec2::ZERO {
            return true;
        }
        match self.contact {
            Contact::Outside(normal) => {
                // A ray receding from the closest point can never re-enter
                // a convex shape. A disc exactly at the origin has no
                // preferred direction, and every relative motion separates.
                return normal == Vec2::ZERO || normal.dot(end) >= 0.;
            }
            Contact::Inside { faces } => {
                // Require progress through a nearest face. The centroid
                // can be far along a wall and give the opposite answer.
                return (0..6).any(|i| faces & (1 << i) != 0 && self.outward(i).dot(end) > 0.);
            }
            Contact::Clear => {}
        }
        let r2 = self.pad * self.pad;
        let mut target = f32::INFINITY;
        let mut closest = f32::INFINITY;
        for i in 0..6 {
            let a = self.points[i];
            let b = self.points[(i + 1) % 6];
            let d = b - a;
            target = target.min(distance2(end, a, b));
            closest = closest.min(distance2(a, Vec2::ZERO, end));
            let det = end.perp_dot(d);
            if det != 0.
                && (0.0..=1.).contains(&(a.perp_dot(d) / det))
                && (0.0..=1.).contains(&(a.perp_dot(end) / det))
            {
                closest = 0.;
            }
        }
        target.min(closest) >= r2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_quantizes_renderer_bounds_and_expands_the_capsule_radius() -> R<()> {
        let bounds = Some((
            Vec3::new(1.0002, -0.5007, 0.0003),
            Vec3::new(0.1251, 1.2508, 0.5004),
        ));
        for (shape, x) in [(0, 0.5), (1, 0.125)] {
            let (center, half) = fitted(shape, bounds)?;
            assert!(center.abs_diff_eq(Vec3::new(1., -0.501, 0.), 1e-6));
            assert!(half.abs_diff_eq(Vec3::new(x, 1.251, 0.5), 1e-6));
        }
        assert_eq!(fitted(0, None)?, (Vec3::ZERO, Vec3::new(0.5, 1., 0.5)));
        assert_eq!(
            fitted(1, Some((Vec3::Y, Vec3::ZERO)))?,
            (Vec3::ZERO, Vec3::splat(0.5))
        );
        assert!(fitted(2, bounds).is_err());
        Ok(())
    }

    #[test]
    fn long_wall_escape_uses_face_normal_and_relative_motion() {
        let wall = |z| {
            Obstacle::new(
                Mat4::IDENTITY,
                Vec3::new(4., 1., z),
                Vec3::new(6., 1., 0.5),
                false,
                Vec3::Z,
            )
            .unwrap()
            .project(Vec3::ZERO, 2., 0.25, Quat::IDENTITY, 3., 1.)
            .unwrap()
        };
        // Inside, on the face, and in the agent-radius band outside.
        for z in [0.375, 0.5, 0.625] {
            let shape = wall(z);
            assert_eq!(shape.escape(), Some(Vec2::NEG_Y));
            assert!(shape.clear(Vec2::X, 0.1));
            assert!(!shape.clear(Vec2::new(-1., 2.), 0.1));
        }
        let centered = wall(0.);
        assert!(centered.clear(Vec2::ZERO, 0.1));
        assert!(centered.clear(Vec2::Y * 2., 0.1));
    }

    #[test]
    fn capsule_centerline_allows_motion_out_on_either_side() {
        for rotation in [Quat::IDENTITY, Quat::from_rotation_x(0.7)] {
            let shape = Obstacle::new(
                Mat4::from_quat(rotation),
                Vec3::ZERO,
                Vec3::new(0.25, 1., 0.25),
                true,
                Vec3::ZERO,
            )
            .unwrap()
            .project(Vec3::ZERO, 2., 0.25, Quat::IDENTITY, 3., 1.)
            .unwrap();
            assert!(shape.clear(Vec2::X, 0.1));
            assert!(shape.clear(Vec2::NEG_X, 0.1));
        }
    }

    #[test]
    fn oriented_box_obeys_parent_scale_center_and_vertical_exclusion() {
        let half = Vec3::new(0.1, 0.4, 0.7);
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(1., 2., 1.),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(0.8, 1., 3.),
        );
        let sample =
            |transform| Obstacle::new(transform, Vec3::X, half, false, Vec3::ZERO).unwrap();
        let o = sample(world);
        let f = o
            .project(Vec3::ZERO, 2., 0.25, Quat::IDENTITY, 4., 1.)
            .unwrap();
        assert!(!f.clear(Vec2::Y * 4., 1.));
        assert!(f.clear(Vec2::NEG_X * 3., 1.));
        assert!(f.clear(Vec2::Y, 1.));
        assert!(
            o.project(Vec3::Y * 2., 2., 0.25, Quat::IDENTITY, 4., 1.)
                .is_none()
        );
        let off = sample(Mat4::from_translation(Vec3::new(0.8, 1., 2.)));
        assert!(
            off.project(Vec3::ZERO, 2., 0.25, Quat::IDENTITY, 4., 1.)
                .unwrap()
                .clear(Vec2::Y * 4., 1.)
        );
    }

    #[test]
    fn moving_capsule_uses_relative_velocity_and_inclined_ground() {
        let rot = Quat::from_rotation_x(0.8);
        let test = |vel| {
            let o = Obstacle::new(
                Mat4::from_quat(rot),
                Vec3::new(1., 1., 1.),
                Vec3::new(0.3, 1., 0.3),
                true,
                rot * vel,
            )
            .unwrap();
            o.project(Vec3::ZERO, 2., 0.2, rot, 2., 1.)
                .unwrap()
                .clear(Vec2::Y * 2., 1.)
        };
        assert!(test(Vec3::ZERO));
        assert!(!test(Vec3::NEG_X * 2.));
        assert!(test(Vec3::X * 2.));
    }
}
