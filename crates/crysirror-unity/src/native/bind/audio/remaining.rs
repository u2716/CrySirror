// SPDX-License-Identifier: MPL-2.0
//! Spatializer/extension queries and the
//! Microphone for the desktop player.
//!
//! The mixer runs at a fixed 48 kHz stereo output: a configuration asking
//! for another sample rate is refused (SetConfiguration returns false) with
//! a warning, while buffer size and voice counts are kept for read-back.
//! No spatializer, ambisonic decoder or audio extension plugin is loaded, and
//! there is no capture device, so Microphone reports no devices.
use super::*;

/// AudioSourceCurveType → serialized curve.
const CURVES: [&str; 4] = ["rolloffCustomCurve", "panLevelCustomCurve", "reverbZoneMixCustomCurve", "spreadCustomCurve"];

fn curve_path(t: &Value) -> R<&'static str> {
    usize::try_from(t.as_i32()?).ok().and_then(|i| CURVES.get(i)).copied().ok_or_else(|| host("AudioSourceCurveType out of range"))
}

pub(super) fn override_value(f: &managed::Fields, path: &str) -> Option<f32> {
    props::num(props::field(f, path).or_else(|| f.get(path))).map(|v| v as f32)
}

fn assign_curve(e: &Engine, vm: &mut Runtime, args: &[Value]) -> R<Option<Value>> {
    let id = e.world()?.id(&args[0])?;
    let path = curve_path(&args[1])?;
    if args[2].is_null() {
        return Ok(None);
    }
    let Value::NativeInt(ptr) = vm.get_field(args[2].as_object()?, "m_Ptr")? else {
        return Err(host("AudioSource curve has no native pointer"));
    };
    let super::super::values::NativeValue::Curve(mut curve) = e.native_get(ptr)? else {
        return Err(host("AudioSource expected an AnimationCurve"));
    };
    // UnityEngine.AudioSource.SetCustomCurve rescales the stored copy to
    // [0,1], preserving its shape over maxDistance. Slopes are dy / dx.
    if let (Some(first), Some(last)) = (curve.keys.first(), curve.keys.last()) {
        let start = first.time;
        let width = last.time - start;
        if width.is_finite() && width > 0. {
            for key in &mut curve.keys {
                key.time = (key.time - start) / width;
                key.in_tangent *= width;
                key.out_tangent *= width;
            }
        }
    }
    let fields = super::super::particles::curve_fields(&curve);
    let stale = match path {
        "panLevelCustomCurve" => Some("spatialBlend"),
        "spreadCustomCurve" => Some("spread"),
        "reverbZoneMixCustomCurve" => Some("reverbZoneMix"),
        _ => None,
    };
    props::update_fields(e, id, |f| {
        props::set_field(f, path, managed::Value::Struct(fields));
        if let Some(key) = stale {
            let old_key = format!("crysirror.{key}");
            f.0.retain(|(k, _)| k != &old_key);
            if let Some((_, managed::Value::Struct(old))) =
                f.0.iter_mut().find(|(k, _)| k == "crysirror")
            {
                old.0.retain(|(k, _)| k != key);
            }
        }
    })?;
    Ok(None)
}

fn source_curves(vm: &mut Runtime, e: &Shared) {
    const AS: &str = "UnityEngine.AudioSource";
    // Spatial blend, spread (degrees) and reverb mix: a script value, else
    // the serialized curve's value at distance 0.
    for (prop, key, curve, scale, default) in [("spatialBlend", "crysirror.spatialBlend", "panLevelCustomCurve", 1.0f32, 0.0f32), ("spread", "crysirror.spread", "spreadCustomCurve", 360.0, 0.0), ("reverbZoneMix", "crysirror.reverbZoneMix", "reverbZoneMixCustomCurve", 1.0, 1.0)] {
        on(vm, e, AS, &[&format!("get_{prop}")], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let (f, _) = props::component_fields(e, id)?;
            let v = override_value(&f, key).or_else(|| f.fields(curve).and_then(|c| crate::particles::curve(c, 0.)).map(|v| v * scale)).unwrap_or(default);
            Ok(Some(Value::F32(v)))
        });
        on(vm, e, AS, &[&format!("set_{prop}")], 1, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let v = f64::from(crate::native::math::f32_arg(&a[1])?);
            props::update_fields(e, id, |f| props::set_field(f, key, crate::managed::Value::Float(v)))?;
            Ok(None)
        });
    }
    on(vm, e, AS, &["GetCustomCurve"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(super::super::lines::curve_object(e, vm, id, curve_path(&a[1])?)?))
    });
    on(vm, e, AS, &["GetCustomCurveHelper"], 2, true, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(super::super::lines::curve_object(e, vm, id, curve_path(&a[1])?)?))
    });
    on(vm, e, AS, &["SetCustomCurve"], 2, false, assign_curve);
    on(vm, e, AS, &["SetCustomCurveHelper"], 3, true, assign_curve);
    // 2017.4 obsolete volume properties: kept, without effect.
    props::table(vm, e, AS, &[
        ("minVolume", "crysirror.minVolume", props::P::Float(0.0)),
        ("maxVolume", "crysirror.maxVolume", props::P::Float(1.0)),
        ("rolloffFactor", "crysirror.rolloffFactor", props::P::Float(1.0)),
    ]);
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    source_curves(vm, e);
    const AS: &str = "UnityEngine.AudioSource";
    // Sources are never virtualized (no voice limit is applied).
    on(vm, e, AS, &["get_isVirtual"], 0, false, |_, _, _| Ok(boolean(false)));
    for name in ["GetSpatializerFloat", "GetAmbisonicDecoderFloat"] {
        on(vm, e, AS, &[name], 2, false, |_, vm, a| {
            crate::native::math::put(vm, &a[2], Value::F32(0.0))?;
            Ok(boolean(false))
        });
    }
    on(vm, e, AS, &["SetSpatializerFloat", "SetAmbisonicDecoderFloat"], 2, false, |_, _, _| Ok(boolean(false)));
    on(vm, e, AS, &["INTERNAL_CALL_GetNumExtensionPropertiesForThisExtension"], 2, true, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, AS, &["INTERNAL_CALL_ReadExtensionProperty"], 4, true, |_, _, _| Ok(boolean(false)));

    const AL: &str = "UnityEngine.AudioListener";
    on(vm, e, AL, &["get_velocityUpdateMode"], 0, false, |e, _, a| { let id = e.world()?.id(&a[0])?; Ok(Some(Value::I32(*e.audio()?.listener_velocity.get(&id).unwrap_or(&0)))) });
    on(vm, e, AL, &["set_velocityUpdateMode"], 1, false, |e, _, a| { let id = e.world()?.id(&a[0])?; e.audio()?.listener_velocity.insert(id, a[1].as_i32()?); Ok(None) });
    on(vm, e, AL, &["GetNumExtensionProperties"], 0, false, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, AL, &["INTERNAL_CALL_GetNumExtensionPropertiesForThisExtension"], 2, true, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, AL, &["INTERNAL_CALL_ReadExtensionProperty"], 4, true, |_, _, _| Ok(boolean(false)));
    on(vm, e, AL, &["INTERNAL_CALL_ClearExtensionProperties"], 2, true, |_, _, _| Ok(None));
    for name in ["INTERNAL_CALL_ReadExtensionName", "INTERNAL_CALL_ReadExtensionPropertyName"] {
        on(vm, e, AL, &[name], 3, true, |_, _, a| Err(crate::native::host(format!("AudioListener extension index {} out of range (0 extension properties)", a[1].as_i32()?))));
    }
    on(vm, e, AL, &["ReadExtensionPropertyValue"], 1, false, |_, _, a| Err(crate::native::host(format!("AudioListener extension index {} out of range (0 extension properties)", a[1].as_i32()?))));

    const MIC: &str = "UnityEngine.Microphone";
    on(vm, e, MIC, &["get_devices"], 0, true, |_, vm, _| Ok(Some(crate::player_bindings::string_array(vm, std::iter::empty())?)));
    on(vm, e, MIC, &["Start", "StartRecord"], 4, true, |e, _, _| {
        e.warn("Microphone.Start: no microphone device is available");
        Ok(Some(Value::Null))
    });
    on(vm, e, MIC, &["End", "EndRecord"], 1, true, |_, _, _| Ok(None));
    on(vm, e, MIC, &["IsRecording"], 1, true, |_, _, _| Ok(boolean(false)));
    on(vm, e, MIC, &["GetPosition", "GetRecordPosition"], 1, true, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, MIC, &["GetMicrophoneDeviceIDFromName"], 1, true, |_, _, _| Ok(Some(Value::I32(-1))));
    on(vm, e, MIC, &["GetDeviceCaps"], 3, true, |_, vm, a| {
        crate::native::math::put(vm, &a[1], Value::I32(0))?;
        crate::native::math::put(vm, &a[2], Value::I32(0))?;
        Ok(None)
    });
}
