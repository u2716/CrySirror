// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use glam::{Quat, Vec2};
use std::{fs, path::PathBuf};

#[test]
fn asymmetric_padding_is_local_to_the_tilted_rect() {
    let world = Mat4::from_scale_rotation_translation(
        Vec3::new(-2., 3., 1.),
        Quat::from_rotation_y(0.8),
        Vec3::new(30., 20., 40.),
    );
    let hit = |x, y| {
        let pixel = world.transform_point3(Vec3::new(x, y, 0.)).truncate();
        ray_hits(
            world,
            [-10., -8., 20., 16.],
            pixel.extend(-100.),
            Vec3::Z,
            [1., 2., 3., 4.],
        )
    };
    assert!(hit(-8.5, -5.5));
    assert!(hit(6.5, 3.5));
    assert!(!hit(-9.5, 0.));
    assert!(!hit(7.5, 0.));
    assert!(!hit(0., -6.5));
    assert!(!hit(0., 4.5));
}

#[test]
fn ray_rejects_behind_parallel_and_collapsed_rects() {
    let hit = |m, direction| ray_hits(m, [-1., -1., 2., 2.], Vec3::Z, direction, [0.; 4]);
    assert!(hit(Mat4::IDENTITY, -Vec3::Z));
    assert!(hit(Mat4::from_scale(Vec3::new(1., 1., 0.)), -Vec3::Z));
    assert!(!hit(Mat4::IDENTITY, Vec3::Z));
    assert!(!hit(Mat4::IDENTITY, Vec3::X));
    assert!(!hit(Mat4::from_scale(Vec3::new(1., 0., 1.)), -Vec3::Z));
}

#[test]
#[ignore = "requires original UIModule with the four-argument RectangleContainsScreenPoint"]
fn managed_padding_overload_and_unpadded_forwarder() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let ui = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [320, 180], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Rects", "rects.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "rect", true)?;
    let rect = {
        let w = e.world()?;
        w.wrapper(w.transform_of(go)?)?
    };
    let point = e.layouts.new_vec2(&mut vm, Vec2::new(48., 0.))?;
    let mut args = vec![rect, point, Value::Null];
    let name = "RectangleContainsScreenPoint";
    assert_eq!(
        vm.invoke_static(ui, OWNER, name, &args)?,
        Some(Value::I32(1))
    );
    args.push(
        e.layouts
            .make(&mut vm, "UnityEngine.Vector4", &[0., 0., 4., 0.])?,
    );
    assert_eq!(
        vm.invoke_static(ui, OWNER, name, &args)?,
        Some(Value::I32(0))
    );
    Ok(())
}
