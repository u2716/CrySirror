// SPDX-License-Identifier: MPL-2.0
//! Unity ForwardBase's four packed per-vertex point lights. Coordinates
//! passed to the original programs remain in Unity world space.
use super::super::{ASSET_SCENE, Kind, layer_matches, LightColor, mask_value};
use super::{Engine, Param, Result, Vec3, Vec4};
use crate::native::bind::srp::light_filter;
#[cfg(test)]
use crate::native::bind::props;

pub(super) struct Point {
    position: Vec3,
    radiance: Vec3,
    radius: f32,
    mask: u32,
}

pub(super) fn points(e: &Engine, linear: bool, clip: glam::Mat4) -> Result<Vec<Point>> {
    let settings = LightColor::read(e)?;
    let planes = crate::native::bind::culling::frustum_planes(clip);
    let w = e.world()?;
    let mut lights = Vec::new();
    for &id in w.component_ids(108) {
        let Kind::Component(c) = &w.obj(id)?.kind else {
            continue;
        };
        if !c.enabled
            || crate::native::bind::auto::fully_baked(&c.fields)
            || !w.active_in_hierarchy(c.go)
            || w.go(c.go)?.scene == ASSET_SCENE
        {
            continue;
        }
        let f = light_filter::render_fields(c)?;
        if light_filter::kind(f) != Some(2) {
            continue;
        }
        let Some(radius) = light_filter::range(f) else { continue };
        let intensity = f.float("m_Intensity").unwrap_or(1.) as f32;
        if !(radius > 0. && intensity > 0.) {
            continue;
        }
        let tr = w.transform_of(c.go)?;
        let position = w.world_position(tr)?;
        if !super::super::punctual::in_view(f, &planes, position, w.world_rotation(tr)?, radius) {
            continue;
        }
        lights.push(Point {
            position,
            radiance: settings.radiance(f, intensity, linear),
            radius,
            mask: mask_value(f, "m_CullingMask"),
        });
    }
    Ok(lights)
}

#[cfg(test)]
pub(super) fn test_light() -> Point {
    Point {
        position: Vec3::new(1., 10., 6.),
        radiance: Vec3::new(4., 0., 0.),
        radius: 55.,
        mask: 1,
    }
}

#[derive(Default)]
pub(super) struct Packed {
    x: Vec4,
    y: Vec4,
    z: Vec4,
    attenuation: Vec4,
    colors: [Vec4; 4],
}

impl Packed {
    pub(super) fn new(lights: &[Point], layer: i32, center: Vec3, extent: Vec3) -> Self {
        let mut best = [(0., None); 4];
        for l in lights {
            if !layer_matches(l.mask, layer) {
                continue;
            }
            let d = ((center - l.position).abs() - extent)
                .max(Vec3::ZERO)
                .length_squared();
            if d > l.radius * l.radius {
                continue;
            }
            let attenuation = 25. / (l.radius * l.radius);
            let score = l.radiance.max_element() / (1. + attenuation * d);
            if let Some(i) = best.iter().position(|(s, _)| *s < score) {
                best[i..].rotate_right(1);
                best[i] = (score, Some((l, attenuation)));
            }
        }
        let mut packed = Self::default();
        for (i, (_, entry)) in best.into_iter().enumerate() {
            let Some((l, a)) = entry else { break };
            packed.x[i] = l.position.x;
            packed.y[i] = l.position.y;
            packed.z[i] = l.position.z;
            packed.colors[i] = l.radiance.extend(1.);
            packed.attenuation[i] = a;
        }
        packed
    }
    pub(super) fn write(&self, words: &mut [u32], p: &Param) -> bool {
        let v = match p.name.as_str() {
            "unity_4LightPosX0" => self.x,
            "unity_4LightPosY0" => self.y,
            "unity_4LightPosZ0" => self.z,
            "unity_4LightAtten0" => self.attenuation,
            "unity_LightColor" => {
                for (i, c) in self.colors.iter().take(p.array.max(1) as usize).enumerate() {
                    let at = (p.offset / 4) as usize + 4 * i;
                    if let Some(dst) = words.get_mut(at..at + 4) {
                        dst.copy_from_slice(&c.to_array().map(f32::to_bits))
                    }
                }
                return true;
            }
            _ => return false,
        };
        super::write(words, p, &super::Value::V(v));
        true
    }
}
#[test]
fn vertex_light_mask_range_rank_and_array_layout() {
    use crate::shader::ParamKind;
    let point = |x, mask| Point {
        position: Vec3::X * x,
        radius: 5.,
        radiance: Vec3::splat(1. + x),
        mask,
    };
    let p = Packed::new(
        &[point(2., 1), point(0., 1), point(0.25, 2), point(6., 1)],
        0,
        Vec3::ZERO,
        Vec3::ZERO,
    );
    assert_eq!(p.x, Vec4::new(0., 2., 0., 0.));
    assert_eq!(p.attenuation, Vec4::new(1., 1., 0., 0.));
    let mut words = [0u32; 36];
    let colors = Param {
        name: "unity_LightColor".into(),
        offset: 16,
        array: 8,
        ty: 0,
        kind: ParamKind::Vector { dim: 4 },
    };
    assert!(p.write(&mut words, &colors));
    assert_eq!(f32::from_bits(words[4]), 1.);
    assert_eq!(f32::from_bits(words[8]), 3.);
    assert!(words[12..].iter().all(|w| *w == 0));
}

#[test]
#[ignore = "requires a player CoreModule with Light.boundingSphereOverride"]
fn installed_light_bounds_filter_both_render_paths() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::{Runtime, Value};
    use glam::Mat4;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    let module = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2019.4.9f1", [1280, 720]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Lights", "Lights.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Point", false)?;
    let class = "UnityEngine.Light";
    let ty = vm.find_type(module, class)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let obj = e.world()?.wrapper(id)?;
    let set = |vm: &mut Runtime, name: &str, v: Value| -> anyhow::Result<()> {
        let method = vm.find_method(module, class, name, 1)?;
        vm.invoke(method, &[obj.clone(), v])?;
        Ok(())
    };
    // Light added without a type or range assignment is already a point
    // light. Both paths must use the radius reported by the managed getter.
    let getter = vm.find_method(module, class, "get_range", 0)?;
    let radius = vm.invoke(getter, &[obj.clone()])?.unwrap().as_f32()?;
    let packed = points(&e, false, Mat4::IDENTITY)?;
    assert_eq!(packed.iter().map(|p| p.radius).collect::<Vec<_>>(), [radius]);
    let local = super::super::punctual::collect(&e, &mut vm, false, false, u32::MAX, Mat4::IDENTITY, Vec3::ZERO, None)?;
    assert_eq!(local.len(), 1);
    assert_eq!(local[&id].light.range, radius);
    set(&mut vm, "set_type", Value::I32(2))?;
    set(&mut vm, "set_intensity", Value::F32(2.))?;
    set(&mut vm, "set_range", Value::F32(10.))?;
    let bounds = e.layouts.make(&mut vm, "UnityEngine.Vector4", &[4., 0., 0., 0.5])?;
    set(&mut vm, "set_boundingSphereOverride", bounds)?;
    let counts = |vm: &mut Runtime, clip| -> anyhow::Result<(usize, usize)> {
        Ok((
            points(&e, false, clip)?.len(),
            super::super::punctual::collect(&e, vm, false, false, u32::MAX, clip, Vec3::ZERO, None)?.len(),
        ))
    };
    assert_eq!(counts(&mut vm, Mat4::IDENTITY)?, (1, 1));
    set(&mut vm, "set_useBoundingSphereOverride", Value::I32(1))?;
    assert_eq!(counts(&mut vm, Mat4::IDENTITY)?, (0, 0));
    let shifted = Mat4::from_translation(Vec3::NEG_X * 4.);
    assert_eq!(counts(&mut vm, shifted)?, (1, 1));
    set(&mut vm, "set_useBoundingSphereOverride", Value::I32(0))?;
    assert_eq!(counts(&mut vm, Mat4::IDENTITY)?, (1, 1));
    Ok(())
}

#[test]
#[ignore = "requires UnityEngine.CoreModule with Light and GraphicsSettings color temperature"]
fn installed_light_color_switches_affect_packed_and_local_lighting() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::{Runtime, Value};
    use glam::Mat4;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    if dir.join("mscorlib.dll").is_file() {
        vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    }
    let module = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&version, [640, 480]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Lights", "Lights.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Point", false)?;
    let class = "UnityEngine.Light";
    let ty = vm.find_type(module, class)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let obj = e.world()?.wrapper(id)?;
    let set = |vm: &mut Runtime, name: &str, v: Value| -> anyhow::Result<()> {
        let method = vm.find_method(module, class, name, 1)?;
        vm.invoke(method, &[obj.clone(), v])?;
        Ok(())
    };
    set(&mut vm, "set_type", Value::I32(2))?;
    set(&mut vm, "set_intensity", Value::F32(2.))?;
    set(&mut vm, "set_range", Value::F32(10.))?;
    set(&mut vm, "set_colorTemperature", Value::F32(3000.))?;
    let kelvin = bind::misc_core::cct_to_rgb(3000.);
    // Some players serialize m_UseColorTemperature (e.g. 2018.3 class 108)
    // without exposing a managed setter. Exercise the serialized flag then,
    // never invoke or register a method absent from the loaded assembly.
    let setter = vm.find_method(module, class, "set_useColorTemperature", 1).is_ok();
    for flags in [7, 5, 1, 3, 0, 6, 2, 4, 7] {
        for (name, value) in [("set_lightsUseLinearIntensity", flags & 1),
                              ("set_lightsUseColorTemperature", (flags >> 1) & 1)] {
            vm.invoke_static(module, "UnityEngine.Rendering.GraphicsSettings", name, &[Value::I32(value)])?;
        }
        if setter {
            set(&mut vm, "set_useColorTemperature", Value::I32(flags >> 2))?;
        } else {
            props::update_fields(&e, id, |f| {
                props::set_field(f, "m_UseColorTemperature", crate::managed::Value::Bool(flags & 4 != 0));
            })?;
        }
        let expected = match flags {
            7 => Vec3::from_slice(&kelvin) * 2.,
            n if n & 1 != 0 => Vec3::splat(2.),
            _ => Vec3::splat(4.594794),
        };
        let selected = points(&e, true, Mat4::IDENTITY)?;
        assert_eq!(selected.len(), 1);
        let packed = Packed::new(&selected, 0, Vec3::ZERO, Vec3::ZERO);
        assert!(packed.colors[0].truncate().abs_diff_eq(expected, 1e-5), "{flags}: {:?}", packed.colors[0]);
        let local = super::super::punctual::collect(&e, &mut vm, true, false, u32::MAX, Mat4::IDENTITY, Vec3::ZERO, None)?;
        assert!(super::super::punctual::test_radiance(&local[&id]).abs_diff_eq(expected, 1e-5), "{flags}");
    }
    Ok(())
}

#[test]
#[ignore = "requires an exact official 2023 or Unity 6 Linux standalone Mono Managed directory"]
fn unity6_light_point_properties_feed_render_packet() -> anyhow::Result<()> {
    use crate::{
        managed::Value as FieldValue,
        native::{bind, session},
    };
    use crysirror_dotnet::clr::{Runtime, Value};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let a = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&version, [1280, 720]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Lights", "Lights.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Point", false)?;
    let class = "UnityEngine.Light";
    let ty = vm.find_type(a, class)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let obj = e.world()?.wrapper(id)?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_Type", FieldValue::Int(2)); // Known point fixture.
        props::set_field(f, "m_Intensity", FieldValue::Float(1.5));
        props::set_field(f, "m_Range", FieldValue::Float(6.));
        props::set_field(f, "m_Color", FieldValue::Floats(vec![0.5, 0.25, 0.5, 1.]));
        props::set_field(f, "m_CullingMask.m_Bits", FieldValue::Int(1 << 1));
    })?;
    let initial = points(&e, false, glam::Mat4::IDENTITY)?;
    assert_eq!(initial.len(), 1);
    assert_eq!(
        (initial[0].radius, initial[0].mask, initial[0].radiance),
        (6., 1 << 1, Vec3::new(0.75, 0.375, 0.75))
    );
    assert_eq!(
        Packed::new(&initial, 1, Vec3::ZERO, Vec3::ZERO).colors[0],
        Vec4::new(0.75, 0.375, 0.75, 1.)
    );

    let pair = |vm: &mut Runtime, name: &str, value: Value, old: Value| -> anyhow::Result<()> {
        let get = vm.find_method(a, class, &format!("get_{name}"), 0)?;
        let set = vm.find_method(a, class, &format!("set_{name}"), 1)?;
        for method in [&get, &set] {
            assert!(vm.assembly(a)?.method(method.token)?.body.is_some());
        }
        assert_eq!(
            vm.invoke(get.clone(), std::slice::from_ref(&obj))?,
            Some(old),
            "{name} old"
        );
        assert_eq!(vm.invoke(set, &[obj.clone(), value.clone()])?, None);
        assert_eq!(
            vm.invoke(get, std::slice::from_ref(&obj))?,
            Some(value),
            "{name} new"
        );
        Ok(())
    };
    pair(&mut vm, "intensity", Value::F32(2.), Value::F32(1.5))?;
    pair(&mut vm, "range", Value::F32(7.5), Value::F32(6.))?;
    pair(
        &mut vm,
        "cullingMask",
        Value::I32((1 << 2) | (1 << 23)),
        Value::I32(1 << 1),
    )?;
    let new_color = e
        .layouts
        .make(&mut vm, "UnityEngine.Color", &[0.25, 0.5, 1., 1.])?;
    let old_color = e
        .layouts
        .make(&mut vm, "UnityEngine.Color", &[0.5, 0.25, 0.5, 1.])?;
    pair(&mut vm, "color", new_color, old_color)?;

    let current = points(&e, false, glam::Mat4::IDENTITY)?;
    assert_eq!(current.len(), 1);
    let light = &current[0];
    assert_eq!(
        (light.radius, light.mask, light.radiance),
        (7.5, (1 << 2) | (1 << 23), Vec3::new(0.5, 1., 2.))
    );
    for layer in [2, 23] {
        let packed = Packed::new(&current, layer, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(packed.colors[0], Vec4::new(0.5, 1., 2., 1.));
        assert_eq!(packed.attenuation[0], 25. / (7.5 * 7.5));
    }
    assert_eq!(
        Packed::new(&current, 1, Vec3::ZERO, Vec3::ZERO).colors[0],
        Vec4::ZERO
    );
    assert_eq!(
        Packed::new(&current, 2, Vec3::X * 8., Vec3::ZERO).colors[0],
        Vec4::ZERO
    );
    assert_eq!(
        props::with_fields(&e, id, |f, _| props::num(props::field(
            f,
            "m_CullingMask.m_Bits"
        )))?,
        Some(f64::from((1 << 2) | (1 << 23)))
    );

    let get = vm.find_method(a, class, "get_intensity_Injected", 1)?;
    let set = vm.find_method(a, class, "set_intensity_Injected", 2)?;
    let bad = |vm: &mut Runtime, arg: Value| {
        assert!(vm.invoke(get.clone(), std::slice::from_ref(&arg)).is_err());
        assert!(vm.invoke(set.clone(), &[arg, Value::F32(55.)]).is_err());
    };
    let camera_ty = vm.find_type(a, "UnityEngine.Camera")?;
    let camera = bind::core::add_component(&e, &mut vm, go, &camera_ty)?;
    for raw in [0, go as isize, camera as isize, isize::MAX] {
        bad(&mut vm, Value::NativeInt(raw));
    }
    #[cfg(target_pointer_width = "64")]
    bad(&mut vm, Value::NativeInt(id as u32 as isize));
    let handle = Value::NativeInt(id as isize);
    let color_set = vm.find_method(a, class, "set_color_Injected", 2)?;
    assert!(
        vm.invoke(color_set, &[handle.clone(), Value::I32(0)])
            .is_err()
    );
    let own = obj.as_object()?;
    vm.set_field(own, "m_CachedPtr", Value::NativeInt(camera as isize))?;
    bad(&mut vm, handle.clone());
    vm.set_field(own, "m_CachedPtr", handle.clone())?;
    assert_eq!(vm.invoke(get, &[handle])?, Some(Value::F32(2.)));
    println!(
        "light\t{version}\t4 pairs; packed forward point color/range/layers verified, no GPU claim"
    );
    Ok(())
}
