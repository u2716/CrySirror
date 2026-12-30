// SPDX-License-Identifier: MPL-2.0
//! BuoyancyEffector2D has a horizontal world-space surface and applies
//! flow and linear drag at the centre of each collider's submerged area.
//! In particular this is not LowLevelPhysics2D's body-centred damping.
use super::*;
use geometry::Collider;

pub(super) struct Fluid {
    level: f32,
    gravity: Vec2,
    density: f32,
    linear: f32,
    angular: f32,
    direction: Vec2,
    flow: f32,
    variation: f32,
}

// A BoxCollider2D's extra contact capsules are skin, not four more
// colliders. A line has no displaced area. Triangulated polygons need
// one shared centre, not one independent flow force per triangle.
fn region(c: &Collider2, class: i32, level: f32) -> Option<(f32, Vec2)> {
    if class == 68 { return None; }
    let mut area = 0.;
    let mut moment = Vec2::ZERO;
    for p in &c.prims {
        if class == 61 && !matches!(p, Prim::Poly(_)) { continue; }
        let (a, m) = Collider::displaced_2d(p, level);
        area += a;
        moment += m;
    }
    (area > f32::EPSILON).then(|| (area, moment / area))
}

impl Fluid {
    pub(super) fn read(f: &managed::Fields, y: f32, scale: f32, settings: &managed::Fields) -> Self {
        let scalar = |key| f.float(key).unwrap_or(0.) as f32;
        Self {
            level: y + scale * scalar("m_SurfaceLevel"),
            gravity: crate::native::bind::props::floats(settings.get("m_Gravity"), 2)
                .map_or(Vec2::new(0., -9.81), |v| Vec2::new(v[0], v[1])),
            density: f.float("m_Density").unwrap_or(2.) as f32,
            linear: f.float("m_LinearDamping").or_else(|| f.float("m_LinearDrag")).unwrap_or(1.) as f32,
            angular: f.float("m_AngularDamping").or_else(|| f.float("m_AngularDrag")).unwrap_or(1.) as f32,
            direction: Vec2::from_angle(scalar("m_FlowAngle").to_radians()),
            flow: scalar("m_FlowMagnitude"),
            variation: scalar("m_FlowVariation"),
        }
    }

    pub(super) fn apply(
        &self, e: &Engine, w: &World, s: &mut Sim, body: i32, target: &Collider2,
        cols: &[Collider2], dt: f32,
    ) -> R<()> {
        let Some((area, center)) = region(target, w.obj(target.id)?.class, self.level) else {
            return Ok(());
        };
        let b = &s.bodies[&body];
        // With manual mass Unity fixes the density of every collider at
        // one. Normalize the displaced fraction across all its colliders,
        // including those wholly outside the effector.
        let mut planar_mass = 0.;
        for c in cols.iter().filter(|c| c.body == Some(body)) {
            let o = w.obj(c.id)?;
            let Some((full, _)) = region(c, o.class, f32::INFINITY) else { continue };
            let density = match &o.kind {
                Kind::Component(c) if b.desc.mass.is_none() => c.fields.float("m_Density").unwrap_or(1.) as f32,
                _ => 1.,
            };
            planar_mass += density * full;
        }
        if planar_mass <= f32::EPSILON { return Ok(()); }
        let mass = s.world.local_mass(b.handle).map_err(anyhow_err)?;
        let state = s.world.state(b.handle).map_err(anyhow_err)?;
        let arm = center - s.world.center_of_mass(b.handle).map_err(anyhow_err)?.truncate();
        let flow = varied(e, self.flow, self.variation)?;
        let p = s.pending.entry(body).or_default();
        let omega = p.angular.map_or(state.angular_velocity.z, f32::to_radians);
        let v = p.velocity.unwrap_or(state.linear_velocity.truncate()) + omega * arm.perp();
        let displaced = self.density * mass.mass * (area / planar_mass);
        let lift = -self.gravity * b.desc.gravity_scale * displaced;
        let drag = v * (self.linear * area * dt).min(mass.mass);
        let impulse = (lift + self.direction * flow) * dt - drag;
        if impulse != Vec2::ZERO { p.at.push((impulse, center)); }
        let axis = mass.inertia_rotation.inverse() * Vec3::Z;
        let inertia = (axis * axis).dot(mass.inertia);
        p.torque -= omega * (self.angular * area * dt).min(inertia);
        Ok(())
    }
}

#[test]
fn physics2d_buoyancy_effector_displaced_center_and_surface_scale() {
    let mut c = Collider2 {
        id: 1, layer: 0, trigger: false, body: None, z: 0.,
        prims: vec![Prim::Capsule(Vec2::ZERO, Vec2::ZERO, 1.)],
    };
    assert_eq!(region(&c, 58, -1.), None);
    let (a, center) = region(&c, 58, 0.).unwrap();
    assert!((a - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    assert!((center.y + 2. / (3. * a)).abs() < 1e-6);
    c.prims = vec![
        Prim::Poly(vec![Vec2::ZERO, Vec2::X, Vec2::ONE]),
        Prim::Poly(vec![Vec2::ZERO, Vec2::ONE, Vec2::Y]),
    ];
    let mut f = managed::Fields::default();
    f.0.push(("m_SurfaceLevel".into(), managed::Value::Float(-0.25)));
    let fluid = Fluid::read(&f, 1., 2., &Default::default());
    let (a, center) = region(&c, 60, fluid.level).unwrap();
    assert!((a - 0.5).abs() < 1e-6);
    assert!(center.distance(Vec2::new(0.5, 0.25)) < 1e-6);
    assert_eq!(region(&c, 60, f32::INFINITY).unwrap().0, 1.);
}
