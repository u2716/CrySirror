// SPDX-License-Identifier: MPL-2.0
//! Checked guest transfers for Unity object and Transform icalls.
//! The normal binding owns type discovery and the world owns transform
//! semantics. Only the temporary boxed CLR arguments can be elided here.
use super::*;
use crate::native::{
    R,
    bind::core::{VECTOR_TRANSFORMS, Xf},
    world::World,
};
use glam::{Quat, Vec3};

#[derive(Clone, Copy)]
pub(super) enum Transfer {
    ActiveAndEnabled,
    ChildCount,
    Child,
    ObjectName,
    Map(Xf),
    Read3(fn(&World, i32) -> R<Vec3>),
    Write3(fn(&mut World, i32, Vec3) -> R<()>),
    Read4(fn(&World, i32) -> R<Quat>),
    Write4(fn(&mut World, i32, Quat) -> R<()>),
}

impl Transfer {
    pub(super) fn behaviour(
        vm: &mut Runtime,
        signature: &str,
        is_static: bool,
        result_name: &str,
        args: &[Shape],
        result: &Shape,
    ) -> Option<Self> {
        // Boolean and Byte share an ABI shape. Require the actual return
        // type as well as the exact zero-argument managed receiver overload.
        (!is_static
            && signature == "UnityEngine.Behaviour::get_isActiveAndEnabled()"
            && result_name == "System.Boolean"
            && matches!(args, [Shape::Engine(ty)] if vm.type_name(ty).ok()?.as_str() == "UnityEngine.Behaviour")
            && matches!(result, Shape::Integer(1, false)))
            .then_some(Self::ActiveAndEnabled)
    }

    pub(super) fn bind(
        vm: &mut Runtime,
        engine: &Shared,
        owner: &str,
        method: &str,
        args: &[Shape],
        result: &Shape,
    ) -> Option<Self> {
        let [Shape::Engine(receiver), rest @ ..] = args else {
            return None;
        };
        if vm.type_name(receiver).ok()? != owner {
            return None;
        }
        if owner == "UnityEngine.Object" && method == "GetName"
            && rest.is_empty() && matches!(result, Shape::Text)
        {
            return Some(Self::ObjectName);
        }
        if owner != "UnityEngine.Transform" { return None; }
        match (method, rest, result) {
            ("get_childCount", [], Shape::Integer(4, true)) => return Some(Self::ChildCount),
            ("GetChild", [Shape::Integer(4, true)], Shape::Engine(ty))
                if vm.type_name(ty).ok()? == owner => return Some(Self::Child),
            (_, _, Shape::Void) => {}
            _ => return None,
        }
        // Validate the CLR's actual lane order as well as the ABI width.
        // Different layouts and native-pointer receivers keep the full bridge.
        let mut lanes = |shape: &Shape, name: &str, n: usize| -> Option<()> {
            let Shape::PlainRef(ty, size) = shape else {
                return None;
            };
            if *size != n * 4 || vm.type_name(ty).ok()? != name {
                return None;
            }
            let probe = [1.25_f32, -2.5, 3.75, -4.];
            let value = vm
                .native_value_from_image(ty, &probe.map(f32::to_le_bytes).as_flattened()[..*size])
                .ok()?;
            (engine.layouts.read(vm, name, &value).ok()? == probe[..n]).then_some(())
        };
        let vec3 = "UnityEngine.Vector3";
        if let [a, b] = rest {
            let (_, _, map) = VECTOR_TRANSFORMS
                .into_iter()
                .find(|(legacy, injected, _)| {
                    legacy.contains(&method) || injected.contains(&method)
                })?;
            lanes(a, vec3, 3)?;
            lanes(b, vec3, 3)?;
            return Some(Self::Map(map));
        }
        let [value] = rest else { return None };
        let op = match method {
            "get_position_Injected" => Self::Read3(World::world_position),
            "get_localPosition_Injected" => Self::Read3(World::local_position),
            "get_localScale_Injected" => Self::Read3(|w, t| Ok(w.tr(t)?.scale)),
            "get_lossyScale_Injected" => Self::Read3(World::lossy_scale),
            "get_rotation_Injected" => Self::Read4(World::world_rotation),
            "get_localRotation_Injected" => Self::Read4(|w, t| Ok(w.tr(t)?.rotation)),
            "set_position_Injected" => Self::Write3(World::set_world_position),
            "set_localPosition_Injected" => Self::Write3(World::set_local_position),
            "set_rotation_Injected" => Self::Write4(World::set_world_rotation),
            "set_localRotation_Injected" => Self::Write4(World::set_local_rotation),
            _ => return None,
        };
        match op {
            Self::Read4(_) | Self::Write4(_) => lanes(value, "UnityEngine.Quaternion", 4)?,
            _ => lanes(value, vec3, 3)?,
        }
        Some(op)
    }

    pub(super) fn invoke(self, bridge: &GuestBridge) -> Res<Option<Out>> {
        let mut m = bridge.machine.borrow_mut();
        let object = m.arg(0)?;
        if object == 0 {
            return Ok(None);
        }
        let Some(ptr) = object.checked_add(bridge.cached_ptr) else {
            return Err(Stop::Error("invalid Transform pointer".into()));
        };
        let header = m.r64(ptr)?;
        if header == 0 {
            return Ok(None);
        }
        let offset = header
            .checked_add(12)
            .ok_or_else(|| Stop::Error("invalid Transform header".into()))?;
        let id = m.r32(offset)? as i32;
        if !bridge
            .wrappers
            .borrow()
            .get(&id)
            .is_some_and(|w| w.world_owned && w.header == header)
        {
            return Ok(None);
        }
        let mut world = clr(bridge.engine.world())?;
        if matches!(self, Self::ActiveAndEnabled) {
            let Ok(obj) = world.obj(id) else { return Ok(None) };
            return Ok(crate::native::bind::core::legacy_behaviour_active(&world, &obj.kind)
                .map(|active| Out::Ret(u64::from(active))));
        }
        if matches!(self, Self::ObjectName) {
            if world.obj(id).is_err() { return Ok(None); }
            let mut scratch = [0; 64];
            let name = clr(crate::native::bind::core::object_name_ref(&world, id))?;
            let units = text::name_units(name, &mut scratch);
            drop(world);
            // Always allocate a fresh managed string. Names are mutable
            // and the GC may run while the guest allocates the result.
            return Ok(Some(Out::Ret(text::new(&mut m, &units)?)));
        }
        if world.tr(id).is_err() { return Ok(None); }
        if matches!(self, Self::ChildCount) {
            return Ok(Some(Out::Ret(clr(world.visible_child_count(id))? as u64)));
        }
        let operand = m.arg(1)?;
        if matches!(self, Self::Child) {
            // Preserve exception delivery and first-use wrapper construction
            // in the ordinary bridge. Handles remain owned by the live world.
            let Some(child) = clr(world.visible_child_at(id, operand as i32))? else {
                return Ok(None);
            };
            if world.tr(child).is_err() { return Ok(None); }
            drop(world);
            let Some(handle) = bridge.wrappers.borrow().get(&child).copied()
                .filter(|entry| entry.world_owned) else { return Ok(None); };
            let ptr = bridge.guest.target(&mut m, handle.handle)?;
            return Ok(Some(Out::Ret(ptr)));
        }
        let target = if matches!(self, Self::Map(_)) { m.arg(2)? } else { operand };
        if operand == 0 || target == 0 { return Ok(None); }
        match self {
            Self::ActiveAndEnabled | Self::ChildCount | Self::Child | Self::ObjectName => unreachable!(),
            Self::Map(map) => {
                let input = read3(&mut m, operand)?;
                let out = clr(map(&world, id, input))?;
                m.write(target, out.to_array().map(f32::to_le_bytes).as_flattened())?;
            }
            Self::Read3(read) => {
                let out = clr(read(&world, id))?;
                m.write(target, out.to_array().map(f32::to_le_bytes).as_flattened())?;
            }
            Self::Write3(write) => clr(write(&mut world, id, read3(&mut m, operand)?))?,
            Self::Read4(read) => {
                let out = clr(read(&world, id))?;
                m.write(target, out.to_array().map(f32::to_le_bytes).as_flattened())?;
            }
            Self::Write4(write) => {
                let bytes = m.read_array::<16>(operand)?;
                let lanes: [[u8; 4]; 4] = bytes.as_chunks::<4>().0.try_into().unwrap();
                let q = Quat::from_array(lanes.map(f32::from_le_bytes));
                clr(write(&mut world, id, q))?;
            }
        }
        Ok(Some(Out::Ret(0)))
    }
}

fn read3(m: &mut Machine, address: u64) -> Res<Vec3> {
    let bytes = m.read_array::<12>(address)?;
    let lanes: [[u8; 4]; 3] = bytes.as_chunks::<4>().0.try_into().unwrap();
    Ok(Vec3::from_array(lanes.map(f32::from_le_bytes)))
}

#[cfg(test)]
#[test]
fn behaviour_transfer_requires_instance_boolean_getter() {
    const SIG: &str = "UnityEngine.Behaviour::get_isActiveAndEnabled()";
    let mut vm = Runtime::with_game_config(Default::default());
    let receiver = [Shape::Engine(vm.builtin("UnityEngine.Behaviour"))];
    let other = [Shape::Engine(vm.builtin("UnityEngine.Transform"))];
    let byte = Shape::Integer(1, false);
    let mut accepts = |signature: &str, static_call, name: &str, args: &[Shape], result: &Shape| {
        Transfer::behaviour(&mut vm, signature, static_call, name, args, result).is_some()
    };
    assert!(accepts(SIG, false, "System.Boolean", &receiver, &byte));
    assert!(!accepts(SIG, true, "System.Boolean", &receiver, &byte));
    assert!(!accepts(SIG, false, "System.Byte", &receiver, &byte));
    assert!(!accepts(SIG, false, "System.Boolean", &receiver, &Shape::Integer(4, true)));
    assert!(!accepts(SIG, false, "System.Boolean", &[], &byte));
    assert!(!accepts(SIG, false, "System.Boolean", &other, &byte));
    assert!(!accepts(SIG, false, "System.Boolean", &[Shape::Pointer], &byte));
    for signature in [
        "UnityEngine.Behaviour::get_enabled()",
        "UnityEngine.Behaviour::get_isActiveAndEnabled_Injected(System.IntPtr)",
        "UnityEngine.Behaviour::get_isActiveAndEnabled(System.Int32)",
    ] {
        assert!(!accepts(signature, false, "System.Boolean", &receiver, &byte));
    }
}
