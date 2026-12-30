// SPDX-License-Identifier: MPL-2.0
//! Force components are sampled once per fixed step. Queries also sync the
//! simulation, so applying forces during a sync would multiply them by the
//! number of reads of e.g. Rigidbody2D.velocity.
use super::*;
mod fluid;
mod surface;
pub(super) mod platform;

// EffectorSelection2D.Collider = 1. An ear-clipped PolygonCollider2D still
// has one centroid, independent of how many triangles share a vertex.
fn collider_center(c: &Collider2) -> Vec2 {
    let mut moment = Vec2::ZERO;
    let mut area = 0.;
    for prim in &c.prims {
        let Prim::Poly(p) = prim else { continue };
        if p.len() < 3 { continue; }
        for pair in p[1..].windows(2) {
            let weight = (pair[0] - p[0]).perp_dot(pair[1] - p[0]);
            moment += (p[0] + pair[0] + pair[1]) * weight;
            area += weight;
        }
    }
    if area > 0. {
        moment / (3. * area)
    } else {
        c.prims.iter().map(centroid).sum::<Vec2>() / c.prims.len().max(1) as f32
    }
}

// PointEffector2D.distanceScale changes the effective distance, never the
// trigger's area. EffectorForceMode2D.InverseLinear / InverseSquared specify
// half / quarter force at two metres. No radial axis at coincident centres.
fn radial(delta: Vec2, mode: i64, scale: f32) -> R<Vec2> {
    let distance = delta.length();
    let scaled = distance * scale;
    let direction = delta.normalize_or_zero();
    let result = match mode {
        0 => direction,
        1 | 2 if scaled == 0. => direction,
        1 => direction / scaled,
        2 => direction / (scaled * scaled),
        _ => return Err(host("unsupported PointEffector2D force mode")),
    };
    if !result.is_finite() {
        return Err(host("invalid PointEffector2D distance"));
    }
    Ok(result)
}

pub(super) fn mask(f: &managed::Fields, settings: &managed::Fields, layer: u32) -> u32 {
    if !f.bool("m_UseColliderMask").unwrap_or(true) {
        return layer_filter(settings, layer);
    }
    match f.get("m_ColliderMask") {
        Some(managed::Value::Struct(bits)) => bits.int("m_Bits").unwrap_or(-1) as u32,
        other => super::super::props::num(other).unwrap_or(-1.) as i64 as u32,
    }
}

// forceVariation, flowVariation and speedVariation are signed offsets.
// Sample between zero and the configured endpoint, never +/- its magnitude.
fn varied(e: &Engine, base: f32, variation: f32) -> R<f32> {
    if variation == 0. { return Ok(base); }
    Ok(base + variation * super::super::runtime::unit(&mut e.settings()?.random))
}

fn affects(area: &Collider2, target: &Collider2) -> bool {
    // A trigger needs an overlap. A solid collider can instead exert a force
    // at a resting contact separated by the solver's contact offset.
    if area.trigger || target.trigger {
        queries::prims_separation(&area.prims, &target.prims).is_some_and(|p| p.0 <= 0.)
    } else {
        queries::touching(area, target)
    }
}

// Area and Point add coefficients to the body's own damping. Applying
// drag as a force at each collider would be mass-dependent, add spurious
// torque and ignore velocity set by script before this simulation step.
// Leave the base descriptor untouched, so exiting an effector restores
// the current authored values (including changes made during overlap).
fn sync_damping(s: &mut Sim, next: BTreeMap<i32, Vec2>) -> R<()> {
    let removed = s.effector_damping.keys().filter(|id| !next.contains_key(*id));
    for &id in next.keys().chain(removed) {
        let extra = next.get(&id).copied().unwrap_or_default();
        if s.effector_damping.get(&id) == Some(&extra) { continue; }
        let b = &s.bodies[&id];
        let desc = BodyDesc {
            pose: s.world.state(b.handle).map_err(anyhow_err)?.pose,
            linear_damping: b.desc.linear_damping + extra.x,
            angular_damping: b.desc.angular_damping + extra.y,
            ..b.desc.clone()
        };
        s.world.upsert(key(id), &desc, &b.shapes).map_err(anyhow_err)?;
    }
    s.effector_damping = next;
    Ok(())
}

pub(super) fn accumulate(
    e: &Engine,
    w: &World,
    s: &mut Sim,
    settings: &managed::Fields,
    cols: &[Collider2],
    dt: f32,
) -> R<()> {
    platform::filter(w, s, settings, cols)?;
    let mut damping = BTreeMap::<i32, Vec2>::new();
    for class in [247, 249, 250, 252, 253] {
        for &id in w.component_ids(class) {
            let Kind::Component(c) = &w.obj(id)?.kind else {
                continue;
            };
            let go = w.go(c.go)?;
            if !c.enabled
                || !w.active_in_hierarchy(c.go)
                || go.scene == crate::native::loader::ASSET_SCENE
            {
                continue;
            }
            let tr = w.transform_of(c.go)?;
            let f = &c.fields;
            let angle = angle_of(w.world_rotation(tr)?);
            if class == 247 {
                let Some(body) = owning_body(w, tr)? else {
                    continue;
                };
                if !go.components.contains(&body) {
                    continue;
                }
                let force = v2(f, "m_Force", Vec2::ZERO)
                    + Vec2::from_angle(angle).rotate(v2(f, "m_RelativeForce", Vec2::ZERO));
                let p = s.pending.entry(body).or_default();
                p.impulse += force * dt;
                p.torque += f.float("m_Torque").unwrap_or(0.) as f32 * dt;
                continue;
            }
            let direction = Vec2::from_angle(
                (f.float("m_ForceAngle").or_else(|| f.float("m_ForceDirection")).unwrap_or(0.) as f32).to_radians()
                    + if f.bool("m_UseGlobalAngle").unwrap_or(false) {
                        0.
                    } else {
                        angle
                    },
            );
            let value = |key: &str| f.float(key).unwrap_or_default() as f32;
            let variation = value("m_ForceVariation");
            let drag = f.float("m_LinearDamping").or_else(|| f.float("m_Drag")).unwrap_or(0.) as f32;
            let angular_drag = f.float("m_AngularDamping").or_else(|| f.float("m_AngularDrag")).unwrap_or(0.) as f32;
            let coefficients = Vec2::new(drag.max(0.), angular_drag.max(0.));
            let mut damped = std::collections::BTreeSet::new();
            let mask = mask(f, settings, go.layer.clamp(0, 31) as u32);
            let fluid = if class == 253 {
                Some(fluid::Fluid::read(
                    f, w.world_position(tr)?.y, w.lossy_scale(tr)?.y, settings,
                ))
            } else {
                None
            };
            for area in cols.iter().filter(|a| go.components.contains(&a.id)) {
                let Kind::Component(source) = &w.obj(area.id)?.kind else {
                    continue;
                };
                if !source.fields.bool("m_UsedByEffector").unwrap_or(false) {
                    continue;
                }
                let owner = area.body.and_then(|id| s.bodies.get(&id));
                if owner.is_some_and(|body| !body.desc.enabled) { continue; }
                let origin = if class != 250 {
                    None
                } else if f.int("m_ForceSource").unwrap_or(0) == 1 {
                    Some(collider_center(area))
                } else if let Some(owner) = owner {
                    Some(s.world.state(owner.handle).map_err(anyhow_err)?.pose.translation.truncate())
                } else {
                    // Static colliders are baked in world space, so the physics
                    // backend's fixed body at zero isn't the emitter transform.
                    Some(w.world_position(tr)?.truncate())
                };
                for target in cols {
                    let Some(body) = target.body else { continue };
                    if area.body == Some(body)
                        || mask & (1 << target.layer) == 0
                        || go.components.contains(&target.id)
                    {
                        continue;
                    }
                    let Some(b) = s.bodies.get(&body) else {
                        continue;
                    };
                    if !b.desc.enabled
                        || b.desc.kind != BodyKind::Dynamic
                        || w.go(w.owner(body)?)?.scene != go.scene
                    {
                        continue;
                    }
                    if s.world.pair_ignored(area.id as u32, target.id as u32) {
                        continue;
                    }
                    if class == 252 {
                        if !area.trigger && !target.trigger
                            && layer_filter(settings, area.layer) & (1 << target.layer) != 0
                            && let Some(contact) = surface::contact(area, target, 0.)
                        {
                            surface::drive(e, s, body, f, contact)?;
                        }
                        continue;
                    }
                    if !affects(area, target) {
                        continue;
                    }
                    if let Some(fluid) = &fluid {
                        fluid.apply(e, w, s, body, target, cols, dt)?;
                        continue;
                    }
                    if coefficients != Vec2::ZERO && damped.insert(body) {
                        *damping.entry(body).or_default() += coefficients;
                    }
                    let magnitude = varied(e, value("m_ForceMagnitude"), variation)?;
                    if magnitude == 0. { continue; }
                    let at = (f.int("m_ForceTarget").unwrap_or(1) == 1)
                        .then(|| collider_center(target));
                    let axis = if let Some(origin) = origin {
                        let point = match at {
                            Some(center) => center,
                            None => s.world.center_of_mass(b.handle).map_err(anyhow_err)?.truncate(),
                        };
                        radial(point - origin, f.int("m_ForceMode").unwrap_or(0),
                            f.float("m_DistanceScale").unwrap_or(1.) as f32)?
                    } else {
                        direction
                    };
                    let impulse = axis * magnitude * dt;
                    let p = s.pending.entry(body).or_default();
                    if let Some(center) = at {
                        p.at.push((impulse, center));
                    } else {
                        p.impulse += impulse
                    }
                }
            }
        }
    }
    sync_damping(s, damping)
}

#[test]
fn physics2d_area_effector_trigger_gap_and_layer_matrix() {
    use managed::{Fields, Value as Field};
    let source = Fields(vec![("m_UseColliderMask".into(), Field::Bool(false))]);
    let settings = Fields(vec![("m_LayerCollisionMatrix".into(), Field::Bytes(
        vec![0, 0, 0, 0, 1, 0, 0, 128, 42],
    ))]);
    assert_eq!(mask(&source, &settings, 1), 0x80000001);
    assert_eq!(mask(&source, &settings, 2), u32::MAX);
    let circle = |id, p| Collider2 {
        id, layer: 0, body: None, trigger: false, z: 0.,
        prims: vec![Prim::Capsule(p, p, 0.5)],
    };
    let mut area = circle(1, Vec2::ZERO);
    let near = circle(2, Vec2::X * 1.005);
    assert!(affects(&area, &near));
    area.trigger = true;
    assert!(!affects(&area, &near));
    assert!(affects(&area, &circle(3, Vec2::X * 0.995)));
}

#[test]
fn physics2d_point_effector_modes_scale_and_centroid() -> anyhow::Result<()> {
    let delta = Vec2::new(3., 4.);
    let axis = Vec2::new(0.6, 0.8);
    for (mode, factor) in [(0, 1.), (1, 0.5), (2, 0.25)] {
        assert!(radial(delta, mode, 0.4)?.distance(axis * factor) < 1e-6);
        assert_eq!(radial(Vec2::ZERO, mode, 2.)?, Vec2::ZERO);
    }
    assert!(radial(delta, 3, 1.).is_err());
    // The diagonal partitions this trapezoid into 4:1 area triangles.
    let c = Collider2 {
        id: 1, layer: 0, body: None, trigger: true, z: 0.,
        prims: vec![
            Prim::Poly(vec![Vec2::ZERO, Vec2::new(4., 0.), Vec2::ONE]),
            Prim::Poly(vec![Vec2::ZERO, Vec2::ONE, Vec2::Y]),
        ],
    };
    assert!(collider_center(&c).distance(Vec2::new(1.4, 0.4)) < 1e-6);
    Ok(())
}
