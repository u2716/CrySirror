// SPDX-License-Identifier: MPL-2.0
//! Access to live HDRP settings shared by material-view lighting and optional
//! draw reports. Missing fields are neither enabled nor synthesized.
use super::{Engine, Runtime, props};
use crate::native::{assets::Source, bind::{auto, extras::get_field}};
use crysirror_dotnet::clr::Value;

// HDRP stores settings as a mix of inline structs and serialized classes.
pub(super) fn field(vm: &mut Runtime, parent: &Value, key: &str) -> Option<Value> {
    match parent {
        Value::Object(obj) => vm.get_field(*obj, key).ok(),
        Value::Struct(_) => get_field(vm, parent, key).ok(),
        _ => None,
    }
}

pub(super) fn ints(vm: &mut Runtime, parent: &Value, key: &str) -> Option<Vec<i32>> {
    let array = field(vm, parent, key)?;
    vm.array_values(&array).ok()?.iter().map(|v| v.as_i32().ok()).collect()
}

pub(super) fn int(vm: &mut Runtime, parent: &Value, key: &str) -> Option<i32> {
    field(vm, parent, key)?.as_i32().ok()
}

// Same priority as srp::configured. Only called after srp::run selected
// HDRP, so its static settings are cached. Avoid load_pptr (and script init).
pub(super) fn project(e: &Engine, last: &mut Option<Source>) -> Option<i32> {
    for (ty, key) in [("UnityEngine.QualitySettings", "customRenderPipeline"),
        ("UnityEngine.Rendering.GraphicsSettings", "m_CustomRenderPipeline")]
    {
        let (settings, file) = auto::static_fields(e, ty).ok()?;
        let Some(p) = settings.pptr(key).filter(|p| !p.is_null()) else { continue };
        if p.file_id == props::INSTANCE_FILE {
            return i32::try_from(p.path_id).ok();
        }
        let origin = file?;
        let files = e.files().ok()?;
        let loaded = e.loaded.try_lock().ok()?;
        // Validate the cached source against live settings and the current
        // generation. A pipeline or bundle swap may republish the object.
        if let Some(source) = *last && files.references_loaded(origin, p, source) {
            return loaded.get(&source).copied();
        }
        let (&source, &id) = loaded.iter().find(|(s, _)| files.references_loaded(origin, p, **s))?;
        *last = Some(source);
        return Some(id);
    }
    None
}

pub(super) fn words(vm: &mut Runtime, data: &Value, name: &str, bits: &str) -> [Option<i64>; 2] {
    let words = field(vm, data, name).and_then(|s| field(vm, &s, bits));
    ["data1", "data2"].map(|k| field(vm, words.as_ref()?, k)?.as_i64().ok())
}

pub(super) fn flag(words: [Option<i64>; 2], bit: u8) -> Option<bool> {
    Some(words.get(usize::from(bit / 64)).copied().flatten()? & (1i64 << (bit % 64)) != 0)
}

pub(super) fn aggregate(default: Option<bool>, custom: Option<bool>, mask: Option<bool>, camera: Option<bool>) -> Option<bool> {
    match (custom, mask) {
        (Some(false), _) | (_, Some(false)) => default,
        (Some(true), Some(true)) => camera,
        _ => None,
    }
}

// HDRP ScalableSettingValue<T>.Value: explicit override or the project's
// entry at the selected level. Missing data stays unknown to the renderer.
pub(super) fn contact(use_override: Option<i32>, value: Option<i32>, level: Option<i32>, defaults: Option<&[i32]>) -> Option<bool> {
    let raw = match use_override? {
        0 => *defaults?.get(usize::try_from(level?).ok()?)?,
        _ => value?,
    };
    Some(raw != 0)
}
