// SPDX-License-Identifier: MPL-2.0
//! BuildSettings (141) stores the ordered string vector buildTags.
//! PlayerSettings (129) stores m_StackTraceTypes in LogType order and
//! individual autorotate booleans, not a ScreenOrientation ordinal.
use super::*;
use crate::{managed::Value as Field, native::bind::auto};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

const APP: &str = "UnityEngine.Application";
const SCREEN: &str = "UnityEngine.Screen";
const PLAYER: &str = "UnityEngine.PlayerSettings";
const TRACES: &str = "m_StackTraceTypes";
const TAGS: &str = "buildTags";
const LOG: usize = 3;

fn build_tags(e: &Engine) -> R<Vec<String>> {
    let (fields, _) = auto::static_fields(e, auto::BUILD_SETTINGS)?;
    match fields.get(TAGS) {
        None => Ok(Vec::new()),
        Some(Field::Array(values)) => values
            .iter()
            .map(|v| match v {
                Field::String(tag) => Ok(tag.clone()),
                _ => Err(host("invalid BuildSettings.buildTags element")),
            })
            .collect(),
        _ => Err(host("invalid BuildSettings.buildTags")),
    }
}

fn trace_mode(mode: i64) -> R<i32> {
    match mode {
        0..=2 => Ok(mode as i32),
        _ => Err(host("invalid StackTraceLogType")),
    }
}

fn log_index(key: &Value) -> R<usize> {
    match key.as_i32()? {
        k @ 0..=4 => Ok(k as usize),
        _ => Err(host("invalid LogType")),
    }
}

fn traces(e: &Engine) -> R<[i32; 5]> {
    let (fields, _) = auto::static_fields(e, PLAYER)?;
    // Retain the legacy ScriptOnly policy for layouts without this vector.
    const SCRIPT_ONLY: i32 = 1;
    let mut modes = [SCRIPT_ONLY; 5];
    if let Some(field) = fields.get(TRACES) {
        let Field::Array(values) = field else {
            return Err(host("invalid PlayerSettings.m_StackTraceTypes"));
        };
        if values.len() != modes.len() {
            return Err(host("unexpected PlayerSettings.m_StackTraceTypes length"));
        }
        for (mode, value) in modes.iter_mut().zip(values) {
            let Field::Int(raw) = value else {
                return Err(host("invalid serialized StackTraceLogType"));
            };
            *mode = trace_mode(*raw)?;
        }
    }
    Ok(modes)
}

fn set_traces(e: &Engine, modes: [i32; 5]) -> R<()> {
    let values = modes
        .into_iter()
        .map(|n| Field::Int(i64::from(n)))
        .collect();
    auto::store(e, PLAYER, None, TRACES, Field::Array(values))
}

pub(in crate::native::bind) fn log_trace_enabled(e: &Engine, level: i32) -> R<bool> {
    Ok(traces(e)?[log_index(&Value::I32(level))?] != 0)
}

fn orientation(flag: i32) -> R<&'static str> {
    match flag {
        1 => Ok("allowedAutorotateToPortrait"),
        2 => Ok("allowedAutorotateToPortraitUpsideDown"),
        4 => Ok("allowedAutorotateToLandscapeLeft"),
        8 => Ok("allowedAutorotateToLandscapeRight"),
        _ => Err(host("unknown EnabledOrientation flag")),
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, APP, &["GetBuildTags"], 0, true, |e, vm, _| {
        Ok(Some(crate::player_bindings::string_array(
            vm,
            build_tags(e)?.into_iter(),
        )?))
    });
    on(vm, e, APP, &["SetBuildTags"], 1, true, |e, vm, a| {
        let tags = if a[0].is_null() {
            Vec::new()
        } else {
            vm.array_values(&a[0])?
        };
        let tags = tags
            .iter()
            .filter(|v| !v.is_null())
            .map(|v| text(vm, v).map(Field::String))
            .collect::<R<Vec<_>>>()?;
        auto::store(e, auto::BUILD_SETTINGS, None, TAGS, Field::Array(tags))?;
        Ok(None)
    });
    on(vm, e, APP, &["GetStackTraceLogType"], 1, true, |e, _, a| {
        Ok(Some(Value::I32(traces(e)?[log_index(&a[0])?])))
    });
    on(vm, e, APP, &["SetStackTraceLogType"], 2, true, |e, _, a| {
        let mut modes = traces(e)?;
        modes[log_index(&a[0])?] = trace_mode(i64::from(a[1].as_i32()?))?;
        set_traces(e, modes)?;
        Ok(None)
    });
    // The old property sets every category and reads the Log category.
    on(
        vm,
        e,
        APP,
        &["get_stackTraceLogType"],
        0,
        true,
        |e, _, _| Ok(Some(Value::I32(traces(e)?[LOG]))),
    );
    on(
        vm,
        e,
        APP,
        &["set_stackTraceLogType"],
        1,
        true,
        |e, _, a| {
            set_traces(e, [trace_mode(i64::from(a[0].as_i32()?))?; 5])?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        SCREEN,
        &["IsOrientationEnabled"],
        1,
        true,
        |e, _, a| {
            let name = orientation(a[0].as_i32()?)?;
            let (fields, _) = auto::static_fields(e, PLAYER)?;
            let enabled = match fields.get(name) {
                None => true,
                Some(_) => fields
                    .bool(name)
                    .ok_or_else(|| host("invalid autorotate field"))?,
            };
            Ok(boolean(enabled))
        },
    );
    on(
        vm,
        e,
        SCREEN,
        &["SetOrientationEnabled"],
        2,
        true,
        |e, _, a| {
            auto::store(
                e,
                PLAYER,
                None,
                orientation(a[0].as_i32()?)?,
                Field::Bool(bool_arg(&a[1])?),
            )?;
            Ok(None)
        },
    );
    // Standalone brightness is a runtime property, independent of the host display.
    let level = Arc::new(AtomicU32::new(1f32.to_bits()));
    let read = level.clone();
    on(
        vm,
        e,
        SCREEN,
        &["get_brightness"],
        0,
        true,
        move |_, _, _| {
            Ok(Some(Value::F32(f32::from_bits(
                read.load(Ordering::Relaxed),
            ))))
        },
    );
    on(
        vm,
        e,
        SCREEN,
        &["set_brightness"],
        1,
        true,
        move |_, _, a| {
            let value = f32_arg(&a[0])?;
            if !value.is_finite() {
                return Err(host("invalid Screen brightness"));
            }
            level.store(value.clamp(0., 1.).to_bits(), Ordering::Relaxed);
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session};

    fn invoke(vm: &mut Runtime, owner: &str, name: &str, args: &[Value]) -> R<Option<Value>> {
        vm.named_callback(owner, name, args.len(), true).unwrap()(vm, args)
    }

    #[test]
    fn player_overrides_are_isolated_and_validate_before_writing() -> R<()> {
        let new_player = || {
            let engine = session::empty_engine("", [64, 64]);
            let mut vm = Runtime::with_game_config(Default::default());
            install(&mut vm, &engine);
            (engine, vm)
        };
        let (one, mut vm) = new_player();
        let (two, mut other) = new_player();
        set_traces(&one, [0, 2, 1, 0, 2])?;
        set_traces(&two, [2, 1, 2, 1, 0])?;
        let set = "SetStackTraceLogType";
        invoke(&mut vm, APP, set, &[Value::I32(3), Value::I32(2)])?;
        assert_eq!(traces(&one)?, [0, 2, 1, 2, 2]);
        assert_eq!(
            invoke(&mut vm, APP, "get_stackTraceLogType", &[])?,
            Some(Value::I32(2))
        );
        assert!(invoke(&mut vm, APP, set, &[Value::I32(5), Value::I32(0)]).is_err());
        assert!(invoke(&mut vm, APP, set, &[Value::I32(1), Value::I32(3)]).is_err());
        assert_eq!(traces(&one)?, [0, 2, 1, 2, 2]);
        invoke(&mut vm, APP, "set_stackTraceLogType", &[Value::I32(0)])?;
        assert_eq!(traces(&one)?, [0; 5]);
        assert_eq!(traces(&two)?, [2, 1, 2, 1, 0]);
        for (target, level) in [(&mut vm, 0.375), (&mut other, 0.625)] {
            invoke(target, SCREEN, "set_brightness", &[Value::F32(level)])?;
        }
        assert_eq!(
            invoke(&mut vm, SCREEN, "get_brightness", &[])?,
            Some(Value::F32(0.375))
        );
        assert_eq!(
            invoke(&mut other, SCREEN, "get_brightness", &[])?,
            Some(Value::F32(0.625))
        );
        auto::store(
            &one,
            PLAYER,
            None,
            TRACES,
            Field::Array(vec![Field::Int(1)]),
        )?;
        assert!(traces(&one).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires original desktop CoreModule with Application.GetBuildTags"]
    fn original_arrays_and_orientation_fields_follow_player_settings() -> anyhow::Result<()> {
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for file in [
            "mscorlib.dll",
            "netstandard.dll",
            "UnityEngine.SharedInternalsModule.dll",
        ] {
            let path = dir.join(file);
            if path.is_file() {
                vm.load_assembly(&std::fs::read(path)?)?;
            }
        }
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = session::empty_engine_for_target(
            &version,
            [64, 64],
            Some(bind::x64_framework_target()?),
        );
        bind::install(&mut vm, &e);
        let tags = ["local", "二", "local"].map(|s| Field::String(s.into()));
        auto::store(
            &e,
            auto::BUILD_SETTINGS,
            None,
            TAGS,
            Field::Array(tags.to_vec()),
        )?;
        let first = vm.invoke_static(asm, APP, "GetBuildTags", &[])?.unwrap();
        let _root = vm.root(first.as_object()?)?;
        let read = |vm: &Runtime, tags: &Value| -> R<Vec<String>> {
            vm.array_values(tags)?.iter().map(|v| text(vm, v)).collect()
        };
        assert_eq!(read(&vm, &first)?, ["local", "二", "local"]);
        let next =
            crate::player_bindings::string_array(&mut vm, ["single".to_owned()].into_iter())?;
        vm.invoke_static(asm, APP, "SetBuildTags", &[next])?;
        assert_eq!(read(&vm, &first)?, ["local", "二", "local"]);
        assert_eq!(build_tags(&e)?, ["single"]);
        for (field, enabled) in [
            ("allowedAutorotateToLandscapeLeft", false),
            ("allowedAutorotateToLandscapeRight", true),
        ] {
            auto::store(&e, PLAYER, None, field, Field::Bool(enabled))?;
        }
        for (name, expected) in [
            ("get_autorotateToLandscapeLeft", false),
            ("get_autorotateToLandscapeRight", true),
        ] {
            assert_eq!(vm.invoke_static(asm, SCREEN, name, &[])?, boolean(expected));
        }
        vm.invoke_static(
            asm,
            SCREEN,
            "set_autorotateToLandscapeLeft",
            &[Value::I32(1)],
        )?;
        assert_eq!(
            auto::static_fields(&e, PLAYER)?
                .0
                .bool("allowedAutorotateToLandscapeLeft"),
            Some(true)
        );
        Ok(())
    }
}
