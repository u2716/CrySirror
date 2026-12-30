// SPDX-License-Identifier: MPL-2.0
//! Controller traversal needs the surface already under its feet as well
//! as future impacts. Ordinary scene casts skip intersecting start shapes.
use super::*;
use crate::native::world::Kind;
use glam::Quat;

struct Capsule {
    query: ShapeQuery,
    offset: Vec3,
    skin: f32,
    slope_cos: f32,
}

impl Capsule {
    fn read(e: &Engine, id: i32, transform: i32) -> R<Self> {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else {
            return Err(host("invalid controller"));
        };
        // Preserve the full parent basis for the center, including signs
        // and shear. The controller's long axis remains world-up.
        let mut matrix = w.world_matrix(transform)?;
        matrix.w_axis = Vec3::ZERO.extend(1.);
        let (shape, local) = geometry::primitive_desc(143, &c.fields, matrix, Quat::IDENTITY)?;
        let skin = c.fields.float("m_SkinWidth").unwrap_or(0.08) as f32;
        let slope = c.fields.float("m_SlopeLimit").unwrap_or(45.) as f32;
        if !skin.is_finite() || skin < 0. || !slope.is_finite() {
            return Err(host("invalid CharacterController skin or slope"));
        }
        Ok(Self {
            query: ShapeQuery::new(&shape, Pose::default()).map_err(anyhow_err)?,
            offset: local.translation,
            skin,
            slope_cos: slope.to_radians().cos().max(0.),
        })
    }

    fn at(&self, position: Vec3) -> R<ShapeQuery> {
        self.query
            .at_pose(Pose::at(position + self.offset))
            .map_err(anyhow_err)
    }
}

struct Target {
    id: i32,
    convex: bool,
    shape: ShapeQuery,
}

fn targets(e: &Engine, vm: &mut Runtime, id: i32, own: i32) -> R<Vec<Target>> {
    let layer = u32::try_from(e.world()?.go(own)?.layer)
        .ok()
        .filter(|n| *n < 32)
        .ok_or_else(|| host("invalid controller layer"))?;
    let mask = body::collision_mask(e, layer)?;
    let mut out = Vec::new();
    for other in geometry::eligible(e, mask as i32, false)? {
        if e.world()?.owner(other)? == own || body::pair_ignored(e, id, other)? {
            continue;
        }
        let convex = {
            let w = e.world()?;
            let obj = w.obj(other)?;
            matches!(obj.class, 65 | 135 | 136 | 143)
                || obj.class == 64
                    && matches!(&obj.kind, Kind::Component(c) if c.fields.bool("m_Convex") == Some(true))
        };
        if let Some(shape) = geometry::placed(e, vm, other)? {
            out.push(Target {
                id: other,
                convex,
                shape,
            });
        }
    }
    Ok(out)
}

fn impact(
    moving: &ShapeQuery,
    target: &Target,
    direction: Vec3,
    max: f32,
) -> R<Option<SurfaceHit>> {
    let inward = |normal: Vec3| normal.dot(direction) < -f32::EPSILON;
    if let Some(hit) = moving
        .sweep(direction, max, &target.shape)
        .map_err(anyhow_err)?
    {
        return Ok(inward(hit.normal).then_some(hit));
    }
    if !target.convex {
        return Ok(None);
    }
    let (lo, hi) = moving.bounds();
    let (target_lo, target_hi) = target.shape.bounds();
    if hi.cmplt(target_lo).any() || lo.cmpgt(target_hi).any() {
        return Ok(None);
    }
    // Only constrain inward displacement. Sliding tangentially or jumping
    // out of an initial contact must remain possible. No depenetration.
    let mut first = None;
    moving
        .contact_patch(&target.shape, f32::EPSILON, |_, point, normal, _| {
            if first.is_none() && inward(normal) {
                first = Some(SurfaceHit {
                    distance: 0.,
                    point,
                    normal,
                    triangle: None,
                });
            }
        })
        .map_err(anyhow_err)?;
    Ok(first)
}

fn classify(normal: Vec3, slope_cos: f32) -> i32 {
    if normal.y > 0. && normal.y >= slope_cos {
        BELOW
    } else if normal.y < 0. && -normal.y >= slope_cos {
        ABOVE
    } else {
        SIDES
    }
}

fn slide(left: Vec3, normal: Vec3, slope_cos: f32) -> Vec3 {
    let projected = left - normal * left.dot(normal).min(0.);
    if normal.y > 0. && normal.y < slope_cos && projected.y > left.y.max(0.) {
        // Uphill impact against a steep face cannot turn horizontal
        // input into a climb. Retain the tangent along the wall.
        let horizontal = Vec3::new(normal.x, 0., normal.z).normalize_or_zero();
        left - horizontal * left.dot(horizontal).min(0.)
    } else {
        projected
    }
}

pub(super) fn traverse(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    own: i32,
    tr: i32,
    start: Vec3,
    motion: Vec3,
    minimum: f32,
) -> R<(Vec3, i32, Vec<ControllerHit>)> {
    if !motion.is_finite() || !minimum.is_finite() {
        return Err(host("non-finite CharacterController motion"));
    }
    if motion.length() <= minimum {
        return Ok((start, 0, Vec::new()));
    }
    let capsule = Capsule::read(e, id, tr)?;
    let colliders = targets(e, vm, id, own)?;
    let mut position = start;
    let mut remaining = motion;
    let mut flags = 0;
    let mut touched = Vec::new();
    for _ in 0..3 {
        let distance = remaining.length();
        if distance <= minimum {
            break;
        }
        let direction = remaining
            .try_normalize()
            .ok_or_else(|| host("invalid controller displacement"))?;
        let moving = capsule.at(position)?;
        let mut first: Option<(i32, SurfaceHit)> = None;
        // The entire swept capsule, including the skin extension, fits in
        // the union of the start and end bounds for this translation.
        let (lo, hi) = moving.bounds();
        let extent = remaining + direction * capsule.skin;
        let lo = lo + extent.min(Vec3::ZERO);
        let hi = hi + extent.max(Vec3::ZERO);
        for target in &colliders {
            let (target_lo, target_hi) = target.shape.bounds();
            if hi.cmplt(target_lo).any() || lo.cmpgt(target_hi).any() {
                continue;
            }
            if let Some(hit) = impact(&moving, target, direction, distance + capsule.skin)?
                && first
                    .as_ref()
                    .is_none_or(|(_, f)| hit.distance < f.distance)
            {
                first = Some((target.id, hit));
            }
        }
        let Some((collider, hit)) = first else {
            position += remaining;
            break;
        };
        let travel = (hit.distance - capsule.skin).max(0.).min(distance);
        position += direction * travel;
        let normal = hit
            .normal
            .try_normalize()
            .ok_or_else(|| host("controller hit without a normal"))?;
        touched.push(ControllerHit {
            collider,
            point: hit.point,
            normal,
            direction,
            length: travel,
        });
        flags |= classify(normal, capsule.slope_cos);
        remaining = slide(remaining - direction * travel, normal, capsule.slope_cos);
    }
    Ok((position, flags, touched))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_floor_blocks_downward_motion_but_allows_sliding_and_jumping() {
        let floor = Target {
            id: 1,
            convex: true,
            shape: ShapeQuery::new(
                &Shape::Cuboid {
                    half_extents: Vec3::new(10., 0.5, 10.),
                },
                Pose::at(Vec3::NEG_Y * 0.5),
            )
            .unwrap(),
        };
        let capsule = geometry::capsule(Vec3::Y * 0.5, Vec3::Y * 1.5, 0.5).unwrap();
        let down = impact(&capsule, &floor, Vec3::NEG_Y, 1.).unwrap().unwrap();
        assert_eq!(down.distance, 0.);
        assert!(down.normal.abs_diff_eq(Vec3::Y, 1e-5));
        assert!(down.point.y.abs() < 1e-5);
        assert!(impact(&capsule, &floor, Vec3::X, 1.).unwrap().is_none());
        assert!(impact(&capsule, &floor, Vec3::Y, 1.).unwrap().is_none());
    }

    #[test]
    fn slope_classification_does_not_promote_vertical_faces_to_ground() {
        assert_eq!(classify(Vec3::NEG_X, 0.), SIDES);
        assert_eq!(classify(Vec3::Y, 1.), BELOW);
        assert_eq!(classify(Vec3::NEG_Y, 1.), ABOVE);
        let normal = Vec3::new(-2., 1., 0.).normalize();
        assert_eq!(classify(normal, 0.75), SIDES);
        let input = Vec3::X + Vec3::Z;
        assert_eq!(slide(input, normal, 0.75), Vec3::Z);
        assert!(slide(input, normal, 0.4).y > 0.);
    }
}
