// SPDX-License-Identifier: MPL-2.0
//! SurfaceEffector2D drives the tangent with an impulse, not an applied
//! force per second. Material overrides need a per-contact solver hook.
use super::*;

pub(super) struct Contact {
    pub(super) point: Vec2,
    pub(super) normal: Vec2,
    pub(super) gap: f32,
}

// Use the separating-axis contact normal even for overlapping boxes. The
// closest points of two overlapping cores need not define their contact face.
pub(super) fn contact(a: &Collider2, b: &Collider2, margin: f32) -> Option<Contact> {
    let mut best: Option<Contact> = None;
    for x in &a.prims {
        for y in &b.prims {
            let Some(hit) = geometry::Collider::classic_contact(x, y, margin) else { continue };
            let p = hit.points[0];
            let q = hit.points[hit.count - 1];
            let gap = p.separation.min(q.separation);
            if best.as_ref().is_none_or(|old| gap < old.gap) {
                best = Some(Contact { point: (p.point + q.point) * 0.5, normal: hit.normal, gap });
            }
        }
    }
    best
}

pub(super) fn drive(
    e: &Engine, s: &mut Sim, body: i32, f: &managed::Fields, hit: Contact,
) -> R<()> {
    let scale = (f.float("m_ForceScale").unwrap_or(0.1) as f32).clamp(0., 1.);
    if scale == 0. { return Ok(()); }
    // Positive belt speed on an upper face carries objects to the right.
    let tangent = -hit.normal.perp();
    let base = f.float("m_Speed").unwrap_or(0.) as f32;
    let variation = f.float("m_SpeedVariation").unwrap_or(0.) as f32;
    let speed = varied(e, base, variation)?;
    let h = s.bodies[&body].handle;
    let mass = s.world.local_mass(h).map_err(anyhow_err)?;
    let state = s.world.state(h).map_err(anyhow_err)?;
    let p = s.pending.entry(body).or_default();
    let mut v = p.velocity.unwrap_or(state.linear_velocity.truncate());
    let at_contact = f.bool("m_UseContactForce").unwrap_or(false);
    if at_contact {
        let arm = hit.point - s.world.center_of_mass(h).map_err(anyhow_err)?.truncate();
        let omega = p.angular.map_or(state.angular_velocity.z, f32::to_radians);
        v += arm.perp() * omega;
    }
    let impulse = tangent * ((speed - tangent.dot(v)) * mass.mass * scale);
    if at_contact {
        if impulse != Vec2::ZERO { p.at.push((impulse, hit.point)); }
    } else {
        p.impulse += impulse;
    }
    Ok(())
}

#[test]
fn physics2d_surface_effector_clips_rotated_contact_and_rejects_gap() {
    let shape = |id, prim| Collider2 {
        id, layer: 0, body: None, trigger: false, z: 0., prims: vec![prim],
    };
    for angle in [0_f32, 35., 90., 180.] {
        let normal = Vec2::from_angle(angle.to_radians()).rotate(Vec2::Y);
        let slab = shape(1, queries::rotated_box(Vec2::ZERO, Vec2::new(3., 1.), angle));
        let box_at = |p| shape(2, queries::rotated_box(normal * p, Vec2::ONE, angle));
        let hit = contact(&slab, &box_at(0.99_f32), 0.).unwrap();
        assert!(hit.normal.distance(normal) < 1e-5);
        assert!(hit.point.distance(normal * 0.495) < 1e-5);
        assert!(contact(&slab, &box_at(1.001), 0.).is_none());
    }
}
