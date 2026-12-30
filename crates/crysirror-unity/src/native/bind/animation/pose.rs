// SPDX-License-Identifier: MPL-2.0
//! Resolve clip-relative binding paths in the live hierarchy and apply
//! sampled properties before LateUpdate and the canvas rebuild.
use super::slots;
use crate::animator::{Binding, crc32};
use crate::native::{Engine, R, world::World};
use crysirror_dotnet::clr::{Runtime, Value};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod rotation_tests;

pub(super) fn targets(w: &World, root: i32) -> R<HashMap<u32, i32>> {
    let mut out = HashMap::new();
    let mut stack = vec![(root, String::new())];
    let mut seen = HashSet::new();
    while let Some((go, path)) = stack.pop() {
        if !seen.insert(go) {
            continue;
        }
        out.entry(crc32(&path)).or_insert(go);
        let tr = w.tr(w.transform_of(go)?)?;
        for &child in tr.children.iter().rev() {
            let go = w.tr(child)?.go;
            let name = &w.obj(go)?.name;
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            stack.push((go, path));
        }
    }
    Ok(out)
}

/// Read the live rest pose before a Timeline graph writes an animated channel.
pub(super) fn rest(
    e: &Engine,
    vm: &mut Runtime,
    root: i32,
    types: &[String],
    bindings: &[(Binding, usize)],
) -> R<Vec<Option<f32>>> {
    let mut bound = slots::Root::open(e, root)?;
    let mut values = Vec::with_capacity(bindings.len());
    for (b, k) in bindings {
        let Some(go) = bound.target(b.path)? else {
            values.push(None);
            continue;
        };
        values.push(match (b.class_id, b.attribute) {
            (4, 1..=3) => {
                let w = e.world()?;
                let tr = w.transform_of(go)?;
                Some(match b.attribute {
                    1 => w.local_position(tr)?[*k],
                    2 => w.tr(tr)?.rotation.to_array()[*k],
                    _ => w.tr(tr)?.scale[*k],
                })
            }
            // Muscles and controller parameters are not hierarchy properties.
            (95, _) => None,
            _ => bound.read(vm, go, b, script_name(b, types))?,
        });
    }
    Ok(values)
}

/// The script class a binding names; unnamed bindings match by field.
pub(super) fn script_name<'a>(b: &Binding, types: &'a [String]) -> Option<&'a str> {
    b.script.path_id.checked_sub(1).and_then(|i| types.get(i as usize)).map(String::as_str)
}

pub(super) fn apply(
    e: &Engine,
    vm: &mut Runtime,
    root: i32,
    script_types: &[String],
    values: &[(Binding, usize, f32)],
) -> R<()> {
    if values.is_empty() {
        return Ok(());
    }
    let mut bound = slots::Root::open(e, root)?;
    let mut changed = Vec::new();
    let trace = super::pose_trace::active();
    let mut pending = values;
    while let Some(((b, _, value), rest)) = pending.split_first() {
        // A clip has a scalar curve per lane. Committing each lane used to
        // walk the entire subtree up to 13 times for one local TRS. Merge
        // only adjacent writes to the same transform; a script property in
        // between may observe the pose and must see all preceding changes.
        if b.class_id == 4 && matches!(b.attribute, 1..=3) {
            let count = 1 + rest.iter().take_while(|(next, _, _)| {
                next.class_id == 4 && next.path == b.path && matches!(next.attribute, 1..=3)
            }).count();
            let group = &pending[..count];
            pending = &pending[count..];
            let Some(go) = bound.target(b.path)? else { continue };
            let mut w = e.world()?;
            let id = w.transform_of(go)?;
            let mut channels = 0;
            let mut rotation = [0.; 4];
            let mut rotation_mask = 0u8;
            for (binding, channel, value) in group {
                match binding.attribute {
                    1 => {
                        let mut p = w.local_position(id)?;
                        p[*channel] = *value;
                        w.write_local_position(id, p)?;
                    }
                    2 => {
                        if rotation_mask == 0 {
                            rotation = w.tr(id)?.rotation.to_array();
                        }
                        rotation[*channel] = *value;
                        rotation_mask |= 1 << *channel;
                    }
                    3 => w.tr_mut(id)?.scale[*channel] = *value,
                    _ => unreachable!(),
                }
                channels |= 1 << (binding.attribute - 1);
            }
            if rotation_mask != 0 {
                // Interpolating four scalar curves need not preserve length.
                // Normalize once, after all lanes have arrived. A partial
                // write must leave every unanimated component untouched.
                let q = glam::Quat::from_array(rotation);
                w.tr_mut(id)?.rotation = if rotation_mask == 0b1111 {
                    crate::native::world::unit_rotation(q)
                } else {
                    q
                };
            }
            w.mark_animated(id, channels);
            if trace {
                super::pose_trace::applied(e, root, id, b.path, group);
            }
            continue;
        }
        pending = rest;
        let Some(go) = bound.target(b.path)? else { continue };
        if b.class_id == 95 {
            super::clips::AnimatorCurve::classify(b.custom, b.attribute).report(e)?;
            continue;
        }
        if let Some(id) = bound.write(vm, go, b, script_name(b, script_types), *value)?
            && !changed.contains(&id)
        {
            changed.push(id);
        }
    }
    drop(bound);
    slots::notify(e, vm, changed)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn verify_raycast_target(e: &Engine, vm: &mut Runtime) -> anyhow::Result<()> {
    let image = e.managed_type(vm, "UnityEngine.UI.Image")?;
    let graphic = e.managed_type(vm, "UnityEngine.UI.Graphic")?;
    let go = crate::native::bind::core::create_game_object(e, vm, None, "animated", false)?;
    let id = crate::native::bind::core::add_component(e, vm, go, &image)?;
    let wrapper = e.world()?.wrapper(id)?;
    let getter = vm.find_method(
        graphic.assembly,
        "UnityEngine.UI.Graphic",
        "get_raycastTarget",
        0,
    )?;
    let binding = Binding {
        path: 0,
        attribute: 4228073214,
        class_id: 114,
        script: crate::PPtr {
            file_id: 0,
            path_id: 1,
        },
        pptr: false,
        custom: 24,
        curves: 1,
    };
    assert_eq!(binding.attribute, crc32("m_RaycastTarget"));
    let types = vec!["UnityEngine.UI.Image".to_owned()];
    let original = rest(e, vm, go, &types, &[(binding.clone(), 0)])?[0].unwrap();
    let read = |vm: &mut Runtime| -> anyhow::Result<i32> {
        Ok(vm
            .invoke(getter.clone(), std::slice::from_ref(&wrapper))?
            .unwrap()
            .as_i32()?)
    };
    for n in [0., 1., 1., original] {
        apply(e, vm, go, &types, &[(binding.clone(), 0, n)])?;
        assert_eq!(read(vm)?, n as i32);
        assert_eq!(rest(e, vm, go, &types, &[(binding.clone(), 0)])?, [Some(n)]);
    }
    let other = vec!["UnityEngine.UI.RawImage".to_string()];
    apply(e, vm, go, &other, &[(binding, 0, 1. - original)])?;
    assert_eq!(read(vm)?, original as i32);
    Ok(())
}


#[test]
#[ignore = "requires a player CoreModule for Transform hierarchy and animation"]
fn installed_adjacent_transform_curves_preserve_child_and_channel_flags() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use glam::{Quat, Vec3};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2019.4.9f1", [320, 180]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Pose", "Pose.unity", 0);
    e.world()?.active_scene = scene;
    let root = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "hand", false)?;
    let a = e.world()?.transform_of(root)?;
    let b = e.world()?.transform_of(child)?;
    {
        let mut world = e.world()?;
        world.set_parent(b, Some(a), false)?;
        for id in [a, b] {
            world.tr_mut(id)?.has_changed = false;
            world.transform_watchers.insert(id, 0);
        }
    }
    let lane = |path: &str, attribute, channel, x| (Binding {
        path: crc32(path), attribute, class_id: 4, script: Default::default(),
        pptr: false, custom: 0, curves: if attribute == 2 { 4 } else { 3 },
    }, channel, x);
    apply(&e, &mut vm, root, &[], &[
        lane("", 1, 0, 1.), lane("", 1, 1, 2.), lane("", 1, 2, 3.),
        lane("", 2, 2, 1.), lane("", 2, 3, 0.), lane("", 3, 0, 2.),
        lane("missing", 1, 0, 100.), lane("hand", 1, 0, 1.),
        lane("", 1, 0, 4.),
    ])?;
    let world = e.world()?;
    assert_eq!(world.local_position(a)?, Vec3::new(4., 2., 3.));
    assert_eq!(world.tr(a)?.rotation, Quat::from_xyzw(0., 0., 1., 0.));
    assert_eq!(world.tr(a)?.scale, Vec3::new(2., 1., 1.));
    assert_eq!(world.world_position(b)?, Vec3::new(2., 2., 3.));
    assert!(world.tr(a)?.has_changed && world.tr(b)?.has_changed);
    assert_eq!(world.transform_watchers[&a], 0b111_1111);
    assert_eq!(world.transform_watchers[&b], 0b100_1111);
    Ok(())
}
