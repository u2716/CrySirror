// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use glam::Vec3;

const SCREEN: Rect = [0., 0., 120., 80.];

#[test]
fn nested_scroll_scissors_preserve_origins_and_pop_order() -> anyhow::Result<()> {
    let mut g = Gui::default();
    g.push_group(
        SCREEN,
        [10., 20., 80., 50.],
        Vec2::new(-4., -9.),
        Vec2::ZERO,
        false,
    );
    assert_eq!(g.visible(SCREEN), [4., 9., 80., 50.]);
    assert_eq!(g.physical(SCREEN), [10., 20., 80., 50.]);
    g.push_group(
        SCREEN,
        [-8., 14., 30., 70.],
        Vec2::new(-2., -1.),
        Vec2::ZERO,
        false,
    );
    assert_eq!(g.physical(SCREEN), [10., 25., 18., 45.]);
    assert_eq!(g.visible(SCREEN), [14., 1., 18., 45.]);
    assert_eq!(
        g.object_matrix().transform_point3(Vec3::ZERO),
        Vec3::new(-4., 24., 0.)
    );
    assert!(g.pop_group(true).is_err());
    assert_eq!(g.clips.len(), 2);
    g.pop_group(false)?;
    assert_eq!(g.visible(SCREEN), [4., 9., 80., 50.]);
    g.push_group(SCREEN, [100., 0., 8., 4.], Vec2::ZERO, Vec2::ZERO, false);
    assert_eq!(g.visible(SCREEN)[2], 0.);
    g.pop_group(false)?;
    g.pop_group(false)?;
    assert!(g.pop_group(false).is_err());
    assert_eq!(g.visible(SCREEN), SCREEN);
    Ok(())
}

#[test]
fn independent_render_and_input_bases_survive_nested_resets() -> anyhow::Result<()> {
    let mut g = Gui::default();
    let render = translate(Vec2::new(10., 20.));
    let input = translate(Vec2::new(50., 55.));
    g.push_parent(render, input, [1., 2., 80., 40.], true)?;
    assert_eq!(g.transforms[0].clip, input);
    assert_eq!(g.point_matrix(false), Mat4::IDENTITY);
    assert_eq!(g.point_matrix(true), input);
    assert_eq!(g.object_matrix(), render);
    g.push_group(
        SCREEN,
        [3., 7., 20., 20.],
        Vec2::new(-1., -2.),
        Vec2::new(1., 3.),
        true,
    );
    assert_eq!(g.object_matrix(), translate(Vec2::new(9., 17.)));
    assert_eq!(g.point_matrix(true), translate(Vec2::new(52., 60.)));
    g.push_group(SCREEN, [2., 4., 16., 9.], Vec2::ZERO, Vec2::ZERO, false);
    assert_eq!(g.object_matrix(), translate(Vec2::new(11., 21.)));
    let point = Vec3::new(4., 5., 0.);
    let m = g.point_matrix(true);
    assert_eq!(
        inverse(m)?.transform_point3(m.transform_point3(point)),
        point
    );
    g.pop_group(false)?;
    g.pop_group(false)?;
    g.pop_group(true)?;
    assert_eq!(g.object_matrix(), Mat4::IDENTITY);
    assert!(g.push_parent(Mat4::ZERO, input, SCREEN, false).is_err());
    assert!(g.clips.is_empty());
    Ok(())
}

#[test]
fn a_window_unwinds_unbalanced_child_groups() -> anyhow::Result<()> {
    let e = session::empty_engine("", [120, 80]);
    gui(&e)?.push_group(SCREEN, [4., 7., 90., 60.], Vec2::ZERO, Vec2::ZERO, false);
    let before = gui(&e)?.point_matrix(true);
    let depth = begin_window(&e, [15., 18., 45., 20.])?;
    assert_eq!(gui(&e)?.point_matrix(true), translate(Vec2::new(15., 18.)));
    gui(&e)?.push_group(SCREEN, [3., 4., 20., 8.], Vec2::ZERO, Vec2::ZERO, false);
    end_window(&e, depth)?;
    assert_eq!(gui(&e)?.point_matrix(true), before);
    assert_eq!(gui(&e)?.transforms.len(), 1);
    Ok(())
}

#[test]
#[ignore = "requires original Mono Core and IMGUI modules with GUIClip.UnclipToWindow"]
fn original_clip_and_window_methods_round_trip() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in ["SharedInternals", "Core", "TextRendering", "IMGUI"] {
        vm.load_assembly(&std::fs::read(
            dir.join(format!("UnityEngine.{module}Module.dll")),
        )?)?;
    }
    let e = session::empty_engine(&version, [120, 80]);
    bind::install(&mut vm, &e);
    let asm = e.managed_type(&vm, CLIP)?.assembly;
    let utility = "UnityEngine.GUIUtility";
    let offset =
        if let Ok(setter) = vm.find_method(asm, utility, "set_s_EditorScreenPointOffset", 1) {
            let pixel = e.layouts.new_vec2(&mut vm, Vec2::new(40., 50.))?;
            vm.invoke(setter, &[pixel])?;
            Vec2::new(40., 50.)
        } else {
            Vec2::ZERO
        };
    let matrix = e
        .layouts
        .new_mat4(&mut vm, Mat4::from_scale(Vec3::new(2., 4., 1.)))?;
    vm.invoke_static(asm, CLIP, "SetMatrix", &[matrix])?;
    let r = e.layouts.new_rect(&mut vm, [10., 8., 20., 15.])?;
    let scroll = e.layouts.new_vec2(&mut vm, Vec2::new(-3., -1.))?;
    let render = e.layouts.new_vec2(&mut vm, Vec2::ZERO)?;
    vm.invoke_static(
        asm,
        CLIP,
        "Internal_Push",
        &[r, scroll, render, Value::I32(0)],
    )?;
    let visible = vm
        .invoke_static(asm, CLIP, "get_visibleRect", &[])?
        .unwrap();
    assert_eq!(e.layouts.rect(&mut vm, &visible)?, [3., 1., 20., 15.]);
    let p = e.layouts.new_vec2(&mut vm, Vec2::new(4., 2.))?;
    let screen = vm
        .invoke_static(asm, utility, "GUIToScreenPoint", &[p])?
        .unwrap();
    assert_eq!(
        e.layouts.vec2(&mut vm, &screen)?,
        Vec2::new(22., 36.) + offset
    );
    let local = vm
        .invoke_static(asm, utility, "ScreenToGUIPoint", &[screen])?
        .unwrap();
    assert_eq!(e.layouts.vec2(&mut vm, &local)?, Vec2::new(4., 2.));
    let rect = e.layouts.new_rect(&mut vm, [4., 2., 8., 5.])?;
    let screen = vm
        .invoke_static(asm, utility, "GUIToScreenRect", &[rect])?
        .unwrap();
    let local = vm
        .invoke_static(asm, utility, "ScreenToGUIRect", &[screen])?
        .unwrap();
    assert_eq!(e.layouts.rect(&mut vm, &local)?, [4., 2., 8., 5.]);
    vm.invoke_static(asm, CLIP, "Internal_Pop", &[])?;
    assert_eq!(
        vm.invoke_static(asm, CLIP, "Internal_GetCount", &[])?,
        Some(Value::I32(0))
    );
    Ok(())
}
