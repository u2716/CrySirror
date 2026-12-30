// SPDX-License-Identifier: MPL-2.0
use super::{Context, Rig, Value};
use crate::{
    managed::{Fields, Value as Field},
    native::{bind::props, serial, world::Kind},
};

#[test]
#[ignore = "requires original UnityEngine.dll declaring Camera.allCameras"]
fn original_camera_enumeration_groups_live_targets_and_observes_depth_changes() -> anyhow::Result<()>
{
    use super::CAM;
    use crate::native::bind::{material, rendertexture};
    let mut r = Rig::open()?;
    let mut cameras = Vec::new();
    for depth in [-4., 8., 2., -7.] {
        let (go, _, _) = r.object("View")?;
        let camera = r.component(go, CAM)?;
        r.call(
            CAM,
            "set_depth",
            &["float"],
            &[camera.clone(), Value::F32(depth)],
        )?;
        cameras.push(camera);
    }
    let rt = r.vm.find_type(r.id, "UnityEngine.RenderTexture")?;
    let target = r.vm.new_object(&rt)?;
    material::new_asset(
        &r.e,
        &mut r.vm,
        target,
        rendertexture::CLASS_RENDER_TEXTURE,
        "Target",
        rendertexture::defaults(64, 32),
    )?;
    for i in [0, 3] {
        r.call(
            CAM,
            "set_targetTexture",
            &["RenderTexture"],
            &[cameras[i].clone(), Value::Object(target)],
        )?;
    }
    let ordered = |r: &mut Rig| -> anyhow::Result<Vec<Value>> {
        let result = r
            .call(CAM, "get_allCameras", &[], &[])?
            .context("camera list")?;
        Ok(r.vm.array_values(&result)?)
    };
    let expected = [2, 1, 3, 0].map(|i| cameras[i].clone());
    assert_eq!(ordered(&mut r)?, expected);
    if let Ok(get) = r.vm.find_method(r.id, CAM, "GetAllCameras", 1) {
        let ty = r.vm.find_type(r.id, CAM)?;
        let dest = Value::Object(r.vm.new_array(ty.clone(), vec![cameras[0].clone(); 5])?);
        assert_eq!(
            r.vm.invoke(get.clone(), std::slice::from_ref(&dest))?,
            Some(Value::I32(4))
        );
        let values = r.vm.array_values(&dest)?;
        assert_eq!(&values[..4], &expected);
        assert_eq!(values[4], Value::Null);
        let short = Value::Object(r.vm.new_array(ty, vec![cameras[0].clone(); 2])?);
        assert!(r.vm.invoke(get, std::slice::from_ref(&short)).is_err());
        assert_eq!(r.vm.array_values(&short)?, vec![cameras[0].clone(); 2]);
    }
    r.call(
        CAM,
        "set_targetTexture",
        &["RenderTexture"],
        &[cameras[0].clone(), Value::Null],
    )?;
    r.call(
        CAM,
        "set_depth",
        &["float"],
        &[cameras[1].clone(), Value::F32(-6.)],
    )?;
    assert_eq!(ordered(&mut r)?, [1, 0, 2, 3].map(|i| cameras[i].clone()));
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll declaring Camera.pixelRect and RenderTexture"]
fn original_camera_target_viewports_round_trip_between_pixels_and_world() -> anyhow::Result<()> {
    use super::CAM;
    use crate::native::bind::{camera, material, rendertexture};
    use crysirror_dotnet::clr::metadata::TypeSig;
    use glam::Vec3;
    let mut r = Rig::open()?;
    let (go, _, _) = r.object("Viewport")?;
    let cam = r.component(go, CAM)?;
    let id = r.e.world()?.id(&cam)?;
    let texture = r.vm.find_type(r.id, "UnityEngine.RenderTexture")?;
    for (width, height, pixel) in [
        (320, 160, [40., 40., 160., 40.]),
        (128, 256, [16., 64., 64., 64.]),
    ] {
        let target = r.vm.new_object(&texture)?;
        material::new_asset(
            &r.e,
            &mut r.vm,
            target,
            rendertexture::CLASS_RENDER_TEXTURE,
            "Target",
            rendertexture::defaults(width, height),
        )?;
        r.call(
            CAM,
            "set_targetTexture",
            &["RenderTexture"],
            &[cam.clone(), Value::Object(target)],
        )?;
        let rect = r.e.layouts.new_rect(&mut r.vm, pixel)?;
        r.call(CAM, "set_pixelRect", &["Rect"], &[cam.clone(), rect])?;
        let normalized = r.get(CAM, "rect", &cam)?;
        assert_eq!(
            r.e.layouts.rect(&mut r.vm, &normalized)?,
            [0.125, 0.25, 0.5, 0.25]
        );
        let rect = r.get(CAM, "pixelRect", &cam)?;
        assert_eq!(r.e.layouts.rect(&mut r.vm, &rect)?, pixel);
        for (name, n) in [("pixelWidth", pixel[2]), ("pixelHeight", pixel[3])] {
            let method = r.vm.find_method(r.id, CAM, &format!("get_{name}"), 0)?;
            let expected = match r
                .vm
                .assembly(r.id)?
                .method(method.token)?
                .signature
                .return_type
            {
                TypeSig::R4 => Value::F32(n),
                TypeSig::I4 => Value::I32(n as i32),
                _ => anyhow::bail!("unexpected Camera dimension type"),
            };
            assert_eq!(r.get(CAM, name, &cam)?, expected);
        }
        let point = Vec3::Z * 8.;
        let center = Vec3::new(pixel[0] + pixel[2] * 0.5, pixel[1] + pixel[3] * 0.5, 8.);
        let p = r.v3(point)?;
        let screen = r
            .call(CAM, "WorldToScreenPoint", &["Vector3"], &[cam.clone(), p])?
            .context("screen point")?;
        r.near(&screen, center, "viewport center")?;
        let world = r
            .call(
                CAM,
                "ScreenToWorldPoint",
                &["Vector3"],
                &[cam.clone(), screen],
            )?
            .context("world point")?;
        r.near(&world, point, "world round trip")?;
        let view = camera::view(&r.e, id)?;
        let offscreen = camera::view_on_render_texture(&r.e, id, [width as u32, height as u32])?;
        assert_eq!(offscreen.pixel, view.pixel);
        assert_eq!(offscreen.projection, view.projection);
        let (_, direction) = camera::screen_ray(&r.e, id, &view, center.truncate())?;
        assert!(direction.distance(Vec3::Z) < 1e-5);
    }
    r.call(
        CAM,
        "set_targetTexture",
        &["RenderTexture"],
        &[cam.clone(), Value::Null],
    )?;
    let rect = r.get(CAM, "pixelRect", &cam)?;
    assert_eq!(
        r.e.layouts.rect(&mut r.vm, &rect)?,
        [100., 150., 400., 150.]
    );
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll declaring TrailRenderer"]
fn original_trail_time_and_autodestruct_drive_world_samples() -> anyhow::Result<()> {
    use crate::native::{bind::lines, lifecycle};
    use glam::Vec3;
    const TR: &str = "UnityEngine.TrailRenderer";
    let mut r = Rig::open()?;
    let (go, _, _) = r.object("Emitter")?;
    let transform = r.e.world()?.transform_of(go)?;
    let trail = r.component(go, TR)?;
    let id = r.e.world()?.id(&trail)?;
    props::update_fields(&r.e, id, |fields| {
        props::set_field(fields, "m_MinVertexDistance", Field::Float(0.5));
    })?;
    r.call(TR, "set_time", &["float"], &[trail.clone(), Value::F32(1.)])?;
    r.call(
        TR,
        "set_autodestruct",
        &["bool"],
        &[trail.clone(), Value::I32(1)],
    )?;
    for (time, point) in [(0., Vec3::X), (0.5, Vec3::Y)] {
        r.e.clock.lock().unwrap().time = time;
        r.e.world()?.set_world_position(transform, point)?;
        lines::frame(&r.e)?;
    }
    assert_eq!(lines::positions(&r.e, id)?, [Vec3::X, Vec3::Y]);
    if r.declares(TR, "Clear", 0) {
        r.call(TR, "Clear", &[], std::slice::from_ref(&trail))?;
    } else {
        lines::store_positions(&r.e, id, &[])?;
    }
    assert!(!r.e.world()?.trail_history.contains_key(&id));
    assert!(lines::positions(&r.e, id)?.is_empty());
    r.e.clock.lock().unwrap().time = 0.75;
    lines::frame(&r.e)?;
    assert_eq!(lines::positions(&r.e, id)?, [Vec3::Y]);
    r.e.clock.lock().unwrap().time = 1.75;
    lines::frame(&r.e)?;
    assert!(r.e.schedule()?.destroy.contains(&(go, 1.75)));
    lifecycle::run_destroys(&r.e, &mut r.vm)?;
    let w = r.e.world()?;
    assert!(!w.objects.contains_key(&go));
    assert!(!w.trail_history.contains_key(&id));
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll with native LineRenderer.SetWidth and SetColors"]
fn original_line_renderer_calls_update_the_endpoint_layout() -> anyhow::Result<()> {
    const LR: &str = "UnityEngine.LineRenderer";
    let mut r = Rig::open()?;
    let (go, _, _) = r.object("Stroke")?;
    let line = r.component(go, LR)?;
    let id = r.e.world()?.id(&line)?;
    let start = r.e.layouts.new_color(&mut r.vm, [1., 0., 0., 0.])?;
    let end = r.e.layouts.new_color(&mut r.vm, [0., 0., 1., 1.])?;
    r.call(
        LR,
        "SetWidth",
        &["float", "float"],
        &[line.clone(), Value::F32(3.), Value::F32(0.5)],
    )?;
    r.call(LR, "SetColors", &["Color", "Color"], &[line, start, end])?;
    let (f, _) = props::component_fields(&r.e, id)?;
    let p = f.fields("m_Parameters").context("line endpoints")?;
    assert_eq!(p.float("startWidth"), Some(3.));
    assert_eq!(p.float("endWidth"), Some(0.5));
    assert_eq!(p.fields("m_StartColor").unwrap().int("rgba"), Some(0xff));
    assert_eq!(
        p.fields("m_EndColor").unwrap().int("rgba"),
        Some(0xffff0000)
    );
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll declaring QualityLevel and QualitySettings"]
fn original_quality_enum_and_increment_calls_apply_the_selected_profile() -> anyhow::Result<()> {
    const Q: &str = "UnityEngine.QualitySettings";
    let mut r = Rig::open()?;
    let row = |name: &str, lights, distance| {
        Field::Struct(Fields(vec![
            ("name".into(), Field::String(name.into())),
            ("pixelLightCount".into(), Field::Int(lights)),
            ("shadowDistance".into(), Field::Float(distance)),
        ]))
    };
    r.e.settings()?.quality.load_profiles(&Fields(vec![
        ("m_CurrentQuality".into(), Field::Int(1)),
        (
            "m_QualitySettings".into(),
            Field::Array(vec![row("low", 1, 12.5), row("high", 4, 50.)]),
        ),
    ]))?;
    let lights = r.declares(Q, "get_pixelLightCount", 0);
    assert_eq!(
        r.call(Q, "get_currentLevel", &[], &[])?,
        Some(Value::I32(1))
    );
    r.call(Q, "set_currentLevel", &["QualityLevel"], &[Value::I32(0)])?;
    if lights {
        assert_eq!(
            r.call(Q, "get_pixelLightCount", &[], &[])?,
            Some(Value::I32(1))
        );
        r.call(Q, "set_shadowDistance", &["float"], &[Value::F32(16.)])?;
        assert_eq!(
            r.e.settings()?.quality.active.float("shadowDistance"),
            Some(16.)
        );
    }
    for (method, index, distance) in [("IncreaseLevel", 1, 50.), ("DecreaseLevel", 0, 12.5)] {
        r.call(Q, method, &[], &[])?;
        assert_eq!(
            r.call(Q, "get_currentLevel", &[], &[])?,
            Some(Value::I32(index))
        );
        let (f, _) = crate::native::bind::auto::static_fields(&r.e, Q)?;
        assert_eq!(f.float("shadowDistance"), Some(distance));
    }
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll via UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION"]
fn original_environment_color_and_fog_accessors_reach_render_fields() -> anyhow::Result<()> {
    const RS: &str = "UnityEngine.RenderSettings";
    let mut r = Rig::open()?;
    for (prop, field, rgba) in [
        ("ambientLight", "m_AmbientSkyColor", [0.25, 0.5, 0.875, 1.]),
        ("fogColor", "m_FogColor", [0.125, 0.75, 0.5, 0.625]),
    ] {
        let color = r.e.layouts.new_color(&mut r.vm, rgba)?;
        r.call(RS, &format!("set_{prop}"), &["Color"], &[color])?;
        let got = r
            .call(RS, &format!("get_{prop}"), &[], &[])?
            .context("environment color")?;
        assert_eq!(r.e.layouts.color(&mut r.vm, &got)?, rgba);
        let (fields, _) = crate::native::bind::auto::static_fields(&r.e, RS)?;
        assert_eq!(fields.components(field), Some(rgba.to_vec()));
    }
    r.call(RS, "set_fog", &["bool"], &[Value::I32(1)])?;
    r.call(RS, "set_fogDensity", &["float"], &[Value::F32(0.125)])?;
    let (fields, _) = crate::native::bind::auto::static_fields(&r.e, RS)?;
    assert_eq!(fields.bool("m_Fog"), Some(true));
    assert_eq!(fields.float("m_FogDensity"), Some(0.125));
    if r.declares(RS, "get_ambientSkyColor", 0) {
        let sky = r
            .call(RS, "get_ambientSkyColor", &[], &[])?
            .context("sky color")?;
        assert_eq!(r.e.layouts.color(&mut r.vm, &sky)?, [0.25, 0.5, 0.875, 1.]);
    }
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll via UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION"]
fn original_texture_quality_calls_reach_the_active_profile() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    const TEXTURE: &str = "UnityEngine.Texture";
    for (limit, mode) in [(3, 2), (1, 0)] {
        r.call(
            TEXTURE,
            "set_masterTextureLimit",
            &["int"],
            &[Value::I32(limit)],
        )?;
        r.call(
            TEXTURE,
            "set_anisotropicFiltering",
            &["AnisotropicFiltering"],
            &[Value::I32(mode)],
        )?;
        assert_eq!(
            r.call(TEXTURE, "get_masterTextureLimit", &[], &[])?,
            Some(Value::I32(limit))
        );
        assert_eq!(
            r.call(TEXTURE, "get_anisotropicFiltering", &[], &[])?,
            Some(Value::I32(mode))
        );
        let settings = r.e.settings()?;
        let active = &settings.quality.active;
        assert_eq!(active.int("anisotropicTextures"), Some(i64::from(mode)));
    }
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll via UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION"]
fn original_layer_mask_conversion_and_projector_storage() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    const MASK: &str = "UnityEngine.LayerMask";
    let ty = r.vm.find_type(r.id, MASK)?;
    let bits = 0x8100_0185u32;
    let original = r
        .call(MASK, "op_Implicit", &["int"], &[Value::I32(bits as i32)])?
        .context("LayerMask conversion")?;
    let expected = r
        .call(MASK, "op_Implicit", &["LayerMask"], &[original])?
        .context("LayerMask bits")?
        .as_i32()?;
    let raw = Field::Int(i64::from(bits));
    for field in [
        raw.clone(),
        Field::Struct(Fields(vec![("m_Bits".into(), raw)])),
    ] {
        let mask = serial::convert(&r.e, &mut r.vm, &ty, &field, serial::Context::Instances, 0)?
            .context("restored LayerMask")?;
        assert_eq!(r.e.layouts.layer_mask_bits(&mut r.vm, &mask)?, expected);
        assert_eq!(
            r.call(MASK, "op_Implicit", &["LayerMask"], &[mask])?,
            Some(Value::I32(expected))
        );
    }

    const PROJECTOR: &str = "UnityEngine.Projector";
    let (go, _, _) = r.object("Projection")?;
    let projector = r.component(go, PROJECTOR)?;
    let id = r.e.world()?.id(&projector)?;
    props::update_fields(&r.e, id, |fields| {
        props::set_field(fields, "m_Orthographic", Field::Bool(true));
        props::set_field(fields, "m_OrthographicSize", Field::Float(2.75));
    })?;
    let (mode, size) = if r.declares(PROJECTOR, "get_isOrthoGraphic", 0) {
        ("isOrthoGraphic", "orthoGraphicSize")
    } else {
        ("orthographic", "orthographicSize")
    };
    assert_eq!(r.get(PROJECTOR, mode, &projector)?, Value::I32(1));
    assert_eq!(r.get(PROJECTOR, size, &projector)?, Value::F32(2.75));
    r.call(
        PROJECTOR,
        "set_ignoreLayers",
        &["int"],
        &[projector.clone(), Value::I32(bits as i32)],
    )?;
    assert_eq!(
        r.get(PROJECTOR, "ignoreLayers", &projector)?,
        Value::I32(bits as i32)
    );
    let (fields, _) = props::component_fields(&r.e, id)?;
    assert_eq!(
        props::field(&fields, "m_IgnoreLayers.m_Bits"),
        Some(&Field::Int(i64::from(bits)))
    );
    Ok(())
}

#[test]
#[ignore = "requires original desktop UnityEngine.dll declaring LODGroup"]
fn original_lod_assignment_updates_renderer_and_count() -> anyhow::Result<()> {
    const OWNER: &str = "UnityEngine.LODGroup";
    let mut r = Rig::open()?;
    let (go, _, _) = r.object("Levels")?;
    let group = r.component(go, OWNER)?;
    let id = r.e.world()?.id(&group)?;
    let renderer = r.component(go, "UnityEngine.MeshRenderer")?;
    let renderer_id = r.e.world()?.id(&renderer)?;
    let renderer_ty = r.vm.find_type(r.id, "UnityEngine.Renderer")?;
    let refs = r.vm.new_array(renderer_ty, vec![renderer, Value::Null])?;
    let ty = r.vm.find_type(r.id, "UnityEngine.LOD")?;
    let Value::Struct(mut row) = r.vm.default_value(&ty)? else {
        panic!()
    };
    let mut has_fade = false;
    for (field, value) in row.fields.iter_mut() {
        *value = match r
            .vm
            .assembly(field.assembly)?
            .field(field.token)?
            .name
            .as_str()
        {
            "screenRelativeTransitionHeight" => Value::F32(0.625),
            "fadeTransitionWidth" => {
                has_fade = true;
                Value::F32(0.25)
            }
            "renderers" => Value::Object(refs),
            name => anyhow::bail!("unexpected LOD field {name}"),
        };
    }
    let setter =
        r.vm.find_method(r.id, OWNER, "SetLODs", 1)
            .or_else(|_| r.vm.find_method(r.id, OWNER, "SetLODS", 1))?;
    let levels = r.vm.new_array(ty.clone(), vec![Value::Struct(row)])?;
    r.vm.invoke(setter.clone(), &[group.clone(), Value::Object(levels)])?;
    assert_eq!(r.get(OWNER, "lodCount", &group)?, Value::I32(1));
    let (fields, _) = props::component_fields(&r.e, id)?;
    assert_eq!(
        props::field(&fields, "m_LODs.0.screenRelativeHeight"),
        Some(&Field::Float(0.625))
    );
    assert_eq!(
        props::field(&fields, "m_LODs.0.fadeTransitionWidth").cloned(),
        has_fade.then_some(Field::Float(0.25))
    );
    assert_eq!(
        props::field(&fields, "m_LODs.0.renderers.0.renderer"),
        Some(&Field::PPtr(crate::PPtr {
            file_id: props::INSTANCE_FILE,
            path_id: i64::from(renderer_id),
        }))
    );
    assert_eq!(
        props::field(&fields, "m_LODs.0.renderers.1.renderer"),
        Some(&Field::PPtr(crate::PPtr::default()))
    );
    if r.declares(OWNER, "GetLODs", 0) {
        use crate::native::bind::extras::get_field;
        let array = r
            .call(OWNER, "GetLODs", &[], std::slice::from_ref(&group))?
            .context("LOD readback")?;
        let saved = r.vm.array_values(&array)?;
        assert_eq!(saved.len(), 1);
        assert_eq!(
            get_field(&r.vm, &saved[0], "screenRelativeTransitionHeight")?,
            Value::F32(0.625)
        );
        if has_fade {
            assert_eq!(
                get_field(&r.vm, &saved[0], "fadeTransitionWidth")?,
                Value::F32(0.25)
            );
        }
        let renderers = get_field(&r.vm, &saved[0], "renderers")?;
        assert_eq!(
            r.vm.array_values(&renderers)?,
            vec![r.e.world()?.wrapper(renderer_id)?, Value::Null]
        );
    }
    for enabled in [false, true] {
        let arg = Value::I32(i32::from(enabled));
        r.call(
            OWNER,
            "set_enabled",
            &["bool"],
            &[group.clone(), arg.clone()],
        )?;
        assert_eq!(r.get(OWNER, "enabled", &group)?, arg);
        let w = r.e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else {
            panic!()
        };
        assert_eq!(c.enabled, enabled);
        assert_eq!(c.fields.bool("m_Enabled"), Some(enabled));
    }
    let empty = r.vm.new_array(ty, Vec::new())?;
    r.vm.invoke(setter, &[group.clone(), Value::Object(empty)])?;
    assert_eq!(r.get(OWNER, "lodCount", &group)?, Value::I32(0));
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.dll with Camera.cullingMatrix"]
fn original_camera_projection_and_culling_resets_preserve_independent_overrides()
-> anyhow::Result<()> {
    use super::CAM;
    use glam::{Mat4, Vec3};

    let mut r = Rig::open()?;
    let (go, _, _) = r.object("Projection")?;
    let cam = r.component(go, CAM)?;
    let get = |r: &mut Rig, name: &str| -> anyhow::Result<Mat4> {
        let value = r.get(CAM, name, &cam)?;
        Ok(r.e.layouts.mat4(&mut r.vm, &value)?)
    };
    let set = |r: &mut Rig, name: &str, matrix: Mat4| -> anyhow::Result<()> {
        let value = r.e.layouts.new_mat4(&mut r.vm, matrix)?;
        r.call(
            CAM,
            &format!("set_{name}"),
            &["Matrix4x4"],
            &[cam.clone(), value],
        )?;
        Ok(())
    };
    let reset = |r: &mut Rig, name: &str| -> anyhow::Result<()> {
        r.call(CAM, name, &[], std::slice::from_ref(&cam))?;
        Ok(())
    };
    let original = get(&mut r, "projectionMatrix")?;
    let base = get(&mut r, "worldToCameraMatrix")?;
    let mut p = Mat4::perspective_rh_gl(0.9, 1.2, 0.25, 64.);
    p.z_axis.x = 0.125;
    p.z_axis.z = -1.;
    p.w_axis.z = -0.5;
    let w = base * Mat4::from_translation(Vec3::new(-2., 1., -3.));
    set(&mut r, "projectionMatrix", p)?;
    set(&mut r, "worldToCameraMatrix", w)?;
    assert_eq!(get(&mut r, "projectionMatrix")?, p);
    assert_eq!(get(&mut r, "cameraToWorldMatrix")?, w.inverse());
    assert_eq!(get(&mut r, "cullingMatrix")?, p * w);
    let point = Vec3::new(3., -0.5, 7.);
    let input = r.v3(point)?;
    let screen = r
        .call(
            CAM,
            "WorldToScreenPoint",
            &["Vector3"],
            &[cam.clone(), input],
        )?
        .context("projected point")?;
    let world = r
        .call(
            CAM,
            "ScreenToWorldPoint",
            &["Vector3"],
            &[cam.clone(), screen],
        )?
        .context("unprojected point")?;
    r.near(&world, point, "infinite far plane")?;
    let clip = Mat4::from_translation(Vec3::Y) * p * w;
    set(&mut r, "cullingMatrix", clip)?;
    reset(&mut r, "ResetProjectionMatrix")?;
    assert_eq!(get(&mut r, "projectionMatrix")?, original);
    assert_eq!(get(&mut r, "worldToCameraMatrix")?, w);
    assert_eq!(get(&mut r, "cullingMatrix")?, clip);
    reset(&mut r, "ResetCullingMatrix")?;
    assert_eq!(get(&mut r, "cullingMatrix")?, original * w);
    reset(&mut r, "ResetWorldToCameraMatrix")?;
    assert_eq!(get(&mut r, "cullingMatrix")?, original * base);
    Ok(())
}
