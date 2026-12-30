// SPDX-License-Identifier: MPL-2.0
//! Post-processing stack v2. Read live profiles without invoking the original
//! rendering loop or replacing the scripts' ParameterOverride objects.
//! Unity.Postprocessing.Runtime, 2018.2: PostProcessManager.UpdateSettings,
//! PostProcessLayer.OverrideSettings and PostProcessVolume.get_profileRef.
pub(crate) mod universal;
mod after_post;
mod contact;
mod lighting;
use super::{Engine, Kind, Result, Runtime, Value, json, project_color};
use crate::native::bind::{extras::get_field, physics, srp::HdPostSettings};
use crysirror_dotnet::clr::{ObjectRef, Value as Managed};
use glam::Vec3;
use std::collections::BTreeMap;

const NS: &str = "UnityEngine.Rendering.PostProcessing.";

#[derive(Default)]
pub(super) struct Registry {
    pub(super) lut: Option<(i32, f32)>,
    revision: Option<(u64, bool)>,
    volumes: Vec<i32>,
    contact: Option<contact::Selection>,
    hd_probe: super::programs::sky::ambient::CubeProbe,
    hd_probe_error: Option<i32>,
    display_history: BTreeMap<i32, after_post::History>,
    unsupported_post: after_post::UnsupportedComponents,
    hd_source: Option<crate::native::assets::Source>,
    pub(super) sky: Option<super::radiance::Sky>,
    pub(super) indirect: HdIndirect,
}

fn blend_weight(weight: f32, distance_sq: f32, radius: f32) -> f32 {
    let r2 = radius * radius;
    if !weight.is_finite() || !distance_sq.is_finite() || distance_sq > r2 {
        return 0.;
    }
    weight.clamp(0., 1.) * if r2 > 0. { 1. - distance_sq / r2 } else { 1. }
}

impl Registry {
    pub(super) fn select_contact_lights(&self, e: &Engine, vm: &mut Runtime,
        lights: &mut super::punctual::Lights) -> Result<()> {
        if let Some(selection) = &self.contact {
            selection.apply(e, vm, lights)?;
        }
        Ok(())
    }

    pub(super) fn apply(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        camera: i32,
        env: &mut Value,
        sun: Option<i32>,
        mut trace: Option<&mut String>,
    ) -> Result<()> {
        self.indirect = HdIndirect::default();
        self.contact = None;
        self.sky = None;
        self.lut = None;
        let post = e.gfx()?.srp.submitted.post.get(&camera).cloned();
        if let Some(post) = post {
            for (key, value) in post.env {
                env[key] = value;
            }
            self.lut = post.lut;
            return Ok(());
        }
        let (hd, defaults) = {
            let gfx = e.gfx()?;
            (gfx.srp.hd_material_view, gfx.srp.hd_post)
        };
        let (layer_type, volume_type, mask_field, anchor_field) = if hd {
            ("UnityEngine.Rendering.HighDefinition.HDAdditionalCameraData",
             "UnityEngine.Rendering.Volume", "volumeLayerMask", "volumeAnchorOverride")
        } else {
            ("UnityEngine.Rendering.PostProcessing.PostProcessLayer",
             "UnityEngine.Rendering.PostProcessing.PostProcessVolume", "volumeLayer", "volumeTrigger")
        };
        let w = e.world()?;
        let mut layer = None;
        for &id in &w.go(w.owner(camera)?)?.components {
            let o = w.obj(id)?;
            if let Kind::Script(s) = &o.kind
                && s.enabled
                && !s.destroying
                && vm.type_name(&o.ty)? == layer_type
            {
                layer = Some(o.wrapper.object());
                break;
            }
        }
        let Some(layer) = layer else { return Ok(()) };
        let post = if hd { defaults.camera(vm, layer) } else { HdPostSettings::default() };
        if hd {
            // HDAdditionalCameraData swaps the TAA and SMAA ordinals
            // relative to PostProcessLayer. AA is independent of the volume mask.
            if !post.antialiasing() {
                hd_antialiasing(env, 0, 0);
            } else if let Ok(mode) = vm.get_field(layer, "antialiasing") {
                let mode = mode.as_i32()?;
                let quality = if mode == 3 {
                    vm.get_field(layer, "SMAAQuality")?.as_i32()?
                } else {
                    0
                };
                hd_antialiasing(env, mode, quality);
            }
        } else {
            let mode = vm.get_field(layer, "antialiasingMode")?.as_i32()?;
            env["temporal_aa"] = json!(mode == 3);
            if mode == 2 {
                let smaa = vm.get_field(layer, "subpixelMorphologicalAntialiasing")?;
                if smaa != Managed::Null {
                    env["smaa"] = json!(vm.get_field(smaa.as_object()?, "quality")?.as_i32()?);
                }
            }
        }
        let layers = vm.get_field(layer, mask_field)?;
        let mask = get_field(vm, &layers, "m_Mask")?.as_i32()? as u32;
        if let Some(out) = trace.as_deref_mut() {
            use std::fmt::Write;
            let _ = writeln!(out, "WorldShadowVolumeCamera camera={camera} mask={mask:#010x}");
        }
        if mask == 0 {
            return Ok(());
        }
        let default_anchor = if hd { Some(w.transform_of(w.owner(camera)?)?) } else { None };
        let trigger = w
            .try_id(&vm.get_field(layer, anchor_field)?)
            .or(default_anchor)
            .map(|tr| w.world_position(tr))
            .transpose()?;
        if self.revision != Some((w.membership, hd)) {
            self.volumes.clear();
            for &id in &w.order {
                if let Some(o) = w.objects.get(&id)
                    && matches!(o.kind, Kind::Script(_))
                    && vm.type_name(&o.ty)? == volume_type
                {
                    self.volumes.push(id);
                }
            }
            self.revision = Some((w.membership, hd));
        }
        let mut profiles = Vec::new();
        for &id in &self.volumes {
            let o = w.obj(id)?;
            let Kind::Script(s) = &o.kind else { continue };
            let Some(go) = s.go else { continue };
            let owner = w.go(go)?;
            if !s.enabled
                || s.destroying
                || owner.scene == super::ASSET_SCENE
                || !w.active_in_hierarchy(go)
                || (1u32.checked_shl(owner.layer as u32).unwrap_or(0) & mask) == 0
            {
                continue;
            }
            let v = o.wrapper.object();
            let weight = vm.get_field(v, "weight")?.as_f32()?;
            if weight <= 0. {
                continue;
            }
            let local = vm.get_field(v, "isGlobal")?.as_i32()? == 0;
            if local && trigger.is_none() {
                continue;
            }
            let mut profile = vm.get_field(v, "m_InternalProfile")?;
            if profile == Managed::Null {
                profile = vm.get_field(v, "sharedProfile")?;
            }
            if profile == Managed::Null {
                continue;
            }
            profiles.push((
                vm.get_field(v, "priority")?.as_f32()?,
                id,
                profile.as_object()?,
                weight,
                if local {
                    Some((go, vm.get_field(v, "blendDistance")?.as_f32()?))
                } else {
                    None
                },
            ));
        }
        drop(w);
        profiles.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut stack = Stack::default();
        let mut exposure = HdExposure::default();
        let mut custom = after_post::Stack::default();
        let registered = if hd && post.custom() { e.gfx()?.srp.hd_after_post.clone() } else { Vec::new() };
        for (priority, id, profile, weight, local) in profiles {
            let t = match (local, trigger) {
                (Some((go, radius)), Some(p)) => blend_weight(
                    weight,
                    physics::volume_distance_squared(e, vm, go, p)?,
                    radius,
                ),
                _ => blend_weight(weight, 0., 0.),
            };
            if t > 0. {
                if hd {
                    if let Some(out) = trace.as_deref_mut() {
                        use std::fmt::Write;
                        let profile_id = e.world().ok().and_then(|w| w.try_id(&Managed::Object(profile)));
                        let _ = writeln!(out, "WorldShadowVolume camera={camera} id={id} profile={profile_id:?} priority={priority} local={} weight={weight} blend={t}", local.is_some());
                    }
                    exposure.profile(e, vm, profile, t, &registered, &mut custom, &mut self.unsupported_post,
                        trace.as_deref_mut().map(|out| (id, out)))?;
                } else {
                    stack.profile(e, vm, profile, t)?;
                }
            }
        }
        if hd {
            let perfect_lens = e.gfx()?.srp.hd_perfect_lens;
            exposure.publish(env, perfect_lens, post);
            let ao = post.occlusion() && exposure.effects.occlusion.is_some_and(|x| x > 0.);
            if (ao || exposure.contact.requested())
                && let Some(frame) = lighting::Frame::read(e, vm, camera, layer, &mut self.hd_source)
            {
                if ao {
                    exposure.effects.ao.publish(env, frame.ssao);
                }
                if let Some((settings, selection)) = exposure.contact.resolve(e, vm, sun, &frame) {
                    self.contact = Some(selection);
                    env["contact_shadows"] = settings;
                }
            }
            if !registered.is_empty() {
                custom.finish(e, vm);
                let w = e.world()?;
                self.display_history.retain(|&id, _| w.obj(id).is_ok());
                let tr = w.transform_of(w.owner(camera)?)?;
                custom.publish(env, self.display_history.entry(camera).or_default(),
                    w.world_position(tr)?, w.world_rotation(tr)? * Vec3::Z);
            } else {
                // A camera override must not reset another view's sharpening.
                self.display_history.remove(&camera);
            }
            if exposure.sky_type == 1 && let Some(id) = exposure.cube
                && let Some(gain) = exposure.sky_gain(perfect_lens)
            {
                match self.hd_probe.read(e, id, exposure.rotation) {
                    Ok(coeff) => {
                        self.hd_probe_error = None;
                        self.sky = Some(super::radiance::Sky {
                            id, degrees: exposure.rotation, gain, coefficients: coeff,
                        });
                        env["diffuse_sh"] = json!(diffuse_sh(coeff.map(|c| c * gain)));
                    }
                    Err(err) if self.hd_probe_error != Some(id) => {
                        e.warn(format!("HDRI cubemap {id} ambient probe: {err:#}"));
                        self.hd_probe_error = Some(id);
                    }
                    Err(_) => {}
                }
            }
            self.indirect = exposure.indirect;
            self.indirect.resolve_environment(env)?;
            return Ok(());
        }
        let deferred = stack.switches.get("ssr") == Some(&1)
            && super::props::get_num(e, camera, "m_RenderingPath", 1.)? as i32 == 3;
        self.apply_stack(&stack, deferred, env);
        Ok(())
    }

    fn apply_stack(&mut self, stack: &Stack, deferred: bool, env: &mut Value) {
        stack.publish(env);
        if stack.switches.get("grade") == Some(&1) && stack.switches.get("space") == Some(&0) {
            let amount = stack
                .scalars
                .get("lut_mix")
                .copied()
                .unwrap_or(1.)
                .clamp(0., 1.);
            self.lut = stack.lut.filter(|_| amount > 0.).map(|id| (id, amount));
        }
        if deferred && stack.switches.get("ssr") == Some(&1) {
            // ScreenSpaceReflectionsRenderer::.ctor and Render IL_0018..008b.
            // Presets override serialized iteration count and thickness. Only
            // Custom (7) consumes the corresponding individual parameters.
            let (steps, thickness) = match stack.switches.get("preset").copied().unwrap_or(2) {
                0 => (10, 32.),
                1 | 4 => (16, 32.),
                2 => (32, 16.),
                3 => (48, 8.),
                5 => (48, 16.),
                6 => (128, 12.),
                7 => (
                    stack
                        .switches
                        .get("iterations")
                        .copied()
                        .unwrap_or(16)
                        .clamp(4, 256),
                    stack
                        .scalars
                        .get("thickness")
                        .copied()
                        .unwrap_or(8.)
                        .clamp(0.001, 100.),
                ),
                _ => return,
            };
            env["reflections"] = json!({
                "max_distance":stack.scalars.get("march").copied().unwrap_or(100.).clamp(0.01,10000.),
                "thickness":thickness, "steps":steps
            });
        }
    }
}

// Each field interpolates independently. A disabled effect still contributes
// overrides, since a later volume may switch the accumulated effect back on.
#[derive(Default)]
struct Stack {
    switches: BTreeMap<&'static str, i32>,
    scalars: BTreeMap<&'static str, f32>,
    colors: BTreeMap<&'static str, Vec3>,
    center: Option<[f32; 2]>,
    lut: Option<i32>,
}

// HDRP 10.x uses VolumeParameter, not the older ParameterOverride layout.
// Blend only explicitly overridden values, in ascending volume priority.
#[derive(Clone, Copy)]
struct HdBands {
    wheels: [glam::Vec4; 3],
    limits: [f32; 4],
}

impl Default for HdBands {
    fn default() -> Self {
        Self {
            wheels: [Vec3::ONE.extend(0.); 3],
            limits: [0., 0.3, 0.55, 1.],
        }
    }
}

impl HdBands {
    fn blend(&mut self, i: usize, wheel: glam::Vec4, t: f32) {
        if wheel.is_finite() {
            self.wheels[i] = self.wheels[i].lerp(wheel, t);
        }
    }

    // ColorUtils.PrepareShadowsMidtonesHighlights works on the blended
    // volume parameters, with a separate asymmetric luminance slider.
    fn gains(&self) -> Option<crysirror_scene::view::LuminanceBands> {
        let [shadows, midtones, highlights] = self.wheels.map(|v| {
            let weight = if v.w < 0. { v.w } else { 4. * v.w };
            v.truncate().to_array().map(|x|
                (project_color(x.max(0.), true) + weight).clamp(0., 65504.))
        });
        if [shadows, midtones, highlights] == [[1.; 3]; 3] {
            return None;
        }
        Some(crysirror_scene::view::LuminanceBands {
            shadows, midtones, highlights, limits: self.limits.map(|x| x.clamp(0., 65504.)),
        })
    }
}

#[derive(Default)]
struct HdExposure {
    bands: HdBands,
    contact: contact::Stack,
    effects: HdEffects,
    indirect: HdIndirect,
    shadow_distance: Option<f32>,
    mode: i32,
    fixed: f32,
    compensation: f32,
    post: f32,
    contrast: f32,
    saturation: f32,
    filter: Option<Vec3>,
    tone: i32,
    enabled: bool,
    sky_type: i32,
    cube: Option<i32>,
    rotation: f32,
    sky_mode: i32,
    sky_ev: f32,
    multiplier: Option<f32>,
    desired_lux: Option<f32>,
    upper_lux: Option<f32>,
}

type Radiance = [[f32; 3]; 9];

pub(super) struct HdIndirect {
    pub(super) reflection_probe_gain: f32,
    gain: f32,
    layers: u32,
    sky: Option<Radiance>,
}

impl Default for HdIndirect {
    fn default() -> Self {
        Self { reflection_probe_gain: 1., gain: 1., layers: 0xff, sky: None }
    }
}

impl HdIndirect {
    fn resolve_environment(&mut self, env: &Value) -> Result<()> {
        self.sky = None;
        if self.gain == 1. || self.layers == 0 {
            return Ok(());
        }
        // The scene stores irradiance, the per-instance buffer stores
        // convolved radiance. Convert once per camera, before drawing.
        if let Some(sh) = env.get("diffuse_sh") {
            let coefficients: Radiance = serde_json::from_value(sh.clone())?;
            self.sky = Some(coefficients.map(|rgb| rgb.map(|x| x / std::f32::consts::PI)));
        } else if let Some(ambient) = env.get("ambient").filter(|v| !v.is_null()) {
            let mut coefficients = [[0.; 3]; 9];
            coefficients[0] = serde_json::from_value(ambient.clone())?;
            self.sky = Some(coefficients);
        }
        Ok(())
    }

    pub(super) fn probe(&self, mask: u32, local: Option<Radiance>) -> Option<Radiance> {
        // ShaderVariables.GetIndirectDiffuseMultiplier uses any matching
        // rendering layer. Direct lights and specular probes stay unchanged.
        if self.gain == 1. || self.layers & mask == 0 {
            return local;
        }
        let sh = local.or(self.sky)?;
        Some(sh.map(|rgb| rgb.map(|x| (x * self.gain).clamp(-65504., 65504.))))
    }
}

fn hd_antialiasing(env: &mut Value, mode: i32, quality: i32) {
    env["temporal_aa"] = json!(mode == 2);
    // HDRP resolves temporal AA in post-processing, after scene transparency.
    env["temporal_transparency"] = json!(mode == 2);
    if mode == 3 {
        env["smaa"] = json!(quality.clamp(0, 2));
        env["smaa_before_post"] = json!(true);
    } else if let Some(map) = env.as_object_mut() {
        map.remove("smaa");
        map.remove("smaa_before_post");
    }
}

// HDRP 10 Volume defaults. Missing overrides must preserve the lower
// priority profile, including the default tint, spread and vignette shape.
struct HdEffects {
    bloom: f32,
    threshold: f32,
    scatter: f32,
    tint: Vec3,
    vignette: f32,
    mode: i32,
    rounded: bool,
    center: [f32; 2],
    edge: Vec3,
    smoothness: f32,
    roundness: f32,
    occlusion: Option<f32>,
    ao: lighting::Occlusion,
}

impl Default for HdEffects {
    fn default() -> Self {
        Self {
            bloom: 0.,
            threshold: 0.,
            scatter: 0.7,
            tint: Vec3::ONE,
            vignette: 0.,
            mode: 0,
            rounded: false,
            center: [0.5; 2],
            edge: Vec3::ZERO,
            smoothness: 0.2,
            roundness: 1.,
            occlusion: None,
            ao: lighting::Occlusion::default(),
        }
    }
}

impl HdEffects {
    fn blend_color(dst: &mut Vec3, [r, g, b, _]: [f32; 4], t: f32) {
        let color = Vec3::new(r, g, b);
        if color.is_finite() {
            *dst = dst.lerp(color, t);
        }
    }

    fn publish(&self, env: &mut Value, post: HdPostSettings) {
        if post.occlusion() && let Some(strength) = self.occlusion {
            env["ambient_occlusion"] = json!(strength.clamp(0., 4.));
        }
        if post.bloom() && self.bloom > 0. {
            // HDRP PostProcessSystem.PrepareUberBloomParameters. Normalize
            // the blended linear tint so hue does not change the intensity.
            let tint = Vec3::from_array(
                self.tint.to_array().map(|x| project_color(x.clamp(0., 65504.), true)),
            );
            let luma = tint.dot(Vec3::new(0.2126729, 0.7151522, 0.0721750));
            let tint = if luma > 0. { tint / luma } else { Vec3::ONE };
            let gain = self.bloom.min(1.).exp2() - 1.;
            let threshold = project_color(self.threshold.max(0.), true).min(65504.);
            env["glow"] = json!({
                "gain": (tint * gain).to_array(),
                "redistribution": {"intensity":gain, "pre_exposure":1.},
                "threshold": threshold, "knee": threshold * 0.5 + 1e-5,
                "clamp": 65504., "scatter": 0.05 + 0.9 * self.scatter.clamp(0., 1.)
            });
        }
        // Masked vignettes require an independent mask sampler.
        if post.vignette() && self.mode == 0 && self.vignette > 0. {
            env["vignette"] = json!({
                "center": self.center, "color": self.edge.clamp(Vec3::ZERO, Vec3::splat(65504.)).to_array(),
                "scale": self.vignette.min(1.) * 3.,
                "exponent": 6. - 5. * self.roundness.clamp(0., 1.),
                "power": self.smoothness.clamp(0.01, 1.) * 5., "circular": self.rounded
            });
        }
    }
}

impl HdExposure {
    fn sky_gain(&self, perfect_lens: bool) -> Option<f32> {
        // SkySettings.GetIntensityFromSettings uses EV100 with inverted sign.
        let gain = match self.sky_mode {
            0 => self.sky_ev.exp2() / if perfect_lens { 1. } else { 1.2 },
            1 => self.multiplier.unwrap_or(1.),
            2 => self.desired_lux.unwrap_or(20000.) / self.upper_lux.unwrap_or(1.).max(1e-5),
            _ => return None,
        };
        gain.is_finite().then_some(gain.max(0.))
    }

    fn profile(
        &mut self, e: &Engine, vm: &mut Runtime, profile: ObjectRef, t: f32,
        registered: &[String], custom: &mut after_post::Stack,
        unsupported: &mut after_post::UnsupportedComponents,
        mut trace: Option<(i32, &mut String)>,
    ) -> Result<()> {
        let list = vm.get_field(profile, "components")?;
        if list.is_null() {
            return Ok(());
        }
        for entry in vm.list_values(list.as_object()?)? {
            if entry.is_null() {
                continue;
            }
            let ty = vm.runtime_type(&entry)?;
            let name = vm.type_name(&ty)?;
            let Some(effect) = name.strip_prefix("UnityEngine.Rendering.HighDefinition.") else {
                if registered.iter().any(|ty| ty == &name) {
                    let obj = entry.as_object()?;
                    if vm.get_field(obj, "active")?.as_i32()? != 0 {
                        custom.blend(e, vm, obj, &name, t, unsupported)?;
                    }
                }
                continue;
            };
            let obj = entry.as_object()?;
            let active = vm.get_field(obj, "active")?.as_i32()? != 0;
            if let Some((id, out)) = &mut trace {
                super::shadow_trace::volume(vm, *id, obj, effect, active, out);
            }
            if !active {
                continue;
            }
            let mut value = |key: &str| -> Result<Option<Managed>> {
                let p = vm.get_field(obj, key)?;
                if p.is_null() || vm.get_field(p.as_object()?, "m_OverrideState")?.as_i32()? == 0 {
                    return Ok(None);
                }
                Ok(Some(vm.get_field(p.as_object()?, "m_Value")?))
            };
            let blend = |dest: &mut f32, v: Option<Managed>| -> Result<()> {
                if let Some(v) = v {
                    let x = v.as_f32()?;
                    if x.is_finite() {
                        *dest += (x - *dest) * t;
                    }
                }
                Ok(())
            };
            match effect {
                "ContactShadows" => self.contact.blend(t, |key| value(key).ok().flatten()),
                "Bloom" => {
                    let fx = &mut self.effects;
                    blend(&mut fx.bloom, value("intensity")?)?;
                    blend(&mut fx.threshold, value("threshold")?)?;
                    blend(&mut fx.scatter, value("scatter")?)?;
                    if let Some(v) = value("tint")? {
                        HdEffects::blend_color(&mut fx.tint, e.layouts.color(vm, &v)?, t);
                    }
                }
                "Vignette" => {
                    let fx = &mut self.effects;
                    blend(&mut fx.vignette, value("intensity")?)?;
                    blend(&mut fx.smoothness, value("smoothness")?)?;
                    blend(&mut fx.roundness, value("roundness")?)?;
                    if let Some(v) = value("mode")? {
                        fx.mode = v.as_i32()?;
                    }
                    if let Some(v) = value("rounded")? {
                        fx.rounded = v.as_i32()? != 0;
                    }
                    let center = value("center")?;
                    let color = value("color")?;
                    if let Some(v) = center {
                        for (x, y) in fx.center.iter_mut().zip(e.layouts.vec2(vm, &v)?.to_array()) {
                            if y.is_finite() {
                                *x += (y - *x) * t;
                            }
                        }
                    }
                    if let Some(v) = color {
                        HdEffects::blend_color(&mut fx.edge, e.layouts.color(vm, &v)?, t);
                    }
                }
                "AmbientOcclusion" => {
                    if let Some(v) = value("intensity")? {
                        blend(self.effects.occlusion.get_or_insert(0.), Some(v))?;
                    }
                    self.effects.ao.blend(t, |key| value(key).ok().flatten());
                }
                "IndirectLightingController" => {
                    blend(&mut self.indirect.gain, value("indirectDiffuseLightingMultiplier")?)?;
                    self.indirect.gain = self.indirect.gain.max(0.);
                    if let Ok(Some(v)) = value("reflectionProbeIntensityMultiplier") {
                        blend(&mut self.indirect.reflection_probe_gain, Some(v))?;
                    }
                    // The light-layer parameter was added after the multiplier.
                    if let Ok(Some(v)) = value("indirectDiffuseLightingLayers") {
                        let mask = v.as_i32()?;
                        self.indirect.layers = if mask < 0 { 0xff } else { mask as u32 };
                    }
                }
                "ShadowsMidtonesHighlights" => {
                    let wheels = [value("shadows")?, value("midtones")?, value("highlights")?];
                    for (limit, name) in self.bands.limits.iter_mut().zip([
                        "shadowsStart", "shadowsEnd", "highlightsStart", "highlightsEnd"
                    ]) {
                        blend(limit, value(name)?)?;
                    }
                    for (i, wheel) in wheels.into_iter().enumerate() {
                        if let Some(v) = wheel {
                            self.bands.blend(i, e.layouts.vec4(vm, &v)?, t);
                        }
                    }
                }
                "HDShadowSettings" => {
                    // NoInterpMinFloatParameter takes the override at any positive weight.
                    if let Some(v) = value("maxShadowDistance")? {
                        let distance = v.as_f32()?;
                        if distance.is_finite() {
                            self.shadow_distance = Some(distance.max(0.));
                        }
                    }
                }
                "VisualEnvironment" => {
                    if let Some(v) = value("skyType")? {
                        self.sky_type = v.as_i32()?;
                    }
                }
                "HDRISky" => {
                    if let Some(v) = value("hdriSky")? {
                        self.cube = e.world()?.try_id(&v);
                    }
                    if let Some(v) = value("skyIntensityMode")? {
                        self.sky_mode = v.as_i32()?;
                    }
                    blend(&mut self.rotation, value("rotation")?)?;
                    blend(&mut self.sky_ev, value("exposure")?)?;
                    blend(self.multiplier.get_or_insert(1.), value("multiplier")?)?;
                    blend(self.desired_lux.get_or_insert(20000.), value("desiredLuxValue")?)?;
                    blend(self.upper_lux.get_or_insert(1.), value("upperHemisphereLuxValue")?)?;
                }
                "Exposure" => {
                    self.enabled = true;
                    if let Some(v) = value("mode")? {
                        self.mode = v.as_i32()?;
                    }
                    blend(&mut self.fixed, value("fixedExposure")?)?;
                    blend(&mut self.compensation, value("compensation")?)?;
                }
                "ColorAdjustments" => {
                    blend(&mut self.post, value("postExposure")?)?;
                    blend(&mut self.contrast, value("contrast")?)?;
                    blend(&mut self.saturation, value("saturation")?)?;
                    if let Some(v) = value("colorFilter")? {
                        let [r, g, b, _] = e.layouts.color(vm, &v)?;
                        self.blend_filter(Vec3::new(r, g, b), t);
                    }
                }
                "Tonemapping" => {
                    if let Some(v) = value("mode")? {
                        self.tone = v.as_i32()?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn blend_filter(&mut self, rgb: Vec3, t: f32) {
        // VolumeParameter interpolates the profile colour before the
        // grading pass converts the blended colour to linear light.
        if rgb.is_finite() {
            self.filter = Some(self.filter.unwrap_or(Vec3::ONE).lerp(rgb, t));
        }
    }

    fn publish(&self, env: &mut Value, perfect_lens: bool, post: HdPostSettings) {
        self.effects.publish(env, post);
        if let Some(distance) = self.shadow_distance {
            env["shadow_distance"] = json!(distance.clamp(0.1, 100_000.));
            if distance == 0. && env["sun"].is_object() {
                env["sun"]["shadows"] = json!(false);
            }
        }
        // Fixed exposure kernel: 1 / ((0.78/q) * 2^(EV100 - compensation)).
        // The renderer expects a multiplier expressed in stops.
        // Fixed camera exposure is independent of the post-processing pass.
        // Only ColorAdjustments.postExposure belongs to UberPost.
        // UberPost reads postExposure even when LUT grading is disabled.
        let mut stops = if post.enabled() { self.post } else { 0. };
        if post.exposure() && self.enabled && self.mode == 0 {
            let scale = if perfect_lens { 1.0f32 } else { 1.2 };
            let camera = self.compensation - self.fixed - scale.log2();
            stops += camera;
            if post.bloom() && self.effects.bloom > 0. && camera.is_finite() {
                env["glow"]["redistribution"]["pre_exposure"] = json!(camera.clamp(-20., 20.).exp2());
            }
        }
        if stops.is_finite() && stops != 0. {
            env["exposure"] = json!(stops.clamp(-20., 20.));
        }
        // Match the shared URP path. Neutral and ACES use the host's
        // approximations until HDRP's own LUT builder can execute.
        let tone = if post.tone() { self.tone } else { 0 };
        match tone {
            1 => env["tonemap"] = json!("pbr_neutral"),
            2 => env["tonemap"] = json!("aces_fitted"),
            _ => {}
        }
        if !post.grading() {
            return;
        }
        let filter = self.filter.unwrap_or(Vec3::ONE);
        let bands = self.bands.gains();
        if self.contrast != 0. || self.saturation != 0. || filter != Vec3::ONE || bands.is_some() {
            let gain = |x: f32| 1. + x.clamp(-100., 100.) / 100.;
            env["grading"] = json!({
                "log_contrast": tone != 2 && self.contrast != 0.,
                "contrast": gain(self.contrast),
                "saturation": gain(self.saturation),
                "color_filter": filter.to_array().map(|x| project_color(x.max(0.), true).min(16.))
            });
            if let Some(bands) = bands {
                env["grading"]["bands"] = json!(bands);
            }
        }
    }
}

#[test]
fn hd_post_indirect_uses_render_layers_and_prefers_local_radiance() {
    let mut indirect = HdIndirect { gain: 0.5, layers: 2, ..Default::default() };
    let mut sky = [[0.; 3]; 9];
    sky[0] = [std::f32::consts::PI; 3];
    sky[5] = [-std::f32::consts::PI; 3];
    indirect.resolve_environment(&json!({"diffuse_sh": sky})).unwrap();
    let matching = indirect.probe(6, None).unwrap();
    assert_eq!(matching[0], [0.5; 3]);
    assert_eq!(matching[5], [-0.5; 3]);
    let local = [[4.; 3]; 9];
    assert_eq!(indirect.probe(2, Some(local)), Some([[2.; 3]; 9]));
    assert_eq!(indirect.probe(4, Some(local)), Some(local));
    assert_eq!(indirect.probe(4, None), None);
    indirect.resolve_environment(&json!({"ambient": [0.25, 0.5, 1.]})).unwrap();
    assert_eq!(indirect.probe(2, None).unwrap()[0], [0.125, 0.25, 0.5]);
    indirect.resolve_environment(&json!({})).unwrap();
    assert_eq!(indirect.probe(2, None), None);
}

#[test]
fn hd_post_camera_disabled_preserves_lighting_and_fixed_exposure() {
    let hd = HdExposure {
        enabled: true, fixed: 6., compensation: 1., post: 2.,
        shadow_distance: Some(30.), tone: 1, contrast: 25.,
        effects: HdEffects {
            occlusion: Some(0.5), bloom: 0.25, vignette: 0.2, ..Default::default()
        },
        ..Default::default()
    };
    let mut off = json!({"tonemap": "none"});
    hd.publish(&mut off, true, HdPostSettings::hdrp10(!(1 << 15), -1));
    assert_eq!(off, json!({
        "tonemap": "none", "ambient_occlusion": 0.5, "exposure": -5.0,
        "shadow_distance": 30.0
    }));
    // Without a known FrameSettings layout keep the previous camera behaviour.
    let mut legacy = json!({});
    hd.publish(&mut legacy, true, HdPostSettings::default());
    assert_eq!(legacy["exposure"], -3.);
    assert_eq!(legacy["glow"]["redistribution"]["pre_exposure"], 0.03125);
    assert!(legacy["vignette"].is_object());
    assert_eq!(legacy["grading"]["contrast"], 1.25);
    assert_eq!(legacy["tonemap"], "pbr_neutral");
}

#[test]
fn hd_post_camera_effect_switches_do_not_conflate_grading_exposure_or_tone() {
    let hd = HdExposure {
        enabled: true, fixed: 6., compensation: 1., post: 2., tone: 2, contrast: 25.,
        effects: HdEffects {
            occlusion: Some(0.5), bloom: 0.25, vignette: 0.2, ..Default::default()
        },
        ..Default::default()
    };
    let render = |lo, hi| {
        let mut env = json!({"tonemap": "none"});
        hd.publish(&mut env, true, HdPostSettings::hdrp10(lo, hi));
        env
    };
    // No exposure control or grading. Post-exposure, bloom and filmic mapping
    // remain active. Bloom receives unity camera exposure, not post-exposure.
    let a = render(!(1i64 << 32), !(1i64 << (88 - 64)));
    assert_eq!(a["exposure"], 2.);
    assert_eq!(a["glow"]["redistribution"]["pre_exposure"], 1.);
    assert_eq!(a["tonemap"], "aces_fitted");
    assert!(a.get("grading").is_none());
    assert!(a["vignette"].is_object());

    // Disable only bloom and tonemapping. Grade now uses LogC contrast.
    let b = render(-1, !((1i64 << (84 - 64)) | (1i64 << (93 - 64))));
    assert_eq!(b["exposure"], -3.);
    assert_eq!(b["tonemap"], "none");
    assert_eq!(b["grading"]["log_contrast"], true);
    assert!(b.get("glow").is_none());
    assert!(b["vignette"].is_object());

    let c = render(!(1i64 << 24), !(1i64 << (87 - 64)));
    assert!(c.get("ambient_occlusion").is_none() && c.get("vignette").is_none());
    assert_eq!(c["glow"]["redistribution"]["pre_exposure"], 0.03125);
    assert_eq!(c["grading"]["log_contrast"], false);
}

#[test]
fn hd_post_camera_aa_switches_without_stale_smaa() {
    let mut env = json!({});
    for (mode, temporal, smaa) in [(3, false, Some(1)), (2, true, None), (0, false, None)] {
        hd_antialiasing(&mut env, mode, 1);
        let scene: crysirror_scene::view::Environment = serde_json::from_value(env.clone()).unwrap();
        scene.validate().unwrap();
        assert_eq!((scene.temporal_aa, scene.smaa), (temporal, smaa));
        assert_eq!(scene.temporal_transparency, temporal);
        assert_eq!(scene.smaa_before_post, mode == 3);
    }
}

#[test]
fn hd_post_bloom_blends_tint_before_normalization_and_converts_threshold() {
    let mut fx = HdEffects { bloom: 0.5, threshold: 0.5, ..Default::default() };
    HdEffects::blend_color(&mut fx.tint, [1., 0., 0., 1.], 0.5);
    HdEffects::blend_color(&mut fx.tint, [f32::NAN; 4], 1.);
    let mut env = json!({"bloom": 0.});
    fx.publish(&mut env, HdPostSettings::default());
    let scene: crysirror_scene::view::Environment = serde_json::from_value(env).unwrap();
    scene.validate().unwrap();
    let glow = scene.glow.unwrap();
    assert!((glow.threshold - 0.214041).abs() < 1e-5);
    assert!((glow.knee - 0.1070305).abs() < 1e-5);
    assert!((glow.scatter.unwrap() - 0.68).abs() < 1e-5);
    assert!((glow.gain[1] / glow.gain[0] - 0.214041).abs() < 1e-5);
    let transfer = glow.redistribution.unwrap();
    assert_eq!(transfer.pre_exposure, 1.);
    assert!((transfer.intensity - (2f32.sqrt() - 1.)).abs() < 1e-5);
    let hd = HdExposure {
        fixed: 5., compensation: 1., post: 2., enabled: true, mode: 0,
        effects: HdEffects { bloom: 0.5, ..Default::default() }, ..Default::default()
    };
    let mut result = json!({});
    hd.publish(&mut result, true, HdPostSettings::default());
    assert_eq!(result["glow"]["redistribution"]["pre_exposure"], 0.0625);
    assert_eq!(result["exposure"], -2.);
    let luma = Vec3::from_array(glow.gain).dot(Vec3::new(0.2126729, 0.7151522, 0.0721750));
    assert!((luma - (2f32.sqrt() - 1.)).abs() < 1e-5);
    fx.tint = Vec3::ZERO;
    fx.bloom = 1.;
    let mut neutral = json!({});
    fx.publish(&mut neutral, HdPostSettings::default());
    assert_eq!(neutral["glow"]["gain"], json!([1., 1., 1.]));
}

#[test]
fn hd_post_classic_vignette_and_occlusion_respect_disabled_and_masked_modes() {
    let mut fx = HdEffects::default();
    let mut env = json!({"ambient_occlusion": 1.});
    fx.publish(&mut env, HdPostSettings::default());
    assert_eq!(env, json!({"ambient_occlusion": 1.}));
    fx.vignette = 0.25;
    fx.roundness = 0.5;
    fx.rounded = true;
    fx.center = [0.25, 0.75];
    fx.occlusion = Some(0.);
    fx.mode = 1;
    fx.publish(&mut env, HdPostSettings::default());
    assert!(env.get("vignette").is_none());
    assert_eq!(env["ambient_occlusion"], 0.);
    fx.mode = 0;
    fx.occlusion = Some(1.5);
    fx.publish(&mut env, HdPostSettings::default());
    let scene: crysirror_scene::view::Environment = serde_json::from_value(env).unwrap();
    scene.validate().unwrap();
    let v = scene.vignette.unwrap();
    assert_eq!(v.center, [0.25, 0.75]);
    assert_eq!((v.scale, v.exponent, v.power, v.circular), (0.75, 3.5, 1., true));
    assert_eq!(scene.ambient_occlusion, 1.5);
}

#[test]
fn hd_post_wheels_blend_before_gamma_conversion_and_leave_neutral_disabled() {
    let mut hd = HdExposure::default();
    assert!(hd.bands.gains().is_none());
    hd.bands.blend(0, glam::Vec4::new(0., 1., 1., -0.2), 0.5);
    hd.bands.blend(1, Vec3::ONE.extend(0.125), 0.5);
    hd.bands.blend(2, Vec3::ONE.extend(f32::NAN), 1.);
    let mut env = json!({});
    hd.publish(&mut env, true, HdPostSettings::default());
    let view: crysirror_scene::view::Environment = serde_json::from_value(env).unwrap();
    view.validate().unwrap();
    let b = view.grading.unwrap().bands.unwrap();
    assert!((b.shadows[0] - 0.114041).abs() < 1e-5);
    assert_eq!(b.shadows[1], 0.9);
    assert_eq!(b.midtones, [1.25; 3]);
    assert_eq!(b.highlights, [1.; 3]);
    assert_eq!(b.limits, [0., 0.3, 0.55, 1.]);
}

#[test]
fn hd_volume_grading_blends_before_linearization_and_preserves_exposure() {
    let mut hd = HdExposure::default();
    let mut env = json!({"exposure": -4., "tonemap": "none"});
    hd.publish(&mut env, true, HdPostSettings::default());
    assert_eq!(env, json!({"exposure": -4., "tonemap": "none"}));
    hd.tone = 1;
    hd.contrast = 25.;
    hd.saturation = -100.;
    hd.blend_filter(Vec3::new(0., 1., 2.), 0.5);
    hd.blend_filter(Vec3::new(0.5, 0., 1.5), 0.5);
    hd.blend_filter(Vec3::splat(f32::NAN), 1.);
    hd.publish(&mut env, true, HdPostSettings::default());
    assert_eq!(env["exposure"], -4.);
    assert_eq!(env["tonemap"], "pbr_neutral");
    let grade = &env["grading"];
    assert_eq!(grade["contrast"], 1.25);
    assert_eq!(grade["log_contrast"], true);
    assert_eq!(grade["saturation"], 0.);
    let filter = &grade["color_filter"];
    assert_eq!(filter[0], filter[1]);
    assert!((filter[0].as_f64().unwrap() - 0.214041).abs() < 1e-5);
    assert!(filter[2].as_f64().unwrap() > 1.);
}

#[test]
fn hd_sky_intensity_tracks_ev_multiplier_and_lux() {
    let mut hd = HdExposure { sky_ev: 6., ..Default::default() };
    assert_eq!(hd.sky_gain(true), Some(64.));
    assert_eq!(hd.sky_gain(false), Some(64. / 1.2));
    hd.sky_mode = 1;
    hd.multiplier = Some(0.5);
    assert_eq!(hd.sky_gain(true), Some(0.5));
    hd.sky_mode = 2;
    hd.desired_lux = Some(600.);
    hd.upper_lux = Some(20.);
    assert_eq!(hd.sky_gain(true), Some(30.));
}

#[test]
fn hd_fixed_exposure_respects_compensation_and_lens() {
    let mut hd = HdExposure { enabled: true, fixed: 7., compensation: 1., post: -0.5, tone: 2, ..Default::default() };
    let mut env = json!({});
    hd.publish(&mut env, false, HdPostSettings::default());
    let scale = (env["exposure"].as_f64().unwrap() + 6.5).exp2();
    assert!((scale - 1. / 1.2).abs() < 1e-6);
    assert_eq!(env["tonemap"], "aces_fitted");
    hd.publish(&mut env, true, HdPostSettings::default());
    assert_eq!(env["exposure"], -6.5);
    hd.mode = 1;
    hd.publish(&mut env, false, HdPostSettings::default());
    assert_eq!(env["exposure"], -0.5);
}

fn parameter(vm: &mut Runtime, settings: ObjectRef, name: &str) -> Result<Option<Managed>> {
    let p = vm.get_field(settings, name)?;
    if p == Managed::Null || vm.get_field(p.as_object()?, "overrideState")?.as_i32()? == 0 {
        return Ok(None);
    }
    Ok(Some(vm.get_field(p.as_object()?, "value")?))
}
impl Stack {
    fn profile(&mut self, e: &Engine, vm: &mut Runtime, profile: ObjectRef, t: f32) -> Result<()> {
        let list = vm.get_field(profile, "settings")?;
        if list == Managed::Null {
            return Ok(());
        }
        for entry in vm.list_values(list.as_object()?)? {
            if entry == Managed::Null {
                continue;
            }
            let ty = vm.runtime_type(&entry)?;
            let name = vm.type_name(&ty)?;
            let Some(effect) = name.strip_prefix(NS) else {
                continue;
            };
            let obj = entry.as_object()?;
            if vm.get_field(obj, "active")?.as_i32()? == 0 {
                continue;
            }
            macro_rules! switch {
                ($key:literal, $field:literal) => {
                    if let Some(v) = parameter(vm, obj, $field)? {
                        self.switches.insert($key, v.as_i32()?);
                    }
                };
            }
            macro_rules! scalar {
                ($key:literal, $field:literal, $d:expr) => {
                    if let Some(v) = parameter(vm, obj, $field)? {
                        let prev = self.scalars.entry($key).or_insert($d);
                        *prev += (v.as_f32()? - *prev) * t;
                    }
                };
            }
            macro_rules! color {
                ($key:literal, $field:literal, $d:expr) => {
                    if let Some(v) = parameter(vm, obj, $field)? {
                        let [r, g, b, _] = e.layouts.color(vm, &v)?;
                        let prev = self.colors.entry($key).or_insert($d);
                        *prev = prev.lerp(Vec3::new(r, g, b), t);
                    }
                };
            }
            match effect {
                "Bloom" => {
                    switch!("bloom", "enabled");
                    scalar!("gain", "intensity", 0.);
                    scalar!("threshold", "threshold", 1.);
                    scalar!("knee", "softKnee", 0.5);
                    scalar!("clamp", "clamp", 65472.);
                    color!("bloom", "color", Vec3::ONE);
                }
                "Vignette" => {
                    switch!("vignette", "enabled");
                    switch!("mode", "mode");
                    switch!("circle", "rounded");
                    color!("edge", "color", Vec3::ZERO);
                    scalar!("v", "intensity", 0.);
                    scalar!("smooth", "smoothness", 0.2);
                    scalar!("round", "roundness", 1.);
                    if let Some(v) = parameter(vm, obj, "center")? {
                        let prev = self.center.get_or_insert([0.5, 0.5]);
                        for (x, y) in prev.iter_mut().zip(e.layouts.vec2(vm, &v)?.to_array()) {
                            *x += (y - *x) * t;
                        }
                    }
                }
                "AmbientOcclusion" => {
                    switch!("ao", "enabled");
                    scalar!("ao", "intensity", 0.);
                }
                "DepthOfField" => {
                    switch!("dof", "enabled");
                    switch!("kernel", "kernelSize");
                    scalar!("focus", "focusDistance", 10.);
                    scalar!("aperture", "aperture", 5.6);
                    scalar!("focal", "focalLength", 50.);
                }
                "ScreenSpaceReflections" => {
                    switch!("ssr", "enabled");
                    switch!("preset", "preset");
                    switch!("iterations", "maximumIterationCount");
                    scalar!("march", "maximumMarchDistance", 100.);
                    scalar!("thickness", "thickness", 8.);
                }
                "ColorGrading" => {
                    if let Some(lut) = parameter(vm, obj, "ldrLut")? {
                        self.lut = e.world()?.try_id(&lut);
                    }
                    scalar!("lut_mix", "ldrLutContribution", 1.);
                    switch!("grade", "enabled");
                    switch!("space", "gradingMode");
                    switch!("tone", "tonemapper");
                    scalar!("ev", "postExposure", 0.);
                    scalar!("contrast", "contrast", 0.);
                    scalar!("saturation", "saturation", 0.);
                    scalar!("brightness", "brightness", 0.);
                    color!("filter", "colorFilter", Vec3::ONE);
                }
                "AutoExposure" => {
                    switch!("eye", "enabled");
                    scalar!("min", "minLuminance", 0.);
                    scalar!("max", "maxLuminance", 0.);
                    scalar!("key", "keyValue", 1.);
                    scalar!("up", "speedUp", 2.);
                    scalar!("down", "speedDown", 1.);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn publish(&self, env: &mut Value) {
        let on = |k: &str| self.switches.get(k).copied().unwrap_or(0) != 0;
        let val = |k: &str, d: f32| {
            self.scalars
                .get(k)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(d)
        };
        let rgb = |k: &str, default: Vec3| {
            self.colors
                .get(k)
                .copied()
                .unwrap_or(default)
                .to_array()
                .map(|x| project_color(x.max(0.), true).min(16.))
        };
        if on("bloom") && val("gain", 0.) > 0. {
            // BloomRenderer.Render IL_0357: intensity is logarithmic in tenths of a stop.
            let gain = (val("gain", 0.) / 10.).min(16.).exp2() - 1.;
            let threshold = project_color(val("threshold", 1.).max(0.), true).min(65504.);
            let knee = threshold * val("knee", 0.5).clamp(0., 1.);
            env["glow"] = json!({
                "gain":rgb("bloom",Vec3::ONE).map(|x|(x*gain).min(65504.)),
                "threshold":threshold, "knee":knee,
                "clamp":project_color(val("clamp",65472.).max(0.),true).min(65504.)
            });
        }
        if on("vignette") && !on("mode") && val("v", 0.) > 0. {
            // VignetteRenderer.Render IL_0081..0110, classic mode.
            env["vignette"] = json!({
                "center":self.center.unwrap_or([0.5;2]), "color":rgb("edge",Vec3::ZERO),
                "scale":val("v",0.).clamp(0.,1.)*3.,
                "exponent":6.-5.*val("round",1.).clamp(0.,1.),
                "power":val("smooth",0.2).clamp(0.01,1.)*5., "circular":on("circle")
            });
        }
        if on("ao") {
            env["ambient_occlusion"] = json!(val("ao", 0.).clamp(0., 4.));
        }
        if on("grade") {
            let mode = self.switches.get("space").copied().unwrap_or(1);
            if mode == 1 {
                env["exposure"] = json!(val("ev", 0.).clamp(-20., 20.));
                env["tonemap"] = json!(match self.switches.get("tone") {
                    Some(1) => "pbr_neutral",
                    Some(2) => "aces_fitted",
                    _ => "none",
                });
            }
            if mode == 0 || mode == 1 {
                let brightness = if mode == 0 {
                    1. + val("brightness", 0.) / 100.
                } else {
                    1.
                };
                env["grading"] = json!({
                    "contrast":(1.+val("contrast",0.)/100.).clamp(0.,4.),
                    "saturation":(1.+val("saturation",0.)/100.).clamp(0.,4.),
                    "color_filter":rgb("filter", Vec3::ONE).map(|x| (x*brightness).clamp(0.,16.))
                });
            }
        }
        if on("dof") {
            // Render IL_000e..008c. Film height is 24 mm scaled by height /
            // 1080, so converting the normalized lens coefficient to pixels
            // cancels height. The separate 5% cap uses actual target height.
            let f = val("focal", 50.).clamp(1., 300.) * 0.001;
            let focus = val("focus", 10.).max(f + 1e-4);
            let aperture = val("aperture", 5.6).clamp(0.05, 32.);
            let radius = (6 + 4 * self
                .switches
                .get("kernel")
                .copied()
                .unwrap_or(1)
                .clamp(0, 3)) as f32;
            let k = f * f * 1080. / (2. * 0.024 * aperture * (focus - f));
            env["thin_lens"] = json!([focus, k, radius]);
        }
        if on("eye") {
            let high = val("max", 0.).clamp(-24., 24.);
            env["auto_exposure"] = json!({
                "min_log2":val("min",0.).clamp(-24.,high), "max_log2":high,
                "speed_up":val("up",2.).clamp(0.,100.), "speed_down":val("down",1.).clamp(0.,100.),
                "compensation":val("key",1.).max(1e-6).log2().clamp(-20.,20.)
            });
        }
    }
}

pub(super) fn fog(fields: &crate::managed::Fields, linear: bool, env: &mut Value) {
    if !fields.bool("m_Fog").unwrap_or(false) {
        return;
    }
    let model = match fields.int("m_FogMode").unwrap_or(3) {
        1 => "linear_view_depth",
        2 => "exponential_view_depth",
        3 => "gaussian_view_depth",
        _ => return,
    };
    let start = fields
        .float("m_LinearFogStart")
        .unwrap_or(0.)
        .clamp(0., 1e6);
    let end = fields
        .float("m_LinearFogEnd")
        .unwrap_or(300.)
        .clamp(0., 1e6);
    if model == "linear_view_depth" && end <= start {
        return;
    }
    let color = fields
        .components("m_FogColor")
        .filter(|v| v.len() >= 3)
        .unwrap_or_else(|| vec![0.5; 3]);
    env["fog"] = json!({
        "model":model, "color":([color[0],color[1],color[2]].map(|x| project_color(x.max(0.),linear).min(1000.))),
        "start_distance":if model == "linear_view_depth" {start} else {0.},
        "end_distance":end, "height_falloff":0., "density":fields.float("m_FogDensity").unwrap_or(0.01).clamp(0.,100.)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session, world::Script};

    #[test]
    fn local_falloff_is_squared_and_clamped() {
        assert_eq!(blend_weight(0.8, 1., 2.), 0.6);
        assert_eq!(blend_weight(2., 0., 0.), 1.);
        assert_eq!(blend_weight(1., 4., 2.), 0.);
        assert_eq!(blend_weight(1., f32::INFINITY, 2.), 0.);
    }

    #[test]
    fn render_settings_fog_is_opt_in_and_respects_project_space() -> Result<()> {
        use crate::managed::{Fields, Value as F};
        for (m, expected) in [
            (1, "linear_view_depth"),
            (2, "exponential_view_depth"),
            (3, "gaussian_view_depth"),
        ] {
            let mut f = Fields(vec![
                ("m_FogMode".into(), F::Int(m)),
                ("m_FogColor".into(), F::Floats(vec![0.5, 0., 1., 1.])),
                ("m_LinearFogStart".into(), F::Float(12.)),
                ("m_LinearFogEnd".into(), F::Float(30.)),
            ]);
            let mut env = json!({});
            fog(&f, true, &mut env);
            assert!(env.get("fog").is_none());
            f.0.push(("m_Fog".into(), F::Bool(true)));
            fog(&f, true, &mut env);
            assert_eq!(env["fog"]["model"], expected);
            assert_eq!(env["fog"]["start_distance"], if m == 1 { 12. } else { 0. });
            let scene: crysirror_scene::view::Environment = serde_json::from_value(env)?;
            scene.validate()?;
            assert!((scene.fog.unwrap().color[0] - 0.21404).abs() < 1e-4);
        }
        Ok(())
    }

    #[test]
    fn stack_maps_hdr_curves_and_preserves_unconfigured_defaults() -> Result<()> {
        let mut s = Stack::default();
        let mut env = json!({"bloom":0.,"tonemap":"none","ambient_occlusion":0.});
        s.publish(&mut env);
        assert!(env.get("glow").is_none());
        s.switches.extend([
            ("bloom", 1),
            ("vignette", 1),
            ("eye", 1),
            ("grade", 1),
            ("tone", 2),
            ("ao", 1),
            ("dof", 1),
        ]);
        s.scalars.extend([
            ("gain", 10.),
            ("ev", 1.5),
            ("threshold", 0.5),
            ("ao", 0.8),
            ("v", 0.25),
            ("key", 0.5),
            ("contrast", 30.),
            ("focus", 7.),
            ("focal", 129.),
            ("aperture", 19.),
        ]);
        s.publish(&mut env);
        let scene: crysirror_scene::view::Environment = serde_json::from_value(env)?;
        scene.validate()?;
        assert_eq!(scene.glow.unwrap().gain, [1.; 3]);
        assert!((scene.glow.unwrap().threshold - 0.21404).abs() < 1e-4);
        assert_eq!(scene.vignette.unwrap().scale, 0.75);
        let [focus, k, cap] = scene.thin_lens.unwrap();
        assert_eq!((focus, cap), (7., 10.));
        assert!((k - 2.86806).abs() < 1e-4);
        assert!(scene.depth_of_field.is_none());
        assert_eq!(scene.exposure, 1.5);
        assert_eq!(scene.ambient_occlusion, 0.8);
        assert_eq!(scene.auto_exposure.unwrap().compensation, -1.);
        assert_eq!(scene.grading.unwrap().contrast, 1.3);
        assert_eq!(scene.tonemap, crysirror_scene::view::Tonemap::AcesFitted);
        Ok(())
    }

    #[test]
    fn reflections_respect_camera_path_and_preset_overrides() {
        let mut stack = Stack::default();
        stack
            .switches
            .extend([("ssr", 1), ("preset", 5), ("iterations", 21)]);
        stack.scalars.insert("thickness", 2.5);
        let mut env = json!({});
        let mut registry = Registry::default();
        registry.apply_stack(&stack, false, &mut env);
        assert!(env.get("reflections").is_none());
        registry.apply_stack(&stack, true, &mut env);
        assert_eq!(env["reflections"]["steps"], 48);
        assert_eq!(env["reflections"]["thickness"], 16.);
        stack.switches.insert("preset", 7);
        registry.apply_stack(&stack, true, &mut env);
        assert_eq!(env["reflections"]["steps"], 21);
        assert_eq!(env["reflections"]["thickness"], 2.5);
    }

    // Decode only the serialized profile. No scene, Assembly-CSharp or player loop.
    #[test]
    #[ignore = "requires original AI-Syoujyo 2018.2.21f1 data"]
    fn serialized_title_profile_restores_camera_parameters() -> Result<()> {
        use crate::native::{assets::Source, loader};
        use anyhow::Context;
        let modules = std::path::PathBuf::from(
            std::env::var_os("UNITY_MODULES_2018").context("UNITY_MODULES_2018")?,
        );
        let e = session::empty_engine("2018.2.21f1", [640, 480]);
        let mut vm = Runtime::with_game_config(Default::default());
        for name in [
            "UnityEngine.CoreModule.dll",
            "UnityEngine.PhysicsModule.dll",
            "Unity.Postprocessing.Runtime.dll",
        ] {
            vm.load_assembly(&std::fs::read(modules.join(name))?)?;
        }
        bind::install(&mut vm, &e);
        session::mount_test_assets(&e, &modules, "serialized-profile")?;
        let file = e.files()?.player_file("level3")?;
        let data = e.files()?.decode(Source { file, path_id: 292 })?;
        assert_eq!(data.bool("isGlobal"), Some(true));
        assert_eq!(data.float("weight"), Some(1.));
        let p = loader::load_pptr(
            &e,
            &mut vm,
            file,
            data.pptr("sharedProfile").context("volume profile")?,
        )?;
        let mut stack = Stack::default();
        stack.profile(&e, &mut vm, p.as_object()?, 1.)?;
        let mut env = json!({});
        let camera = e.files()?.decode(Source { file, path_id: 91 })?;
        assert_eq!(camera.int("m_RenderingPath"), Some(3));
        let mut reg = Registry::default();
        reg.apply_stack(&stack, camera.int("m_RenderingPath") == Some(3), &mut env);
        eprintln!("serialized profile: {env}");
        let scene: crysirror_scene::view::Environment = serde_json::from_value(env.clone())?;
        scene.validate()?;
        let ssr = scene.reflections.unwrap();
        assert_eq!(
            (ssr.steps, ssr.thickness, ssr.max_distance),
            (48, 16., 590.)
        );
        assert_eq!(scene.grading.unwrap().contrast, 1.4);
        assert_eq!(stack.scalars["gain"], 0.3);
        assert_eq!(stack.scalars["threshold"], 0.66);
        assert_eq!(stack.scalars["ao"], 0.2);
        assert_eq!(stack.scalars["focus"], 7.);
        assert_eq!(stack.scalars["focal"], 129.);
        assert_eq!(stack.scalars["v"], 0.35);
        assert_eq!(stack.switches["space"], 0);
        assert!(env.get("auto_exposure").is_none());
        let lut =
            bind::material::pixels(&e, reg.lut.context("LDR lookup")?.0)?.context("LUT pixels")?;
        assert_eq!((lut.width, lut.height), (1024, 32));
        assert_eq!(&lut.rgba[..4], &[0, 250, 0, 255]);
        let mid = 4 * (15 * 1024 + 16 * 32 + 16);
        assert_eq!(&lut.rgba[mid..mid + 4], &[116, 115, 119, 255]);
        Ok(())
    }

    // Construct the real package's classes, without launching a project or
    // initializing Unity's own command-buffer renderer.
    #[test]
    #[ignore = "requires 2018.2 CoreModule and Unity.Postprocessing.Runtime"]
    fn managed_camera_volumes_follow_live_overrides() -> Result<()> {
        let dir = std::path::PathBuf::from(std::env::var_os("UNITY_MODULES_2018").unwrap());
        let mut vm = Runtime::with_game_config(Default::default());
        for name in [
            "UnityEngine.CoreModule.dll",
            "UnityEngine.PhysicsModule.dll",
            "Unity.Postprocessing.Runtime.dll",
        ] {
            vm.load_assembly(&std::fs::read(dir.join(name))?)?;
        }
        let e = session::empty_engine("2018.2.21f1", [640, 480]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Camera", "Camera.unity", 0);
        e.world()?.active_scene = scene;
        let go = bind::core::create_game_object(&e, &mut vm, None, "View", false)?;
        let cam = e.managed_type(&vm, "UnityEngine.Camera")?;
        let camera = bind::core::add_component(&e, &mut vm, go, &cam)?;
        let mut registry = Registry::default();
        let attach = |vm: &mut Runtime, name: &str| -> Result<ObjectRef> {
            let ty = e.managed_type(vm, &format!("{NS}{name}"))?;
            let obj = vm.new_object(&ty)?;
            let mut w = e.world()?;
            let id = w.allocate_id(false);
            w.insert(
                vm,
                id,
                obj,
                114,
                ty,
                name.into(),
                Kind::Script(Script {
                    go: Some(go),
                    enabled: true,
                    ..Default::default()
                }),
            )?;
            w.go_mut(go)?.components.push(id);
            Ok(obj)
        };
        let layer = attach(&mut vm, "PostProcessLayer")?;
        let mask = |vm: &mut Runtime, n: i32| -> Result<()> {
            let mut value = vm.get_field(layer, "volumeLayer")?;
            let Managed::Struct(s) = &mut value else {
                anyhow::bail!("LayerMask is not a struct")
            };
            for (_, v) in s.fields.iter_mut() {
                *v = Managed::I32(n);
            }
            vm.set_field(layer, "volumeLayer", value)?;
            Ok(())
        };
        mask(&mut vm, 1)?;
        vm.set_field(layer, "antialiasingMode", Managed::I32(3))?;
        let profile = |vm: &mut Runtime, gain: f32| -> Result<(ObjectRef, ObjectRef)> {
            let create = |vm: &mut Runtime, name: &str| -> Result<ObjectRef> {
                let ty = e.managed_type(vm, &format!("{NS}{name}"))?;
                Ok(vm.new_object(&ty)?)
            };
            let p = create(vm, "PostProcessProfile")?;
            let b = create(vm, "Bloom")?;
            vm.set_field(b, "active", Managed::I32(1))?;
            let enabled = create(vm, "BoolParameter")?;
            let intensity = create(vm, "FloatParameter")?;
            for param in [enabled, intensity] {
                vm.set_field(param, "overrideState", Managed::I32(1))?;
            }
            vm.set_field(enabled, "value", Managed::I32(1))?;
            vm.set_field(intensity, "value", Managed::F32(gain))?;
            vm.set_field(b, "enabled", Managed::Object(enabled))?;
            vm.set_field(b, "intensity", Managed::Object(intensity))?;
            let mut ty = vm.builtin("System.Collections.Generic.List`1");
            ty.generic_args =
                vec![e.managed_type(vm, &format!("{NS}PostProcessEffectSettings"))?].into();
            let settings = vm.new_list(&ty, vec![Managed::Object(b)])?;
            vm.set_field(p, "settings", Managed::Object(settings))?;
            Ok((p, intensity))
        };
        let volume =
            |vm: &mut Runtime, priority: f32, gain: f32, weight: f32| -> Result<ObjectRef> {
                let v = attach(vm, "PostProcessVolume")?;
                let (p, _) = profile(vm, gain)?;
                vm.set_field(v, "weight", Managed::F32(weight))?;
                vm.set_field(v, "priority", Managed::F32(priority))?;
                vm.set_field(v, "sharedProfile", Managed::Object(p))?;
                vm.set_field(v, "isGlobal", Managed::I32(1))?;
                Ok(v)
            };
        let high = volume(&mut vm, 2., 16., 0.5)?;
        let shot = |reg: &mut Registry, vm: &mut Runtime| -> Result<Value> {
            let mut v = json!({});
            reg.apply(&e, vm, camera, &mut v, None, None)?;
            Ok(v)
        };
        let a = shot(&mut registry, &mut vm)?;
        assert_eq!(a["temporal_aa"], true);
        assert!(a.get("smaa").is_none());
        let aa = vm.new_object(&e.managed_type(&vm, &format!("{NS}SubpixelMorphologicalAntialiasing"))?)?;
        vm.set_field(layer, "subpixelMorphologicalAntialiasing", Managed::Object(aa))?;
        vm.set_field(layer, "antialiasingMode", Managed::I32(2))?;
        for quality in 0..=2 {
            vm.set_field(aa, "quality", Managed::I32(quality))?;
            let sampled = shot(&mut registry, &mut vm)?;
            assert_eq!(sampled["temporal_aa"], false);
            assert_eq!(sampled["smaa"], quality);
        }
        vm.set_field(layer, "antialiasingMode", Managed::I32(0))?;
        assert!(shot(&mut registry, &mut vm)?.get("smaa").is_none());
        assert!((a["glow"]["gain"][0].as_f64().unwrap() - (0.8f64.exp2() - 1.)).abs() < 1e-5);
        volume(&mut vm, -1., 4., 1.)?;
        assert_eq!(shot(&mut registry, &mut vm)?["glow"]["gain"][0], 1.);
        let (p, i) = profile(&mut vm, 36.)?;
        vm.set_field(high, "m_InternalProfile", Managed::Object(p))?;
        assert_eq!(shot(&mut registry, &mut vm)?["glow"]["gain"][0], 3.);
        vm.set_field(i, "overrideState", Managed::I32(0))?;
        let expected = 0.4f64.exp2() - 1.;
        assert!(
            (shot(&mut registry, &mut vm)?["glow"]["gain"][0]
                .as_f64()
                .unwrap()
                - expected)
                .abs()
                < 1e-5
        );
        mask(&mut vm, 2)?;
        assert!(shot(&mut registry, &mut vm)?.get("glow").is_none());
        Ok(())
    }
}

/// Unity SH stores premultiplied diffuse radiance in channel-major order.
/// The shared renderer evaluates irradiance and divides by pi. Its world
/// normals follow glTF's X reflection, independently of camera view space.
pub(super) fn irradiance(fields: &crate::managed::Fields, linear: bool) -> Option<[[f32; 3]; 9]> {
    ambient_coefficients(fields,linear).map(diffuse_sh)
}

pub(super) fn diffuse_sh(coeff:[f32;27])->[[f32;3];9] {
    probe_radiance(coeff).map(|term| term.map(|c| c * std::f32::consts::PI))
}

// The per-object probe buffer stores convolved radiance directly.
pub(super) fn probe_radiance(coeff:[f32;27])->[[f32;3];9] {
    std::array::from_fn(|i| {
        // Odd in X: x, xy and xz. See gltf::mirror_point.
        let sign = if matches!(i, 3 | 4 | 7) { -1. } else { 1. };
        std::array::from_fn(|c| coeff[c * 9 + i] * sign)
    })
}

pub(crate) fn ambient_coefficients(
    fields: &crate::managed::Fields,
    linear: bool,
) -> Option<[f32; 27]> {
    let mut coeff = [0.; 27];
    match fields.int("m_AmbientMode").unwrap_or(0) {
        1 => {
            let intensity = fields.float("m_AmbientIntensity").unwrap_or(1.) as f32;
            let c = |key: &str| {
                let values = fields.components(key)?;
                let rgb: [f32; 3] = values.get(..3)?.try_into().ok()?;
                Some(rgb.map(|x| project_color(x, linear) * intensity))
            };
            let sky = c("m_AmbientSkyColor")?;
            let equator = c("m_AmbientEquatorColor")?;
            let ground = c("m_AmbientGroundColor")?;
            // Fit all three authored colours, using y² = 1/3 - (3z²-1)/6 - (x²-y²)/2.
            for ch in 0..3 {
                let curvature = (sky[ch] + ground[ch]) * 0.5 - equator[ch];
                let s = &mut coeff[ch * 9..];
                s[0] = equator[ch] + curvature / 3.;
                s[1] = (sky[ch] - ground[ch]) * 0.5;
                s[6] = -curvature / 6.;
                s[8] = -curvature * 0.5;
            }
        }
        0 | 4 => {
            let probe = fields.fields("m_AmbientProbe")?;
            for (i, x) in coeff.iter_mut().enumerate() {
                *x = probe
                    .float(&format!("sh[{i:2}]"))
                    .or_else(|| probe.float(&format!("sh[{i}]")))? as f32;
            }
        }
        _ => return None,
    }
    coeff
        .iter()
        .all(|v| v.is_finite() && v.abs() < 20000.)
        .then_some(coeff)
}
