// SPDX-License-Identifier: MPL-2.0
//! Legacy TrackingSpaceType.Stationary and TrackingOriginMode.Device are
//! both zero. The XRInputSubsystem API uses the flag Device = 1. VRTestMock
//! provides device poses but no calibrated floor or stage reference.
use super::subsystems::instance_ptr;
use super::*;

const INPUT: &str = "UnityEngine.XR.XRInputSubsystem";
const DEVICE_ORIGIN: i32 = 1;

fn recenter(e: &Engine, vm: &mut Runtime) -> R<bool> {
    let (changed, instance) = {
        let mut input = e.input()?;
        let tracking = &mut input.tracking;
        let Some(changed) = tracking.recenter() else {
            return Ok(false);
        };
        (changed, tracking.registry.running_instance())
    };
    // InvokeTrackingOriginUpdatedEvent resolves the live instance by its
    // native handle. It can invoke guest code, so release the input lock.
    if changed
        && let Some(ptr) = instance
        && let Some(ty) = e.managed_type_if_loaded(vm, INPUT)?
        && let Ok(method) =
            vm.find_method(ty.assembly, INPUT, "InvokeTrackingOriginUpdatedEvent", 1)
    {
        vm.invoke(method, &[Value::NativeInt(ptr)])?;
    }
    Ok(true)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    const DEVICE: &str = "UnityEngine.XR.XRDevice";
    on(
        vm,
        e,
        "UnityEngine.XR.InputTracking",
        &["Recenter"],
        0,
        true,
        |e, vm, _| {
            recenter(e, vm)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        DEVICE,
        &["get_trackingOriginMode"],
        0,
        true,
        |e, _, _| {
            let device = e.input()?.tracking.devices().next().is_some();
            Ok(Some(Value::I32(if device { 0 } else { 2 })))
        },
    );
    on(
        vm,
        e,
        DEVICE,
        &["SetTrackingSpaceType"],
        1,
        true,
        |e, _, a| {
            let stationary = a[0].as_i32()? == 0;
            Ok(boolean(
                stationary && e.input()?.tracking.devices().next().is_some(),
            ))
        },
    );
}

pub(super) fn install_input(vm: &mut Runtime, e: &Shared, owner: &'static str) {
    on(vm, e, owner, &["GetIndex"], 0, false, |e, vm, a| {
        let ptr = instance_ptr(e, vm, &a[0])?;
        let input = e.input()?;
        input.tracking.registry.validate(ptr)?;
        Ok(Some(Value::I32(input.tracking.provider_index())))
    });
    on(
        vm,
        e,
        owner,
        &["TryGetDeviceIds_AsList"],
        1,
        false,
        |e, vm, a| {
            let ptr = instance_ptr(e, vm, &a[0])?;
            let ids = {
                let input = e.input()?;
                input.tracking.registry.validate(ptr)?;
                input
                    .tracking
                    .devices()
                    .map(|(_, id)| Value::I64(id))
                    .collect()
            };
            devices::write_list(e, vm, &a[1], devices::DEVICE_ID, ids)?;
            Ok(None)
        },
    );
    on(vm, e, owner, &["TryRecenter"], 0, false, |e, vm, a| {
        let ptr = instance_ptr(e, vm, &a[0])?;
        let running = e.input()?.tracking.registry.running(ptr)?;
        Ok(boolean(running && recenter(e, vm)?))
    });
    on(
        vm,
        e,
        owner,
        &["TrySetTrackingOriginMode"],
        1,
        false,
        |e, vm, a| {
            let ptr = instance_ptr(e, vm, &a[0])?;
            let input = e.input()?;
            Ok(boolean(
                input.tracking.registry.running(ptr)?
                    && !input.tracking.nodes.is_empty()
                    && a[1].as_i32()? == DEVICE_ORIGIN,
            ))
        },
    );
    on(
        vm,
        e,
        owner,
        &["GetTrackingOriginMode", "GetSupportedTrackingOriginModes"],
        0,
        false,
        |e, vm, a| {
            let ptr = instance_ptr(e, vm, &a[0])?;
            let input = e.input()?;
            let active = input.tracking.registry.running(ptr)? && !input.tracking.nodes.is_empty();
            Ok(Some(Value::I32(if active { DEVICE_ORIGIN } else { 0 })))
        },
    );
    on(
        vm,
        e,
        owner,
        &["TryGetBoundaryPoints_AsList"],
        1,
        false,
        |e, vm, a| {
            let ptr = instance_ptr(e, vm, &a[0])?;
            if !e.input()?.tracking.registry.running(ptr)? {
                return Ok(boolean(false));
            }
            let Some(points) = output::geometry(e, vm, 1)? else {
                return Ok(boolean(false));
            };
            devices::write_list(e, vm, &a[1], "UnityEngine.Vector3", points)?;
            Ok(boolean(true))
        },
    );
}
