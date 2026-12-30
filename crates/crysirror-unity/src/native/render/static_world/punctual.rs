// SPDX-License-Identifier: MPL-2.0
//! Local lights for the HDRP material path. The built-in ForwardBase
//! programs already consume their own light list in Unity coordinates.
use super::{
    ASSET_SCENE, Engine, Kind, LightColor, Result, Transform, Vec3, WorldBatch, json, light_terms, mask_value,
    x_mirror,
};
use crate::managed::Fields;
use crate::native::bind::srp::light_filter;
use crysirror_dotnet::clr::Runtime;
use crysirror_scene::components::{LightShape, LightSpec, LightUnits, ShadowFrustum, SpotProjection};
use glam::{EulerRot, Quat};
use std::collections::BTreeMap;

#[derive(PartialEq)]
pub(super) struct Emitter {
    pub(super) layers: [u32; 2],
    transform: Transform,
    pub(super) light: LightSpec,
}

#[cfg(test)]
pub(super) fn test_radiance(emitter: &Emitter) -> Vec3 {
    Vec3::from_array(emitter.light.color) * emitter.light.intensity
}

pub(super) type Lights = BTreeMap<i32, Emitter>;

fn transform(position: Vec3, orientation: Quat) -> Transform {
    // Unity shines along local +Z. In World, -Z points down the spot cone.
    // Scale affects child positions, not the range or the cone angles.
    let q = Quat::from_array(crate::gltf::mirror_quat(orientation.to_array()))
        * Quat::from_rotation_y(std::f32::consts::PI);
    let (x, y, z) = q.normalize().to_euler(EulerRot::XYZ);
    Transform {
        translation: x_mirror(position),
        rotation_degrees: [x, y, z].map(f32::to_degrees),
        ..Transform::identity()
    }
}

fn light(fields: &Fields, settings: LightColor, linear: bool, shadows: bool, receivers: u32) -> Option<LightSpec> {
    if receivers == 0
        || mask_value(fields, "m_CullingMask") & receivers == 0
        || crate::native::bind::auto::fully_baked(fields)
    {
        return None;
    }
    let intensity = fields.float("m_Intensity").unwrap_or(1.) as f32;
    if !(intensity > 0.) {
        return None;
    }
    let shape = match light_filter::kind(fields)? {
        2 => LightShape::Point,
        0 => {
            let outer = fields.float("m_SpotAngle").unwrap_or(30.) as f32 * 0.5;
            let inner = fields.float("m_InnerSpotAngle").unwrap_or(0.) as f32 * 0.5;
            LightShape::Spot {
                inner_degrees: inner.min(outer),
                outer_degrees: outer,
            }
        }
        _ => return None,
    };
    // HDAdditionalLightData.UpdateLightIntensity has already converted
    // authoring units (lumen/lux/EV) to candela on the underlying Light.
    let (color, shadow) = light_terms(fields, intensity, linear, shadows, settings);
    let mut light = LightSpec {
        shape,
        color: color.to_array(),
        intensity,
        range: light_filter::range(fields)?,
        shadows: shadow.is_some(),
        shadow_strength: shadow.unwrap_or(1.),
        ..LightSpec::default()
    };
    if let Some(channel) = crate::native::bind::auto::shadowmask_channel(fields) {
        light.response.shadowmask_channel = Some(channel as u8);
        light.response.shadowmask_non_lightmapped_only = fields.int("m_LightShadowCasterMode") == Some(1);
    }
    light.validate().ok().map(|_| light)
}

pub(super) fn report(lights: &Lights, out: &mut String) {
    use std::fmt::Write;
    for (id, em) in lights {
        let _ = writeln!(
            out,
            "WorldEmitter id={id} shape={:?} layers={:?} color={:?} intensity={} shadows={} strength={} caster_mask={:?} radius={} projection={:?} shadow_frustum={:?} response={:?}",
            em.light.shape, em.layers, em.light.color, em.light.intensity, em.light.shadows,
            em.light.shadow_strength, em.light.shadow_rendering_mask,
            em.light.attenuation_radius, em.light.projection, em.light.shadow_frustum, em.light.response
        );
    }
}

// Unity's light bounds are authored in local space (e.g. the centre of
// a box spot lies halfway along +Z). World scale does not change Light.range.
pub(super) fn in_view(
    fields: &Fields,
    planes: &[glam::Vec4; 6],
    position: Vec3,
    rotation: Quat,
    range: f32,
) -> bool {
    let (center, radius) = if fields.bool("m_UseBoundingSphereOverride") == Some(true)
        && let Some(bounds) = fields.components("m_BoundingSphereOverride")
        && bounds.len() == 4 && bounds.iter().all(|x| x.is_finite()) && bounds[3] >= 0.
    {
        (position + rotation * Vec3::from_slice(&bounds), bounds[3])
    } else {
        (position, range)
    };
    crate::native::bind::culling::sphere_visible(planes, center, radius)
}

// HDRP LightLoop.GetDirectionalLightData/GetLightData reads a separate
// shadow dimmer. Light.shadowStrength remains the built-in pipeline value.
pub(super) struct Dimming {
    pub light: f32,
    pub shadow: Option<f32>,
    range: Option<f32>,
    shadow_range: Option<f32>,
}

pub(super) fn dimming(vm: &mut Runtime, o: &crate::native::world::Obj) -> Result<Option<Dimming>> {
    let Kind::Script(s) = &o.kind else { return Ok(None); };
    if s.destroying || vm.type_name(&o.ty)? != "UnityEngine.Rendering.HighDefinition.HDAdditionalLightData" {
        return Ok(None);
    }
    let mut get = |name: &str| vm.get_field(o.wrapper.object(), name).ok()
        .and_then(|v| v.as_f32().ok()).filter(|n| n.is_finite());
    Ok(Some(Dimming {
        light: get("m_LightDimmer").unwrap_or(1.).max(0.),
        shadow: get("m_ShadowDimmer").map(|v| v.clamp(0., 1.)),
        range: get("m_FadeDistance"),
        shadow_range: get("m_ShadowFadeDistance"),
    }))
}

impl Dimming {
    fn apply(&self, light: &mut LightSpec, distance: f32, camera_limit: Option<f32>) {
        // HDUtils.ComputeLinearDistanceFade fades the final tenth of the range.
        let fade = |limit: Option<f32>| match limit {
            Some(d) if d <= 0. => 0.,
            Some(d) if distance.is_finite() => {
                let start = 0.9 * d;
                1. - ((distance - start) / (d - start)).clamp(0., 1.)
            }
            _ => 1.,
        };
        light.intensity *= self.light * fade(self.range);
        let limit = self.shadow_range.into_iter().chain(camera_limit).reduce(f32::min);
        light.shadow_strength = self.shadow.unwrap_or(light.shadow_strength) * fade(limit);
        light.shadows &= light.shadow_strength > 0.;
    }
}

// HDRP 10.x LightLoop.GetLightData (v10.10.1 LightLoop.cs:1701-1703).
// Shape radius limits direct GGX independently of inverse-square attenuation.
fn hd_radius(light: &mut LightSpec, radius: Option<f32>) {
    let Some(r) = radius.filter(|r| r.is_finite() && *r > 0.) else { return };
    if !matches!(light.shape, LightShape::Point | LightShape::Spot { .. }) {
        return;
    }
    let smoothness = (1.1725 / (1.01 + (r + 0.1).powi(2)) - 0.15).clamp(0., 1.);
    light.response.direct_min_roughness = Some((1. - smoothness).powi(2));
    if !matches!(light.projection, SpotProjection::Box { .. }) {
        light.attenuation_radius = r;
    }
}

pub(super) fn hd_filter(
    layers: [u32; 2],
    mut int: impl FnMut(&str) -> Option<i32>,
) -> crysirror_scene::view::SunFilter {
    let mut filter = crysirror_scene::view::SunFilter {
        // HDRP LightLoop disables per-object culling when preparing the
        // visible light list. Shading tests rendering layers only. Keep
        // the Light's culling mask for the separate shadow caster query.
        object_mask: layers[0],
        receiver_object_mask: Some(u32::MAX),
        rendering_mask: layers[1] & 0xff,
        diffuse: int("m_AffectDiffuse") != Some(0),
        specular: int("m_AffectSpecular") != Some(0),
        ..Default::default()
    };
    if int("m_LinkShadowLayers") == Some(0)
        && let Some(mask) = int("m_LightlayersMask")
    {
        // Unlinked shadows keep the component's original caster layers.
        filter.shadow_rendering_mask = Some(filter.rendering_mask);
        filter.rendering_mask = if mask < 0 { 0xff } else { mask as u32 & 0xff };
    }
    filter
}

#[test]
fn hd_light_layers_keep_linked_and_unlinked_casters_separate() {
    let linked = hd_filter([8, 0x104], |_| None);
    assert!(linked.diffuse && linked.specular && linked.receives([8,4]));
    assert!(!linked.receives([8,0x100]));
    assert!(linked.receives([1,4]) && !linked.casts([1,4]));
    assert!(linked.casts([8,4]) && !linked.receives([1,2]));
    let split = hd_filter([8, 0x104], |name| match name {
        "m_AffectDiffuse" | "m_LinkShadowLayers" => Some(0),
        "m_LightlayersMask" => Some(2),
        _ => None,
    });
    assert!(split.specular && !split.diffuse);
    assert!(split.casts([8,4]) && !split.receives([8,4]));
    assert!(!split.casts([8,2]) && split.receives([8,2]));
}

pub(super) fn collect(
    e: &Engine,
    vm: &mut Runtime,
    linear: bool,
    shadows: bool,
    receivers: u32,
    clip: glam::Mat4,
    eye: Vec3,
    shadow_limit: Option<f32>,
) -> Result<Lights> {
    let settings = LightColor::read(e)?;
    let planes = crate::native::bind::culling::frustum_planes(clip);
    let w = e.world()?;
    let mut out = Lights::new();
    for &id in w.component_ids(108) {
        let Kind::Component(c) = &w.obj(id)?.kind else {
            continue;
        };
        if !c.enabled || !w.active_in_hierarchy(c.go) || w.go(c.go)?.scene == ASSET_SCENE {
            continue;
        }
        let f = light_filter::render_fields(c)?;
        let Some(mut light) = light(f, settings, linear, shadows, receivers) else {
            continue;
        };
        let mut layers = [
            mask_value(f, "m_CullingMask"),
            mask_value(f, "m_RenderingLayerMask"),
        ];
        let tr = w.transform_of(c.go)?;
        let pos = w.world_position(tr)?;
        for &component in &w.go(c.go)?.components {
            let o = w.obj(component)?;
            let Some(dimming) = dimming(vm, o)? else { continue };
            dimming.apply(&mut light, pos.distance(eye), shadow_limit);
            let obj = o.wrapper.object();
            let mut num = |name: &str| {
                vm.get_field(obj, name)
                    .ok()
                    .and_then(|v| v.as_f32().ok())
                    .filter(|v| v.is_finite())
            };
            let size = [num("m_ShapeWidth"), num("m_ShapeHeight")];
            let inner = num("m_InnerSpotPercent");
            let aspect = num("m_AspectRatio");
            let radius = num("m_ShapeRadius");
            let near = num("m_ShadowNearPlane");
            let bias = num("m_NormalBias");
            let area_cone = num("m_AreaLightShadowCone");
            let custom_cone = num("m_CustomSpotLightShadowCone");
            let mut int = |name: &str| vm.get_field(obj, name).ok().and_then(|v| v.as_i32().ok());
            let filter = hd_filter(layers, &mut int);
            light.response.receiver_object_mask = filter.receiver_object_mask;
            layers[1] = filter.rendering_mask;
            light.shadow_rendering_mask = filter.shadow_rendering_mask;
            match &mut light.shape {
                LightShape::Point if int("m_PointlightHDType") == Some(1) => {
                    if int("m_AreaLightShape").unwrap_or(0) != 0 {
                        light.enabled = false;
                        break;
                    }
                    if let [Some(width), Some(height)] = size {
                        light.shape = LightShape::Rect {
                            size: [width, height],
                        };
                        light.units = LightUnits::Nits;
                    }
                }
                LightShape::Spot {
                    outer_degrees,
                    inner_degrees,
                } => {
                    light.projection = match int("m_SpotLightShape") {
                        Some(1) => SpotProjection::Pyramid { aspect: aspect.unwrap_or(1.) },
                        Some(2) => SpotProjection::Box {
                            size: size.map(|x| x.unwrap_or(0.).max(0.001)),
                        },
                        _ => SpotProjection::Cone,
                    };
                    if let Some(p) = inner {
                        *inner_degrees = *outer_degrees * (p * 0.01).clamp(0., 1.);
                    }
                }
                _ => {}
            }
            // HDRP LightLoop.GetLightData gates each direct-light term
            // separately. Disabling range fade keeps the distance law.
            light.response.diffuse = filter.diffuse;
            light.response.specular = filter.specular;
            light.response.smooth_range = int("m_ApplyRangeAttenuation") != Some(0);
            light.response.box_range = matches!(light.shape, LightShape::Rect { .. });
            if light.shadows && let (Some(near), Some(normal_bias)) = (near, bias) {
                // HDAdditionalLightData.UpdateShadowRequest. The shadow cone
                // can be narrower than the emitting cone. It never widens it.
                let cone_degrees = match light.shape {
                    LightShape::Rect { .. } => area_cone.map(|d| d.clamp(10., 179.)),
                    LightShape::Spot { outer_degrees, .. }
                        if int("m_UseCustomSpotLightShadowCone") == Some(1) =>
                        custom_cone.filter(|d| *d > 0.).map(|d| d.min(outer_degrees * 2.)),
                    _ => None,
                };
                if !matches!(light.shape, LightShape::Rect { .. }) || cone_degrees.is_some() {
                    light.shadow_frustum = Some(ShadowFrustum {
                        near: near.clamp(0.0001, 10.),
                        normal_bias: normal_bias.max(0.),
                        cone_degrees,
                    });
                }
            }
            hd_radius(&mut light, radius);
            break;
        }
        if !light.enabled || light.intensity <= 0. || light.validate().is_err() {
            continue;
        }
        let rot = w.world_rotation(tr)?;
        let range = match light.shape {
            LightShape::Rect { size } if !light.response.box_range => light.range.max(0.5 * size[0].hypot(size[1])),
            _ => light.response.bounding_radius(light.shape, light.projection, light.range),
        };
        if !in_view(f, &planes, pos, rot, range) {
            continue;
        }
        let transform = transform(pos, rot);
        if transform.validate().is_ok() {
            out.insert(
                id,
                Emitter {
                    transform,
                    light,
                    layers,
                },
            );
        }
    }
    Ok(out)
}

pub(super) fn diff(old: &Lights, new: &Lights, ops: &mut WorldBatch) {
    // Like mesh renderers, use the live Component ID, never the GameObject
    // ID. A Light and a Renderer can be attached to the same GameObject.
    for (&key, v) in new {
        let id = key as u32;
        if let Some(prev) = old.get(&key).filter(|p| p.layers == v.layers) {
            if prev.transform != v.transform {
                ops.push(json!({"op":"set_transform","id":id,"transform":v.transform}));
            }
            if prev.light != v.light {
                ops.push(json!({"op":"set_light","id":id,"light":v.light}));
            }
        } else {
            if old.contains_key(&key) {
                ops.push(json!({"op":"despawn","id":id}));
            }
            ops.push(json!({"op":"spawn","entity":{"id":id,"name":format!("Light#{key}"),"transform":v.transform,"light":v.light,"light_layers":v.layers}}));
        }
    }
    for &id in old.keys().filter(|id| !new.contains_key(id)) {
        ops.push(json!({"op":"despawn","id":id as u32}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Value as Field;
    use crate::native::render::static_world::{mesh, split_transform, tests as scene, volumes};
    use glam::Mat4;

    fn light(fields: &Fields, linear: bool, shadows: bool, receivers: u32) -> Option<LightSpec> {
        super::light(fields, LightColor { linear_intensity: true, temperature: true }, linear, shadows, receivers)
    }

    #[test]
    fn local_lights_obey_color_temperature_switch_and_preserve_units() {
        for kind in [0, 2] {
            let mut fields = lamp(kind);
            fields.0.push(("m_UseColorTemperature".into(), Field::Int(1)));
            fields.0.push(("m_ColorTemperature".into(), Field::Float(2700.)));
            let settings = LightColor { linear_intensity: true, temperature: false };
            let plain = super::light(&fields, settings, true, false, 1).unwrap();
            let tinted = light(&fields, true, false, 1).unwrap();
            assert_eq!(plain.candela(), tinted.candela());
            assert_eq!(plain.color[0], tinted.color[0]);
            assert!(plain.color[1] > tinted.color[1] && plain.color[2] > tinted.color[2]);
        }
    }

    fn lamp(kind: i64) -> Fields {
        Fields(vec![
            ("m_Type".into(), Field::Int(kind)),
            ("m_Intensity".into(), Field::Float(28.)),
            ("m_Color".into(), Field::Floats(vec![1., 0.5, 0.25, 1.])),
            ("m_Range".into(), Field::Float(12.)),
            ("m_SpotAngle".into(), Field::Float(70.)),
            ("m_InnerSpotAngle".into(), Field::Float(40.)),
            (
                "m_Shadows".into(),
                Field::Struct(Fields(vec![("m_Type".into(), Field::Int(1))])),
            ),
        ])
    }
    #[test]
    fn hd_radius_sets_a_local_ggx_floor_only_for_valid_punctual_sources() {
        for kind in [0, 2] {
            let base = light(&lamp(kind), true, false, 1).unwrap();
            for invalid in [None, Some(0.), Some(-1.), Some(f32::NAN), Some(f32::INFINITY)] {
                let mut l = base.clone();
                hd_radius(&mut l, invalid);
                assert_eq!(l, base);
            }
            for (r, expected) in [(0.1, 1. / 900.), (0.5, 0.08653045), (3., 1.)] {
                let mut l = base.clone();
                hd_radius(&mut l, Some(r));
                assert!((l.response.direct_min_roughness.unwrap() - expected).abs() < 1e-6);
                assert_eq!(l.attenuation_radius, r);
                assert!(l.validate().is_ok());
            }
        }
        let mut rect = LightSpec {
            shape: LightShape::Rect { size: [1., 1.] },
            ..Default::default()
        };
        hd_radius(&mut rect, Some(0.5));
        assert_eq!(rect.response.direct_min_roughness, None);
        assert_eq!(rect.attenuation_radius, 0.);
    }

    #[test]
    fn punctual_dimmers_preserve_enable_and_fade_light_and_shadow_separately() {
        let dims = Dimming { light: 0.5, shadow: Some(0.8), range: Some(100.), shadow_range: Some(80.) };
        let mut a = light(&lamp(0), true, true, 1).unwrap();
        a.shadow_strength = 0.25;
        let mut b = a.clone();
        dims.apply(&mut a, 38., Some(40.));
        assert_eq!(a.intensity, 14.);
        assert!((a.shadow_strength - 0.4).abs() < 1e-6 && a.shadows);
        dims.apply(&mut b, 95., Some(200.));
        assert_eq!(b.intensity, 7.);
        assert!(!b.shadows && b.shadow_strength == 0.);
        let mut c = light(&lamp(0), true, false, 1).unwrap();
        dims.apply(&mut c, 0., None);
        assert!(!c.shadows);
        c.shadow_strength = f32::NAN;
        assert!(c.validate().is_err());
    }

    #[test]
    fn punctual_cone_targets_mirrored_position_in_candela() {
        let q = Quat::from_euler(EulerRot::XYZ, 0.83, 0.31, -1.84);
        let t = transform(Vec3::new(2., 1., 5.), q);
        assert_eq!(t.translation, [-2., 1., 5.]);
        let axis = t.matrix().transform_vector3(-Vec3::Z);
        assert!(axis.abs_diff_eq(Vec3::from_array(x_mirror(q * Vec3::Z)), 1e-5));
        let s = light(&lamp(0), true, true, 1).unwrap();
        assert_eq!(
            s.shape,
            LightShape::Spot {
                outer_degrees: 35.,
                inner_degrees: 20.
            }
        );
        assert!((s.color[1] - 0.214041).abs() < 1e-5);
        assert_eq!(s.candela(), 28.);
        assert!(s.shadows);
        let p = light(&lamp(2), false, false, 1).unwrap();
        assert_eq!(p.color[1], 0.5);
        assert_eq!(p.shape, LightShape::Point);
        assert!(!p.shadows);
        let mut wide = lamp(0);
        wide.0[4].1 = Field::Float(179.);
        assert!(matches!(
            light(&wide, true, true, 1).unwrap().shape,
            LightShape::Spot {
                outer_degrees: 89.5,
                ..
            }
        ));
    }

    #[test]
    fn punctual_override_tracks_rotation_and_grazing_spheres() {
        let planes = crate::native::bind::culling::frustum_planes(Mat4::IDENTITY);
        let mut f = lamp(0);
        let p = Vec3::new(-4., 0., 0.);
        f.0.push(("m_UseBoundingSphereOverride".into(), Field::Bool(true)));
        f.0.push(("m_BoundingSphereOverride".into(), Field::Floats(vec![0., 0., 4., 0.25])));
        assert!(!in_view(&f, &planes, p, Quat::IDENTITY, 12.));
        assert!(in_view(&f, &planes, p, Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), 12.));
        assert!(in_view(&f, &planes, Vec3::new(0., 0., -5.25), Quat::IDENTITY, 12.));
        f.0.pop();
        f.0.pop();
        assert!(in_view(&f, &planes, p, Quat::IDENTITY, 12.));
        assert!(!in_view(&f, &planes, p, Quat::IDENTITY, 2.));
    }

    #[test]
    fn punctual_excludes_baked_and_disjoint_layers() {
        let mut a = lamp(2);
        a.0.push(("m_CullingMask".into(), Field::Int(1 << 11)));
        assert!(light(&a, true, true, 1 << 11).is_some());
        assert!(light(&a, true, true, (1 << 11) | 1).is_some());
        for mask in [0, 1] {
            assert!(light(&a, true, true, mask).is_none());
        }
        a.0.push(("m_Lightmapping".into(), Field::Int(2)));
        assert!(light(&a, true, true, 1 << 11).is_none());
        for kind in [1, 3, 4] {
            assert!(light(&lamp(kind), true, true, 1).is_none());
        }
        let mut off = lamp(0);
        off.0[1].1 = Field::Float(0.);
        assert!(light(&off, true, true, 1).is_none());
    }

    fn ops(old: &Lights, new: &Lights) -> Vec<serde_json::Value> {
        let mut batch = WorldBatch::default();
        diff(old, new, &mut batch);
        let msg = serde_json::to_value(&batch).unwrap();
        let _: crysirror_scene::ServiceBatch = serde_json::from_value(msg.clone()).unwrap();
        msg["world"].as_array().unwrap().clone()
    }
    #[test]
    fn punctual_world_updates_preserve_identity_and_remove_stale_lights() {
        let empty = Lights::default();
        let make = |pos, kind| {
            Lights::from([(
                -8,
                Emitter {
                    layers: [u32::MAX; 2],
                    transform: transform(pos, Quat::IDENTITY),
                    light: light(&lamp(kind), true, true, 1).unwrap(),
                },
            )])
        };
        let a = make(Vec3::ZERO, 0);
        let b = make(Vec3::X, 0);
        let c = make(Vec3::X, 2);
        assert_eq!(ops(&empty, &a)[0]["entity"]["id"], (-8i32) as u32);
        assert!(ops(&a, &a).is_empty());
        assert_eq!(ops(&a, &b)[0]["op"], "set_transform");
        assert_eq!(ops(&b, &c)[0]["op"], "set_light");
        assert_eq!(
            ops(&c, &empty),
            vec![json!({"op":"despawn","id":(-8i32) as u32})]
        );
    }
    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_cone_and_ambient_follow_surface_direction() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(),
            &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.))
            .unwrap()
            .0;
        let render = |rot, axis, position, projection, radius| -> Result<[u8; 4]> {
            let mut sh = [0.; 27];
            crate::native::bind::sh::add_directional(&mut sh, axis, [0., 0., 0.5]);
            let mut spec = light(&lamp(0), true, false, 1).unwrap();
            spec.color = [1., 0., 0.];
            spec.projection = projection;
            spec.attenuation_radius = radius;
            let lights = Lights::from([(
                9,
                Emitter {
                    layers: [u32::MAX; 2],
                    transform: transform(position, rot),
                    light: spec,
                },
            )]);
            let msg = ops(&Lights::new(), &lights);
            let img = scene::gpu_lit_frame(
                &glb,
                world.clone(),
                None,
                &[msg[0]["entity"].clone()],
                Some(volumes::diffuse_sh(sh)),
                None,
                None,
            )?;
            Ok(scene::pixel(&img, 64, 64))
        };
        let away = Quat::from_rotation_y(std::f32::consts::PI);
        let off = render(away, Vec3::Z, Vec3::ZERO, SpotProjection::Cone, 0.)?;
        let spot = render(Quat::IDENTITY, Vec3::Z, Vec3::ZERO, SpotProjection::Cone, 0.)?;
        let sky = render(away, -Vec3::Z, Vec3::ZERO, SpotProjection::Cone, 0.)?;
        let soft = render(Quat::IDENTITY, Vec3::Z, Vec3::ZERO, SpotProjection::Cone, 2.)?;
        assert!(soft[0] > off[0] && soft[0] < spot[0], "soft={soft:?} spot={spot:?} off={off:?}");
        for projection in [
            SpotProjection::Box { size: [10., 2.] },
            SpotProjection::Pyramid { aspect: 2. },
        ] {
            let offset = Vec3::X * 4.;
            let inside = render(Quat::IDENTITY, Vec3::Z, offset, projection, 0.)?;
            let sideways = render(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::Z, offset, projection, 0.)?;
            let behind = render(away, Vec3::Z, offset, projection, 0.)?;
            eprintln!("{projection:?} inside={inside:?} sideways={sideways:?} behind={behind:?} soft={soft:?} spot={spot:?}");
            assert!(inside[0] > off[0] + 20);
            assert!(sideways[0].abs_diff(off[0]) < 3);
            assert!(behind[0].abs_diff(off[0]) < 3);
        }
        assert!(
            i32::from(spot[0]) - i32::from(off[0]) > 70,
            "spot {spot:?} off {off:?}"
        );
        assert!(
            i32::from(sky[2]) - i32::from(off[2]) > 70,
            "sky {sky:?} off {off:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_area_shadow_respects_caster_layers() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(),
            &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let sample = |shadows, caster, shadow_strength, shadow_rendering_mask, shadow_frustum| -> Result<u8> {
            let light = LightSpec {
                shape: LightShape::Rect { size: [2., 2.] },
                intensity: 8.,
                units: LightUnits::Nits,
                range: 20.,
                shadows,
                shadow_strength,
                shadow_rendering_mask,
                shadow_frustum,
                ..Default::default()
            };
            let emitter = Emitter {
                layers: [1, 2],
                transform: transform(Vec3::ZERO, Quat::IDENTITY),
                light,
            };
            let msg = ops(&Lights::new(), &Lights::from([(9, emitter)]));
            let blocker = json!({"id":3,"name":"caster","geometry":{"kind":"scene","asset":"triangle.glb"},
                "shadow_casting":"only", "light_layers":caster, "transform":{"translation":[0.,0.,2.]}});
            let world = Transform {
                translation: [0., 0., 4.],
                ..Transform::identity()
            };
            let image = scene::gpu_lit_frame(
                &glb,
                world,
                None,
                &[msg[0]["entity"].clone(), blocker],
                Some([[0.; 3]; 9]),
                Some([1, 2]),
                None,
            )?;
            Ok(scene::pixel(&image, 64, 64)[1])
        };
        let render = |shadows, caster, strength, mask| sample(shadows, caster, strength, mask, None);
        let lit = render(false, [1, 2], 1., None)?;
        let projected = |near| sample(true, [1, 2], 1., None, Some(ShadowFrustum {
            near, normal_bias: 0.75, cone_degrees: Some(70.),
        }));
        // Receiver at z=4 remains in both volumes. The caster at z=2
        // should disappear when the authored near plane passes it.
        let covered = projected(0.2)?;
        let clipped = projected(3.)?;
        eprintln!("authored area shadow={covered} clipped={clipped} lit={lit}");
        assert!(clipped.abs_diff(lit) < 3 && lit.saturating_sub(covered) > 60);
        let shadow = render(true, [1, 2], 1., None)?;
        let excluded = render(true, [2, 2], 1., None)?;
        assert!(lit.abs_diff(render(true, [1, 4], 1., None)?) < 3);
        let dim = render(true, [1, 2], 0.5, None)?;
        eprintln!("local area shadow={shadow} half={dim} lit={lit}");
        assert!(dim > shadow && dim < lit, "shadow={shadow} half={dim} lit={lit}");
        assert!(lit.abs_diff(render(true, [1, 2], 0., None)?) < 3);
        assert!(shadow.abs_diff(render(true, [1, 4], 1., Some(4))?) < 3);
        assert!(lit.abs_diff(render(true, [1, 2], 1., Some(4))?) < 3);
        assert!(
            lit.saturating_sub(shadow) > 60 && lit.abs_diff(excluded) < 3,
            "lit {lit}, cast {shadow}, excluded {excluded}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_area_coverage_masks_and_baked_probe() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(),
            &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.))
            .unwrap()
            .0;
        let render_filtered = |rot, width, layers, local, response| -> Result<[u8; 4]> {
            let spec = LightSpec {
                shape: LightShape::Rect {
                    size: [width, width],
                },
                response,
                color: [0., 1., 0.],
                intensity: 1.,
                units: LightUnits::Nits,
                range: 40.,
                ..Default::default()
            };
            let lights = Lights::from([(
                9,
                Emitter {
                    layers: [1 << 31, 2],
                    transform: transform(Vec3::ZERO, rot),
                    light: spec,
                },
            )]);
            let msg = ops(&Lights::new(), &lights);
            let img = scene::gpu_lit_frame(
                &glb,
                world.clone(),
                None,
                &[msg[0]["entity"].clone()],
                Some([[0.; 3]; 9]),
                Some(layers),
                local,
            )?;
            Ok(scene::pixel(&img, 64, 64))
        };
        let render = |rot, width, layers, local| render_filtered(rot, width, layers, local, Default::default());
        let both = [1 << 31, 2];
        let bright = render(Quat::IDENTITY, 8., both, None)?;
        let small = render(Quat::IDENTITY, 1., both, None)?;
        let back = render(Quat::from_rotation_y(std::f32::consts::PI), 8., both, None)?;
        let a = render(Quat::IDENTITY, 8., [1, 2], None)?;
        let mut neutral = [[0.; 3]; 9];
        neutral[0] = [0.5, 0., 0.];
        let b = render(Quat::IDENTITY, 8., [1 << 31, 4], Some(neutral))?;
        eprintln!(
            "area rgb large={bright:?} small={small:?} back={back:?} object mask={a:?} render mask + local probe={b:?}"
        );
        assert!(bright[1] > 150 && small[1] > back[1] && small[1] < 100);
        // A black diffuse sky still has specular IBL. Compare rejected
        // lights with the same renderer and no emitters, not absolute black.
        let unlit = scene::gpu_lit_frame(
            &glb,
            world.clone(),
            None,
            &[],
            Some([[0.; 3]; 9]),
            Some(both),
            None,
        )?;
        let baseline = scene::pixel(&unlit, 64, 64);
        assert_eq!(back, baseline);
        assert_eq!(a, baseline);
        let hd = crysirror_scene::components::LightResponse {
            receiver_object_mask: hd_filter(both, |_| None).receiver_object_mask,
            ..Default::default()
        };
        assert_eq!(render_filtered(Quat::IDENTITY, 8., [1,2], None, hd)?, bright);
        assert_eq!(render_filtered(Quat::IDENTITY, 8., [1,4], None, hd)?, baseline);
        assert_eq!(b[1..], baseline[1..]);
        assert!(i32::from(b[0]) - i32::from(baseline[0]) > 150);
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_sun_layers_and_response() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(), &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        mat.floats.insert("_Glossiness".into(), 0.55);
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
        let sample = |layers: [u32;2], diffuse: bool, specular: bool| -> Result<u8> {
            let sun = json!({"direction":[0.,0.,1.],"intensity":1.,"shadows":false,
                "filter":{"object_mask":8,"rendering_mask":4,"shadow_rendering_mask":2,
                    "diffuse":diffuse,"specular":specular}});
            let img = scene::gpu_sun_frame(&glb, world.clone(), None, &[],
                Some([[0.; 3]; 9]), Some(layers), None, Some(sun))?;
            Ok(scene::pixel(&img, 64, 64)[1])
        };
        let neither = sample([8,4], false, false)?;
        let diffuse = sample([8,4], true, false)?;
        let specular = sample([8,4], false, true)?;
        let both = sample([8,4], true, true)?;
        eprintln!("sun response neither={neither} diffuse={diffuse} specular={specular} both={both}");
        assert!(diffuse > neither + 5 && specular > neither + 5);
        assert!(both > diffuse && both > specular);
        // At N=V=L the incident GGX term is F0/(4*pi*roughness^4).
        // Subtract the identical indirect term in linear light, with a
        // tolerance for 8-bit quantization and the pixel centre offset.
        let linear = |byte| super::super::project_color(f32::from(byte) / 255., true);
        let f0 = (linear(specular) - linear(neither)) * (4. * std::f32::consts::PI * 0.45f32.powi(4));
        eprintln!("normal incidence dielectric F0={f0}");
        assert!((f0 - 0.04).abs() < 0.004, "normal incidence F0={f0}");
        assert_eq!(sample([8,2], true, true)?, neither);
        assert_eq!(sample([4,4], true, true)?, neither);
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_hd_radius_limits_only_the_direct_ggx_lobe() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(),
            &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        mat.floats.insert("_Glossiness".into(), 0.8);
        mat.floats.insert("_Metallic".into(), 0.);
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
        let render = |kind, hd, diffuse, specular| -> Result<u8> {
            let mut spec = light(&lamp(kind), true, false, 1).unwrap();
            spec.color = [1.; 3];
            // Same source and attenuation in both cases: 4.0625 / (4² + 0.5²) = 0.25.
            spec.intensity = 4.0625;
            spec.response.smooth_range = false;
            spec.response.diffuse = diffuse;
            spec.response.specular = specular;
            if hd {
                hd_radius(&mut spec, Some(0.5));
            } else {
                spec.attenuation_radius = 0.5;
            }
            let em = Emitter {
                layers: [u32::MAX; 2],
                transform: transform(Vec3::ZERO, Quat::IDENTITY),
                light: spec,
            };
            let msg = ops(&Lights::new(), &Lights::from([(9, em)]));
            let frame = scene::gpu_lit_frame(
                &glb,
                world.clone(),
                None,
                &[msg[0]["entity"].clone()],
                Some([[0.; 3]; 9]),
                None,
                None,
            )?;
            // The optical axis lies at the corner shared by four pixels.
            // Compare the peak in that footprint with the on-axis GGX value.
            // At alpha=0.04 even a one-pixel offset changes D by ~15%.
            Ok([(63,63), (64,63), (63,64), (64,64)].into_iter()
                .map(|(x,y)| scene::pixel(&frame, x, y)[1]).max().unwrap())
        };
        let indirect = render(0, false, false, false)?;
        let linear = |v| super::super::project_color(f32::from(v) / 255., true);
        for kind in [0, 2] {
            let diffuse = render(kind, false, true, false)?;
            assert!(diffuse > indirect.saturating_add(10));
            assert_eq!(render(kind, true, true, false)?, diffuse);
            for (hd, alpha) in [(false, 0.04f32), (true, 0.08653045)] {
                let pixel = render(kind, hd, false, true)?;
                let observed = linear(pixel) - linear(indirect);
                // Near normal incidence, D*V*F = F0 / (4 pi alpha²).
                let expected = 0.25 * 0.04 / (4. * std::f32::consts::PI * alpha * alpha);
                eprintln!("punctual kind={kind} hd={hd} pixel={pixel} diffuse={diffuse} indirect={indirect}");
                assert!((observed - expected).abs() < 0.04, "{observed} vs {expected}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_light_response_and_box_range() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(), &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        mat.floats.insert("_Glossiness".into(), 0.55);
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
        let sample = |area: bool, diffuse, specular, smooth_range, box_range, x, range| -> Result<u8> {
            let mut light = LightSpec {
                intensity: 9.,
                units: LightUnits::Candela,
                range,
                response: crysirror_scene::components::LightResponse {
                    diffuse, specular, smooth_range, box_range,
                    ..Default::default()
                },
                ..Default::default()
            };
            if area {
                light.shape = LightShape::Rect { size: [10., 6.] };
                light.units = LightUnits::Nits;
                light.intensity = 0.8;
            }
            let em = Emitter {
                layers: [u32::MAX; 2],
                transform: transform(Vec3::X * x, Quat::IDENTITY),
                light,
            };
            let msg = ops(&Lights::new(), &Lights::from([(9, em)]));
            let img = scene::gpu_lit_frame(&glb, world.clone(), None,
                &[msg[0]["entity"].clone()], Some([[0.; 3]; 9]), None, None)?;
            Ok(scene::pixel(&img, 64, 64)[1])
        };
        for area in [false, true] {
            let pair = |d, s| sample(area, d, s, false, area, 0., 4.25);
            let neither = pair(false, false)?;
            let diffuse = pair(true, false)?;
            let specular = pair(false, true)?;
            let both = pair(true, true)?;
            let smooth = sample(area, true, true, true, area, 0., 4.25)?;
            let beyond = sample(area, true, true, false, area, 0., 3.75)?;
            eprintln!("response area={area} neither={neither} diffuse={diffuse} specular={specular} both={both} smooth={smooth} beyond={beyond}");
            assert!(diffuse > neither && specular > neither);
            assert!(both > diffuse && both > specular && both > smooth);
            assert_eq!(beyond, neither);
        }
        // At x=4 the receiver is outside the range sphere but under the panel.
        let offset = |box_range, x| sample(true, true, true, true, box_range, x, 5.);
        let outside = offset(false, 4.)?;
        let under = offset(true, 4.)?;
        let far = offset(true, 11.)?;
        eprintln!("response box outside={outside} under={under} far={far}");
        assert!(under > outside && far == outside);
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_punctual_specular_reflection_widens_at_fixed_luminance() -> Result<()> {
        let mut data = mesh::from_mesh6(&crate::unity6::mesh(
            &scene::serialized_triangle(),
            &|_| None,
        )?);
        data.normals = vec![-Vec3::Z; 3];
        let mut geom = scene::geometry();
        let mat = geom.materials[0].as_mut().unwrap();
        mat.shader = "Standard".into();
        mat.textures.clear();
        // A white conductor suppresses diffuse light. A wider emitter should
        // broaden its reflection without multiplying the peak by its area.
        mat.floats.insert("_Metallic".into(), 1.);
        mat.floats.insert("_Glossiness".into(), 0.95);
        let glb = scene::textured_triangle(&data, &geom, None)?;
        let world = split_transform(Mat4::from_translation(Vec3::Z * 4.))
            .unwrap()
            .0;
        let render = |width: f32| -> Result<[f32; 2]> {
            let mut entities = Vec::new();
            if width > 0. {
                let light = LightSpec {
                    shape: LightShape::Rect {
                        size: [width, width],
                    },
                    intensity: 0.35,
                    color: [0., 1., 0.],
                    units: LightUnits::Nits,
                    range: 40.,
                    ..Default::default()
                };
                let em = Emitter {
                    layers: [u32::MAX; 2],
                    transform: transform(Vec3::ZERO, Quat::IDENTITY),
                    light,
                };
                let msg = ops(&Lights::new(), &Lights::from([(9, em)]));
                entities.push(msg[0]["entity"].clone());
            }
            let img = scene::gpu_lit_frame(
                &glb,
                world.clone(),
                None,
                &entities,
                Some([[0.; 3]; 9]),
                None,
                None,
            )?;
            // Mirror rays hit x = 2 * 4 * tan(0.5) * (pixel + 0.5 - 64) / 64
            // at the light plane: |x| = 0.034 and 0.717 respectively.
            Ok([64, 74].map(|x| {
                let s = f32::from(scene::pixel(&img, x, 64)[1]) / 255.;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            }))
        };
        let sky = render(0.)?;
        let small = render(0.65)?;
        let large = render(3.)?;
        // Subtract the same surface's specular IBL in linear space. Allow
        // 0.05 for the finite lobe, split-sum LUT and 8-bit quantization.
        for i in 0..2 {
            let expected = if i == 0 { 0.35 } else { 0. };
            assert!(
                (small[i] - sky[i] - expected).abs() < 0.05
                    && (large[i] - sky[i] - 0.35).abs() < 0.05,
                "sample {i} sky={sky:?}, small={small:?}, large={large:?}"
            );
        }
        Ok(())
    }
}
