// SPDX-License-Identifier: MPL-2.0
//! Beautify HDRP's colour and depth-aware sharpening controls. The caller
//! checks Volume layer, priority and AfterPostProcess registration.
use super::{Engine, Managed, ObjectRef, Result, Runtime, Value, Vec3, json};
use crate::native::bind::{material, props};
use crate::shader::{self, ParamKind, ProgramBlob, ShaderInfo};
use anyhow::{Context, ensure};
use crysirror_dxbc::{Shader, Stage};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

const COMPONENT: &str = "BeautifyHDRP.Beautify";
const SHADER: &str = "Hidden/Shader/Beautify";
const ACES: &str = "BEAUTIFY_TONEMAP_ACES";

// The base pass and its ACES variant share the depth and colour controls.
// The variant-specific _Exposure is in the D3D11 parameter tail, not among
// the shared ShaderLab properties.
fn verify_pass(info: &ShaderInfo, blob: &ProgramBlob, aces: bool) -> Result<()> {
    ensure!(info.name == SHADER, "unexpected shader {}", info.name);
    let pass = info.sub_shaders.first().and_then(|s| s.passes.first()).context("missing pass 0")?;
    ensure!(pass.kind == 0 && !pass.extra_stages, "unexpected pass 0 stages");
    let mut keys = BTreeSet::new();
    if aces {
        keys.insert(ACES.to_owned());
    }
    let vs = shader::select(&pass.vertex, &keys).context("no vertex program")?;
    let ps = pass.fragment.iter().find(|v| v.keywords == keys && v.tier == vs.tier)
        .or_else(|| shader::select(&pass.fragment, &keys))
        .context("no pixel program")?;
    // Do not accept the selector's nearest alternative if a variant was stripped.
    ensure!(vs.keywords.is_subset(&keys) && ps.keywords == keys, "missing pass 0 variant {keys:?}");
    for (stage, program) in [(Stage::Vertex, vs), (Stage::Pixel, ps)] {
        let dxbc = Shader::parse(shader::program(blob, program.blob_index)?)?;
        ensure!(dxbc.program.stage == stage, "wrong DXBC stage for {stage:?}");
    }
    let ps = ps.resolved_d3d11(blob)?;
    for (name, slot) in [("_CameraDepthTexture", 0), ("_SourceTex", 1)] {
        // HDRP's TEXTURE2D_X may be serialized as an array even in a
        // non-stereo D3D11 player.
        ensure!(ps.textures.iter().any(|t| t.name == name && t.slot == slot && matches!(t.dim, 2 | 5)),
            "unexpected texture binding {name}");
    }
    let vector = |slot, name: &str, offset, dim| -> Result<()> {
        let cb = ps.buffers.iter().find(|cb| cb.slot == slot).context("missing pass 0 buffer")?;
        ensure!(cb.params.iter().any(|p| p.name == name && p.offset == offset && p.array == 0
            && p.kind == (ParamKind::Vector { dim })), "unexpected pass 0 parameter {name}");
        Ok(())
    };
    for (name, offset, dim) in [
        ("_SourceTex_TexelSize", 0, 4), ("_InputScale", 32, 2),
        ("_Sharpen", 96, 4), ("_ColorBoost", 112, 4),
        ("_DepthParams", 128, 4), ("_HardLight", 144, 3),
    ] {
        vector(0, name, offset, dim)?;
    }
    if aces {
        vector(0, "_Exposure", 156, 1)?;
    }
    vector(1, "_ScreenSize", 672, 4)?;
    vector(1, "_ZBufferParams", 720, 4)
}

fn verify_shader(e: &Engine, vm: &mut Runtime, aces: bool) -> Result<()> {
    let id = material::find_shader(e, vm, SHADER)?.context("missing HDRP shader")?;
    let info = material::shader_info(e, id)?;
    // Variant reflection is immutable for this parsed shader, including a
    // stripped variant. Never retain a load failure, or match by instance ID.
    type Check = (Weak<ShaderInfo>, Option<String>);
    thread_local! {
        static CHECKED: RefCell<[Option<Check>; 2]> = RefCell::new(Default::default());
    }
    let index = usize::from(aces);
    let key = Arc::downgrade(&info);
    if let Some(previous) = CHECKED.with(|cache| {
        let cache = cache.borrow();
        let (source, failure) = cache[index].as_ref()?;
        source.ptr_eq(&key).then(|| failure.clone())
    }) {
        return match previous {
            None => Ok(()),
            Some(error) => Err(anyhow::Error::msg(error)),
        };
    }
    let blob = props::with_fields(e, id, |fields, _| shader::d3d11_blob(fields))??;
    let result = verify_pass(&info, &blob, aces);
    let failure = result.as_ref().err().map(|err| format!("{err:#}"));
    CHECKED.with(|cache| cache.borrow_mut()[index] = Some((key, failure)));
    result
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct History {
    forward: Vec3,
    position: Vec3,
    suppression: f32,
}

impl History {
    fn amount(&mut self, position: Vec3, forward: Vec3, strength: f32, sensitivity: f32) -> f32 {
        // Vector3.Angle returns zero for a degenerate vector and degrees otherwise.
        let denominator = (self.forward.length_squared() * forward.length_squared()).sqrt();
        let angle = if denominator < 1e-15 {
            0.
        } else {
            (self.forward.dot(forward) / denominator).clamp(-1., 1.).acos().to_degrees()
        };
        let motion = sensitivity * (angle + 10. * self.position.distance_squared(position));
        if motion > 0.1 {
            self.position = position;
            self.forward = forward;
            self.suppression = (self.suppression + motion.min(sensitivity))
                .clamp(0.75 * strength * sensitivity, 0.5 * strength * (1. + sensitivity));
        } else {
            self.suppression *= 0.75;
        }
        (strength - self.suppression).clamp(0., strength)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Stack {
    verified: bool,
    diagnostics: [f32; OPTIONAL.len()],
    intensity: f32,
    tonemap: i32,
    exposure: f32,
    brightness: f32,
    contrast: f32,
    saturation: f32,
    daltonize: f32,
    hard_light: [f32; 2],
    dither: f32,
    sharpen: [f32; 4],
    depth_range: [f32; 3],
    motion: f32,
    pixelate: i32,
}

impl Default for Stack {
    fn default() -> Self {
        // Beautify's VolumeComponent constructor, before any overrides.
        Self {
            verified: false, diagnostics: [0.; OPTIONAL.len()], intensity: 0., tonemap: 0, exposure: 1.,
            brightness: 1.05, contrast: 1.02, saturation: 0.5, daltonize: 0.,
            hard_light: [0., 0.5], dither: 0.006,
            sharpen: [2., 0.035, 0.45, 0.08], depth_range: [0., 0.999, 0.],
            motion: 0.5, pixelate: 1,
        }
    }
}

// These controls are diagnostic only. A plugin release without one of
// these fields can still supply the verified colour and sharpening pass.
const OPTIONAL: [&str; 8] = [
    "depthOfField", "lut", "frostIntensity", "vignettingOuterRing",
    "vignettingInnerRing", "vignettingFade", "vignettingBlink", "vignettingMask",
];

fn overridden(vm: &mut Runtime, obj: ObjectRef, key: &str) -> Result<Option<Managed>> {
    let p = vm.get_field(obj, key)?;
    if p.is_null() || vm.get_field(p.as_object()?, "m_OverrideState")?.as_i32()? == 0 {
        return Ok(None);
    }
    Ok(Some(vm.get_field(p.as_object()?, "m_Value")?))
}

fn interpolate(dest: &mut f32, value: f32, t: f32) {
    if value.is_finite() {
        *dest += (value - *dest) * t;
    }
}

// Engine::take_log drains the queue every frame. Keep this diagnostic
// with the volume registry, so a second player still sees its own warning.
#[derive(Default)]
pub(super) struct UnsupportedComponents(std::collections::BTreeSet<String>);

impl UnsupportedComponents {
    fn first(&mut self, ty: &str) -> bool {
        if self.0.contains(ty) { return false; }
        // Do not hide diagnostics if a player exceeds the tracking budget.
        if self.0.len() < 1024 { self.0.insert(ty.to_owned()); }
        true
    }
}

impl Stack {
    fn parameters(
        &mut self, t: f32, mut read: impl FnMut(&str) -> Result<Option<Managed>>,
    ) -> Result<()> {
        // FloatParameter.Interp blends the profile values before Render
        // derives its constants. TonemapOperatorParameter is discrete.
        let [amount, threshold, clamp, relaxation] = &mut self.sharpen;
        let [min_depth, max_depth, falloff] = &mut self.depth_range;
        let [hard_blend, hard_intensity] = &mut self.hard_light;
        for (key, dest) in [
            ("intensity", &mut self.intensity), ("tonemapExposure", &mut self.exposure),
            ("brightness", &mut self.brightness), ("contrast", &mut self.contrast),
            ("saturate", &mut self.saturation), ("daltonize", &mut self.daltonize),
            ("hardlightBlend", hard_blend), ("hardlightIntensity", hard_intensity),
            ("ditherStrength", &mut self.dither), ("sharpen", amount),
            ("sharpenDepthThreshold", threshold), ("sharpenClamp", clamp),
            ("sharpenRelaxation", relaxation), ("sharpenMotionSensibility", &mut self.motion),
            ("sharpenMinDepth", min_depth), ("sharpenMaxDepth", max_depth),
            ("sharpenMinMaxDepthFallOff", falloff),
        ] {
            if let Some(value) = read(key)? {
                interpolate(dest, value.as_f32()?, t);
            }
        }
        if let Some(mode) = read("tonemap")? {
            self.tonemap = mode.as_i32()?;
            ensure!(matches!(self.tonemap, 0 | 1), "unknown Beautify TonemapOperator {}", self.tonemap);
        }
        if let Some(size) = read("pixelateSize")? {
            let from = self.pixelate as f32;
            self.pixelate = (from + (size.as_i32()? as f32 - from) * t) as i32;
        }
        Ok(())
    }

    pub(super) fn blend(
        &mut self, e: &Engine, vm: &mut Runtime, obj: ObjectRef, ty: &str, t: f32,
        unsupported: &mut UnsupportedComponents,
    ) -> Result<()> {
        if !t.is_finite() || t <= 0. {
            return Ok(());
        }
        if ty != COMPONENT {
            if unsupported.first(ty) {
                e.warn(format!("Unsupported HDRP AfterPostProcess component: {ty}"));
            }
            return Ok(());
        }
        let mut next = *self;
        if let Err(error) = next.parameters(t.min(1.), |key| overridden(vm, obj, key)) {
            e.warn(format!("{COMPONENT} unsupported Volume layout: {error:#}"));
            return Ok(());
        }
        next.verified = false;
        for key in OPTIONAL {
            if let Err(err) = next.diagnostic(key, t.min(1.), || overridden(vm, obj, key)) {
                e.warn(format!("{COMPONENT} cannot inspect {key}: {err:#}"));
            }
        }
        *self = next;
        Ok(())
    }

    fn diagnostic(
        &mut self, key: &str, t: f32, read: impl FnOnce() -> Result<Option<Managed>>,
    ) -> Result<()> {
        let Some(index) = OPTIONAL.iter().position(|&k| k == key) else { return Ok(()) };
        let value = match read() {
            Ok(Some(value)) => value,
            Ok(None) => return Ok(()),
            Err(err) if matches!(err.downcast_ref::<crysirror_dotnet::clr::Error>(),
                Some(crysirror_dotnet::clr::Error::MissingField(field)) if field == key) => return Ok(()),
            Err(err) => return Err(err),
        };
        let current = &mut self.diagnostics[index];
        match key {
            "depthOfField" => *current = value.as_i32()? as f32,
            "lut" | "vignettingMask" => *current = u8::from(!value.is_null()) as f32,
            _ => interpolate(current, value.as_f32()?, t),
        }
        Ok(())
    }

    // HDRP calls Render on the final stack, never on its intermediate
    // profiles. A later override may replace a stripped variant or turn
    // the effect off entirely.
    fn resolve(&mut self, verify: impl FnOnce(bool) -> Result<()>) -> Result<()> {
        self.verified = false;
        if self.intensity > 0. {
            verify(self.tonemap == 1)?;
            self.verified = true;
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, e: &Engine, vm: &mut Runtime) {
        if let Err(error) = self.resolve(|aces| verify_shader(e, vm, aces)) {
            e.warn(format!("{COMPONENT} pass 0 unavailable: {error:#}"));
        }
        if !self.verified { return }
        for (key, active) in OPTIONAL.into_iter().zip(self.diagnostics) {
            if active > 0. {
                e.warn(format!("{COMPONENT} unsupported override: {key}"));
            }
        }
        if self.pixelate > 1 {
            e.warn("BeautifyHDRP.Beautify pixelated output is unsupported");
        }
    }

    pub(super) fn publish(
        &self, env: &mut Value, history: &mut History, position: Vec3, forward: Vec3,
    ) {
        let i = self.intensity.clamp(0., 1.);
        if !self.verified || i <= 0. {
            return;
        }
        let mut sharpen = self.sharpen;
        sharpen[0] = i * history.amount(position, forward, sharpen[0].max(0.), self.motion.clamp(0., 1.));
        // Intensity is not an output crossfade. Exposure is a linear
        // multiplier on the plugin's ACES input after HDRP colour grading.
        let exposure = (self.tonemap == 1).then_some(self.exposure);
        let boost = [
            1. + (self.brightness - 1.) * i,
            1. + ((self.contrast - 1.) / 2.2) * i,
            1. + (self.saturation - 1.) * i,
            10. * self.daltonize * i,
        ];
        env["grading"]["display_adjustment"] = json!({
            "aces_exposure": exposure,
            "boost": boost,
            "hard_light": self.hard_light,
            "dither": if self.pixelate > 1 { 0. } else { self.dither * i },
            "sharpen": sharpen,
            "depth_range": self.depth_range,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_post_missing_component_reports_once_per_type_and_player() {
        let mut first = UnsupportedComponents::default();
        assert!(first.first("Examples.Fade"));
        assert!(!first.first("Examples.Fade"));
        assert!(first.first("Examples.Tint"));
        assert!(UnsupportedComponents::default().first("Examples.Fade"));
    }

    #[test]
    fn after_post_inactive_or_unverified_keeps_grading_and_history() {
        let mut env = json!({"grading": {"contrast": 1.3}});
        let original = env.clone();
        let mut history = History::default();
        for stack in [
            Stack { verified: true, ..Default::default() },
            Stack { intensity: 1., ..Default::default() },
        ] {
            stack.publish(&mut env, &mut history, Vec3::X, Vec3::Z);
            assert_eq!(env, original);
            assert_eq!(history.position, Vec3::ZERO);
        }
    }

    #[test]
    fn after_post_overrides_mix_before_deriving_constants() -> Result<()> {
        let mut stack = Stack { verified: true, ..Default::default() };
        stack.parameters(1., |key| Ok(match key {
            "intensity" => Some(Managed::F32(0.5)),
            "contrast" => Some(Managed::F32(1.22)),
            "daltonize" => Some(Managed::F32(0.08)),
            "hardlightBlend" => Some(Managed::F32(0.25)),
            _ => None,
        }))?;
        stack.parameters(0.25, |key| Ok(match key {
            "tonemap" => Some(Managed::I32(1)),
            "tonemapExposure" => Some(Managed::F32(0.6)),
            "saturate" => Some(Managed::F32(1.5)),
            "brightness" => Some(Managed::F32(f32::NAN)),
            _ => None,
        }))?;
        let mut env = json!({"grading": {"contrast": 1.3}, "exposure": -2});
        stack.publish(&mut env, &mut History::default(), Vec3::ZERO, Vec3::Z);
        assert_eq!(env["exposure"], -2);
        assert_eq!(env["grading"]["contrast"], 1.3);
        let effect = &env["grading"]["display_adjustment"];
        let close = |v: &Value, expected: f64| assert!((v.as_f64().unwrap() - expected).abs() < 1e-6);
        close(&effect["aces_exposure"], 0.9);
        close(&effect["dither"], 0.003);
        close(&effect["sharpen"][0], 1.);
        assert_eq!(effect["hard_light"], json!([0.25, 0.5]));
        for (n, expected) in [1.025, 1.05, 0.875, 0.4].into_iter().enumerate() {
            close(&effect["boost"][n], expected);
        }
        Ok(())
    }

    #[test]
    fn after_post_linear_no_exposure_and_unknown_operator_is_rejected() {
        let mut stack = Stack { intensity: 1., verified: true, pixelate: 2, ..Default::default() };
        let mut env = json!({});
        stack.publish(&mut env, &mut History::default(), Vec3::ZERO, Vec3::Z);
        let effect = &env["grading"]["display_adjustment"];
        assert!(effect["aces_exposure"].is_null());
        assert_eq!(effect["dither"], 0.);
        assert!(stack.parameters(1., |k| Ok((k == "tonemap").then_some(Managed::I32(2)))).is_err());
    }

    #[test]
    fn after_post_only_final_stack_selects_the_variant() -> Result<()> {
        let mut stack = Stack::default();
        stack.resolve(|_| panic!("disabled stack must not request a shader"))?;
        stack.parameters(1., |k| Ok(match k {
            "intensity" => Some(Managed::F32(1.)),
            "tonemap" => Some(Managed::I32(1)),
            _ => None,
        }))?;
        stack.parameters(0.01, |k| Ok((k == "tonemap").then_some(Managed::I32(0))))?;
        stack.resolve(|aces| { ensure!(!aces, "intermediate ACES variant is stripped"); Ok(()) })?;
        assert!(stack.verified);
        stack.parameters(0.01, |k| Ok((k == "tonemap").then_some(Managed::I32(1))))?;
        assert!(stack.resolve(|aces| { ensure!(!aces, "stripped"); Ok(()) }).is_err());
        assert!(!stack.verified);
        Ok(())
    }

    #[test]
    fn after_post_optional_controls_follow_overrides_and_ignore_absent_fields() -> Result<()> {
        let mut stack = Stack::default();
        stack.diagnostic("lut", 1., || Err(crysirror_dotnet::clr::Error::MissingField("lut".into()).into()))?;
        stack.diagnostic("depthOfField", 1., || Ok(Some(Managed::I32(1))))?;
        stack.diagnostic("depthOfField", 0.2, || Ok(Some(Managed::I32(0))))?;
        stack.diagnostic("frostIntensity", 0.5, || Ok(Some(Managed::F32(1.))))?;
        assert_eq!(stack.diagnostics[2], 0.5);
        stack.diagnostic("frostIntensity", 1., || Ok(Some(Managed::F32(0.))))?;
        assert_eq!(stack.diagnostics, [0.; OPTIONAL.len()]);
        assert!(stack.diagnostic("lut", 1., || Err(crysirror_dotnet::clr::Error::MissingField("m_Value".into()).into())).is_err());
        Ok(())
    }

    #[test]
    fn after_post_motion_suppression_decays_and_is_view_local() {
        let mut h = History::default();
        assert_eq!(h.amount(Vec3::ZERO, Vec3::Z, 2., 0.5), 2.);
        assert_eq!(h.amount(Vec3::X, Vec3::Z, 2., 0.5), 1.25);
        assert_eq!(h.amount(Vec3::X, Vec3::Z, 2., 0.5), 1.4375);
        assert_eq!(h.amount(Vec3::X, Vec3::Y, 2., 0.5), 0.9375);
        assert_eq!(History::default().amount(Vec3::ZERO, Vec3::Y, 2., 0.5), 2.);
    }

    #[test]
    #[ignore = "set UNITY_DATA and UNITY_QA_STATE for a player shipping Beautify HDRP"]
    fn after_post_installed_variants_and_reflection() -> Result<()> {
        use crate::native::assets::{Files, Source};
        use crysirror_core::state::ClientId;
        use std::path::PathBuf;
        let data = PathBuf::from(std::env::var("UNITY_DATA")?);
        let qa = PathBuf::from(std::env::var("UNITY_QA_STATE")?);
        let mut vfs = crysirror_runtime::vfs::DiskVfs::new(data.parent().context("game root")?, &qa)?;
        let client = ClientId(1);
        vfs.register(client, "unity", "hdrp-after-post")?;
        let storage = vfs.storage(client)?;
        let dir = data.file_name().and_then(|n| n.to_str()).context("data dir")?;
        let trees = crate::native::trees::build(&*storage, dir, &|| Ok(()), &mut Vec::new())?;
        let mut files = Files::new(storage, dir, trees);
        let (file, p) = files.registered_shader(SHADER)?.context("unregistered shader")?;
        let file = files.resolve(file, p.file_id)?.context("shader file")?;
        let fields = files.decode(Source { file, path_id: p.path_id })?;
        let info = ShaderInfo::decode(&fields)?;
        let blob = shader::d3d11_blob(&fields)?;
        verify_pass(&info, &blob, false)?;
        verify_pass(&info, &blob, true)?;
        let mut stripped = info.clone();
        stripped.sub_shaders[0].passes[0].fragment.retain(|ps| !ps.keywords.contains(ACES));
        assert!(verify_pass(&stripped, &blob, true).is_err());
        Ok(())
    }
}
