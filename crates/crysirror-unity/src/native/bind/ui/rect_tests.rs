// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "UNITY_MODULES_2019, UNITY_QA_STATE and mcs"]
fn installed_rect_changed_preserves_postorder_and_activation() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let scratch = PathBuf::from(std::env::var("UNITY_QA_STATE")?)
        .join(format!("rect-watch-{}", std::process::id()));
    fs::create_dir_all(&scratch)?;
    fs::write(scratch.join("RectWatch.cs"), r#"
using UnityEngine;
public sealed class RectWatch : MonoBehaviour {
    public int digit;
    static int order;
    void OnRectTransformDimensionsChange() { order = order * 10 + digit; }
    public static int Drain() { int n = order; order = 0; return n; }
}
"#)?;
    let core = dir.join("UnityEngine.CoreModule.dll");
    let built = std::process::Command::new("mcs")
        .current_dir(&scratch)
        .args(["-target:library", "-r:Facades/netstandard", "-out:RectWatch.dll", "RectWatch.cs"])
        .arg(format!("-r:{}", core.display()))
        .output()?;
    anyhow::ensure!(built.status.success(), "{} {}", String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr));
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&fs::read(dir.join("mscorlib.dll"))?)?;
    let engine = vm.load_assembly(&fs::read(core)?)?;
    vm.load_assembly(&fs::read(dir.join("UnityEngine.SharedInternalsModule.dll"))?)?;
    let probe = vm.load_assembly(&fs::read(scratch.join("RectWatch.dll"))?)?;
    fs::remove_file(scratch.join("RectWatch.cs"))?;
    fs::remove_file(scratch.join("RectWatch.dll"))?;
    fs::remove_dir(scratch)?;
    let e = session::empty_engine("2019.4.9f1", [640, 480]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Rects", "Rects.unity", 0);
    e.world()?.active_scene = scene;
    let ty = vm.find_type(probe, "RectWatch")?;
    let watch = |vm: &mut Runtime, go, digit| -> R<i32> {
        let id = bind::core::add_component(&e, vm, go, &ty)?;
        let wrapper = e.world()?.wrapper(id)?.as_object()?;
        vm.set_field(wrapper, "digit", Value::I32(digit))?;
        Ok(id)
    };
    let node = |vm: &mut Runtime, digit, parent, stretch| -> R<(i32, i32)> {
        let go = bind::core::create_game_object(&e, vm, None, "node", true)?;
        let tr = {
            let mut w = e.world()?;
            let tr = w.transform_of(go)?;
            w.set_parent(tr, parent, false)?;
            let rect = w.tr_mut(tr)?.rect.as_mut().unwrap();
            rect.anchor_min = Vec2::ZERO;
            rect.anchor_max = stretch;
            tr
        };
        watch(vm, go, digit)?;
        Ok((go, tr))
    };
    let (_, root) = node(&mut vm, 1, None, Vec2::ZERO)?;
    let (branch, row) = node(&mut vm, 2, Some(root), Vec2::X)?;
    let (_, leaf) = node(&mut vm, 3, Some(row), Vec2::X)?;
    node(&mut vm, 4, Some(root), Vec2::ZERO)?;
    node(&mut vm, 5, Some(root), Vec2::Y)?;
    node(&mut vm, 6, Some(root), Vec2::X)?;
    let (hidden, panel) = node(&mut vm, 7, Some(root), Vec2::ONE)?;
    node(&mut vm, 8, Some(panel), Vec2::ONE)?;
    bind::core::set_active(&e, &mut vm, hidden, false)?;
    // The dispatch list includes awoken scripts even if individually disabled.
    let disabled = watch(&mut vm, branch, 9)?;
    let enable = vm.find_method(engine, "UnityEngine.Behaviour", "set_enabled", 1)?;
    let receiver = e.world()?.wrapper(disabled)?;
    vm.invoke(enable, &[receiver, Value::I32(0)])?;
    let drain = |vm: &mut Runtime| -> anyhow::Result<i32> {
        Ok(vm.invoke_static(probe, "RectWatch", "Drain", &[])?.unwrap().as_i32()?)
    };
    let edit = |vm: &mut Runtime, tr, setter: &str, value| -> anyhow::Result<i32> {
        let method = vm.find_method(engine, "UnityEngine.RectTransform", setter, 1)?;
        let receiver = e.world()?.wrapper(tr)?;
        let arg = e.layouts.new_vec2(vm, value)?;
        vm.invoke(method, &[receiver, arg])?;
        drain(vm)
    };
    drain(&mut vm)?;
    let width = Vec2::new(200., 100.);
    assert_eq!(edit(&mut vm, root, "set_sizeDelta", width)?, 32961);
    assert_eq!(edit(&mut vm, root, "set_sizeDelta", width)?, 0);
    assert_eq!(edit(&mut vm, root, "set_sizeDelta", Vec2::splat(200.))?, 51);
    assert_eq!(edit(&mut vm, root, "set_pivot", Vec2::ZERO)?, 1);
    assert_eq!(edit(&mut vm, root, "set_anchoredPosition", Vec2::ONE)?, 0);
    // The edited root may itself have an inactive ancestor outside the traversal.
    bind::core::set_active(&e, &mut vm, branch, false)?;
    assert_eq!(edit(&mut vm, leaf, "set_sizeDelta", width)?, 0);
    bind::core::set_active(&e, &mut vm, branch, true)?;
    assert_eq!(edit(&mut vm, leaf, "set_sizeDelta", Vec2::ONE)?, 3);
    Ok(())
}
