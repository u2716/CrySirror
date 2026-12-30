// SPDX-License-Identifier: MPL-2.0
//! HDRP 10.x ContactShadows for directional and clustered punctual lights.
//! Keep the stack in Volume units. LightLoop.PrepareContactShadowsParameters
//! scales ray bias and thickness only when preparing the screen-space pass.
use super::{Engine, Kind, Managed, Runtime, Value, json, lighting::Frame};
use super::super::hd_settings::{contact, field, int, ints};

pub(super) struct Stack {
    enabled: bool,
    quality: i32,
    samples: i32,
    length: f32,
    opacity: f32,
    distance_scale: f32,
    max_distance: f32,
    min_distance: f32,
    fade_distance: f32,
    fade_in: f32,
    ray_bias: f32,
    thickness: f32,
}

// ContactShadows.cs and VolumeComponentWithQuality.cs. The default quality
// is Medium. It is independent of the light's own scalable setting level.
impl Default for Stack {
    fn default() -> Self {
        Self {
            enabled: false, quality: 1, samples: 8, length: 0.15, opacity: 1.,
            distance_scale: 0.5, max_distance: 50., min_distance: 0.,
            fade_distance: 5., fade_in: 0., ray_bias: 0.2, thickness: 0.15,
        }
    }
}

impl Stack {
    pub(super) fn blend(&mut self, t: f32, mut read: impl FnMut(&str) -> Option<Managed>) {
        if !t.is_finite() || t <= 0. { return; }
        // BoolParameter and NoInterpClampedIntParameter switch immediately.
        // ScalableSettingLevelParameter derives from IntParameter, which
        // truncates after interpolation (Core VolumeParameter.cs).
        if let Some(Managed::I32(enabled)) = read("enable") {
            self.enabled = enabled != 0;
        }
        if let Some(Managed::I32(samples)) = read("m_SampleCount") {
            self.samples = samples;
        }
        if let Some(Managed::I32(quality)) = read("quality") {
            let from = self.quality as f32;
            self.quality = (from + (quality as f32 - from) * t) as i32;
        }
        for (key, dest) in [
            ("length", &mut self.length), ("opacity", &mut self.opacity),
            ("distanceScaleFactor", &mut self.distance_scale), ("maxDistance", &mut self.max_distance),
            ("minDistance", &mut self.min_distance), ("fadeDistance", &mut self.fade_distance),
            ("fadeInDistance", &mut self.fade_in), ("rayBias", &mut self.ray_bias),
            ("thicknessScale", &mut self.thickness),
        ] {
            if let Some(Managed::F32(v)) = read(key) && v.is_finite() {
                *dest += (v - *dest) * t;
            }
        }
    }

    fn output(&self, camera: Option<bool>, directional: Option<bool>, levels: Option<&[i32]>) -> Option<Value> {
        if !self.enabled || self.length <= 0. || !camera? {
            return None;
        }
        // ScalableSettingLevelParameter.LevelCount denotes the custom setting.
        let count = match self.quality {
            0..=2 => *levels?.get(self.quality as usize)?,
            3 => self.samples,
            _ => return None,
        };
        if !(4..=64).contains(&count) { return None; }
        Some(json!({
            "directional": directional == Some(true),
            "length": self.length, "opacity": self.opacity,
            "distance_scale_factor": self.distance_scale,
            "max_distance": self.max_distance, "min_distance": self.min_distance,
            "fade_distance": self.fade_distance, "fade_in_distance": self.fade_in,
            "ray_bias": self.ray_bias, "thickness_scale": self.thickness,
            "sample_count": count as u32,
        }))
    }

    pub(super) fn requested(&self) -> bool {
        self.enabled && self.length > 0.
    }

    pub(super) fn resolve(&self, e: &Engine, vm: &mut Runtime, sun: Option<i32>, frame: &Frame)
        -> Option<(Value, Selection)>
    {
        if !self.requested() || frame.contact != Some(true) { return None; }
        let levels = field(vm, &frame.settings, "lightingQualitySettings")
            .and_then(|s| ints(vm, &s, "ContactShadowSampleCount"));
        // The volume describes the ray, independently of which lights
        // request it. Even a camera without a sun can have punctual lights.
        let defaults = field(vm, &frame.settings, "lightSettings")
            .and_then(|s| field(vm, &s, "useContactShadow"))
            .and_then(|s| ints(vm, &s, "m_Values"));
        let w = e.world().ok()?;
        let directional = sun.and_then(|id| requested(&w, vm, id, defaults.as_deref()));
        let settings = self.output(frame.contact, directional, levels.as_deref())?;
        Some((settings, Selection { defaults, directional: directional == Some(true) }))
    }
}

use crate::native::world::World;
use crysirror_scene::components::{LightShape, SpotProjection};

pub(super) struct Selection {
    defaults: Option<Vec<i32>>,
    directional: bool,
}

// HDAdditionalLightData.useContactShadow is independent of shadow maps.
// Only accept a resolved setting, including when the light has no shadows.
fn requested(w: &World, vm: &mut Runtime, id: i32, defaults: Option<&[i32]>) -> Option<bool> {
    let go = w.go(w.owner(id).ok()?).ok()?;
    let o = go.components.iter().filter_map(|k| w.objects.get(k)).find(|o|
        matches!(&o.kind, Kind::Script(s) if !s.destroying)
            && vm.type_name(&o.ty).is_ok_and(|name|
                name == "UnityEngine.Rendering.HighDefinition.HDAdditionalLightData"))?;
    let hd = Managed::Object(o.wrapper.object());
    let scalable = field(vm, &hd, "m_UseContactShadow")?;
    contact(int(vm, &scalable, "m_UseOverride"), int(vm, &scalable, "m_Override"),
        int(vm, &scalable, "m_Level"), defaults)
}

fn category(shape: LightShape, projection: SpotProjection) -> Option<usize> {
    match shape {
        LightShape::Point => Some(0),
        LightShape::Spot { .. } => Some(match projection {
            SpotProjection::Cone => 1,
            SpotProjection::Pyramid { .. } => 2,
            SpotProjection::Box { .. } => 3,
        }),
        _ => None,
    }
}

// HDRP 10 LightLoop: directional first, then GPULightType in visible
// light order. The packed contact mask leaves eight bits for the fade.
fn selected(directional: bool, groups: [Vec<i32>; 4]) -> impl Iterator<Item = i32> {
    groups.into_iter().flatten().take(24 - usize::from(directional))
}

impl Selection {
    pub(super) fn apply(&self, e: &Engine, vm: &mut Runtime, lights: &mut super::super::punctual::Lights)
        -> super::Result<()>
    {
        let mut groups: [Vec<i32>; 4] = Default::default();
        let w = e.world()?;
        for &id in w.component_ids(108) {
            let Some(emitter) = lights.get(&id) else { continue };
            let Some(group) = category(emitter.light.shape, emitter.light.projection) else { continue };
            if requested(&w, vm, id, self.defaults.as_deref()) == Some(true) {
                groups[group].push(id);
            }
        }
        for id in selected(self.directional, groups) {
            if let Some(emitter) = lights.get_mut(&id) {
                emitter.light.response.contact_shadows = true;
            }
        }
        Ok(())
    }
}

#[test]
fn hd_contact_shadows_share_a_single_mask_in_light_type_order() {
    let spot = LightShape::Spot { inner_degrees: 10., outer_degrees: 20. };
    assert_eq!(category(LightShape::Point, SpotProjection::Cone), Some(0));
    assert_eq!(category(spot, SpotProjection::Cone), Some(1));
    assert_eq!(category(spot, SpotProjection::Pyramid { aspect: 1. }), Some(2));
    assert_eq!(category(spot, SpotProjection::Box { size: [1., 1.] }), Some(3));
    assert_eq!(category(LightShape::Rect { size: [1., 1.] }, SpotProjection::Cone), None);
    let groups = [vec![32, -4], (0..20).collect(), vec![-11, 26], vec![5]];
    assert_eq!(selected(true, groups.clone()).last(), Some(-11));
    assert_eq!(selected(false, groups).last(), Some(26));
}

#[test]
fn hd_contact_shadows_physical_units_and_quality_tiers() {
    let mut stack = Stack::default();
    let levels: &[i32] = &[4, 8, 12];
    let publish = |s: &Stack| s.output(Some(true), Some(true), Some(levels));
    assert!(publish(&stack).is_none());
    stack.blend(1., |k| Some(match k {
        "enable" => Managed::I32(1),
        "quality" => Managed::I32(2),
        "m_SampleCount" => Managed::I32(25),
        "length" => Managed::F32(0.05),
        "distanceScaleFactor" => Managed::F32(0.3),
        "maxDistance" | "fadeDistance" => Managed::F32(300.),
        "fadeInDistance" => Managed::F32(5.),
        "rayBias" => Managed::F32(0.075),
        "thicknessScale" => Managed::F32(0.75),
        _ => return None,
    }));
    let env = publish(&stack).unwrap();
    assert_eq!(env.as_object().unwrap().len(), 11);
    assert_eq!(env["directional"], true);
    assert_eq!(env["sample_count"], 12);
    for (k, v) in [("length", 0.05), ("opacity", 1.), ("distance_scale_factor", 0.3),
        ("max_distance", 300.), ("min_distance", 0.), ("fade_distance", 300.),
        ("fade_in_distance", 5.), ("ray_bias", 0.075), ("thickness_scale", 0.75)]
    {
        assert!((env[k].as_f64().unwrap() - v).abs() < 1e-6, "{k}");
    }
    assert!(stack.output(Some(true), Some(true), None).is_none());
    stack.blend(0.5, |k| match k {
        "quality" => Some(Managed::I32(0)),
        "opacity" => Some(Managed::F32(0.)),
        "m_SampleCount" => Some(Managed::I32(16)),
        _ => None,
    });
    let env = publish(&stack).unwrap();
    assert_eq!(env["sample_count"], 8);
    assert_eq!(env["opacity"], 0.5);
    stack.blend(1., |k| (k == "quality").then_some(Managed::I32(3)));
    assert_eq!(stack.output(Some(true), Some(true), None).unwrap()["sample_count"], 16);
}

#[test]
fn hd_contact_shadows_camera_light_and_volume_gates() {
    use super::super::hd_settings::aggregate;
    let mut stack = Stack::default();
    let levels = Some(&[4, 8, 12][..]);
    let light = contact(Some(0), Some(0), Some(2), Some(&[0, 1, 1]));
    let camera = aggregate(Some(false), Some(true), Some(true), Some(true));
    stack.blend(0., |_| Some(Managed::I32(1)));
    assert!(stack.output(camera, light, levels).is_none());
    stack.blend(0.25, |k| (k == "enable").then_some(Managed::I32(1)));
    assert_eq!(stack.output(camera, light, levels).unwrap()["sample_count"], 8);
    let off = contact(Some(1), Some(0), Some(2), Some(&[0, 1, 1]));
    assert_eq!(stack.output(camera, light, levels).unwrap()["directional"], true);
    // A disabled or missing sun does not switch off the local lights.
    assert_eq!(stack.output(camera, off, levels).unwrap()["directional"], false);
    assert_eq!(stack.output(camera, None, levels).unwrap()["directional"], false);
    assert!(stack.output(None, light, levels).is_none());
    let disabled = aggregate(Some(true), Some(true), Some(true), Some(false));
    assert!(stack.output(disabled, light, levels).is_none());
    stack.blend(1., |k| (k == "length").then_some(Managed::F32(0.)));
    assert!(stack.output(camera, light, levels).is_none());
}
