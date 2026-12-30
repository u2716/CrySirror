// SPDX-License-Identifier: MPL-2.0
//! Pipeline support and camera settings for HDRP 10's screen-space lighting.
//! These passes run before post-processing and do not depend on its switch.
use super::{Engine, Managed, ObjectRef, Runtime, Value, json};
use super::super::{hd_settings::{aggregate, field, flag, int, project, words}, props};
use crate::native::assets::Source;
use crysirror_dotnet::clr::metadata::Constant;

pub(super) struct Frame {
    pub(super) settings: Managed,
    pub(super) contact: Option<bool>,
    pub(super) ssao: Option<bool>,
}

// FrameSettings.Sanitize: a known exclusion wins. An unrecognized layout
// keeps the old intensity-only behavior instead of inventing new settings.
fn ssao_enabled(camera: Option<bool>, support: Option<bool>, opaque: Option<bool>) -> Option<bool> {
    let flags = [camera, support, opaque];
    if flags.contains(&Some(false)) { return Some(false); }
    flags.iter().all(Option::is_some).then_some(true)
}

impl Frame {
    pub(super) fn read(e: &Engine, vm: &mut Runtime, camera: i32, data: ObjectRef,
        source: &mut Option<Source>) -> Option<Self>
    {
        // Game cameras use the default camera frame settings and allow
        // temporal accumulation. Reflection probes have separate settings.
        match props::get_num(e, camera, "crysirror.cameraType", 1.).ok()? as i32 {
            1 => {}
            4 => return Some(Self { settings: Managed::Null, contact: Some(false), ssao: Some(false) }),
            _ => return None,
        }
        let id = project(e, source)?;
        let (pipe, assembly) = {
            let w = e.world().ok()?;
            let asset = w.obj(id).ok()?;
            (Managed::Object(asset.wrapper.object()), asset.ty.assembly)
        };
        let settings = field(vm, &pipe, "m_RenderPipelineSettings")?;
        let support = int(vm, &settings, "supportSSAO").map(|v| v != 0);
        let defaults = words(vm, &pipe, "m_RenderingPathDefaultCameraFrameSettings", "bitDatas");
        let camera = Managed::Object(data);
        let custom = int(vm, &camera, "customRenderingSettings").map(|v| v != 0);
        let (mask, values) = if custom == Some(false) {
            ([None; 2], [None; 2])
        } else {
            (words(vm, &camera, "renderingPathCustomFrameSettingsOverrideMask", "mask"),
             words(vm, &camera, "m_RenderingPathCustomFrameSettings", "bitDatas"))
        };
        // Read the package's enum literals, including high-word bits.
        let asm = vm.assembly(assembly).ok()?;
        let ty = asm.type_def_by_name("UnityEngine.Rendering.HighDefinition.FrameSettingsField")?;
        let mut frame = Self { settings, contact: None, ssao: None };
        let mut opaque = None;
        for &token in &asm.type_def(ty).ok()?.fields {
            let f = asm.field(token).ok()?;
            if f.flags & 0x50 != 0x50 { continue; }
            let target = match f.name.as_str() {
                "ContactShadows" => &mut frame.contact,
                "SSAO" => &mut frame.ssao,
                "OpaqueObjects" => &mut opaque,
                _ => continue,
            };
            let Some(index) = (match f.constant.as_ref() {
                Some(Constant::I4(v)) => u8::try_from(*v).ok(),
                Some(Constant::U4(v)) => u8::try_from(*v).ok(),
                _ => None,
            }) else { continue };
            *target = aggregate(flag(defaults, index), custom, flag(mask, index), flag(values, index));
        }
        frame.ssao = ssao_enabled(frame.ssao, support, opaque);
        Some(frame)
    }
}

pub(super) struct Occlusion {
    radius: f32,
    direct: f32,
}

impl Default for Occlusion {
    fn default() -> Self {
        Self { radius: 2., direct: 0. }
    }
}

impl Occlusion {
    // AmbientOcclusion.cs: neither radius nor directLightingStrength comes
    // from the quality tier. Both are ordinary ClampedFloatParameter values.
    pub(super) fn blend(&mut self, t: f32, mut read: impl FnMut(&str) -> Option<Managed>) {
        for (key, x) in [("radius", &mut self.radius), ("directLightingStrength", &mut self.direct)] {
            if let Some(Managed::F32(v)) = read(key) && v.is_finite() {
                *x += (v - *x) * t;
            }
        }
    }

    pub(super) fn publish(&self, env: &mut Value, enabled: Option<bool>) {
        if enabled == Some(false) {
            env["ambient_occlusion"] = json!(0.);
        }
        if enabled == Some(true) && env["ambient_occlusion"].as_f64().is_some_and(|v| v > 0.) {
            env["ambient_occlusion_settings"] = json!({
                "radius": self.radius.clamp(0.25, 5.),
                "direct_lighting_strength": self.direct.clamp(0., 1.),
            });
        }
    }
}

#[test]
fn hd_ssao_volume_uses_independent_parameters_and_default_radius() {
    let mut ao = Occlusion::default();
    let mut env = json!({"ambient_occlusion": 1.5});
    ao.publish(&mut env, Some(true));
    assert_eq!(env["ambient_occlusion_settings"], json!({"radius": 2., "direct_lighting_strength": 0.}));
    ao.blend(0.5, |k| (k == "radius").then_some(Managed::F32(1.)));
    ao.blend(1., |k| (k == "directLightingStrength").then_some(Managed::F32(0.75)));
    ao.publish(&mut env, Some(true));
    assert_eq!(env["ambient_occlusion"], 1.5);
    assert_eq!(env["ambient_occlusion_settings"], json!({"radius": 1.5, "direct_lighting_strength": 0.75}));
    ao.blend(1., |k| Some(Managed::F32(if k == "radius" { 0. } else { 2. })));
    ao.publish(&mut env, Some(true));
    assert_eq!(env["ambient_occlusion_settings"], json!({"radius": 0.25, "direct_lighting_strength": 1.}));
}

#[test]
fn hd_ssao_respects_frame_asset_opaque_and_intensity_gates() {
    use super::{HdEffects, HdPostSettings};
    let render = |camera: bool, support, opaque, strength| {
        let fx = HdEffects { occlusion: Some(strength), ..Default::default() };
        let mut env = json!({"ambient_occlusion": 0.});
        // Camera's post-processing is off, SSAO is separately switchable.
        let post = HdPostSettings::hdrp10(if camera { 1 << 24 } else { 0 }, 0);
        fx.publish(&mut env, post);
        fx.ao.publish(&mut env, ssao_enabled(Some(post.occlusion()), support, opaque));
        env
    };
    let yes = Some(true);
    let off = json!({"ambient_occlusion": 0.});
    assert_eq!(render(false, yes, yes, 1.), off);
    assert_eq!(render(true, Some(false), yes, 1.), off);
    assert_eq!(render(true, yes, Some(false), 1.), off);
    assert_eq!(render(true, yes, yes, 0.), off);
    assert_eq!(render(true, None, yes, 1.), json!({"ambient_occlusion": 1.}));
    assert_eq!(render(true, yes, yes, 1.)["ambient_occlusion_settings"]["radius"], 2.);
}
