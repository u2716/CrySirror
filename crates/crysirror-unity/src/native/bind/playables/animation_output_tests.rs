// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{env, fs, path::PathBuf, process::Command};

#[test]
#[ignore = "original AnimationModule, mcs, UNITY_FRAMEWORK_* and isolated UNITY_QA_STATE"]
fn installed_animation_output_order_and_stream_source() -> anyhow::Result<()> {
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let target = match env::var("UNITY_FRAMEWORK_TARGET")?.as_str() {
        "win64" => 19,
        "linux64" => 24,
        other => anyhow::bail!("unexpected target {other}"),
    };
    let mut vm = Runtime::with_game_config(Default::default());
    for dep in ["Unity.Scripting", "UnityEngine.SharedInternalsModule", "UnityEngine.ScriptingModule",
                "UnityEngine.ManagedKernelModule", "UnityEngine.BurstModule", "UnityEngine.CoreModule"] {
        let dll = dir.join(format!("{dep}.dll"));
        if dll.is_file() { vm.load_assembly(&fs::read(dll)?)?; }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
    crate::burst::install(&mut vm);
    let e = session::empty_engine_for_target(&version, [64, 64], Some(target));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Outputs", "Outputs.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
    let ty = vm.find_type(asm, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let wrapper = e.world()?.wrapper(animator)?;
    let scratch = PathBuf::from(env::var("UNITY_QA_STATE")?).join(format!("outputs-{}", std::process::id()));
    fs::create_dir_all(&scratch)?;
    fs::write(scratch.join("Outputs.cs"), r#"
using UnityEngine;
using UnityEngine.Animations;
using UnityEngine.Playables;
#if EXTENSIONS
using UnityEngine.Experimental.Animations;
#endif
public struct Probe : IAnimationJob {
    public TransformStreamHandle bone;
    public int assign;
    public void ProcessRootMotion(AnimationStream s) {}
    public void ProcessAnimation(AnimationStream s) {
        var p = bone.GetLocalPosition(s);
        p.x = assign == 0 ? p.x + 2 : assign == 1 ? 7 : 9;
        bone.SetLocalPosition(s, p);
    }
    public static int Run(Animator a) {
        var g = PlayableGraph.Create("outputs");
        var t = a.transform;
        var h = a.BindStreamTransform(t);
        var increment = AnimationPlayableOutput.Create(g, "increment", a);
        var assign = AnimationPlayableOutput.Create(g, "assign", a);
        increment.SetSourcePlayable(AnimationScriptPlayable.Create(g, new Probe { bone = h }, 0));
        assign.SetSourcePlayable(AnimationScriptPlayable.Create(g, new Probe { bone = h, assign = 1 }, 0));
        increment.SetSortingOrder(50000);
        assign.SetSortingOrder(10);
        increment.SetAnimationStreamSource(AnimationStreamSource.PreviousInputs);
        if (increment.GetSortingOrder() != 50000 ||
            increment.GetAnimationStreamSource() != AnimationStreamSource.PreviousInputs) return -1;
        g.Evaluate(0.125f);
        if (!a.hasBoundPlayables) return -3;
        int x = (int)t.localPosition.x;
        increment.SetAnimationStreamSource(AnimationStreamSource.DefaultValues);
        g.Evaluate(0.125f);
        int y = (int)t.localPosition.x;
        increment.SetSortingOrder(1);
        g.Evaluate(0.125f);
        int z = (int)t.localPosition.x;
        increment.SetTarget(null);
        if (!a.hasBoundPlayables) return -4;
        assign.SetTarget(null);
        if (a.hasBoundPlayables) return -5;
        assign.SetTarget(a);
        g.Destroy();
        if (a.hasBoundPlayables) return -6;
        return 100*x + 10*y + z;
    }
    public static int Masked(Animator a) {
        var g = PlayableGraph.Create("mask");
        var t = a.transform;
        var h = a.BindStreamTransform(t);
        var output = AnimationPlayableOutput.Create(g, "result", a);
        var mixer = AnimationLayerMixerPlayable.Create(g, 2);
        output.SetSourcePlayable(mixer);
        var lower = AnimationScriptPlayable.Create(g, new Probe { bone = h, assign = 1 }, 0);
        var upper = AnimationScriptPlayable.Create(g, new Probe { bone = h, assign = 2 }, 0);
        if (!g.Connect(lower, 0, mixer, 0) || !g.Connect(upper, 0, mixer, 1)) return -2;
        mixer.SetInputWeight(0, 1f);
        mixer.SetInputWeight(1, 1f);
        var mask = new AvatarMask();
        mask.transformCount = 1;
        mask.SetTransformPath(0, "");
        mask.SetTransformActive(0, false);
        mixer.SetLayerMaskFromAvatarMask(1, mask);
        g.Evaluate(0.125f);
        int x = (int)t.localPosition.x;
        mask.SetTransformActive(0, true);
        g.Evaluate(0.125f);
        int y = (int)t.localPosition.x;
        mixer.SetLayerMaskFromAvatarMask(1, mask);
        g.Evaluate(0.125f);
        int z = (int)t.localPosition.x;
        mixer.SetInputWeight(1, 0f);
        g.Evaluate(0.125f);
        int r = (int)t.localPosition.x;
        g.Destroy();
        return 1000*x + 100*y + 10*z + r;
    }
}
"#)?;
    let mut mcs = Command::new("mcs");
    mcs.current_dir(&scratch).args(["-target:library", "-r:Facades/netstandard", "-out:Outputs.dll", "Outputs.cs"]);
    for name in ["UnityEngine.CoreModule.dll", "UnityEngine.AnimationModule.dll"] {
        mcs.arg(format!("-r:{}", dir.join(name).display()));
    }
    if vm.find_type(asm, "UnityEngine.Experimental.Animations.AnimationStreamSource").is_ok() {
        mcs.arg("-define:EXTENSIONS");
    }
    let built = mcs.output()?;
    anyhow::ensure!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let probe = vm.load_assembly(&fs::read(scratch.join("Outputs.dll"))?)?;
    fs::remove_file(scratch.join("Outputs.cs"))?;
    fs::remove_file(scratch.join("Outputs.dll"))?;
    fs::remove_dir(scratch)?;
    let result = vm.invoke_static(probe, "Probe", "Run", std::slice::from_ref(&wrapper))?.unwrap();
    assert_eq!(result.as_i32()?, 927);
    let masked = vm.invoke_static(probe, "Probe", "Masked", &[wrapper])?.unwrap();
    assert_eq!(masked.as_i32()?, 7797);
    let world = e.world()?;
    assert_eq!(world.local_position(world.transform_of(go)?)?.x, 7.);
    Ok(())
}
