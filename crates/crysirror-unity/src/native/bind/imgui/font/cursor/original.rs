// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    managed::{Fields, Value as Field},
    native::{bind, session},
};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires original IMGUI with Internal_GetSelectedRenderedText and instance draw methods"]
fn original_style_selection_scroll_and_utf16_round_trip() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in ["SharedInternals", "Core", "TextRendering", "IMGUI"] {
        vm.load_assembly(&fs::read(
            dir.join(format!("UnityEngine.{module}Module.dll")),
        )?)?;
    }
    let e = session::empty_engine(&version, [120, 80]);
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, STYLE)?;
    let style = Value::Object(vm.new_object(&ty)?);
    let _style = vm.root(style.as_object()?)?;
    let invoke =
        |vm: &mut Runtime, name: &str, values: &[Value]| -> anyhow::Result<Option<Value>> {
            let method = vm.find_method(ty.assembly, STYLE, name, values.len())?;
            let mut args = vec![style.clone()];
            args.extend_from_slice(values);
            Ok(vm.invoke(method, &args)?)
        };
    invoke(&mut vm, ".ctor", &[])?;
    let font = e.managed_type(&vm, "UnityEngine.Font")?;
    let font = vm.new_object(&font)?;
    let glyph = |ch: char, width| {
        Field::Struct(Fields(vec![
            ("index".into(), Field::Int(ch as i64)),
            ("advance".into(), Field::Float(width)),
        ]))
    };
    let fields = Fields(vec![
        ("m_FontSize".into(), Field::Int(10)),
        ("m_LineSpacing".into(), Field::Float(12.)),
        ("m_Ascent".into(), Field::Float(8.)),
        ("m_ConvertCase".into(), Field::Int(0)),
        (
            "m_CharacterRects".into(),
            Field::Array(vec![glyph('i', 2.), glyph('𐐀', 8.), glyph('界', 7.)]),
        ),
    ]);
    bind::material::new_asset(&e, &mut vm, font, text::CLASS_FONT, "bitmap", fields)?;
    invoke(&mut vm, "set_font", &[Value::Object(font)])?;
    invoke(&mut vm, "set_fontSize", &[Value::I32(10)])?;
    invoke(&mut vm, "set_clipping", &[Value::I32(1)])?;
    for (name, x) in [("set_contentOffset", -4.), ("set_Internal_clipOffset", 4.)] {
        let offset = e.layouts.new_vec2(&mut vm, Vec2::new(x, 0.))?;
        invoke(&mut vm, name, &[offset])?;
    }
    let ct = e.managed_type(&vm, "UnityEngine.GUIContent")?;
    let content = vm.new_object(&ct)?;
    let _content = vm.root(content)?;
    let label = Value::Object(vm.string("i𐐀i\n界")?);
    vm.set_field(content, "m_Text", label)?;
    let content = Value::Object(content);
    let rect = e.layouts.new_rect(&mut vm, [10., 20., 16., 40.])?;
    for (index, x, y, expected) in [
        (1, 8., 20., 1),
        (2, 16., 20., 3),
        (3, 16., 20., 3),
        (4, 18., 20., 4),
        (5, 6., 32., 5),
        (6, 13., 32., 6),
    ] {
        let p = invoke(
            &mut vm,
            "GetCursorPixelPosition",
            &[rect.clone(), content.clone(), Value::I32(index)],
        )?
        .unwrap();
        assert_eq!(e.layouts.vec2(&mut vm, &p)?, Vec2::new(x, y));
        let result = invoke(
            &mut vm,
            "GetCursorStringIndex",
            &[rect.clone(), content.clone(), p],
        )?;
        assert_eq!(result, Some(Value::I32(expected)));
    }
    let cursor = e.layouts.new_color(&mut vm, [1., 0., 0., 1.])?;
    let selection = e.layouts.new_color(&mut vm, [0., 0., 1., 1.])?;
    {
        let mut state = gui(&e)?;
        state.in_gui = true;
        state.repaint = true;
    }
    invoke(
        &mut vm,
        "Internal_DrawWithTextSelection",
        &[
            rect.clone(),
            content.clone(),
            Value::I32(0),
            Value::I32(0),
            Value::I32(0),
            Value::I32(1),
            Value::I32(0),
            Value::I32(6),
            Value::I32(1),
            cursor,
            selection,
        ],
    )?;
    let bounds = || -> R<Vec<[f32;4]>> { Ok(gui(&e)?
        .draws
        .iter()
        .filter(|d| d.texture.is_none())
        .flat_map(|d| &d.polys)
        .map(|p| {
            let lo = p.iter().fold(Vec2::splat(f32::MAX), |a, v| a.min(v.p));
            let hi = p.iter().fold(Vec2::splat(f32::MIN), |a, v| a.max(v.p));
            [lo.x, 80. - hi.y, hi.x - lo.x, hi.y - lo.y]
        })
        .collect()) };
    assert_eq!(
        bounds()?,
        [
            [10., 20., 8., 12.],
            [10., 32., 3., 12.],
            [13., 32., 1., 12.]
        ]
    );
    invoke(&mut vm, "set_richText", &[Value::I32(1)])?;
    let label = Value::Object(vm.string("i<b>𐐀</b>界")?);
    vm.set_field(content.as_object()?, "m_Text", label)?;
    let copied = invoke(
        &mut vm,
        "Internal_GetSelectedRenderedText",
        &[rect.clone(), content.clone(), Value::I32(10), Value::I32(1)],
    )?
    .unwrap();
    assert_eq!(
        vm.string_value(&copied)?,
        "𐐀".encode_utf16().collect::<Vec<_>>()
    );
    let label = Value::Object(vm.string("i<a href=\"𐐀\">𐐀</a>\n<link=\"id\">界</link>")?);
    vm.set_field(content.as_object()?, "m_Text", label)?;
    let links = |vm: &mut Runtime| -> anyhow::Result<Vec<[f32; 4]>> {
        let array = invoke(
            vm,
            "Internal_GetHyperlinksRect",
            &[rect.clone(), content.clone()],
        )?
        .unwrap();
        Ok(vm
            .array_values(&array)?
            .iter()
            .map(|v| e.layouts.rect(vm, v))
            .collect::<R<Vec<_>>>()?)
    };
    // The left edge is scrolled past the clipping mask. Only drawing
    // clips it, TextEditor still receives its full local hit rectangle.
    assert_eq!(links(&mut vm)?, [[8., 20., 8., 12.], [6., 32., 7., 12.]]);
    invoke(&mut vm, "set_richText", &[Value::I32(0)])?;
    assert!(links(&mut vm)?.is_empty());
    // Draw the older split string/texture arguments. The view is four
    // pixels scrolled horizontally, with its left clipping edge at x=10.
    let tex = e.managed_type(&vm, "UnityEngine.Texture2D")?;
    let tex = Value::Object(vm.new_object(&tex)?);
    let _tex = vm.root(tex.as_object()?)?;
    let image = bind::material::create_texture(&e, &mut vm, &tex, 4, 3, 4)?;
    let target = ptr(&mut vm, &style)?;
    let label = Value::Object(vm.string("𐐀i")?);
    let _label = vm.root(label.as_object()?)?;
    for (position, expected) in [
        (0, vec![[11., 20., 8., 12.], [19., 20., 1., 12.]]),
        (1, vec![[10., 24., 4., 12.], [14., 24., 1., 12.]]),
        (2, vec![]),
        (3, vec![[10., 20., 4., 12.], [14., 20., 1., 12.]]),
    ] {
        invoke(&mut vm, "set_imagePosition", &[Value::I32(position)])?;
        gui(&e)?.draws.clear();
        draw::draw_parts(
            &e, &mut vm, target, &label, Some(image),
            draw::StyleDraw {rect:[10.,20.,16.,40.], hover:false, active:false, on:false, focus:true},
            Some(draw::Selection {
                active:2, anchor:0, cursor_color:[1.,0.,0.,1.],
                highlight:[0.,0.,1.,1.], composition:false,
            }),
        )?;
        assert_eq!(bounds()?, expected, "imagePosition={position}");
    }
    let second = vm.new_object(&ct)?;
    let _second = vm.root(second)?;
    for (o, units) in [
        (content.as_object()?, vec![0, 0xd801]),
        (second, vec![0xdc00, 0]),
    ] {
        let label = Value::Object(vm.string_utf16(units)?);
        vm.set_field(o, "m_Text", label)?;
    }
    let concat = vm.find_method(ty.assembly, "UnityEngine.GUI", "Internal_Concatenate", 2)?;
    let joined = vm
        .invoke(concat, &[content, Value::Object(second)])?
        .unwrap();
    assert_eq!(vm.string_value(&joined)?, [0, 0xd801, 0xdc00, 0]);
    Ok(())
}
