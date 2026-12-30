// SPDX-License-Identifier: MPL-2.0
//! The built-in test provider is explicitly driven by the VR module. Its
//! controller state shares InputManager mappings, never host keyboard events.
use super::*;
use crate::native::{
    math::{bool_arg, f32_arg},
    text,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
const MOCK: &str = "UnityEngine.Internal.VR.VRTestMock";
const T: &str = "UnityEngine.XR.InputTracking";
const NODE_STATE: &str = "UnityEngine.XR.XRNodeState";
pub(super) const NAMES: [&str; 9] = [
    "LeftEye",
    "RightEye",
    "CenterEye",
    "Head",
    "LeftHand",
    "RightHand",
    "GameController",
    "TrackingReference",
    "HardwareTracker",
];

// TimeConverter.LocalDateTimeToUnixTimeMilliseconds converts UTC DateTime
// ticks to TotalMilliseconds, then uses Convert.ToInt64 (ties to even).
fn unix_ms(time: SystemTime) -> i64 {
    let ticks = match time.duration_since(UNIX_EPOCH) {
        Ok(dt) => (dt.as_nanos() / 100) as i128,
        Err(err) => -((err.duration().as_nanos() / 100) as i128),
    };
    (ticks as f64 / 10_000.0).round_ties_even() as i64
}

fn sample_time() -> Option<i64> {
    crysirror_dotnet::clr::platform::HostPlatform::current()
        .clock_backend
        .then(|| unix_ms(SystemTime::now()))
}

// Bound memory per node independently of the session's lifetime. A historical
// query only succeeds for an observed millisecond, never a predicted pose.
const HISTORY_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sample {
    pub(super) flags: i32,
    pub(super) position: Vec3,
    pub(super) rotation: Quat,
}

#[derive(Clone, Debug)]
pub(super) struct Device {
    pub(super) id: i64,
    sample: Option<(Vec3, Quat)>,
    history: Arc<VecDeque<(i64, Sample)>>,
}

// InputTracking.TrackingStateEventType
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Added = 0,
    Removed = 1,
    Acquired = 2,
    Lost = 3,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct Tracking {
    automation: Automation,
    pub(crate) boundary: output::Boundary,
    // Only an explicit association with this session's live device id
    // enables output. The identity of an XRNode alone is insufficient.
    pub(crate) haptics: BTreeMap<i64, std::sync::Arc<dyn output::Haptics>>,
    pub(super) registry: super::subsystems::Registry,
    pub(super) nodes: BTreeMap<i32, Device>,
    last_id: i64,
    announced: BTreeMap<i32, (i64, bool)>,
    connected: BTreeSet<i64>,
    publishing: bool,
    pads: Vec<(String, [f32; 28])>,
    origin: Vec3,
    yaw: Quat,
    disabled: bool,
}
impl Tracking {
    // Linux GetJoystickIsPreconfigured compares connected device names with
    // strcmp, not an axis mapping or a case-insensitive substring.
    pub(crate) fn named_controller(&self, name: &[u8]) -> bool {
        let c_name = |s: &[u8]| s.iter().position(|b| *b == 0).unwrap_or(s.len());
        let key = &name[..c_name(name)];
        self.pads.iter().any(|(pad, _)| {
            let bytes = pad.as_bytes();
            &bytes[..c_name(bytes)] == key
        })
    }
    #[cfg(test)]
    pub(crate) fn set_test_controller(&mut self, name: Option<&str>) {
        self.pads.clear();
        if let Some(name) = name {
            self.pads.push((name.to_owned(), [0.; 28]));
        }
    }
    pub(crate) fn names(&self) -> Vec<String> {
        self.pads.iter().map(|p| p.0.clone()).collect()
    }
    pub(crate) fn axis(&self, pad: i64, index: i64) -> f32 {
        self.pads
            .iter()
            .enumerate()
            .filter(|(i, _)| pad == 0 || pad == *i as i64 + 1)
            .filter_map(|(_, (_, axes))| axes.get(index as usize).copied())
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or_default()
    }
    fn controller(&self, name: &str) -> R<usize> {
        self.pads
            .iter()
            .position(|p| p.0 == name)
            .ok_or_else(|| host("unknown VR test controller"))
    }
    fn reset(&mut self) {
        // Reset the test source only. The class map and the managed instance
        // are owned by SubsystemManager, and old device handles stay stale.
        *self = Self {
            registry: std::mem::take(&mut self.registry),
            automation: std::mem::take(&mut self.automation),
            boundary: std::mem::take(&mut self.boundary),
            last_id: self.last_id,
            announced: std::mem::take(&mut self.announced),
            connected: std::mem::take(&mut self.connected),
            publishing: self.publishing,
            ..Self::default()
        };
    }
    pub(super) fn register(&mut self, node: i32) -> R<&mut Device> {
        use std::collections::btree_map::Entry;
        let provider = i64::from(self.provider_index()) << 32;
        match self.nodes.entry(node) {
            Entry::Occupied(slot) => Ok(slot.into_mut()),
            Entry::Vacant(slot) => {
                self.last_id = self
                    .last_id
                    .checked_add(1)
                    .filter(|id| *id <= i64::from(u32::MAX))
                    .ok_or_else(|| host("XR device id overflow"))?;
                Ok(slot.insert(Device {
                    id: provider | self.last_id,
                    sample: None,
                    history: Arc::default(),
                }))
            }
        }
    }
    // InputDevice.get_subsystem compares the upper 32 bits with GetIndex.
    // A replacement subsystem must not match a destroyed instance's devices.
    pub(super) fn provider_index(&self) -> i32 {
        self.registry.index()
    }
    // VRTestMock registrations survive a stop, but each connection owns its
    // sample history, handle and haptic endpoint. Reserve fresh handles before
    // any callback can restart the subsystem, including from trackingLost.
    pub(super) fn disconnect(&mut self) -> R<BTreeMap<i64, Arc<dyn output::Haptics>>> {
        if self.last_id + self.nodes.len() as i64 > i64::from(u32::MAX) {
            return Err(host("XR device id overflow"));
        }
        for node in std::mem::take(&mut self.nodes).into_keys() {
            self.register(node)?;
        }
        Ok(std::mem::take(&mut self.haptics))
    }
    pub(super) fn devices(&self) -> impl Iterator<Item = (i32, i64)> + '_ {
        self.nodes
            .iter()
            .filter(|_| !self.registry.suspended())
            .map(|(&n, d)| (n, d.id))
    }
    pub(super) fn device_node(&self, id: i64) -> Option<i32> {
        self.devices()
            .find_map(|(n, device)| (device == id).then_some(n))
    }
    fn device_id(&self, node: i32) -> Option<i64> {
        self.devices()
            .find_map(|(n, device)| (node == n).then_some(device))
    }
    fn sample(&self, node: i32) -> Option<(Vec3, Quat)> {
        self.nodes
            .get(&node)
            .filter(|_| !self.registry.suspended())?
            .sample
    }
    pub(super) fn tracking_flags(&self, node: i32) -> i32 {
        if self.sample(node).is_none() {
            0
        } else if self.disabled {
            2
        } else {
            3
        }
    }
    // Only a head or center-eye pose defines a viewing direction. Preserve
    // pitch and roll by aligning the projected forward axis to local +Z.
    pub(super) fn recenter(&mut self) -> Option<bool> {
        let (position, rotation) = self.sample(3).or_else(|| self.sample(2))?;
        if !position.is_finite()
            || !rotation.is_finite()
            || rotation.length_squared() <= f32::EPSILON
        {
            return None;
        }
        let forward = rotation.normalize() * Vec3::Z;
        if forward.x * forward.x + forward.z * forward.z <= f32::EPSILON {
            return None;
        }
        let yaw = Quat::from_rotation_y(-forward.x.atan2(forward.z));
        let changed = self.origin != position || self.yaw != yaw;
        self.origin = position;
        self.yaw = yaw;
        Some(changed)
    }
    pub(super) fn local_point(&self, point: Vec3) -> Vec3 {
        self.yaw * (point - self.origin)
    }
    pub(super) fn clear_origin(&mut self) {
        self.origin = Vec3::ZERO;
        self.yaw = Quat::IDENTITY;
    }
    pub(super) fn pose(&self, node: i32) -> (Vec3, Quat) {
        let Some((position, rotation)) = self.sample(node) else {
            return (Vec3::ZERO, Quat::IDENTITY);
        };
        (
            if self.disabled {
                Vec3::ZERO
            } else {
                self.local_point(position)
            },
            self.yaw * rotation,
        )
    }
    pub(super) fn record(&mut self, node: i32, p: Vec3, q: Quat, millis: Option<i64>) {
        if self.registry.suspended() {
            return;
        }
        let Some(device) = self.nodes.get_mut(&node) else {
            return;
        };
        device.sample = Some((p, q));
        let Some(time) = millis else { return };
        let Some(sample) = self.features(node, None) else {
            return;
        };
        let device = self.nodes.get_mut(&node).expect("registered node");
        let history = Arc::make_mut(&mut device.history);
        // The wall clock may have moved backwards. Keep the earlier samples,
        // replacing the latest entry within a shared millisecond.
        while history.back().is_some_and(|(old, _)| *old >= time) {
            history.pop_back();
        }
        if history.len() == HISTORY_LIMIT {
            history.pop_front();
        }
        history.push_back((time, sample));
    }
    pub(super) fn features(&self, node: i32, millis: Option<i64>) -> Option<Sample> {
        let device = self
            .nodes
            .get(&node)
            .filter(|_| !self.registry.suspended())?;
        if let Some(time) = millis {
            let index = device
                .history
                .binary_search_by_key(&time, |(stamp, _)| *stamp)
                .ok()?;
            return Some(device.history[index].1);
        }
        let (position, rotation) = self.pose(node);
        Some(Sample {
            flags: self.tracking_flags(node),
            position,
            rotation,
        })
    }
    fn next_change(&mut self) -> Option<(i32, i64, Change)> {
        if let Some((&n, &(id, tracked))) = self
            .announced
            .iter()
            .find(|(n, state)| self.device_id(**n) != Some(state.0))
        {
            if tracked {
                self.announced.insert(n, (id, false));
                return Some((n, id, Change::Lost));
            }
            self.announced.remove(&n);
            return Some((n, id, Change::Removed));
        }
        let (n, id, tracked) = self.devices().find_map(|(n, id)| {
            let tracked = self.sample(n).is_some();
            (self.announced.get(&n) != Some(&(id, tracked))).then_some((n, id, tracked))
        })?;
        let change = match self.announced.insert(n, (id, tracked)) {
            None => Change::Added,
            Some(_) if tracked => Change::Acquired,
            Some(_) => Change::Lost,
        };
        Some((n, id, change))
    }
    fn connection_changed(&mut self, node: i32, id: i64, connected: bool) -> bool {
        // A nodeAdded handler can reset the provider before deviceConnected
        // is delivered. Do not announce a disconnect for that unseen id.
        if connected {
            self.device_id(node) == Some(id) && self.connected.insert(id)
        } else {
            self.connected.remove(&id)
        }
    }
    fn states(&self, e: &Engine, vm: &mut Runtime) -> R<Vec<Value>> {
        self.devices()
            .map(|(node, id)| {
                let (pos, rot) = self.pose(node);
                let position = e.layouts.new_vec3(vm, pos)?;
                let rotation = e.layouts.new_quat(vm, rot)?;
                super::super::physics::named(
                    e,
                    vm,
                    NODE_STATE,
                    &[
                        ("m_Type", Value::I32(node)),
                        ("m_AvailableFields", Value::I32(self.tracking_flags(node))),
                        (
                            "m_Tracked",
                            Value::I32(i32::from(self.sample(node).is_some())),
                        ),
                        ("m_UniqueID", Value::I64(id)),
                        ("m_Position", position),
                        ("m_Rotation", rotation),
                    ],
                )
            })
            .collect()
    }
}
fn node(n: i32) -> R<i32> {
    if (0..=8).contains(&n) {
        Ok(n)
    } else {
        Err(host("unknown XR node"))
    }
}
fn key(i: &mut super::super::runtime::InputState, code: i32, down: bool) {
    if down {
        if i.keys.insert(code) {
            i.keys_down.insert(code);
        }
    } else if i.keys.remove(&code) {
        i.keys_up.insert(code);
    }
}

// The read side of a callback must already see the new device list. Release
// the input lock and reconcile one change at a time: a handler can reset the
// provider or register a different device synchronously.
pub(super) fn publish(e: &Engine, vm: &mut Runtime) -> R<()> {
    {
        let mut input = e.input()?;
        // A nodeRemoved callback may add its replacement immediately.
        // Finish the old deviceDisconnected before announcing the new id.
        if input.tracking.publishing {
            return Ok(());
        }
        input.tracking.publishing = true;
    }
    let result = publish_pending(e, vm);
    e.input()?.tracking.publishing = false;
    result
}

fn publish_pending(e: &Engine, vm: &mut Runtime) -> R<()> {
    use crysirror_dotnet::clr::metadata::TypeSig;
    const INPUT: &str = "UnityEngine.XR.InputDevices";
    loop {
        let change = e.input()?.tracking.next_change();
        let Some((node, id, event)) = change else {
            return Ok(());
        };
        if let Some(ty) = e.managed_type_if_loaded(vm, T)?
            && let owner = vm.type_name(&ty)?
            && let Ok(method) = vm.find_method(ty.assembly, &owner, "InvokeTrackingEvent", 4)
        {
            let asm = vm.assembly(method.assembly)?;
            let signature = &asm.method(method.token)?.signature;
            let node_type = if owner == T {
                "UnityEngine.XR.XRNode"
            } else {
                "UnityEngine.VR.VRNode"
            };
            if signature.has_this
                || signature.return_type != TypeSig::Void
                || !matches!(
                    signature.params.as_slice(),
                    [TypeSig::ValueType(kind), TypeSig::ValueType(node), TypeSig::I8, TypeSig::Bool]
                        if asm.type_name(*kind)? == format!("{owner}+TrackingStateEventType")
                           && asm.type_name(*node)? == node_type
                )
            {
                return Err(host("unrecognized XR tracking event signature"));
            }
            let tracked = matches!(event, Change::Added | Change::Acquired)
                && e.input()?.tracking.sample(node).is_some();
            vm.invoke(
                method,
                &[
                    Value::I32(event as i32),
                    Value::I32(node),
                    Value::I64(id),
                    Value::I32(i32::from(tracked)),
                ],
            )?;
        }
        if matches!(event, Change::Acquired | Change::Lost) {
            continue;
        }
        let connected = event == Change::Added;
        if !e.input()?.tracking.connection_changed(node, id, connected) {
            continue;
        }
        if let Some(ty) = e.managed_type_if_loaded(vm, INPUT)?
            && let Ok(method) = vm.find_method(ty.assembly, INPUT, "InvokeConnectionEvent", 2)
        {
            let asm = vm.assembly(method.assembly)?;
            let signature = &asm.method(method.token)?.signature;
            if signature.has_this || signature.return_type != TypeSig::Void {
                return Err(host("unrecognized XR connection callback"));
            }
            let flag = match signature.params.as_slice() {
                [TypeSig::U8, TypeSig::Bool] => connected,
                [TypeSig::U8, TypeSig::ValueType(token)]
                    if asm.type_name(*token)? == "UnityEngine.XR.ConnectionChangeType" =>
                {
                    !connected
                }
                _ => return Err(host("unrecognized XR connection event signature")),
            };
            vm.invoke(method, &[Value::I64(id), Value::I32(i32::from(flag))])?;
        }
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    automation(vm, e);
    on(vm, e, MOCK, &["Reset"], 0, true, |e, vm, _| {
        let mut i = e.input()?;
        let motors = std::mem::take(&mut i.tracking.haptics);
        i.tracking.reset();
        i.keys.retain(|key| !(330..510).contains(key));
        i.keys_up.retain(|key| !(330..510).contains(key));
        i.keys_down.retain(|key| !(330..510).contains(key));
        i.update_axes(0.);
        drop(i);
        // An output failure must not suppress input removal notifications.
        output::stop_all(motors.into_values()).and(publish(e, vm))?;
        Ok(None)
    });
    on(vm, e, MOCK, &["AddTrackedDevice"], 1, true, |e, vm, a| {
        e.input()?.tracking.register(node(a[0].as_i32()?)?)?;
        super::subsystems::discover(e, vm)?;
        publish(e, vm)?;
        Ok(None)
    });
    for (ix, name) in [
        "LeftEye",
        "RightEye",
        "CenterEye",
        "Head",
        "LeftHand",
        "RightHand",
        "TrackedDevice",
    ]
    .into_iter()
    .enumerate()
    {
        let offset = usize::from(ix == 6);
        // 2019.4 (CBEC90..CBEF90) rewrites only a node AddTrackedDevice
        // registered; an unknown node leaves the device list unchanged.
        on(
            vm,
            e,
            MOCK,
            &[&format!("Update{name}_Injected")],
            offset + 2,
            true,
            move |e, vm, a| {
                let n = if offset == 1 {
                    a[0].as_i32()?
                } else {
                    ix as i32
                };
                let p = e.layouts.vec3(vm, &a[offset])?;
                let q = e.layouts.quat(vm, &a[offset + 1])?;
                e.input()?.tracking.record(n, p, q, sample_time());
                publish(e, vm)?;
                Ok(None)
            },
        );
        on(
            vm,
            e,
            MOCK,
            &[&format!("INTERNAL_CALL_Update{name}")],
            offset + 2,
            true,
            move |e, vm, a| {
                let n = if offset == 1 {
                    node(a[0].as_i32()?)?
                } else {
                    ix as i32
                };
                let p = e.layouts.vec3(vm, &a[offset])?;
                let q = e.layouts.quat(vm, &a[offset + 1])?;
                {
                    let mut i = e.input()?;
                    i.tracking.register(n)?;
                    i.tracking.record(n, p, q, sample_time());
                }
                super::subsystems::discover(e, vm)?;
                publish(e, vm)?;
                Ok(None)
            },
        );
    }
    on(vm, e, MOCK, &["AddController"], 1, true, |e, vm, a| {
        let name = text(vm, &a[0])?;
        let mut i = e.input()?;
        if i.tracking.pads.iter().all(|p| p.0 != name) {
            if i.tracking.pads.len() >= 8 {
                return Err(host("all Unity joystick slots occupied"));
            }
            i.tracking.pads.push((name.clone(), [0.; 28]));
            drop(i);
            super::super::runtime::native_events::controller(e, vm, &name)?;
        }
        Ok(None)
    });
    on(
        vm,
        e,
        MOCK,
        &["UpdateControllerAxis"],
        3,
        true,
        |e, vm, a| {
            let mut i = e.input()?;
            let pad = i.tracking.controller(&text(vm, &a[0])?)?;
            let axis = a[1].as_i32()? as usize;
            *i.tracking.pads[pad]
                .1
                .get_mut(axis)
                .ok_or_else(|| host("joystick axis out of range"))? =
                f32_arg(&a[2])?.clamp(-1., 1.);
            i.update_axes(0.);
            Ok(None)
        },
    );
    on(
        vm,
        e,
        MOCK,
        &["UpdateControllerButton"],
        3,
        true,
        |e, vm, a| {
            let mut i = e.input()?;
            let pad = i.tracking.controller(&text(vm, &a[0])?)?;
            let b = a[1].as_i32()?;
            if !(0..20).contains(&b) {
                return Err(host("joystick button out of range"));
            }
            key(&mut i, 350 + 20 * pad as i32 + b, bool_arg(&a[2])?);
            let held =
                (0..i.tracking.pads.len()).any(|p| i.keys.contains(&(350 + 20 * p as i32 + b)));
            key(&mut i, 330 + b, held);
            i.update_axes(0.);
            Ok(None)
        },
    );
    on(
        vm,
        e,
        T,
        &[
            "GetLocalPosition_Injected",
            "INTERNAL_CALL_GetLocalPosition",
        ],
        2,
        true,
        |e, vm, a| {
            let n = a[0].as_i32()?;
            let p = if singleton_node(e, n, "GetLocalPosition") {
                e.input()?.tracking.pose(n).0
            } else {
                Vec3::ZERO
            };
            devices::check_output(e, vm, &a[1], "UnityEngine.Vector3")?;
            e.layouts.put_vec3(vm, &a[1], p)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        T,
        &[
            "GetLocalRotation_Injected",
            "INTERNAL_CALL_GetLocalRotation",
        ],
        2,
        true,
        |e, vm, a| {
            let n = a[0].as_i32()?;
            let q = if singleton_node(e, n, "GetLocalRotation") {
                e.input()?.tracking.pose(n).1
            } else {
                Quat::IDENTITY
            };
            devices::check_output(e, vm, &a[1], "UnityEngine.Quaternion")?;
            e.layouts.put_quat(vm, &a[1], q)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        T,
        &["GetNodeStates_Internal", "GetNodeStatesInternal"],
        1,
        true,
        |e, vm, a| {
            let tracking = e.input()?.tracking.clone();
            let values = tracking.states(e, vm)?;
            devices::write_list(e, vm, &a[0], NODE_STATE, values)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        T,
        &["GetNodeStates_Internal_WinRT"],
        0,
        true,
        |e, vm, _| {
            let tracking = e.input()?.tracking.clone();
            let states = tracking.states(e, vm)?;
            let ty = e.managed_type(vm, NODE_STATE)?;
            Ok(Some(Value::Object(vm.new_array(ty, states)?)))
        },
    );
    on(vm, e, T, &["GetNodeName"], 1, true, |e, vm, a| {
        let node = e.input()?.tracking.device_node(a[0].as_i64()?);
        match node {
            Some(n) => e.string(vm, NAMES[n as usize]),
            None => Ok(Some(Value::Null)),
        }
    });
    on(vm, e, T, &["GetDeviceIdAtXRNode"], 1, true, |e, _, a| {
        let id = e.input()?.tracking.device_id(a[0].as_i32()?);
        Ok(Some(Value::I64(id.unwrap_or(-1))))
    });
    on(
        vm,
        e,
        T,
        &["GetDeviceIdsAtXRNode_Internal"],
        2,
        true,
        |e, vm, a| {
            let id = e.input()?.tracking.device_id(a[0].as_i32()?);
            devices::write_list(
                e,
                vm,
                &a[1],
                devices::DEVICE_ID,
                id.into_iter().map(Value::I64).collect(),
            )?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        T,
        &["get_disablePositionalTracking"],
        0,
        true,
        |e, _, _| Ok(boolean(e.input()?.tracking.disabled)),
    );
    on(
        vm,
        e,
        T,
        &["set_disablePositionalTracking"],
        1,
        true,
        |e, _, a| {
            e.input()?.tracking.disabled = bool_arg(&a[0])?;
            Ok(None)
        },
    );
}

#[test]
fn recenter_uses_horizontal_heading_and_real_view_pose() -> anyhow::Result<()> {
    let mut t = Tracking::default();
    let eye = Vec3::new(1., 2., 3.);
    let offset = Vec3::new(-0.3, -0.6, 0.5);
    let yaw = Quat::from_rotation_y(0.75);
    let tilt = Quat::from_rotation_x(-0.25) * Quat::from_rotation_z(0.12);
    t.register(4)?;
    t.record(4, eye + yaw * offset, yaw, Some(40));
    assert_eq!(t.recenter(), None);
    t.register(2)?;
    t.record(2, eye, yaw * tilt, None);
    assert_eq!(t.recenter(), Some(true));
    assert_eq!(t.recenter(), Some(false));
    assert_eq!(t.pose(2).0, Vec3::ZERO);
    assert!(t.pose(2).1.abs_diff_eq(tilt, 1e-5));
    assert!(t.pose(4).0.abs_diff_eq(offset, 1e-5));
    assert!(t.local_point(eye + yaw * offset).abs_diff_eq(offset, 1e-5));
    // A recenter changes the live coordinate system, not the recorded pose.
    let before = t.features(4, Some(40)).unwrap();
    assert_eq!(before.position, eye + yaw * offset);
    assert_eq!(before.rotation, yaw);
    assert!(
        t.features(4, None)
            .unwrap()
            .position
            .abs_diff_eq(offset, 1e-5)
    );
    assert!(t.features(4, Some(41)).is_none());
    t.record(4, eye + yaw * offset, yaw, Some(42));
    let after = t.features(4, Some(42)).unwrap();
    assert!(after.position.abs_diff_eq(offset, 1e-5));
    assert!(after.rotation.abs_diff_eq(Quat::IDENTITY, 1e-5));
    assert_eq!(t.features(4, Some(40)).unwrap(), before);
    t.register(3)?;
    t.record(
        3,
        Vec3::Z,
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        None,
    );
    assert_eq!(t.recenter(), None);
    assert_eq!(t.pose(2).0, Vec3::ZERO);
    t.record(3, Vec3::Z, Quat::IDENTITY, None);
    assert_eq!(t.recenter(), Some(true));
    assert_eq!(t.pose(3).0, Vec3::ZERO);
    assert_eq!(t.pose(2).0, eye - Vec3::Z);
    Ok(())
}

#[test]
fn pose_history_uses_utc_milliseconds_and_observed_samples() -> anyhow::Result<()> {
    use std::time::Duration;
    assert_eq!(unix_ms(UNIX_EPOCH + Duration::from_micros(1500)), 2);
    assert_eq!(unix_ms(UNIX_EPOCH + Duration::from_micros(2500)), 2);
    assert_eq!(unix_ms(UNIX_EPOCH - Duration::from_micros(1500)), -2);
    let mut t = Tracking::default();
    t.record(3, Vec3::X, Quat::IDENTITY, Some(10));
    assert!(t.features(3, None).is_none());
    t.register(3)?;
    assert!(t.features(3, Some(10)).is_none());
    let q = Quat::from_rotation_y(0.3);
    t.record(3, Vec3::X, q, Some(10));
    t.record(3, Vec3::Y, q, Some(10));
    t.origin = Vec3::X;
    t.disabled = true;
    t.record(3, Vec3::Z, Quat::IDENTITY, Some(12));
    let first = t.features(3, Some(10)).unwrap();
    assert_eq!(
        (first.flags, first.position, first.rotation),
        (3, Vec3::Y, q)
    );
    assert!(t.features(3, Some(11)).is_none());
    assert!(t.features(3, Some(13)).is_none());
    assert_eq!(t.features(3, Some(12)).unwrap().flags, 2);
    t.disabled = false;
    assert_eq!(t.features(3, None).unwrap().position, Vec3::Z - Vec3::X);
    t.record(3, Vec3::Y, q, Some(11));
    assert!(t.features(3, Some(12)).is_none());
    for n in 0..HISTORY_LIMIT {
        t.record(3, Vec3::X, q, Some(30 + n as i64));
    }
    assert!(t.features(3, Some(11)).is_none());
    assert!(t.features(3, Some(30)).is_some());
    t.reset();
    t.register(3)?;
    assert!(t.features(3, Some(30)).is_none());
    Ok(())
}

#[test]
#[ignore = "requires original XRModule and CoreModule with timed InputDevices methods"]
fn managed_pose_queries_distinguish_live_and_timestamped_out_values() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use std::path::PathBuf;
    const I: &str = "UnityEngine.XR.InputDevices";
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let xr = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.XRModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &e);
    let id = {
        let mut input = e.input()?;
        let t = &mut input.tracking;
        let id = t.register(0)?.id;
        t.record(0, Vec3::X, Quat::from_rotation_z(0.5), Some(100));
        t.record(0, Vec3::Y, Quat::IDENTITY, Some(110));
        id
    };
    let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
    list_ty.generic_args = vec![e.managed_type(&vm, "UnityEngine.XR.InputFeatureUsage")?].into();
    let list = vm.new_list(&list_ty, vec![])?;
    let _list_root = vm.root(list)?;
    let query = [Value::I64(id), Value::Object(list)];
    assert_eq!(
        vm.invoke_static(xr, I, "TryGetFeatureUsages", &query)?,
        boolean(true)
    );
    let rows = vm.list_values(list)?;
    assert_eq!(rows.len(), 6);
    for (row, (name, kind)) in rows.iter().zip([
        ("IsTracked", 1),
        ("TrackingState", 2),
        ("DevicePosition", 5),
        ("LeftEyePosition", 5),
        ("DeviceRotation", 6),
        ("LeftEyeRotation", 6),
    ]) {
        let usage = bind::physics::member(&vm, row, "m_Name")?;
        assert_eq!(text(&vm, &usage)?, name);
        assert_eq!(
            bind::physics::member(&vm, row, "m_InternalType")?.as_i32()?,
            kind
        );
    }
    let ty = e.managed_type(&vm, "UnityEngine.Vector3")?;
    let initial = e.layouts.new_vec3(&mut vm, Vec3::Z)?;
    let obj = vm.box_value(initial, &ty)?.as_object()?;
    let _root = vm.root(obj)?;
    let out = ManagedByRef::Boxed(obj);
    for (name, millis, success, expected) in [
        ("LeftEyePosition", Some(99), false, Vec3::Z),
        ("LeftEyePosition", Some(100), true, Vec3::X),
        ("RightEyePosition", Some(110), false, Vec3::X),
        ("LeftEyeRotation", Some(110), false, Vec3::X),
        ("DevicePosition", None, true, Vec3::Y),
        ("DevicePosition", Some(105), false, Vec3::Y),
    ] {
        let mut args = vec![Value::I64(id), Value::Object(vm.string(name)?)];
        let op = if let Some(time) = millis {
            args.push(Value::I64(time));
            "TryGetFeatureValueAtTime_Vector3f"
        } else {
            "TryGetFeatureValue_Vector3f"
        };
        args.push(Value::ByRef(out.clone()));
        assert_eq!(vm.invoke_static(xr, I, op, &args)?, boolean(success));
        let value = vm.read_byref(&out)?;
        assert_eq!(e.layouts.vec3(&mut vm, &value)?, expected);
    }
    e.input()?.tracking.disabled = true;
    assert_eq!(
        vm.invoke_static(xr, I, "TryGetFeatureUsages", &query)?,
        boolean(true)
    );
    assert_eq!(vm.list_values(list)?.len(), 4);
    for (suffix, usage, ty, now, then) in [
        ("bool", "IsTracked", "System.Boolean", 1, 1),
        ("UInt32", "TrackingState", "System.UInt32", 2, 3),
    ] {
        let ty = vm.builtin(ty);
        let obj = vm.box_value(Value::I32(0), &ty)?.as_object()?;
        let _root = vm.root(obj)?;
        let out = ManagedByRef::Boxed(obj);
        let name = vm.string(usage)?;
        let _name = vm.root(name)?;
        let mut args = vec![
            Value::I64(id),
            Value::Object(name),
            Value::ByRef(out.clone()),
        ];
        assert_eq!(
            vm.invoke_static(xr, I, &format!("TryGetFeatureValue_{suffix}"), &args)?,
            boolean(true)
        );
        assert_eq!(vm.read_byref(&out)?.as_i32()?, now);
        args.insert(2, Value::I64(100));
        assert_eq!(
            vm.invoke_static(xr, I, &format!("TryGetFeatureValueAtTime_{suffix}"), &args)?,
            boolean(true)
        );
        assert_eq!(vm.read_byref(&out)?.as_i32()?, then);
    }
    let ty = e.managed_type(&vm, "UnityEngine.Quaternion")?;
    let initial = e.layouts.new_quat(&mut vm, Quat::IDENTITY)?;
    let obj = vm.box_value(initial, &ty)?.as_object()?;
    let _quat_root = vm.root(obj)?;
    let out = ManagedByRef::Boxed(obj);
    let usage = vm.string("LeftEyeRotation")?;
    let _usage = vm.root(usage)?;
    let args = [
        Value::I64(id),
        Value::Object(usage),
        Value::I64(100),
        Value::ByRef(out.clone()),
    ];
    assert_eq!(
        vm.invoke_static(xr, I, "TryGetFeatureValueAtTime_Quaternionf", &args)?,
        boolean(true)
    );
    let value = vm.read_byref(&out)?;
    assert_eq!(e.layouts.quat(&mut vm, &value)?, Quat::from_rotation_z(0.5));
    e.input()?.tracking.reset();
    let new = e.input()?.tracking.register(0)?.id;
    assert_ne!(new, id);
    assert_eq!(
        vm.invoke_static(xr, I, "TryGetFeatureUsages", &query)?,
        boolean(false)
    );
    assert_eq!(vm.list_values(list)?.len(), 4);
    assert_eq!(
        vm.invoke_static(xr, I, "TryGetFeatureValueAtTime_Quaternionf", &args)?,
        boolean(false)
    );
    assert_eq!(vm.read_byref(&out)?, value);
    Ok(())
}

#[test]
fn nested_registration_waits_for_removal_to_finish() -> anyhow::Result<()> {
    use crate::native::session;
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [640, 480]);
    let old = e.input()?.tracking.register(4)?.id;
    publish(&e, &mut vm)?;
    let new = {
        let mut input = e.input()?;
        let t = &mut input.tracking;
        assert!(t.connected.contains(&old));
        t.publishing = true;
        t.reset();
        assert_eq!(t.next_change(), Some((4, old, Change::Removed)));
        t.register(4)?.id
    };
    // A nested AddTrackedDevice mutates the visible list immediately but
    // must not recursively deliver its connection inside nodeRemoved.
    publish(&e, &mut vm)?;
    {
        let mut input = e.input()?;
        let t = &mut input.tracking;
        assert_eq!(t.device_id(4), Some(new));
        assert!(!t.connected.contains(&new));
        assert!(t.connection_changed(4, old, false));
        t.publishing = false;
    }
    publish(&e, &mut vm)?;
    assert_eq!(e.input()?.tracking.connected, BTreeSet::from([new]));
    Ok(())
}

#[test]
fn reset_from_node_added_does_not_publish_an_orphan_disconnect() -> anyhow::Result<()> {
    let mut t = Tracking::default();
    let old = t.register(5)?.id;
    assert_eq!(t.next_change(), Some((5, old, Change::Added)));
    t.reset();
    assert_eq!(t.next_change(), Some((5, old, Change::Removed)));
    assert!(!t.connection_changed(5, old, false));
    let new = t.register(5)?.id;
    assert_eq!(t.next_change(), Some((5, new, Change::Added)));
    assert!(t.connection_changed(5, new, true));
    assert!(!t.connection_changed(5, old, true));
    t.reset();
    assert!(t.connection_changed(5, new, false));
    assert!(!t.connection_changed(5, new, false));
    Ok(())
}

#[test]
fn device_identity_and_reset() -> anyhow::Result<()> {
    let mut t = Tracking::default();
    let first = t.register(4)?.id;
    assert_eq!(t.register(4)?.id, first);
    let right = t.register(5)?.id;
    assert_ne!(first, right);
    assert_eq!(t.device_node(first), Some(4));
    assert_eq!(t.device_id(5), Some(right));
    assert_eq!(t.device_id(3), None);
    assert_eq!(t.next_change(), Some((4, first, Change::Added)));
    assert_eq!(t.next_change(), Some((5, right, Change::Added)));
    assert_eq!(t.next_change(), None);
    assert_eq!(t.tracking_flags(4), 0);
    t.register(4)?.sample = Some((Vec3::X, Quat::IDENTITY));
    assert_eq!(t.next_change(), Some((4, first, Change::Acquired)));
    assert_eq!(t.tracking_flags(4), 3);
    t.disabled = true;
    assert_eq!(t.tracking_flags(4), 2);
    assert_eq!(t.pose(4).0, Vec3::ZERO);
    assert_eq!(t.next_change(), None);
    t.automation.active[1] = true;
    t.reset();
    assert!(t.automation.active[1]);
    let replacement = t.register(4)?.id;
    assert_ne!(replacement, first);
    assert_eq!(t.next_change(), Some((4, first, Change::Lost)));
    assert_eq!(t.next_change(), Some((4, first, Change::Removed)));
    assert_eq!(t.next_change(), Some((5, right, Change::Removed)));
    assert_eq!(t.next_change(), Some((4, replacement, Change::Added)));
    assert_eq!(t.next_change(), None);
    assert_eq!(t.device_node(first), None);
    assert_eq!(t.device_node(right), None);
    Ok(())
}

#[test]
#[ignore = "requires the 2018.2 framework modules only"]
fn tracked_devices_and_pads() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{fs, path::PathBuf};
    let dir = PathBuf::from(std::env::var_os("UNITY_MODULES_2018").unwrap());
    let mut vm = Runtime::with_game_config(Default::default());
    let mut load = |module: &str| {
        vm.load_assembly(&fs::read(dir.join(format!("UnityEngine.{module}Module.dll"))).unwrap())
    };
    let core = load("Core")?;
    let xr = load("XR")?;
    let vr = load("VR")?;
    let e = session::empty_engine("2018.2.21f1", [640, 480]);
    bind::install(&mut vm, &e);
    let p = Vec3::new(1., 2., 3.);
    let rot = Quat::from_rotation_y(0.45);
    let pos = e.layouts.new_vec3(&mut vm, p)?;
    for (setter, getter, hand) in [
        ("SetBodyPosition", "GetBodyPosition", None),
        ("SetHeadRotation", "GetHeadRotation", None),
        ("SetHandPosition", "GetHandPosition", Some(1)),
    ] {
        let mut args = hand.into_iter().map(Value::I32).collect::<Vec<_>>();
        args.push(pos.clone());
        vm.invoke_static(vr, AUTO, setter, &args)?;
        args.pop();
        let v = vm.invoke_static(vr, AUTO, getter, &args)?.unwrap();
        assert_eq!(e.layouts.vec3(&mut vm, &v)?, p);
    }
    vm.invoke_static(vr, AUTO, "SetGestureHand", &[Value::I32(1)])?;
    assert_eq!(e.input()?.tracking.automation.gesture_hand, Some(1));
    assert!(!e.input()?.tracking.automation.active[1]);
    let left = vm
        .invoke_static(vr, AUTO, "GetHandPosition", &[Value::I32(0)])?
        .unwrap();
    assert_eq!(e.layouts.vec3(&mut vm, &left)?, Vec3::ZERO);
    vm.invoke_static(vr, AUTO, "Reset", &[])?;
    assert_eq!(e.input()?.tracking.automation.gesture_hand, None);
    let body = vm.invoke_static(vr, AUTO, "GetBodyPosition", &[])?.unwrap();
    assert_eq!(e.layouts.vec3(&mut vm, &body)?, Vec3::ZERO);
    let q = e
        .layouts
        .make(&mut vm, "UnityEngine.Quaternion", &rot.to_array())?;
    let get = |vm: &mut Runtime, n| -> anyhow::Result<Vec3> {
        let v = vm
            .invoke_static(xr, T, "GetLocalPosition", &[Value::I32(n)])?
            .unwrap();
        Ok(e.layouts.vec3(vm, &v)?)
    };
    assert_eq!(get(&mut vm, 3)?, Vec3::ZERO);
    for (n, label) in [
        "LeftEye",
        "RightEye",
        "CenterEye",
        "Head",
        "LeftHand",
        "RightHand",
    ]
    .iter()
    .enumerate()
    {
        vm.invoke_static(vr, MOCK, "AddTrackedDevice", &[Value::I32(n as i32)])?;
        vm.invoke_static(
            vr,
            MOCK,
            &format!("Update{label}"),
            &[pos.clone(), q.clone()],
        )?;
        assert_eq!(get(&mut vm, n as i32)?, p);
        let got = vm
            .invoke_static(xr, T, "GetLocalRotation", &[Value::I32(n as i32)])?
            .unwrap();
        assert_eq!(e.layouts.quat(&mut vm, &got)?, rot);
    }
    vm.invoke_static(vr, MOCK, "UpdateTrackedDevice", &[Value::I32(8), pos, q])?;
    assert_eq!(e.input()?.tracking.states(&e, &mut vm)?.len(), 7);
    vm.invoke_static(xr, T, "Recenter", &[])?;
    assert_eq!(get(&mut vm, 3)?, Vec3::ZERO);
    for (index, label) in ["one", "two"].into_iter().enumerate() {
        let pad = e.string(&mut vm, label)?.unwrap();
        vm.invoke_static(vr, MOCK, "AddController", std::slice::from_ref(&pad))?;
        vm.invoke_static(
            vr,
            MOCK,
            "UpdateControllerAxis",
            &[
                pad.clone(),
                Value::I32(2),
                Value::F32(if index == 0 { 0.25 } else { -0.5 }),
            ],
        )?;
        vm.invoke_static(
            vr,
            MOCK,
            "UpdateControllerButton",
            &[pad, Value::I32(1), Value::I32(1)],
        )?;
    }
    assert_eq!(e.input()?.tracking.axis(0, 2), -0.5);
    assert_eq!(e.input()?.tracking.axis(1, 2), 0.25);
    let names = vm
        .invoke_static(core, "UnityEngine.Input", "GetJoystickNames", &[])?
        .unwrap();
    let names = vm.array_values(&names)?;
    assert_eq!(text(&vm, &names[1])?, "two");
    let held = |vm: &mut Runtime, n| -> anyhow::Result<i32> {
        Ok(vm
            .invoke_static(core, "UnityEngine.Input", "GetKeyInt", &[Value::I32(n)])?
            .unwrap()
            .as_i32()?)
    };
    assert_eq!(held(&mut vm, 331)?, 1);
    let pad = e.string(&mut vm, "one")?.unwrap();
    vm.invoke_static(
        vr,
        MOCK,
        "UpdateControllerButton",
        &[pad, Value::I32(1), Value::I32(0)],
    )?;
    assert_eq!(held(&mut vm, 351)?, 0);
    assert_eq!(held(&mut vm, 331)?, 1);
    vm.invoke_static(vr, MOCK, "Reset", &[])?;
    assert_eq!(held(&mut vm, 331)?, 0);
    assert!(e.input()?.tracking.nodes.is_empty());
    Ok(())
}

const AUTO: &str = "UnityEngine.XR.WSA.HolographicAutomation";
#[derive(Default, Clone, Debug)]
struct Automation {
    body: Vec3,
    head_degrees: Vec3,
    hands: [Vec3; 2],
    gesture_hand: Option<usize>,
    active: [bool; 2],
    visible: [bool; 2],
    body_yaw: f32,
    height: f32,
    diameter: f32,
}
fn hand(v: &Value) -> R<usize> {
    match v.as_i32()? {
        0 => Ok(0),
        1 => Ok(1),
        _ => Err(host("invalid GestureHand")),
    }
}
fn automation(vm: &mut Runtime, e: &Shared) {
    // 2019.4 CCAF30 copies the player's all-ones invalid vector (NaN bit
    // patterns); CCAF50 copies the identity rotation. Neither reads the
    // simulated hand state.
    on(
        vm,
        e,
        AUTO,
        &["GetControllerPosition_Injected"],
        2,
        true,
        |e, vm, a| {
            e.layouts
                .put_vec3(vm, &a[1], Vec3::splat(f32::from_bits(u32::MAX)))?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        AUTO,
        &["GetHandOrientation_Injected"],
        2,
        true,
        |e, vm, a| {
            let q = e
                .layouts
                .make(vm, "UnityEngine.Quaternion", &Quat::IDENTITY.to_array())?;
            crate::native::math::put(vm, &a[1], q)?;
            Ok(None)
        },
    );
    // WSA simulation stores degrees and absolute positions. It is independent
    // of device-space XR poses and recentering.
    on(
        vm,
        e,
        AUTO,
        &["Initialize", "Reset", "Shutdown"],
        0,
        true,
        |e, _, _| {
            e.input()?.tracking.automation = Automation::default();
            Ok(None)
        },
    );
    for (i, name) in ["BodyPosition", "HeadRotation", "HandPosition"]
        .into_iter()
        .enumerate()
    {
        for write in [false, true] {
            let method = format!("{}{name}_Injected", if write { "Set" } else { "Get" });
            let n = if i == 2 { 2 } else { 1 };
            on(vm, e, AUTO, &[&method], n, true, move |e, vm, a| {
                let index = if i == 2 { hand(&a[0])? } else { 0 };
                let mut input = e.input()?;
                let s = &mut input.tracking.automation;
                let slot = match i {
                    0 => &mut s.body,
                    1 => &mut s.head_degrees,
                    _ => &mut s.hands[index],
                };
                if write {
                    *slot = e.layouts.vec3(vm, &a[n - 1])?;
                } else {
                    e.layouts.put_vec3(vm, &a[n - 1], *slot)?;
                }
                Ok(None)
            });
        }
    }
    for (i, key) in ["BodyRotation", "BodyHeight", "HeadDiameter"]
        .into_iter()
        .enumerate()
    {
        for write in [false, true] {
            let name = format!("{}{key}", if write { "Set" } else { "Get" });
            on(
                vm,
                e,
                AUTO,
                &[&name],
                usize::from(write),
                true,
                move |e, _, a| {
                    let mut input = e.input()?;
                    let s = &mut input.tracking.automation;
                    let slot = match i {
                        0 => &mut s.body_yaw,
                        1 => &mut s.height,
                        _ => &mut s.diameter,
                    };
                    if write {
                        *slot = f32_arg(&a[0])?;
                        Ok(None)
                    } else {
                        Ok(Some(Value::F32(*slot)))
                    }
                },
            );
        }
    }
    // GestureHand selects the simulated input source. Selection alone
    // must not activate a hand or move it into the field of view.
    on(vm, e, AUTO, &["SetGestureHand"], 1, true, |e, _, a| {
        let index = hand(&a[0])?;
        e.input()?.tracking.automation.gesture_hand = Some(index);
        Ok(None)
    });
    on(vm, e, AUTO, &["GetHandActivated"], 1, true, |e, _, a| {
        Ok(crate::native::math::boolean(
            e.input()?.tracking.automation.active[hand(&a[0])?],
        ))
    });
    on(vm, e, AUTO, &["SetHandActivated"], 2, true, |e, _, a| {
        let i = hand(&a[0])?;
        let mut input = e.input()?;
        let s = &mut input.tracking.automation;
        s.active[i] = bool_arg(&a[1])?;
        if !s.active[i] {
            s.visible[i] = false
        }
        Ok(None)
    });
    on(vm, e, AUTO, &["GetHandVisible"], 1, true, |e, _, a| {
        Ok(crate::native::math::boolean(
            e.input()?.tracking.automation.visible[hand(&a[0])?],
        ))
    });
    on(vm, e, AUTO, &["EnsureHandVisible"], 1, true, |e, _, a| {
        let i = hand(&a[0])?;
        let mut input = e.input()?;
        let s = &mut input.tracking.automation;
        s.active[i] = true;
        s.visible[i] = true;
        Ok(None)
    });
}
