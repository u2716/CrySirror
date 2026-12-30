// SPDX-License-Identifier: MPL-2.0
//! Component-backed OffMeshLinks share the runtime link table. Resolve
//! Transform references outside the navigation lock, then publish a snapshot.
use super::{Engine, Instances, Kind, Link, Quat, R, Runtime, Shared, Value, data, host, on};
use crate::managed::{Fields, Value as Field};
use crate::native::bind::props::{self, P};
use crate::native::math::{bool_arg, boolean, f32_arg};
use std::collections::BTreeSet;

const TYPE: &str = "UnityEngine.AI.OffMeshLink";

#[derive(Clone, Copy, Default)]
pub(super) struct Registration {
    connection: Option<(i32, f32)>,
    dirty: bool,
}

impl Instances {
    fn component_handle(&self, id: i32) -> Option<i32> {
        self.scene_links
            .get(&id)?
            .connection
            .map(|(handle, _)| handle)
    }

    fn publish(&mut self, id: i32, next: Option<(Link, f32)>) -> R<bool> {
        let old = self.component_handle(id);
        if old.is_none() && next.is_none() {
            self.scene_links.entry(id).or_default().dirty = false;
            return Ok(false);
        }
        // A0C7E7 removes the old connection before adding the new one.
        // This also releases the old reservation on an explicit refresh
        // that happens to supply the very same endpoints.
        let connection = if let Some((link, threshold)) = next {
            let handle = self
                .next_link
                .checked_add(1)
                .ok_or_else(|| host("NavMesh link handle space exhausted"))?;
            self.next_link = handle;
            self.links.insert(handle, link);
            Some((handle, threshold))
        } else {
            None
        };
        if let Some(handle) = old {
            self.links.remove(&handle);
        }
        self.scene_links.insert(
            id,
            Registration {
                connection,
                dirty: false,
            },
        );
        Ok(true)
    }
}

fn active(e: &Engine, id: i32) -> R<bool> {
    let world = e.world()?;
    Ok(
        matches!(&world.obj(id)?.kind, Kind::Component(c) if c.enabled
        && world.active_in_hierarchy(c.go)
        && world.go(c.go)?.scene != crate::native::loader::ASSET_SCENE),
    )
}

fn area(f: &Fields) -> i32 {
    f.int("m_AreaIndex")
        .or_else(|| f.int("m_NavMeshLayer"))
        .or_else(|| f.int("m_Area"))
        .unwrap_or(0) as i32
}

// Win64 A08024..A08047 initializes the area and agent type, cost, direction
// and activation. A0C83B excludes Not Walkable. 9F836C uses world up, not
// the rotation of the start Transform.
fn snapshot(e: &Engine, vm: &mut Runtime, id: i32) -> R<Option<Link>> {
    let (fields, _) = props::component_fields(e, id)?;
    let area = area(&fields);
    if !(0..32).contains(&area) {
        return Err(host(format!("invalid OffMeshLink area {area}")));
    }
    if area == 1 {
        return Ok(None);
    }
    let Some(a) = props::object_id(e, vm, id, "m_Start")? else {
        return Ok(None);
    };
    let Some(b) = props::object_id(e, vm, id, "m_End")? else {
        return Ok(None);
    };
    let w = e.world()?;
    Ok(Some(Link {
        kind: 0,
        start: w.world_position(a)?,
        end: w.world_position(b)?,
        owner: w.instance_id(id)?,
        area: area as u32,
        agent: fields.int("m_AgentTypeID").unwrap_or(0) as i32,
        cost: fields.float("m_CostOverride").unwrap_or(-1.) as f32,
        bidirectional: fields.bool("m_BiDirectional").unwrap_or(true),
        active: fields.bool("m_Activated").unwrap_or(true),
        width: 0.,
        rotation: Quat::IDENTITY,
    }))
}

pub(super) fn threshold(f: &Fields) -> Option<f32> {
    Some(f.float("agentRadius")?.min(f.float("agentClimb")?) as f32)
}

fn moved(previous: &Link, next: &Link, threshold: f32) -> bool {
    let limit = threshold * threshold;
    previous.start.distance_squared(next.start) > limit
        || previous.end.distance_squared(next.end) > limit
}

fn refresh(e: &Engine, vm: &mut Runtime, id: i32, force: bool) -> R<()> {
    let entry = data(e)?.baked.scene_links.get(&id).copied();
    let force = force || entry.is_none_or(|entry| entry.dirty);
    if !force && props::get_num(e, id, "m_AutoUpdatePositions", 0.)? == 0. {
        return Ok(());
    }
    let next = snapshot(e, vm, id)?;
    let mut nav = data(e)?;
    if !force {
        let Some(next) = &next else {
            return Ok(());
        };
        if let Some((handle, threshold)) = entry.and_then(|r| r.connection)
            && let Some(old) = nav.baked.links.get(&handle)
            && !moved(old, next, threshold)
        {
            return Ok(());
        }
    }
    // A0C8EE snapshots the smaller of radius and climb at registration.
    // 9F92DF uses the project agent settings. 9F9391 uses the manager's
    // last build dimensions (9FAD5D). A0807A initializes the component
    // before either of those sources exists.
    let connection = next.map(|link| {
        let limit = nav
            .agents
            .iter()
            .find(|(_, f)| f.int("agentTypeID") == Some(i64::from(link.agent)))
            .and_then(|(_, f)| threshold(f))
            .or(nav.baked.link_threshold)
            .unwrap_or(0.5);
        (link, limit)
    });
    if nav.baked.publish(id, connection)? {
        nav.agent_runtime.invalidate(None);
    }
    Ok(())
}

pub(in crate::native::bind::nav_settings) fn refresh_scene_links(
    e: &Engine,
    vm: &mut Runtime,
    force: bool,
) -> R<()> {
    let ids = e.world()?.component_ids(191).to_vec();
    let mut live = BTreeSet::new();
    for id in ids {
        if active(e, id)? {
            live.insert(id);
            refresh(e, vm, id, force)?;
        }
    }
    let mut nav = data(e)?;
    let mut changed = false;
    let Instances {
        scene_links, links, ..
    } = &mut nav.baked;
    scene_links.retain(|id, record| {
        if live.contains(id) {
            return true;
        }
        if let Some((handle, _)) = record.connection {
            changed |= links.remove(&handle).is_some();
        }
        false
    });
    if changed {
        nav.agent_runtime.invalidate(None);
    }
    Ok(())
}

fn update_live(e: &Engine, id: i32, update: impl FnOnce(&mut Link)) -> R<()> {
    let mut nav = data(e)?;
    if let Some(handle) = nav.baked.component_handle(id)
        && let Some(link) = nav.baked.links.get_mut(&handle)
    {
        let previous = *link;
        update(link);
        if previous != *link {
            nav.agent_runtime.invalidate(None);
        }
    }
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    props::table(
        vm,
        e,
        TYPE,
        &[
            (
                "autoUpdatePositions",
                "m_AutoUpdatePositions",
                P::Bool(false),
            ),
            ("biDirectional", "m_BiDirectional", P::Bool(true)),
        ],
    );
    for (property, field) in [("startTransform", "m_Start"), ("endTransform", "m_End")] {
        on(
            vm,
            e,
            TYPE,
            &[&format!("get_{property}")],
            0,
            false,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                Ok(Some(props::get_object(e, vm, id, field)?))
            },
        );
        on(
            vm,
            e,
            TYPE,
            &[&format!("set_{property}")],
            1,
            false,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let requested = e.world()?.try_id(&a[1]);
                if props::object_id(e, vm, id, field)? != requested {
                    props::set_object(e, id, field, &a[1])?;
                    // A530A7 and A52F67 copy autoUpdatePositions into the
                    // dirty bit. A manual endpoint edit waits for UpdatePositions.
                    let auto = props::get_num(e, id, "m_AutoUpdatePositions", 0.)? != 0.;
                    data(e)?.baked.scene_links.entry(id).or_default().dirty = auto;
                }
                Ok(None)
            },
        );
    }
    on(vm, e, TYPE, &["UpdatePositions"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        if active(e, id)? {
            refresh(e, vm, id, true)?;
        }
        Ok(None)
    });
    on(vm, e, TYPE, &["get_occupied"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let nav = data(e)?;
        Ok(boolean(
            nav.baked
                .component_handle(id)
                .is_some_and(|h| nav.agent_runtime.occupies(h)),
        ))
    });
    on(vm, e, TYPE, &["get_activated"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(props::get_num(e, id, "m_Activated", 1.)? != 0.))
    });
    on(vm, e, TYPE, &["set_activated"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let value = bool_arg(&a[1])?;
        if (props::get_num(e, id, "m_Activated", 1.)? != 0.) == value {
            return Ok(None);
        }
        props::update_fields(e, id, |f| {
            props::set_field(f, "m_Activated", Field::Bool(value))
        })?;
        update_live(e, id, |l| l.active = value)?;
        Ok(None)
    });
    on(vm, e, TYPE, &["get_costOverride"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(
            props::get_num(e, id, "m_CostOverride", -1.)? as f32,
        )))
    });
    on(vm, e, TYPE, &["set_costOverride"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let value = f32_arg(&a[1])?;
        if props::get_num(e, id, "m_CostOverride", -1.)? as f32 == value {
            return Ok(None);
        }
        props::update_fields(e, id, |f| {
            props::set_field(f, "m_CostOverride", Field::Float(f64::from(value)))
        })?;
        update_live(e, id, |l| l.cost = value)?;
        Ok(None)
    });
    on(
        vm,
        e,
        TYPE,
        &["get_area", "get_navMeshLayer"],
        0,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(Value::I32(props::with_fields(e, id, |f, _| area(f))?)))
        },
    );
    on(
        vm,
        e,
        TYPE,
        &["set_area", "set_navMeshLayer"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let value = a[1].as_i32()?;
            if !(0..32).contains(&value) {
                return Err(host(format!("invalid OffMeshLink area {value}")));
            }
            if props::with_fields(e, id, |f, _| area(f))? != value {
                props::update_fields(e, id, |f| {
                    props::set_field(f, "m_AreaIndex", Field::Int(i64::from(value)))
                })?;
                if active(e, id)? {
                    refresh(e, vm, id, true)?;
                }
            }
            Ok(None)
        },
    );
}

#[test]
fn explicit_refresh_replaces_a_connection_even_without_motion() {
    use glam::Vec3;
    let build = Fields(vec![
        ("agentRadius".into(), Field::Float(0.5)),
        ("agentClimb".into(), Field::Float(0.25)),
    ]);
    assert_eq!(threshold(&build), Some(0.25));
    let mut table = Instances::default();
    let mut link = Link {
        kind: 0,
        start: Vec3::ZERO,
        end: Vec3::X,
        owner: 19,
        active: true,
        area: 3,
        agent: 4,
        bidirectional: true,
        cost: 2.,
        width: 0.,
        rotation: Quat::IDENTITY,
    };
    assert!(table.publish(19, Some((link, 0.25))).unwrap());
    let handle = table.component_handle(19).unwrap();
    assert!(table.publish(19, Some((link, 0.25))).unwrap());
    assert!(!table.links.contains_key(&handle));
    let handle = table.component_handle(19).unwrap();
    let previous = link;
    link.end.y += 0.25;
    assert!(!moved(&previous, &link, 0.25));
    link.start.z -= 0.5;
    assert!(moved(&previous, &link, 0.25));
    assert!(table.publish(19, Some((link, 0.25))).unwrap());
    assert!(!table.links.contains_key(&handle));
    let handle = table.component_handle(19).unwrap();
    assert_eq!(table.links[&handle].start, link.start);
    assert!(table.publish(19, None).unwrap());
    assert!(!table.publish(19, None).unwrap());
    assert!(table.links.is_empty());
}

#[test]
fn serialized_link_area_uses_the_component_layout() {
    let mut f = Fields(vec![("m_NavMeshLayer".into(), Field::Int(5))]);
    assert_eq!(area(&f), 5);
    props::set_field(&mut f, "m_AreaIndex", Field::Int(9));
    assert_eq!(area(&f), 9);
}
