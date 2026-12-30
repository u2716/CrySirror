// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::bind::text::element;
use crysirror_dotnet::clr::value::ManagedByRef;

// Run both the instance painter and the later static experimental painter
// through their actual CIL wrappers. Use a local test font, never game data.
#[test]
#[ignore = "requires original Managed, UNITY_FRAMEWORK_VERSION and UNITY_TEST_FONT"]
fn original_elements_paint_and_text() -> anyhow::Result<()> {
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.TextRenderingModule",
    ] {
        let path = dir.join(format!("{name}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let imgui = vm.load_assembly(&fs::read(dir.join("UnityEngine.IMGUIModule.dll"))?)?;
    let elements = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIElementsModule.dll"))?)?;
    let e = crate::native::session::empty_engine_for_target(&version, [640, 480], Some(19));
    crate::native::bind::install(&mut vm, &e);
    let immediate = vm
        .assembly(elements)?
        .type_def_by_name(element::PAINTER)
        .is_some();
    let (asm, owner, receiver) = if immediate {
        assert_eq!(element::painter(&vm, false), Some(11));
        (elements, element::PAINTER, None)
    } else {
        assert_eq!(element::painter(&vm, true), Some(12));
        let ty = vm.find_type(imgui, PAINTER)?;
        let obj = vm.new_object(&ty)?;
        let ctor = vm.find_method(imgui, PAINTER, ".ctor", 0)?;
        vm.invoke(ctor, &[Value::Object(obj)])?;
        assert_eq!(
            vm.get_field(obj, "m_Ptr")?,
            Value::NativeInt(LEGACY_PAINTER)
        );
        (imgui, PAINTER, Some(Value::Object(obj)))
    };
    let _root = receiver
        .as_ref()
        .map(|o| vm.root(o.as_object().unwrap()))
        .transpose()?;
    let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> R<Option<Value>> {
        let method = vm.find_method(asm, owner, name, args.len())?;
        let all = receiver
            .iter()
            .chain(args.iter())
            .cloned()
            .collect::<Vec<_>>();
        vm.invoke(method, &all)
    };
    let rect = e.layouts.new_rect(&mut vm, [10., 15., 60., 50.])?;
    let color = e.layouts.new_color(&mut vm, [1., 0.5, 0., 0.5])?;
    let zero = e.layouts.make(&mut vm, "UnityEngine.Vector4", &[0.; 4])?;
    let radius = e.layouts.make(&mut vm, "UnityEngine.Vector4", &[5.; 4])?;
    let args = [rect.clone(), color.clone(), zero.clone(), radius];
    gui(&e)?.in_gui = true;
    if immediate {
        gui(&e)?.repaint = false;
        call(&mut vm, "DrawRect", &args)?;
        assert!(gui(&e)?.draws.is_empty());
    }
    gui(&e)?.repaint = true;
    call(
        &mut vm,
        if immediate {
            "DrawRect"
        } else {
            "DrawRect_Internal"
        },
        &args,
    )?;
    assert!(gui(&e)?.draws[0].polys[0].len() > 4);
    let tex = vm.new_object(&e.managed_type(&vm, "UnityEngine.Texture2D")?)?;
    let image = Value::Object(tex);
    let id = crate::native::bind::material::create_texture(&e, &mut vm, &image, 32, 32, 4)?;
    let uv = e.layouts.new_rect(&mut vm, [0., 0., 1., 1.])?;
    call(
        &mut vm,
        if immediate {
            "DrawTexture"
        } else {
            "DrawTexture_Internal"
        },
        &[
            rect.clone(),
            image,
            uv,
            color.clone(),
            zero.clone(),
            zero,
            Value::I32(2),
            Value::I32(7),
            Value::I32(9),
            Value::I32(4),
            Value::I32(1),
        ],
    )?;
    {
        let g = gui(&e)?;
        let texture = &g.draws[1];
        assert_eq!(texture.texture, Some(id));
        assert_eq!(texture.polys.len(), 9);
        assert!(
            texture
                .polys
                .iter()
                .flatten()
                .all(|v| v.color.to_array() == [0.5, 0.25, 0., 0.5])
        );
    }
    let face = fs::read(env::var("UNITY_TEST_FONT")?)?;
    let ft = vm.new_object(&e.managed_type(&vm, "UnityEngine.Font")?)?;
    let fields = crate::managed::Fields(vec![
        ("m_FontSize".into(), crate::managed::Value::Float(18.)),
        ("m_FontData".into(), crate::managed::Value::Bytes(face)),
    ]);
    crate::native::bind::material::new_asset(
        &e,
        &mut vm,
        ft,
        text::CLASS_FONT,
        "QA letters",
        fields,
    )?;
    let font = Value::Object(ft);
    let label = Value::Object(vm.string("AB")?);
    call(
        &mut vm,
        if immediate {
            "DrawText"
        } else {
            "DrawText_Internal"
        },
        &[
            rect.clone(),
            label.clone(),
            font.clone(),
            Value::I32(18),
            Value::I32(0),
            color.clone(),
            Value::I32(0),
            Value::I32(0),
            Value::F32(0.),
            Value::I32(0),
            Value::I32(1),
        ],
    )?;
    {
        let g = gui(&e)?;
        assert_eq!(g.draws.len(), 3);
        let glyphs = &g.draws[2];
        assert!(glyphs.texture.is_some() && glyphs.texture != Some(id));
        assert!(glyphs.polys.iter().flatten().all(|v| v.p.is_finite()));
    }
    if !immediate {
        for metric in ["ComputeTextWidth_Internal", "ComputeTextHeight_Internal"] {
            let m = call(
                &mut vm,
                metric,
                &[
                    label.clone(),
                    Value::F32(60.),
                    Value::I32(0),
                    font.clone(),
                    Value::I32(18),
                    Value::I32(0),
                    Value::I32(0),
                    Value::I32(0),
                ],
            )?
            .unwrap();
            assert!(f32_arg(&m)? > 0.);
        }
        let cursor = call(
            &mut vm,
            "GetCursorPosition_Internal",
            &[
                label,
                font,
                Value::I32(18),
                Value::I32(0),
                Value::I32(0),
                Value::F32(0.),
                Value::I32(0),
                rect,
                Value::I32(2),
            ],
        )?
        .unwrap();
        let end = e.layouts.vec2(&mut vm, &cursor)?;
        assert!(end.is_finite() && end.x > 10.);
        return Ok(());
    }
    let ty = vm.find_type(
        elements,
        "UnityEngine.Experimental.UIElements.TextNativeSettings",
    )?;
    let blank = vm.default_value(&ty)?;
    let array = vm.new_array(ty, vec![blank])?;
    let slot = ManagedByRef::ArrayElement { array, index: 0 };
    let settings = Value::ByRef(slot.clone());
    crate::native::bind::extras::put_fields(
        &mut vm,
        &settings,
        &[
            ("text", label),
            ("font", font),
            ("size", Value::I32(18)),
            ("scaling", Value::F32(1.)),
            ("color", color),
        ],
    )?;
    let data = vm.read_byref(&slot)?;
    let metric = |vm: &mut Runtime, name: &str| -> R<f32> {
        f32_arg(
            &vm.invoke_static(elements, element::TEXT, name, std::slice::from_ref(&data))?
                .unwrap(),
        )
    };
    let width = metric(&mut vm, "DoComputeTextWidth")?;
    assert!(width > 0. && metric(&mut vm, "DoComputeTextHeight")? > 0.);
    let offset = vm
        .invoke_static(
            elements,
            element::TEXT,
            "DoGetOffset",
            &[data.clone(), rect.clone()],
        )?
        .unwrap();
    assert_eq!(e.layouts.vec2(&mut vm, &offset)?, Vec2::new(10., 15.));
    let cursor = vm
        .invoke_static(
            elements,
            element::TEXT,
            "DoGetCursorPosition",
            &[data.clone(), rect, Value::I32(2)],
        )?
        .unwrap();
    let end = e.layouts.vec2(&mut vm, &cursor)?;
    assert!(end.is_finite() && (end.x - 10. - width).abs() < 0.01);
    let int = vm.builtin("System.Int32");
    let array = vm.new_array(int, vec![Value::I32(0)])?;
    let count = ManagedByRef::ArrayElement { array, index: 0 };
    let get = |vm: &mut Runtime, ptr: usize| -> R<i32> {
        vm.invoke_static(
            elements,
            element::TEXT,
            "GetVertices",
            &[
                data.clone(),
                Value::NativeInt(ptr as isize),
                Value::I32(24),
                Value::ByRef(count.clone()),
            ],
        )?;
        vm.read_byref(&count)?.as_i32()
    };
    assert_eq!(get(&mut vm, 0)?, 8);
    let ptr = vm.allocate_domain_storage(8 * 24, 8)?;
    vm.write_native(ptr, &[0xcc; 8 * 24])?;
    vm.write_byref(&count, Value::I32(7))?;
    assert_eq!(get(&mut vm, ptr)?, 7);
    let bytes = vm.read_native(ptr, 8 * 24)?;
    assert_eq!(&bytes[7 * 24..], &[0xcc; 24]);
    for v in bytes[..7 * 24].chunks_exact(24) {
        assert_eq!(&v[12..16], &[255, 128, 0, 128]);
        assert!(
            [0, 4, 8, 16, 20]
                .iter()
                .all(|&i| f32::from_le_bytes(v[i..i + 4].try_into().unwrap()).is_finite())
        );
    }
    vm.release_domain_storage(ptr)?;
    Ok(())
}
