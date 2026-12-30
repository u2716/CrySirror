// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{env, fs, path::PathBuf};

fn installed() -> anyhow::Result<(Runtime, Shared)> {
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.UIElementsModule",
    ] {
        vm.load_assembly(&fs::read(dir.join(format!("{module}.dll")))?)?;
    }
    let e =
        session::empty_engine_for_target(&env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(19));
    bind::install(&mut vm, &e);
    Ok((vm, e))
}

#[test]
#[ignore = "2018.1 Win64 original UIElementsModule and UNITY_FRAMEWORK_DIR / VERSION"]
fn installed_css_layout_row_and_invalidation() -> anyhow::Result<()> {
    let (mut vm, e) = installed()?;
    const CSS: &str = "UnityEngine.CSSLayout.CSSNode";
    let ty = e.managed_type(&vm, CSS)?;
    let ctor = vm.find_method(ty.assembly, CSS, ".ctor", 0)?;
    let mut roots = Vec::new();
    let mut new_node = |vm: &mut Runtime| -> R<Value> {
        let obj = vm.new_object(&ty)?;
        roots.push(vm.root(obj)?);
        vm.invoke(ctor.clone(), &[Value::Object(obj)])?;
        Ok(Value::Object(obj))
    };
    let parent = new_node(&mut vm)?;
    let first = new_node(&mut vm)?;
    let fill = new_node(&mut vm)?;
    let call = |vm: &mut Runtime, this: &Value, name: &str, args: &[Value]| -> R<Option<Value>> {
        let m = vm.find_method(ty.assembly, CSS, name, args.len())?;
        let mut values = vec![this.clone()];
        values.extend_from_slice(args);
        vm.invoke(m, &values)
    };
    let read = |vm: &mut Runtime, this: &Value, name: &str| -> R<f32> {
        f32_arg(&call(vm, this, name, &[])?.unwrap())
    };
    assert!(read(&mut vm, &first, "get_Width")?.is_nan());
    call(&mut vm, &parent, "set_FlexDirection", &[Value::I32(2)])?;
    call(&mut vm, &parent, "set_Width", &[Value::F32(200.)])?;
    call(&mut vm, &parent, "set_Height", &[Value::F32(60.)])?;
    call(
        &mut vm,
        &parent,
        "SetPadding",
        &[Value::I32(6), Value::F32(10.)],
    )?;
    call(&mut vm, &first, "set_Width", &[Value::F32(40.)])?;
    call(&mut vm, &fill, "set_FlexGrow", &[Value::F32(1.)])?;
    call(&mut vm, &parent, "Insert", &[Value::I32(0), first.clone()])?;
    call(&mut vm, &parent, "Insert", &[Value::I32(1), fill.clone()])?;
    call(&mut vm, &parent, "CalculateLayout", &[])?;
    assert_eq!(read(&mut vm, &first, "get_LayoutX")?, 10.);
    assert_eq!(read(&mut vm, &fill, "get_LayoutX")?, 50.);
    assert_eq!(read(&mut vm, &fill, "get_LayoutWidth")?, 140.);
    assert_eq!(read(&mut vm, &fill, "get_LayoutHeight")?, 60.);
    call(&mut vm, &parent, "MarkLayoutSeen", &[])?;
    assert_eq!(
        call(&mut vm, &parent, "get_HasNewLayout", &[])?
            .unwrap()
            .as_i32()?,
        0
    );
    call(&mut vm, &first, "set_Width", &[Value::F32(80.)])?;
    assert_eq!(
        call(&mut vm, &parent, "get_IsDirty", &[])?
            .unwrap()
            .as_i32()?,
        1
    );
    call(&mut vm, &parent, "set_StyleDirection", &[Value::I32(2)])?;
    call(&mut vm, &parent, "CalculateLayout", &[])?;
    assert_eq!(read(&mut vm, &first, "get_LayoutX")?, 110.);
    assert_eq!(read(&mut vm, &fill, "get_LayoutX")?, 10.);
    assert_eq!(read(&mut vm, &fill, "get_LayoutWidth")?, 100.);
    assert_eq!(
        call(&mut vm, &parent, "get_HasNewLayout", &[])?
            .unwrap()
            .as_i32()?,
        1
    );
    let printed = call(&mut vm, &parent, "Print", &[])?.unwrap();
    assert!(String::from_utf16(&vm.string_value(&printed)?)?.contains("width: 200"));
    Ok(())
}

#[test]
#[ignore = "2018.1 Win64 original UIElementsModule and UNITY_FRAMEWORK_DIR / VERSION"]
fn installed_css_layout_context_and_rounding() -> anyhow::Result<()> {
    let (mut vm, e) = installed()?;
    let asm = e.managed_type(&vm, NATIVE)?.assembly;
    let mut call = |name: &str, args: &[Value]| vm.invoke_static(asm, NATIVE, name, args);
    let n = call("CSSNodeNew", &[])?.unwrap();
    let one = std::slice::from_ref(&n);
    let ctx = Value::NativeInt(0x1_0203_0405);
    call("CSSNodeSetContext", &[n.clone(), ctx.clone()])?;
    assert_eq!(call("CSSNodeGetContext", one)?, Some(ctx));
    call("CSSNodeStyleSetWidth", &[n.clone(), Value::F32(25.75)])?;
    call("CSSNodeStyleSetHeight", &[n.clone(), Value::F32(5.)])?;
    for (rounding, width) in [(0, 25.75), (1, 26.), (0, 25.75)] {
        call(
            "CSSLayoutSetExperimentalFeatureEnabled",
            &[Value::I32(0), Value::I32(rounding)],
        )?;
        call(
            "CSSNodeCalculateLayout",
            &[
                n.clone(),
                Value::F32(f32::NAN),
                Value::F32(f32::NAN),
                Value::I32(1),
            ],
        )?;
        assert_eq!(call("CSSNodeLayoutGetWidth", one)?, Some(Value::F32(width)));
        assert_eq!(
            call("CSSLayoutIsExperimentalFeatureEnabled", &[Value::I32(1)])?,
            Some(Value::I32(0))
        );
    }
    call("CSSNodeResetInternal", one)?;
    assert_eq!(call("CSSNodeGetContext", one)?, Some(Value::NativeInt(0)));
    assert!(f32_arg(&call("CSSNodeStyleGetWidth", one)?.unwrap())?.is_nan());
    call("CSSNodeFreeInternal", one)?;
    assert_eq!(call("CSSNodeGetInstanceCount", &[])?, Some(Value::I32(0)));
    Ok(())
}

#[test]
#[ignore = "2018.1 Win64 original UIElementsModule and UNITY_FRAMEWORK_DIR / VERSION"]
fn installed_css_layout_measured_leaf() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::{
        runtime::MethodKey,
        value::{DelegateTarget, ObjectData},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    };
    const NODE: &str = "UnityEngine.CSSLayout.CSSNode";
    const ELEMENT: &str = "UnityEngine.Experimental.UIElements.VisualElement";
    const MODE: &str = "UnityEngine.CSSLayout.CSSMeasureMode";
    let (mut vm, e) = installed()?;
    let node_ty = e.managed_type(&vm, NODE)?;
    let asm = node_ty.assembly;
    let obj = vm.new_object(&node_ty)?;
    let _root = vm.root(obj)?;
    let value = Value::Object(obj);
    let ctor = vm.find_method(asm, NODE, ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&value))?;
    // Supply just the application's intrinsic size. Keep CSSNode's delegate
    // wrapper, the weak callback table, MeasureInternal, CSSSize return
    // buffer and the layout traversal in the actual managed/native path.
    let width = Arc::new(AtomicI32::new(37));
    let requested = width.clone();
    vm.bind(
        MethodKey::new(
            ELEMENT,
            "Measure",
            &[NODE, "System.Single", MODE, "System.Single", MODE],
            false,
        ),
        move |_, a| {
            assert_eq!(a[1], Value::Object(obj));
            assert_eq!(a[3].as_i32()?, 0);
            assert_eq!(a[5].as_i32()?, 0);
            Ok(Some(Value::I64(
                (i64::from(requested.load(Ordering::Relaxed)) << 32) | 13,
            )))
        },
    );
    let ty = vm.find_type(asm, "UnityEngine.CSSLayout.MeasureFunction")?;
    let method = vm.find_method(asm, ELEMENT, "Measure", 5)?;
    let target = Value::Object(vm.new_object(&vm.find_type(asm, ELEMENT)?)?);
    let delegate = vm.heap.allocate(ObjectData::Delegate {
        ty,
        invocations: vec![DelegateTarget { method, target }],
    })?;
    let set = vm.find_method(asm, NODE, "SetMeasureFunction", 1)?;
    vm.invoke(set.clone(), &[value.clone(), Value::Object(delegate)])?;
    let call = |vm: &mut Runtime, name: &str| -> R<Option<Value>> {
        let m = vm.find_method(asm, NODE, name, 0)?;
        vm.invoke(m, std::slice::from_ref(&value))
    };
    vm.collect_garbage()?;
    for w in [37, 59] {
        width.store(w, Ordering::Relaxed);
        call(&mut vm, "MarkDirty")?;
        call(&mut vm, "CalculateLayout")?;
        assert_eq!(
            call(&mut vm, "get_LayoutWidth")?,
            Some(Value::F32(w as f32))
        );
        assert_eq!(call(&mut vm, "get_LayoutHeight")?, Some(Value::F32(13.)));
    }
    vm.invoke(set, &[value.clone(), Value::Null])?;
    call(&mut vm, "CalculateLayout")?;
    assert_eq!(call(&mut vm, "get_LayoutWidth")?, Some(Value::F32(0.)));
    Ok(())
}
