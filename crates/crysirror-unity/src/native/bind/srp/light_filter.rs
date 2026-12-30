// SPDX-License-Identifier: MPL-2.0
//! Scene light selection shared with the static world render paths.
use super::super::{defaults, props::P};
use crate::managed::Fields;
use crate::native::world::{Component, World};
use crate::native::{R, host, light_color::LightColor};

const LIGHT: i32 = 108;

// Components loaded by the scene reader have a source file, including
// clones. They carry a serialized LightType even when no script altered it.
pub(crate) fn render_fields(c: &Component) -> anyhow::Result<&Fields> {
    if let Some(file) = c.file {
        anyhow::ensure!(
            c.fields.int("m_Type").is_some(),
            "serialized Light on object {} in file {file} has no integer m_Type",
            c.go
        );
    }
    Ok(&c.fields)
}

// AddComponent stores only properties subsequently written by the script.
// Consult the same initial properties as Light.type and Light.range, only
// when the field is absent. A corrupt serialized value is not a new light.
pub(crate) fn kind(fields: &Fields) -> Option<i32> {
    if fields.get("m_Type").is_some() {
        return i32::try_from(fields.int("m_Type")?).ok();
    }
    match defaults::value(LIGHT, "m_Type")? {
        P::Int(v) => Some(v),
        _ => None,
    }
}

pub(crate) fn range(fields: &Fields) -> Option<f32> {
    scalar(fields, "m_Range")
}

fn scalar(fields: &Fields, name: &str) -> Option<f32> {
    let value = if fields.get(name).is_some() {
        fields.float(name)? as f32
    } else {
        match defaults::value(LIGHT, name)? {
            P::Float(v) => v,
            _ => return None,
        }
    };
    value.is_finite().then_some(value)
}

// VisibleLight.finalColor is the managed cull result. The renderer builds
// its own packets from the component. As in the legacy cull, intensity
// scales alpha too, while color-space and temperature changes affect RGB.
pub(super) fn final_color(fields: &Fields, settings: LightColor, linear: bool) -> R<[f32; 4]> {
    let intensity = scalar(fields, "m_Intensity").ok_or_else(|| host("invalid Light intensity"))?;
    let alpha = match fields.components("m_Color").as_deref() {
        Some([_, _, _, a]) => *a,
        Some([_, _, _]) => initial_alpha()?,
        None if fields.get("m_Color").is_none() => initial_alpha()?,
        _ => return Err(host("invalid Light color")),
    };
    Ok(settings
        .radiance(fields, intensity, linear)
        .extend(alpha * intensity)
        .to_array())
}

fn initial_alpha() -> R<f32> {
    match defaults::value(LIGHT, "m_Color") {
        Some(P::Color(rgba)) => Ok(rgba[3]),
        _ => Err(host("missing initial Light color")),
    }
}

pub(super) fn visible_mask(w: &World, class: i32, c: &Component, camera: u32) -> Option<u32> {
    if !c.enabled || !w.active_in_hierarchy(c.go) {
        return None;
    }
    let go = w.go(c.go).ok()?;
    if go.scene == crate::native::loader::ASSET_SCENE {
        return None;
    }
    matching_mask(class, &c.fields, go.layer, camera)
}

fn matching_mask(class: i32, fields: &Fields, object_layer: i32, camera: u32) -> Option<u32> {
    // As in the legacy SRP cull, the camera and light need a common
    // receiver layer. The Light's own GameObject need not be on it.
    let layers = if class == LIGHT {
        super::mask(fields, "m_CullingMask")
    } else {
        1u32.wrapping_shl(object_layer as u32)
    };
    // Downstream per-object culling needs the full light mask.
    (layers & camera != 0).then_some(layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Value as Field;
    use crate::native::bind::props::set_field;
    use crate::native::{Shared, bind, session};
    use crysirror_dotnet::clr::{Runtime, Value};
    use glam::{Mat4, Vec3};

    #[test]
    fn receiver_layers_are_independent_of_light_owner_and_probe_layers() {
        let matches_layers = |class, fields: &Fields, layer, camera| {
            matching_mask(class, fields, layer, camera).is_some()
        };
        let mut fields = Fields::default();
        let high = 1u32 << 31;
        assert_eq!(matching_mask(LIGHT, &fields, 0, high), Some(u32::MAX));
        assert!(!matches_layers(LIGHT, &fields, 0, 0));
        set_field(
            &mut fields,
            "m_CullingMask.m_Bits",
            Field::Int(i64::from(high)),
        );
        assert!(matches_layers(LIGHT, &fields, 0, high));
        assert!(matches_layers(LIGHT, &fields, 31, high));
        assert!(!matches_layers(LIGHT, &fields, 0, 1));
        assert!(!matches_layers(215, &fields, 0, high));
        assert!(matches_layers(215, &fields, 0, 1));
        set_field(
            &mut fields,
            "m_CullingMask",
            Field::Int(i64::from(i32::MIN)),
        );
        assert!(matches_layers(LIGHT, &fields, 0, high));
        assert!(!matches_layers(LIGHT, &fields, 0, 1));
        set_field(&mut fields, "m_CullingMask", Field::Int(0));
        assert!(!matches_layers(LIGHT, &fields, 0, u32::MAX));
    }

    #[test]
    fn visible_light_color_scales_alpha_and_converts_rgb_once() {
        let mut fields = Fields::default();
        set_field(
            &mut fields,
            "m_Color",
            Field::Floats(vec![0.25, 0.5, 1., 0.3]),
        );
        set_field(&mut fields, "m_Intensity", Field::Float(2.));
        let legacy = LightColor {
            linear_intensity: false,
            temperature: false,
        };
        let linear = LightColor {
            linear_intensity: true,
            temperature: false,
        };
        for (settings, linear_space, expected) in [
            (legacy, false, [0.5, 1., 2., 0.6]),
            (legacy, true, [0.21404114, 1., 4.594794, 0.6]),
            (linear, true, [0.10175218, 0.42808228, 2., 0.6]),
        ] {
            let actual = final_color(&fields, settings, linear_space).unwrap();
            for (v, target) in actual.into_iter().zip(expected) {
                assert!((v - target).abs() < 1e-5);
            }
        }
        set_field(&mut fields, "m_UseColorTemperature", Field::Bool(true));
        set_field(&mut fields, "m_ColorTemperature", Field::Float(3000.));
        let warm = LightColor {
            temperature: true,
            ..linear
        };
        let tinted = final_color(&fields, warm, true).unwrap();
        assert!(tinted[2] < 2.);
        assert_eq!(tinted[3], 0.6);
        set_field(&mut fields, "m_Intensity", Field::Float(0.));
        assert_eq!(final_color(&fields, warm, true).unwrap(), [0.; 4]);
        set_field(&mut fields, "m_Color", Field::Floats(vec![1.]));
        assert!(final_color(&fields, warm, true).is_err());
    }

    #[test]
    fn sparse_light_fields_preserve_type_and_radius_edits() {
        let mut lamp = Component {
            go: 1,
            enabled: true,
            file: Some(0),
            fields: Fields::default(),
        };
        assert!(render_fields(&lamp).is_err());
        set_field(&mut lamp.fields, "m_Type", Field::Int(0));
        assert_eq!(kind(render_fields(&lamp).unwrap()), Some(0));
        lamp.file = None;
        lamp.fields = Fields::default();
        let mut fields = render_fields(&lamp).unwrap().clone();
        assert_eq!(kind(&fields), Some(2));
        assert_eq!(range(&fields), Some(10.));
        for ty in 0..=3 {
            set_field(&mut fields, "m_Type", Field::Int(ty));
            assert_eq!(kind(&fields), Some(ty as i32));
        }
        for r in [0., 3.25] {
            set_field(&mut fields, "m_Range", Field::Float(r));
            assert_eq!(range(&fields), Some(r as f32));
        }
        set_field(&mut fields, "m_Type", Field::Float(2.));
        set_field(&mut fields, "m_Range", Field::Float(f64::NAN));
        assert_eq!(kind(&fields), None);
        assert_eq!(range(&fields), None);
    }

    fn installed_lamp() -> anyhow::Result<(Runtime, usize, Shared, i32, i32)> {
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["mscorlib.dll", "netstandard.dll"] {
            if dir.join(name).is_file() {
                vm.load_assembly(&std::fs::read(dir.join(name))?)?;
            }
        }
        let module = if dir.join("UnityEngine.CoreModule.dll").is_file() {
            "UnityEngine.CoreModule.dll"
        } else {
            "UnityEngine.dll"
        };
        let module = vm.load_assembly(&std::fs::read(dir.join(module))?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [320, 180]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Lights", "Lights.unity", 0);
        e.world()?.active_scene = scene;
        let go = bind::core::create_game_object(&e, &mut vm, None, "Lamp", false)?;
        let class = "UnityEngine.Light";
        let ty = vm.find_type(module, class)?;
        let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
        Ok((vm, module, e, go, id))
    }

    #[test]
    #[ignore = "requires UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION with LightExtension.GetPixelLights"]
    fn installed_pixel_light_query_ignores_prefab_assets() -> anyhow::Result<()> {
        let (mut vm, module, e, go, id) = installed_lamp()?;
        bind::props::update_fields(&e, id, |f| {
            set_field(f, "m_Type", Field::Int(2));
            set_field(f, "m_Range", Field::Float(3.));
        })?;
        let query = |vm: &mut Runtime, x: f32| -> anyhow::Result<Vec<Value>> {
            let method =
                vm.find_method(module, "UnityEngine.LightExtension", "GetPixelLights", 2)?;
            let point = e.layouts.new_vec3(vm, Vec3::X * x)?;
            let result = vm.invoke(method, &[point, Value::F32(0.5)])?.unwrap();
            Ok(vm.array_values(&result)?)
        };
        let scene = e.world()?.go(go)?.scene;
        assert_eq!(query(&mut vm, 3.5)?, [e.world()?.wrapper(id)?]);
        assert!(query(&mut vm, 3.51)?.is_empty());
        e.world()?.go_mut(go)?.scene = crate::native::loader::ASSET_SCENE;
        assert!(query(&mut vm, 0.)?.is_empty());
        e.world()?.go_mut(go)?.scene = scene;
        assert_eq!(query(&mut vm, 0.)?, [e.world()?.wrapper(id)?]);
        Ok(())
    }

    #[test]
    #[ignore = "requires UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION with Light.GetLights"]
    fn installed_light_query_matches_camera_and_per_receiver_filter() -> anyhow::Result<()> {
        use super::super::{gather, visible};
        let (mut vm, module, e, go, id) = installed_lamp()?;
        let scene = e.world()?.go(go)?.scene;
        let class = "UnityEngine.Light";
        let obj = e.world()?.wrapper(id)?;
        let set = |vm: &mut Runtime, name: &str, v| -> anyhow::Result<()> {
            let m = vm.find_method(module, class, name, 1)?;
            vm.invoke(m, &[obj.clone(), v])?;
            Ok(())
        };
        let query = |vm: &mut Runtime, ty, layer| -> anyhow::Result<Vec<i32>> {
            let m = vm.find_method(module, class, "GetLights", 2)?;
            let a = vm.invoke(m, &[Value::I32(ty), Value::I32(layer)])?.unwrap();
            let mut ids = vec![];
            for light in vm.array_values(&a)? {
                ids.push(e.world()?.id(&light)?);
            }
            Ok(ids)
        };
        set(&mut vm, "set_range", Value::F32(3.25))?;
        set(&mut vm, "set_cullingMask", Value::I32(i32::MIN))?;
        for owner in [0, 31] {
            e.world()?.go_mut(go)?.layer = owner;
            assert_eq!(visible(&e, LIGHT, 1 << 31)?, [id]);
            assert!(visible(&e, LIGHT, 1)?.is_empty());
            assert_eq!(query(&mut vm, 2, 31)?, [id]);
            assert!(query(&mut vm, 2, 0)?.is_empty());
        }
        let color = e.layouts.new_color(&mut vm, [0.25, 0.5, 1., 0.3])?;
        set(&mut vm, "set_color", color)?;
        set(&mut vm, "set_intensity", Value::F32(2.))?;
        let planes = bind::culling::frustum_planes(Mat4::IDENTITY);
        for (ty, space, linear, red) in [
            (2, 0, false, 0.5),
            (1, 1, false, 0.21404114),
            (0, 1, true, 0.10175218),
        ] {
            set(&mut vm, "set_type", Value::I32(ty))?;
            assert_eq!(query(&mut vm, ty, 31)?, [id]);
            assert!(query(&mut vm, (ty + 1) % 3, 31)?.is_empty());
            e.settings()?.quality.color_space = space;
            bind::auto::store(
                &e,
                "UnityEngine.Rendering.GraphicsSettings",
                None,
                "m_LightsUseLinearIntensity",
                Field::Bool(linear),
            )?;
            let (rows, _, _) = gather(&e, &mut vm, &planes, Mat4::IDENTITY, 1 << 31, 4)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, id);
            assert!((rows[0].color[0] - red).abs() < 1e-5);
            assert_eq!(rows[0].color[3], 0.6);
            let light = &rows[0].light;
            assert_eq!(light.kind, ty);
            assert_eq!(light.range, 3.25);
            let reaches = |z: f32, layer| light.affects(Vec3::Z * z, Vec3::splat(0.25), layer);
            assert!(!reaches(1., 0));
            assert!(reaches(3.5, 31));
            assert_eq!(reaches(3.51, 31), ty == 1);
            assert_eq!(reaches(-1., 31), ty != 0);
        }
        e.world()?.go_mut(go)?.scene = crate::native::loader::ASSET_SCENE;
        assert!(query(&mut vm, 0, 31)?.is_empty());
        assert!(visible(&e, LIGHT, u32::MAX)?.is_empty());
        e.world()?.go_mut(go)?.scene = scene;
        e.world()?.go_mut(go)?.active_self = false;
        assert!(query(&mut vm, 0, 31)?.is_empty());
        assert!(visible(&e, LIGHT, u32::MAX)?.is_empty());
        Ok(())
    }
}
