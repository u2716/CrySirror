// SPDX-License-Identifier: MPL-2.0
//! Opt-in traces for the HDRP material view. These are live inputs, not a
//! claim that the corresponding GPU passes ran. Never resolve a new asset.
use super::{DirectionalLight, Engine, Kind, Runtime, mask_value, punctual};
use super::hd_settings::{field, int, ints, words, flag, aggregate, contact, project};
use crysirror_dotnet::clr::{ObjectRef, Value, metadata::Constant};
use std::fmt::Write;

fn number(value: Option<Value>) -> String {
    match value {
        Some(Value::I32(v)) => v.to_string(),
        Some(Value::F32(v)) => v.to_string(),
        _ => "unknown".into(),
    }
}

pub(super) fn volume(vm: &mut Runtime, id: i32, obj: ObjectRef, effect: &str, active: bool, out: &mut String) {
    let keys: &[&str] = match effect {
        "ContactShadows" => &["enable", "quality", "length", "opacity", "distanceScaleFactor",
            "maxDistance", "minDistance", "fadeDistance", "fadeInDistance", "rayBias",
            "thicknessScale", "m_SampleCount"],
        "HDShadowSettings" => &["maxShadowDistance", "cascadeShadowSplitCount", "cascadeShadowSplit0",
            "cascadeShadowSplit1", "cascadeShadowSplit2", "cascadeShadowBorder0",
            "cascadeShadowBorder1", "cascadeShadowBorder2", "cascadeShadowBorder3"],
        "AmbientOcclusion" => &["intensity", "radius", "directLightingStrength", "quality"],
        _ => return,
    };
    let _ = write!(out, "WorldShadowComponent volume={id} effect={effect} active={active} value:override");
    for key in keys {
        let p = vm.get_field(obj, key).unwrap_or(Value::Null);
        let raw = number(field(vm, &p, "m_Value"));
        let used = number(field(vm, &p, "m_OverrideState"));
        let _ = write!(out, " {key}={raw}:{used}");
    }
    out.push('\n');
}

fn frame(vm: &mut Runtime, assembly: usize, asset: &Value, camera: &Value, out: &mut String) {
    let defaults = words(vm, asset, "m_RenderingPathDefaultCameraFrameSettings", "bitDatas");
    let custom = int(vm, camera, "customRenderingSettings").map(|v| v != 0);
    let mask = words(vm, camera, "renderingPathCustomFrameSettingsOverrideMask", "mask");
    let values = words(vm, camera, "m_RenderingPathCustomFrameSettings", "bitDatas");
    let _ = writeln!(out, "WorldShadowFrame custom={custom:?} defaults={defaults:?} mask={mask:?} camera={values:?}");
    let Ok(asm) = vm.assembly(assembly) else { return };
    let Some(token) = asm.type_def_by_name("UnityEngine.Rendering.HighDefinition.FrameSettingsField") else { return };
    let Ok(ty) = asm.type_def(token) else { return };
    for &token in &ty.fields {
        let Ok(f) = asm.field(token) else { continue };
        if f.flags & 0x50 != 0x50 || !(f.name.contains("Shadow") || matches!(f.name.as_str(), "SSAO" | "LightLayers")) {
            continue;
        }
        let Some(bit) = (match &f.constant {
            Some(Constant::I4(v)) => u8::try_from(*v).ok(),
            Some(Constant::U4(v)) => u8::try_from(*v).ok(),
            _ => None,
        }).filter(|&v| v < 128) else { continue };
        let (base, over, value) = (flag(defaults, bit), flag(mask, bit), flag(values, bit));
        let merged = aggregate(base, custom, over, value);
        let _ = writeln!(out, "WorldShadowFrameBit name={} bit={bit} default={base:?} overridden={over:?} camera={value:?} mergedBeforeSanitize={merged:?}", f.name);
    }
}

pub(super) fn report(e: &Engine, vm: &mut Runtime, camera: i32, sun: Option<DirectionalLight>,
    lights: &punctual::Lights, out: &mut String)
{
    let project = project(e, &mut None);
    let Ok(w) = e.world() else { return };
    let asset = project.and_then(|id| w.objects.get(&id));
    let pipe = asset.map_or(Value::Null, |o| Value::Object(o.wrapper.object()));
    let settings = field(vm, &pipe, "m_RenderPipelineSettings").unwrap_or(Value::Null);
    let defaults = field(vm, &settings, "lightSettings")
        .and_then(|s| field(vm, &s, "useContactShadow"))
        .and_then(|s| ints(vm, &s, "m_Values"));
    let samples = field(vm, &settings, "lightingQualitySettings")
        .and_then(|s| ints(vm, &s, "ContactShadowSampleCount"));
    let camera_data = w.owner(camera).ok().and_then(|id| w.go(id).ok()).and_then(|go| {
        go.components.iter().filter_map(|id| w.objects.get(id)).find(|o|
            matches!(&o.kind, Kind::Script(s) if s.enabled && !s.destroying)
                && vm.type_name(&o.ty).is_ok_and(|n| n == "UnityEngine.Rendering.HighDefinition.HDAdditionalCameraData"))
    });
    let _ = writeln!(out, "WorldShadowProject camera={camera} cameraData={} asset={project:?} useContactShadow={defaults:?} ContactShadowSampleCount={samples:?} supportShadowMask={:?} sun={:?}",
        camera_data.is_some(), int(vm, &settings, "supportShadowMask"), sun.map(|s| s.id));
    if let Some(o) = asset.or(camera_data) {
        let data = camera_data.map_or(Value::Null, |o| Value::Object(o.wrapper.object()));
        frame(vm, o.ty.assembly, &pipe, &data, out);
    }
    for id in sun.map(|s| s.id).into_iter().chain(lights.keys().copied()) {
        let Some(Kind::Component(c)) = w.objects.get(&id).map(|o| &o.kind) else { continue };
        let Ok(go) = w.go(c.go) else { continue };
        let hd = go.components.iter().filter_map(|k| w.objects.get(k)).find(|o|
            matches!(&o.kind, Kind::Script(s) if !s.destroying)
                && vm.type_name(&o.ty).is_ok_and(|n| n == "UnityEngine.Rendering.HighDefinition.HDAdditionalLightData"));
        let data = hd.map_or(Value::Null, |o| Value::Object(o.wrapper.object()));
        let s = field(vm, &data, "m_UseContactShadow").unwrap_or(Value::Null);
        let over = int(vm, &s, "m_UseOverride");
        let raw = int(vm, &s, "m_Override");
        let level = int(vm, &s, "m_Level");
        let enabled = contact(over, raw, level, defaults.as_deref());
        let shadows = c.fields.fields("m_Shadows");
        let _ = write!(out, "WorldShadowLight id={id} culling={:#010x} rendering={:#010x} shadowType={:?} useOverride={over:?} override={raw:?} level={level:?} contactSetting={enabled:?}",
            mask_value(&c.fields, "m_CullingMask"), mask_value(&c.fields, "m_RenderingLayerMask"),
            shadows.and_then(|s| s.int("m_Type")));
        for key in ["m_Bias", "m_NormalBias", "m_NearPlane", "m_Strength"] {
            let _ = write!(out, " Light.{key}={:?}", shadows.and_then(|s| s.float(key)));
        }
        for key in ["m_LightlayersMask", "m_LinkShadowLayers", "m_NormalBias", "m_SlopeBias",
            "m_MaxDepthBias", "m_ShadowNearPlane", "m_ShadowDimmer", "m_ShadowFadeDistance",
            "m_UseScreenSpaceShadows", "m_RayTracedContactShadow", "m_UseRayTracedShadows"] {
            let _ = write!(out, " HD.{key}={}", number(field(vm, &data, key)));
        }
        out.push('\n');
    }
}

#[test]
fn shadow_trace_preserves_camera_and_scalable_overrides_and_unknowns() {
    assert_eq!(flag([None, Some(i64::MIN)], 127), Some(true));
    assert_eq!(flag([None, Some(0)], 21), None);
    assert_eq!(aggregate(Some(true), Some(false), Some(true), Some(false)), Some(true));
    assert_eq!(aggregate(Some(true), Some(true), Some(true), Some(false)), Some(false));
    assert_eq!(aggregate(Some(true), Some(true), None, Some(false)), None);
    let levels: &[i32] = &[0, 0, 1];
    assert_eq!(contact(Some(0), Some(0), Some(2), Some(levels)), Some(true));
    assert_eq!(contact(Some(1), Some(0), Some(2), Some(levels)), Some(false));
    assert_eq!(contact(Some(0), Some(1), Some(0), None), None);
    assert_eq!(contact(Some(0), Some(1), Some(-1), Some(levels)), None);
}
