// SPDX-License-Identifier: MPL-2.0
//! Optional per-session XR provider data. Pose-only devices have no output
//! channels, and the desktop does not supply a guardian polygon. Provider
//! calls must run outside InputState's lock.
use super::*;
use crate::native::math::{bool_arg, f32_arg, put};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Capabilities {
    pub channels: u32,
    pub impulse: bool,
    pub buffer: bool,
    pub frequency_hz: u32,
    pub max_size: u32,
    pub optimal_size: u32,
}

pub(crate) trait Haptics: Send + Sync + std::fmt::Debug {
    fn capabilities(&self) -> Capabilities;
    fn impulse(&self, channel: u32, amplitude: f32, duration: f32) -> R<bool>;
    fn buffer(&self, channel: u32, bytes: Vec<u8>) -> R<bool>;
    fn stop(&self) -> R<()>;
}

fn motor(e: &Engine, id: &Value) -> R<Option<Arc<dyn Haptics>>> {
    let t = &e.input()?.tracking;
    let id = id.as_i64()?;
    Ok(t.device_node(id).and_then(|_| t.haptics.get(&id).cloned()))
}

pub(super) fn stop_all(motors: impl IntoIterator<Item = Arc<dyn Haptics>>) -> R<()> {
    let mut result = Ok(());
    for driver in motors {
        // Even a failed endpoint must not leave the others running.
        result = result.and(driver.stop());
    }
    result
}

fn capabilities(e: &Engine, vm: &mut Runtime, c: Capabilities) -> R<Value> {
    const TYPE: &str = "UnityEngine.XR.HapticCapabilities";
    let layout = e.layouts.get(vm, TYPE)?;
    let mut fields = vec![
        ("m_NumChannels", Value::I32(c.channels as i32)),
        ("m_SupportsImpulse", Value::I32(i32::from(c.impulse))),
        ("m_SupportsBuffer", Value::I32(i32::from(c.buffer))),
        ("m_BufferFrequencyHz", Value::I32(c.frequency_hz as i32)),
    ];
    if layout.fields.len() == 6 {
        fields.extend([
            ("m_BufferMaxSize", Value::I32(c.max_size as i32)),
            ("m_BufferOptimalSize", Value::I32(c.optimal_size as i32)),
        ]);
    }
    if fields.len() != layout.fields.len() {
        return Err(host("unknown XR HapticCapabilities layout"));
    }
    super::super::physics::named(e, vm, TYPE, &fields)
}

fn send_buffer(vm: &mut Runtime, driver: &dyn Haptics, channel: u32, data: &Value) -> R<bool> {
    use crysirror_dotnet::clr::value::ObjectData;
    let caps = driver.capabilities();
    if !caps.buffer || channel >= caps.channels || data.is_null() {
        return Ok(false);
    }
    let array = data.as_object()?;
    let byte = vm.builtin("System.Byte");
    let ObjectData::Array {
        element_type,
        lengths,
        lower_bounds,
        elements,
    } = vm.heap.get(array)?
    else {
        return Err(host("expected XR haptic byte array"));
    };
    if element_type != &byte
        || lengths.as_slice() != [elements.len()]
        || lower_bounds.as_slice() != [0]
    {
        return Err(host("invalid XR haptic buffer layout"));
    }
    // bufferOptimalSize is a recommendation. The endpoint's bufferMaxSize
    // is a transfer limit, so check it before copying guest memory.
    if elements.len() > caps.max_size as usize {
        return Ok(false);
    }
    driver.buffer(channel, vm.byte_array(array)?)
}

pub(super) fn haptics(vm: &mut Runtime, e: &Shared, owner: &str) {
    on(
        vm,
        e,
        owner,
        &["TryGetHapticCapabilities"],
        2,
        true,
        |e, vm, a| {
            let Some(driver) = motor(e, &a[0])? else {
                return Ok(boolean(false));
            };
            devices::check_output(e, vm, &a[1], "UnityEngine.XR.HapticCapabilities")?;
            let value = capabilities(e, vm, driver.capabilities())?;
            put(vm, &a[1], value)?;
            Ok(boolean(true))
        },
    );
    on(vm, e, owner, &["SendHapticImpulse"], 4, true, |e, _, a| {
        let Some(driver) = motor(e, &a[0])? else {
            return Ok(boolean(false));
        };
        let caps = driver.capabilities();
        let channel = a[1].as_i32()? as u32;
        if !caps.impulse || channel >= caps.channels {
            return Ok(boolean(false));
        }
        Ok(boolean(driver.impulse(
            channel,
            f32_arg(&a[2])?,
            f32_arg(&a[3])?,
        )?))
    });
    on(vm, e, owner, &["SendHapticBuffer"], 3, true, |e, vm, a| {
        let Some(driver) = motor(e, &a[0])? else {
            return Ok(boolean(false));
        };
        let channel = a[1].as_i32()? as u32;
        Ok(boolean(send_buffer(vm, driver.as_ref(), channel, &a[2])?))
    });
    on(vm, e, owner, &["StopHaptics"], 1, true, |e, _, a| {
        if let Some(driver) = motor(e, &a[0])? {
            driver.stop()?;
        }
        Ok(None)
    });
}

// The two boundary types are independent. A provider may expose dimensions
// without polygon data. Do not derive either from the tracked pose extent.
#[derive(Clone, Debug, Default)]
pub(crate) struct Area {
    pub dimensions: Option<Vec3>,
    pub geometry: Option<Arc<[Vec3]>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Boundary {
    pub play: Area,
    pub tracked: Area,
    pub visible: bool,
}

impl Boundary {
    fn area(&self, kind: i32) -> Option<&Area> {
        match kind {
            0 => Some(&self.play),
            1 => Some(&self.tracked),
            _ => None,
        }
    }
    fn configured(&self) -> bool {
        [&self.play, &self.tracked]
            .iter()
            .any(|area| area.dimensions.is_some() || area.geometry.is_some())
    }
}

pub(super) fn geometry(e: &Engine, vm: &mut Runtime, kind: i32) -> R<Option<Vec<Value>>> {
    let points = {
        let input = e.input()?;
        let t = &input.tracking;
        let Some(points) = t
            .boundary
            .area(kind)
            .and_then(|area| area.geometry.as_ref())
        else {
            return Ok(None);
        };
        points.iter().map(|&p| t.local_point(p)).collect::<Vec<_>>()
    };
    points
        .into_iter()
        .map(|p| e.layouts.new_vec3(vm, p))
        .collect::<R<Vec<_>>>()
        .map(Some)
}

pub(super) fn boundary(vm: &mut Runtime, e: &Shared) {
    const B: &str = "UnityEngine.Experimental.XR.Boundary";
    on(vm, e, B, &["get_configured"], 0, true, |e, _, _| {
        Ok(boolean(e.input()?.tracking.boundary.configured()))
    });
    on(vm, e, B, &["get_visible"], 0, true, |e, _, _| {
        let b = &e.input()?.tracking.boundary;
        Ok(boolean(b.configured() && b.visible))
    });
    on(vm, e, B, &["set_visible"], 1, true, |e, _, a| {
        let b = &mut e.input()?.tracking.boundary;
        if b.configured() {
            b.visible = bool_arg(&a[0])?;
        }
        Ok(None)
    });
    on(
        vm,
        e,
        B,
        &["TryGetDimensionsInternal"],
        2,
        true,
        |e, vm, a| {
            let dims = e
                .input()?
                .tracking
                .boundary
                .area(a[1].as_i32()?)
                .and_then(|area| area.dimensions);
            if let Some(v) = dims {
                devices::check_output(e, vm, &a[0], "UnityEngine.Vector3")?;
                e.layouts.put_vec3(vm, &a[0], v)?;
            }
            Ok(boolean(dims.is_some()))
        },
    );
    on(
        vm,
        e,
        B,
        &["TryGetGeometryInternal", "TryGetGeometryScriptingInternal"],
        2,
        true,
        |e, vm, a| {
            let values = geometry(e, vm, a[1].as_i32()?)?;
            let available = values.is_some();
            devices::write_list(
                e,
                vm,
                &a[0],
                "UnityEngine.Vector3",
                values.unwrap_or_default(),
            )?;
            Ok(boolean(available))
        },
    );
    on(
        vm,
        e,
        B,
        &["TryGetGeometryArrayInternal"],
        1,
        true,
        |e, vm, a| {
            // DotNetHelper.TryCopyFixedArrayToList distinguishes null (failure)
            // from a zero-length array (successful query).
            let Some(values) = geometry(e, vm, a[0].as_i32()?)? else {
                return Ok(Some(Value::Null));
            };
            let ty = e.managed_type(vm, "UnityEngine.Vector3")?;
            Ok(Some(Value::Object(vm.new_array(ty, values)?)))
        },
    );
}

#[test]
fn boundary_geometry_and_dimensions_are_independent() {
    let mut b = Boundary::default();
    assert!(!b.configured());
    b.play.dimensions = Some(Vec3::new(3., 0., 4.));
    b.tracked.geometry = Some(Arc::from([Vec3::X, Vec3::Z, Vec3::NEG_X]));
    assert!(b.configured());
    assert!(b.area(0).unwrap().geometry.is_none());
    assert_eq!(b.area(1).unwrap().geometry.as_ref().unwrap()[1], Vec3::Z);
    assert!(b.area(1).unwrap().dimensions.is_none());
    assert!(b.area(2).is_none());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct Recorder(Mutex<Vec<Vec<u8>>>, bool);
    impl Haptics for Recorder {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                channels: 2,
                impulse: false,
                buffer: true,
                frequency_hz: 100,
                max_size: 16,
                optimal_size: 4,
            }
        }
        fn impulse(&self, _: u32, _: f32, _: f32) -> R<bool> {
            panic!("unsupported impulse reached driver")
        }
        fn buffer(&self, channel: u32, bytes: Vec<u8>) -> R<bool> {
            assert_eq!(channel, 1);
            self.0.lock().unwrap().push(bytes);
            Ok(true)
        }
        fn stop(&self) -> R<()> {
            self.0.lock().unwrap().clear();
            if self.1 {
                return Err(host("output unavailable"));
            }
            Ok(())
        }
    }

    #[test]
    fn disconnect_retires_all_channels_even_when_one_stop_fails() -> anyhow::Result<()> {
        let mut t = Tracking::default();
        let left = t.register(4)?.id;
        let right = t.register(5)?.id;
        let first = Arc::new(Recorder(Mutex::new(vec![vec![1]]), true));
        let second = Arc::new(Recorder(Mutex::new(vec![vec![2]]), false));
        t.haptics.insert(left, first.clone());
        t.haptics.insert(right, second.clone());
        let motors = t.disconnect()?;
        assert!(stop_all(motors.into_values()).is_err());
        assert!(first.0.lock().unwrap().is_empty());
        assert!(second.0.lock().unwrap().is_empty());
        assert!(t.haptics.is_empty());
        assert_eq!(t.device_node(left), None);
        assert_eq!(t.device_node(right), None);
        Ok(())
    }

    #[test]
    fn haptic_buffer_obeys_driver_limit_without_splitting_or_truncation() -> anyhow::Result<()> {
        let mut vm = Runtime::with_game_config(Default::default());
        let recorder = Recorder::default();
        for (channel, count, accepted) in [(2, 3, false), (1, 16, true), (1, 17, false)] {
            let bytes = Value::Object(vm.new_byte_array(vec![9; count])?);
            assert_eq!(send_buffer(&mut vm, &recorder, channel, &bytes)?, accepted);
        }
        assert!(!send_buffer(&mut vm, &recorder, 1, &Value::Null)?);
        assert_eq!(*recorder.0.lock().unwrap(), vec![vec![9; 16]]);
        Ok(())
    }

    #[test]
    #[ignore = "requires original framework modules with InputTracking haptics and WinRT array signatures"]
    fn haptics_and_tracking_use_live_ids() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        use crysirror_dotnet::clr::value::ManagedByRef;
        use std::path::PathBuf;

        const T: &str = "UnityEngine.XR.InputTracking";
        const MOCK: &str = "UnityEngine.Internal.VR.VRTestMock";
        const B: &str = "UnityEngine.Experimental.XR.Boundary";
        let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        let mut load = |module: &str| -> anyhow::Result<_> {
            Ok(vm.load_assembly(&std::fs::read(
                dir.join(format!("UnityEngine.{module}Module.dll")),
            )?)?)
        };
        load("Core")?;
        let xr = load("XR")?;
        let vr = load("VR")?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
        bind::install(&mut vm, &e);

        let node = Value::I32(4);
        vm.invoke_static(vr, MOCK, "AddTrackedDevice", std::slice::from_ref(&node))?;
        let id = vm
            .invoke_static(xr, T, "GetDeviceIdAtXRNode", &[node])?
            .unwrap();
        let states = vm
            .invoke_static(xr, T, "GetNodeStates_Internal_WinRT", &[])?
            .unwrap();
        let states = vm.array_values(&states)?;
        assert_eq!(states.len(), 1);
        assert_eq!(bind::physics::member(&vm, &states[0], "m_UniqueID")?, id);
        let c = e.managed_type(&vm, "UnityEngine.XR.HapticCapabilities")?;
        let blank = vm.default_value(&c)?;
        let obj = vm.box_value(blank, &c)?.as_object()?;
        let _root = vm.root(obj)?;
        let out = ManagedByRef::Boxed(obj);
        let args = [id.clone(), Value::ByRef(out.clone())];
        assert_eq!(
            vm.invoke_static(xr, T, "TryGetHapticCapabilities", &args)?,
            boolean(false)
        );
        let recorder = Arc::new(Recorder::default());
        e.input()?
            .tracking
            .haptics
            .insert(id.as_i64()?, recorder.clone());
        assert_eq!(
            vm.invoke_static(xr, T, "TryGetHapticCapabilities", &args)?,
            boolean(true)
        );
        let caps = vm.read_byref(&out)?;
        assert_eq!(
            bind::physics::member(&vm, &caps, "m_NumChannels")?,
            Value::I32(2)
        );
        let bytes = Value::Object(vm.new_byte_array(vec![9, 8, 7])?);
        for channel in [2, 1] {
            let sent = vm.invoke_static(
                xr,
                T,
                "SendHapticBuffer",
                &[id.clone(), Value::I32(channel), bytes.clone()],
            )?;
            assert_eq!(sent, boolean(channel == 1));
        }
        assert_eq!(*recorder.0.lock().unwrap(), vec![vec![9, 8, 7]]);
        vm.invoke_static(vr, MOCK, "Reset", &[])?;
        assert!(recorder.0.lock().unwrap().is_empty());
        assert_eq!(
            vm.invoke_static(xr, T, "IsDeviceValid", &[id])?,
            boolean(false)
        );

        let query = |vm: &mut Runtime| {
            vm.invoke_static(vr, B, "TryGetGeometryArrayInternal", &[Value::I32(1)])
        };
        let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
        list_ty.generic_args = vec![e.managed_type(&vm, "UnityEngine.Vector3")?].into();
        let sentinel = e.layouts.new_vec3(&mut vm, Vec3::Y)?;
        let geometry_list = vm.new_list(&list_ty, vec![sentinel])?;
        let _geometry_list = vm.root(geometry_list)?;
        let query_list = |vm: &mut Runtime| {
            vm.invoke_static(
                vr,
                B,
                "TryGetGeometry",
                &[Value::Object(geometry_list), Value::I32(1)],
            )
        };
        assert_eq!(query(&mut vm)?, Some(Value::Null));
        assert_eq!(query_list(&mut vm)?, boolean(false));
        assert!(vm.list_values(geometry_list)?.is_empty());
        e.input()?.tracking.boundary.tracked.geometry = Some(Arc::from([]));
        let empty = query(&mut vm)?.unwrap();
        assert!(vm.array_values(&empty)?.is_empty());
        assert_eq!(query_list(&mut vm)?, boolean(true));
        assert!(vm.list_values(geometry_list)?.is_empty());
        e.input()?.tracking.boundary.tracked.geometry =
            Some(Arc::from([Vec3::X, Vec3::Z, Vec3::NEG_X]));
        let geometry = query(&mut vm)?.unwrap();
        let points = vm.array_values(&geometry)?;
        assert_eq!(points.len(), 3);
        assert_eq!(e.layouts.vec3(&mut vm, &points[2])?, Vec3::NEG_X);
        assert_eq!(query_list(&mut vm)?, boolean(true));
        assert_eq!(vm.list_values(geometry_list)?, points);
        Ok(())
    }
}
