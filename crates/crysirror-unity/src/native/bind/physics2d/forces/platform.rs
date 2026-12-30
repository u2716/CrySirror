// SPDX-License-Identifier: MPL-2.0
//! Decide direction on contact entry. A pair that entered through the
//! underside must be allowed to leave the top even after its normal flips.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
pub(in super::super) struct Rule {
    effector: i32,
    arc: f32,
    offset: f32,
    grouped: bool,
}

pub(in super::super) type Passes = BTreeMap<(i32, i32), Rule>;

impl Rule {
    fn solid(self, angle: f32, normal: Vec2) -> bool {
        // The two endpoints have explicit meanings in PlatformEffector2D:
        // zero rejects even local up, 360 accepts even local down.
        if self.arc <= 0. { return false; }
        if self.arc >= 360. { return true; }
        let up = Vec2::from_angle(angle + self.offset.to_radians()).perp();
        up.dot(normal) + f32::EPSILON >= (self.arc.to_radians() * 0.5).cos()
    }
}

pub(super) fn filter(w: &World, s: &mut Sim, settings: &managed::Fields, cols: &[Collider2]) -> R<()> {
    let ids = w.component_ids(251);
    if ids.is_empty() && s.passes.is_empty() { return Ok(()); }
    let mut next = Passes::new();
    for &id in ids {
        let Kind::Component(c) = &w.obj(id)?.kind else { continue };
        let go = w.go(c.go)?;
        let f = &c.fields;
        if !c.enabled || !w.active_in_hierarchy(c.go) || go.scene == crate::native::loader::ASSET_SCENE
            || !f.bool("m_UseOneWay").or_else(|| f.bool("m_OneWay")).unwrap_or(true)
        {
            continue;
        }
        let rule = Rule {
            effector: id,
            arc: f.float("m_SurfaceArc").unwrap_or(180.) as f32,
            offset: f.float("m_RotationalOffset").unwrap_or(0.) as f32,
            grouped: f.bool("m_UseOneWayGrouping").unwrap_or(false),
        };
        let angle = angle_of(w.world_rotation(w.transform_of(c.go)?)?);
        let mask = mask(f, settings, go.layer.clamp(0, 31) as u32);
        let mut passing = BTreeSet::new();
        let mut contacts = Vec::new();
        for a in cols.iter().filter(|a| !a.trigger && go.components.contains(&a.id)) {
            let Kind::Component(src) = &w.obj(a.id)?.kind else { continue };
            if !src.fields.bool("m_UsedByEffector").unwrap_or(false)
                || a.body.is_some_and(|id| s.bodies.get(&id).is_none_or(|b| !b.desc.enabled))
            {
                continue;
            }
            let permitted = mask & layer_filter(settings, a.layer);
            for b in cols {
                if b.trigger || a.body == b.body || permitted & (1 << b.layer) == 0
                    || go.components.contains(&b.id)
                {
                    continue;
                }
                let other = b.body.unwrap_or(b.id);
                if s.bodies.get(&other).is_none_or(|o| !o.desc.enabled)
                    || w.go(w.owner(b.id)?)?.scene != go.scene
                {
                    continue;
                }
                let key = (a.id.min(b.id), a.id.max(b.id));
                if s.ignored.contains(&key) { continue; }
                let Some(hit) = surface::contact(a, b, queries::CONTACT_OFFSET) else { continue };
                let pass = s.passes.get(&key) == Some(&rule) || !rule.solid(angle, hit.normal);
                if rule.grouped {
                    contacts.push((other, key));
                    if pass { passing.insert(other); }
                } else if pass {
                    next.insert(key, rule);
                }
            }
        }
        for (other, key) in contacts {
            if passing.contains(&other) { next.insert(key, rule); }
        }
    }
    for &key in s.passes.keys() {
        if !next.contains_key(&key) && !s.ignored.contains(&key) {
            s.world.set_pair_ignored(key.0 as u32, key.1 as u32, false);
        }
    }
    for &(a, b) in next.keys() {
        s.world.set_pair_ignored(a as u32, b as u32, true);
    }
    s.passes = next;
    Ok(())
}

#[test]
fn physics2d_platform_effector_rotates_arc_and_preserves_endpoints() {
    let mut rule = Rule { effector: 1, arc: 180., offset: 0., grouped: false };
    assert!(rule.solid(0., Vec2::X));
    assert!(rule.solid(0., Vec2::Y));
    assert!(!rule.solid(0., Vec2::NEG_Y));
    rule.arc = 60.;
    rule.offset = 45.;
    let angle = 45_f32.to_radians();
    assert!(rule.solid(angle, Vec2::NEG_X));
    assert!(!rule.solid(angle, Vec2::Y));
    rule.arc = 0.;
    assert!(!rule.solid(angle, Vec2::NEG_X));
    rule.arc = 360.;
    assert!(rule.solid(angle, Vec2::X));
}
