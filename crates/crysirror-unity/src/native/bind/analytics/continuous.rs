// SPDX-License-Identifier: MPL-2.0
//! 2018.3–2019.2 ContinuousEvent has a void configuration ABI. The public
//! generic wrappers supply typeof(T).ToString(), Func<T> or T[] respectively.
//! Keep these registrations in the calling VM. AnalyticsSessionInfo is
//! stopped, so registration must neither run a guest callback nor emit data.
use super::{HashMap, R, Runtime, Shared, Value, bool_arg, host, on, text};
use crate::native::{Engine, bind::matches_static_icall, math::f32_arg};
use crysirror_dotnet::clr::{heap::{ObjectData, RootedObject}, metadata::TypeSig};
use std::sync::{Arc, Mutex};

const OWNER: &str = "UnityEngine.Analytics.ContinuousEvent";

#[derive(Default)]
struct Registry {
    collectors: HashMap<String, RootedObject>,
    events: HashMap<String, Event>,
    thresholds: usize,
}

#[derive(Default)]
struct Event {
    metric: Option<String>,
    interval: f32,
    period: f32,
    enabled: bool,
    custom: bool,
    histogram: Option<(String, Vec<Value>)>,
}

impl Registry {
    fn event(&mut self, key: String) -> R<&mut Event> {
        if self.events.len() >= crate::MAX_OBJECTS && !self.events.contains_key(&key) {
            return Err(host("continuous event budget exceeded"));
        }
        Ok(self.events.entry(key).or_default())
    }

    fn register(&mut self, vm: &Runtime, a: &[Value]) -> R<()> {
        let ty = text(vm, &a[0])?;
        let name = text(vm, &a[1])?;
        let handle = a[2].as_object()?;
        let ObjectData::Delegate { ty: func, .. } = vm.heap.get(handle)? else {
            return Err(host("ContinuousEvent requires a managed collector delegate"));
        };
        if vm.type_name(func)? != format!("System.Func`1[{ty}]") {
            return Err(host("ContinuousEvent collector return type mismatch"));
        }
        if self.collectors.len() >= crate::MAX_OBJECTS && !self.collectors.contains_key(&name) {
            return Err(host("continuous collector budget exceeded"));
        }
        self.collectors.insert(name, vm.root(handle)?);
        Ok(())
    }

    fn histogram(&mut self, vm: &Runtime, a: &[Value]) -> R<()> {
        let ty = text(vm, &a[0])?;
        let name = text(vm, &a[1])?;
        let count = usize::try_from(a[2].as_i32()?).map_err(|_| host("negative threshold count"))?;
        let ObjectData::Array { element_type, lengths, elements, .. } = vm.heap.get(a[3].as_object()?)? else {
            return Err(host("ContinuousEvent requires a threshold array"));
        };
        if lengths.len() != 1 || count > elements.len() || vm.type_name(element_type)? != ty {
            return Err(host("ContinuousEvent threshold type or count mismatch"));
        }
        let old = self.events.get(&name).and_then(|ev| ev.histogram.as_ref()).map_or(0, |h| h.1.len());
        let retained = self.thresholds - old;
        if count > crate::MAX_OBJECTS - retained {
            return Err(host("continuous histogram budget exceeded"));
        }
        let mut values = Vec::new();
        for value in elements.iter().take(count) {
            // Never keep unmanaged copies of a boxed or reference-bearing
            // struct. Non-scalar metric codecs need separate evidence.
            if !matches!(value, Value::I32(_) | Value::I64(_) | Value::F32(_) | Value::F64(_)) {
                return Err(host("unsupported continuous threshold element"));
            }
            values.push(value);
        }
        self.event(name)?.histogram = Some((ty, values));
        self.thresholds = retained + count;
        Ok(())
    }
}

fn bind(vm: &mut Runtime, e: &Shared, registry: Arc<Mutex<Registry>>) {
    use TypeSig::{Bool, I4, Object, R4, String, Void};
    let Some(module) = vm.assemblies().find_map(|(i, m)|
        (m.name == "UnityEngine.UnityAnalyticsModule").then_some(i)) else { return };
    let Ok(owner) = vm.find_type(module, OWNER) else { return };
    for (name, args) in [
        ("RegisterCollector_Internal", vec![String, String, Object]),
        ("SetEventHistogramThresholds_Internal", vec![String, String, I4, Object]),
        ("EnableEvent", vec![String, Bool]),
        ("ConfigureEvent", vec![String, String, R4, R4, Bool, Bool]),
    ] {
        if !vm.find_method(module, OWNER, name, args.len())
            .and_then(|h| vm.assembly(module)?.method(h.token))
            .is_ok_and(|m| m.owner == owner.token && matches_static_icall(m, &args, &Void))
        {
            continue;
        }
        let state = registry.clone();
        on(vm, e, OWNER, &[name], args.len(), true, move |e, vm, a| {
            let mut state = state.lock().map_err(|_| host("continuous event lock"))?;
            match name {
                "RegisterCollector_Internal" => state.register(vm, a)?,
                "SetEventHistogramThresholds_Internal" => state.histogram(vm, a)?,
                "EnableEvent" => {
                    let enabled = bool_arg(&a[1])?;
                    state.event(text(vm, &a[0])?)?.enabled = enabled;
                    stopped(e, enabled);
                }
                "ConfigureEvent" => {
                    let metric = text(vm, &a[1])?;
                    let interval = f32_arg(&a[2])?;
                    let period = f32_arg(&a[3])?;
                    let enabled = bool_arg(&a[4])?;
                    let custom = bool_arg(&a[5])?;
                    let event = state.event(text(vm, &a[0])?)?;
                    event.metric = Some(metric);
                    event.interval = interval;
                    event.period = period;
                    event.enabled = enabled;
                    event.custom = custom;
                    stopped(e, enabled);
                }
                _ => unreachable!(),
            }
            Ok(None)
        });
    }
}

fn stopped(e: &Engine, enabled: bool) {
    if enabled {
        e.warn("ContinuousEvent configured locally; analytics session stopped, sampling and reporting unavailable");
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    bind(vm, e, Arc::default());
}

#[test]
#[ignore = "requires original 2018.3–2019.2 Mono UnityAnalyticsModule and CoreModule"]
fn original_continuous_event_local_registration() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::heap::DelegateTarget;
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.UnityAnalyticsModule.dll"))?)?;
    let e = crate::native::session::empty_engine_for_target(&version, [320, 180], Some(19));
    let state = Arc::new(Mutex::new(Registry::default()));
    bind(&mut vm, &e, state.clone());
    let metric = Value::Object(vm.string("frames")?);
    let event = Value::Object(vm.string("frameHistogram")?);
    let int = vm.builtin("System.Int32");
    let mut ty = vm.builtin("System.Func`1");
    ty.generic_args = vec![int.clone()].into();
    let method = vm.find_method(core, "UnityEngine.Time", "get_frameCount", 0)?;
    let callback = vm.heap.allocate(ObjectData::Delegate {
        ty, invocations: vec![DelegateTarget { method, target: Value::Null }],
    })?;
    let mut register = vm.find_method(asm, OWNER, "RegisterCollector", 2)?;
    register.method_args = vec![int.clone()].into();
    vm.invoke(register, &[metric.clone(), Value::Object(callback)])?;
    let mut histogram = vm.find_method(asm, OWNER, "SetEventHistogramThresholds", 3)?;
    histogram.method_args = vec![int.clone()].into();
    let thresholds = Value::Object(vm.new_array(int, vec![Value::I32(2), Value::I32(8), Value::I32(12)])?);
    vm.invoke(histogram.clone(), &[event.clone(), Value::I32(2), thresholds.clone()])?;
    for bad in [-1, 4] {
        assert!(vm.invoke(histogram.clone(), &[event.clone(), Value::I32(bad), thresholds.clone()]).is_err());
    }
    let bad_type = Value::Object(vm.string("System.Single")?);
    assert!(vm.invoke_static(asm, OWNER, "RegisterCollector_Internal",
        &[bad_type.clone(), metric.clone(), Value::Object(callback)]).is_err());
    assert!(vm.invoke_static(asm, OWNER, "SetEventHistogramThresholds_Internal",
        &[bad_type, event.clone(), Value::I32(1), thresholds]).is_err());
    vm.invoke_static(asm, OWNER, "ConfigureEvent", &[
        event.clone(), metric, Value::F32(0.5), Value::F32(4.0), Value::I32(1), Value::I32(1),
    ])?;
    assert!(state.lock().unwrap().events["frameHistogram"].enabled);
    vm.invoke_static(asm, OWNER, "EnableEvent", &[event, Value::I32(0)])?;
    vm.collect_garbage()?;
    assert!(vm.heap.is_live(callback));
    let registry = state.lock().unwrap();
    assert_eq!(registry.collectors["frames"].object(), callback);
    assert_eq!(registry.thresholds, 2);
    let stored = &registry.events["frameHistogram"];
    assert_eq!(stored.metric.as_deref(), Some("frames"));
    assert_eq!((stored.interval, stored.period), (0.5, 4.0));
    assert!(!stored.enabled && stored.custom);
    assert_eq!(stored.histogram, Some(("System.Int32".into(), vec![Value::I32(2), Value::I32(8)])));
    Ok(())
}
