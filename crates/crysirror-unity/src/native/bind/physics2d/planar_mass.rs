// SPDX-License-Identifier: MPL-2.0
//! Rigidbody2D measures mass per unit area. The ball and extruded geometry
//! used by the contact solver have different volume and inertia, so retain
//! a planar mass frame independently of their collision representation.
use super::*;
use crate::native::bind::props;
use crysirror_physics::MassOverride;

const FREEZE_ROTATION: i64 = 4;

pub(super) fn constraints(f: &managed::Fields) -> i64 {
    f.int("m_Constraints").unwrap_or_else(|| {
        if f.bool("m_FixedAngle") == Some(true) {
            FREEZE_ROTATION
        } else {
            0
        }
    })
}

fn freeze(f: &mut managed::Fields, value: bool) {
    if f.get("m_FixedAngle").is_some() && f.get("m_Constraints").is_none() {
        props::set_field(f, "m_FixedAngle", managed::Value::Bool(value));
    } else {
        let old = constraints(f);
        let bits = if value {
            old | FREEZE_ROTATION
        } else {
            old & !FREEZE_ROTATION
        };
        props::set_field(f, "m_Constraints", managed::Value::Int(bits));
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Distribution {
    mass: f32,
    center: Vec2,
    polar: f32,
    pub(super) center_override: Option<Vec2>,
    inertia_override: Option<f32>,
}

impl Distribution {
    // Parallel-axis theorem in the body frame, combining the moments about
    // each part's own centroid without subtracting large world coordinates.
    fn add(&mut self, mass: f32, center: Vec2, polar: f32) -> R<()> {
        if !mass.is_finite() || mass < 0. || !center.is_finite() || !polar.is_finite() {
            return Err(host("invalid Rigidbody2D mass distribution"));
        }
        if mass == 0. {
            return Ok(());
        }
        let total = self.mass + mass;
        let delta = center - self.center;
        let fraction = mass / total;
        self.polar += polar + self.mass * fraction * delta.length_squared();
        self.center += delta * fraction;
        self.mass = total;
        Ok(())
    }

    pub(super) fn include(&mut self, w: &World, c: &Collider2, desc: &BodyDesc) -> R<()> {
        let obj = w.obj(c.id)?;
        let Kind::Component(component) = &obj.kind else {
            return Err(host("invalid mass contributor"));
        };
        let f = &component.fields;
        // Open edges have no area. A rounded box's four contact capsules
        // are skin, not four additional masses (see forces/fluid.rs).
        if obj.class == 68 || obj.class == 66 && f.int("m_GeometryType") != Some(1) {
            return Ok(());
        }
        let density = if desc.mass.is_some() {
            1.
        } else {
            f.float("m_Density").unwrap_or(1.) as f32
        };
        let origin = desc.pose.translation.truncate();
        let inv = desc.pose.rotation.conjugate();
        let local = |p: Vec2| (inv * (p - origin).extend(0.)).truncate();
        for p in &c.prims {
            if matches!(obj.class, 61 | 66) && !matches!(p, Prim::Poly(_)) {
                continue;
            }
            if let Some((m, at, polar)) = geometry::classic_mass(p, density, local) {
                self.add(m, at, polar)?;
            }
        }
        Ok(())
    }

    pub(super) fn preserve_overrides(&mut self, old: Self) {
        self.center_override = old.center_override;
        self.inertia_override = old.inertia_override;
    }

    pub(super) fn effective(self, base: &BodyDesc) -> R<BodyDesc> {
        let mut result = base.clone();
        let (center, inertia) = if self.mass > 0. {
            let mass = base.mass.unwrap_or(self.mass);
            result.mass = Some(mass);
            (Some(self.center), Some(self.polar * (mass / self.mass)))
        } else {
            if base.mass.is_none() && base.kind == BodyKind::Dynamic {
                return Err(host(
                    "automatic Rigidbody2D mass requires positive area and density",
                ));
            }
            (None, None)
        };
        let center = self.center_override.or(center);
        let inertia = self.inertia_override.or(inertia);
        if center.is_some() || inertia.is_some() {
            // Only z rotation is a degree of freedom in the planar solver.
            result.mass_override = Some(MassOverride {
                center: center.map(|p| p.extend(0.)),
                inertia: inertia.map(|i| (Vec3::Z * i, Quat::IDENTITY)),
            });
        }
        Ok(result)
    }
}

pub(super) fn change(e: &Engine, id: i32, set: impl FnOnce(&mut Distribution)) -> R<()> {
    with_body(e, id, |s, _| {
        let b = s
            .bodies
            .get_mut(&id)
            .ok_or_else(|| host("Rigidbody2D has no mass frame"))?;
        let mut mass = b.mass;
        set(&mut mass);
        let mut desc = mass.effective(&b.desc)?;
        desc.pose = s.world.state(b.handle).map_err(anyhow_err)?.pose;
        s.world
            .upsert(key(id), &desc, &b.shapes)
            .map_err(anyhow_err)?;
        b.mass = mass;
        s.effector_damping.remove(&id);
        Ok(())
    })
}

// Area and Point effectors republish the authored descriptor when the
// damping changes. Reinstate the planar frame on just those actors.
pub(super) fn after_damping(s: &mut Sim, previous: &BTreeMap<i32, Vec2>) -> R<()> {
    for (&id, b) in &s.bodies {
        let extra = s.effector_damping.get(&id);
        if extra == previous.get(&id) {
            continue;
        }
        let mut desc = b.mass.effective(&b.desc)?;
        desc.pose = s.world.state(b.handle).map_err(anyhow_err)?.pose;
        if let Some(d) = extra {
            desc.linear_damping += d.x;
            desc.angular_damping += d.y;
        }
        s.world
            .upsert(key(id), &desc, &b.shapes)
            .map_err(anyhow_err)?;
    }
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        RB,
        &["get_fixedAngle", "get_freezeRotation"],
        0,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(boolean(props::with_fields(e, id, |f, _| {
                constraints(f) & FREEZE_ROTATION != 0
            })?))
        },
    );
    on(
        vm,
        e,
        RB,
        &["set_fixedAngle", "set_freezeRotation"],
        1,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let frozen = bool_arg(&a[1])?;
            props::update_fields(e, id, |f| freeze(f, frozen))?;
            body_lifecycle::refresh_if_live(e, id)?;
            Ok(None)
        },
    );
    on(vm, e, RB, &["get_constraints"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let bits = props::with_fields(e, id, |f, _| constraints(f))?;
        Ok(Some(Value::I32(bits as i32)))
    });
    for (name, inertia) in [("get_mass", false), ("get_inertia", true)] {
        on(vm, e, RB, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let m = with_body(e, id, |s, h| {
                s.world
                    .local_mass(h.ok_or_else(|| host("missing Rigidbody2D mass frame"))?)
                    .map_err(anyhow_err)
            })?;
            let axis = m.inertia_rotation.inverse() * Vec3::Z;
            Ok(Some(Value::F32(if inertia {
                (axis * axis).dot(m.inertia)
            } else {
                m.mass
            })))
        });
    }
    on(vm, e, RB, &["set_inertia"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let inertia = f32_arg(&a[1])?;
        if !inertia.is_finite() || inertia < 0. {
            return Err(host("invalid Rigidbody2D inertia"));
        }
        change(e, id, |m| m.inertia_override = Some(inertia))?;
        Ok(None)
    });
}

#[cfg(test)]
#[path = "planar_mass_tests.rs"]
mod tests;
