// SPDX-License-Identifier: MPL-2.0
//! GUIStyle uses its explicit font, then the GUISkin default, then Arial.ttf.
use super::{Bags, Engine, R, Runtime, Shared, Value, on, ptr};
use crate::native::bind::{text, values::NativeValue};
use crate::native::{host, math::f32_arg};

mod cursor;
mod measure;
mod text_rect;
use cursor::draw_cursor;
pub(super) use cursor::draw_selection;

pub(super) fn install_split_content(vm: &mut Runtime, e: &Shared) {
    measure::install_split_content(vm, e);
    cursor::install_split_content(vm, e);
}

const STYLE: &str = "UnityEngine.GUIStyle";

fn property(bags: &Bags, style: isize, name: &str) -> Value {
    bags.values
        .get(&(style, name.to_owned()))
        .map_or(Value::Null, |(v, _)| v.clone())
}

// TextEditor.DrawCursor subtracts the scroll position from contentOffset
// and passes the opposite displacement separately to keep its mask fixed.
pub(super) fn clip_offset(e: &Engine, vm: &mut Runtime, style: isize) -> R<glam::Vec2> {
    let value = property(&*e.bags()?, style, "Internal_clipOffset");
    if value.is_null() {
        Ok(glam::Vec2::ZERO)
    } else {
        e.layouts.vec2(vm, &value)
    }
}

fn metrics(e: &Engine, vm: &mut Runtime, style: isize) -> R<(Value, i32, u8)> {
    let (mut font, size, flags) = {
        let bags = e.bags()?;
        let mut font = property(&bags, style, "font");
        if e.world()?.try_id(&font).is_none() {
            font = bags
                .default_font
                .as_ref()
                .map_or(Value::Null, |root| Value::Object(root.object()));
        }
        (
            font,
            property(&bags, style, "fontSize"),
            property(&bags, style, "fontStyle"),
        )
    };
    if e.world()?.try_id(&font).is_none() {
        font = text::builtin_font(e, vm)?;
    }
    let size = if size.is_null() { 0 } else { size.as_i32()? };
    let flags = if flags.is_null() {
        0
    } else {
        flags.as_i32()? as u8
    };
    Ok((font, size, flags))
}

/// The text of a GUIContent, or the plain string 2.x and 3.x pass instead.
pub(super) fn content_text(vm: &mut Runtime, content: &Value) -> R<Vec<u16>> {
    let Value::Object(o) = content else { return Ok(Vec::new()) };
    if let Ok(units) = vm.string_value(content) {
        return Ok(units);
    }
    let t = vm.get_field(*o, "m_Text")?;
    Ok(if t.is_null() { Vec::new() } else { vm.string_value(&t)? })
}
fn padding(e: &Engine, style: isize) -> R<[f32; 4]> {
    Ok(match e.bags()?.offsets.get(&(style, 2)).copied() {
        Some(offset) => match e.native_get(offset)? {
            NativeValue::Offset([l, r, t, b]) => [l as f32, r as f32, t as f32, b as f32],
            _ => [0.0; 4],
        },
        None => [0.0; 4],
    })
}
fn word_wrap(e: &Engine, style: isize) -> bool {
    e.bags().ok().is_some_and(|b| matches!(property(&b, style, "wordWrap"), Value::I32(v) if v != 0))
}

fn rich_text(e: &Engine, style: isize) -> R<bool> {
    let rich = property(&*e.bags()?, style, "richText");
    Ok(!rich.is_null() && rich.as_i32()? != 0)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    text_rect::install(vm, e);
    on(
        vm,
        e,
        STYLE,
        &["GetFontInternal", "GetFontInternalDuringLoadingThread"],
        0,
        false,
        |e, vm, a| {
            let style = ptr(vm, &a[0])?;
            Ok(Some(property(&*e.bags()?, style, "font")))
        },
    );
    on(vm, e, STYLE, &["SetFontInternal"], 1, false, |e, vm, a| {
        let style = ptr(vm, &a[0])?;
        let root = if let Value::Object(o) = a[1] {
            Some(vm.root(o)?)
        } else {
            None
        };
        e.bags()?
            .values
            .insert((style, "font".into()), (a[1].clone(), root));
        Ok(None)
    });
    on(vm, e, STYLE, &["GetDefaultFont"], 0, true, |e, _, _| {
        Ok(Some(e.bags()?.default_font.as_ref().map_or(Value::Null, |f| Value::Object(f.object()))))
    });
    on(vm, e, STYLE, &["SetDefaultFont"], 1, true, |e, vm, a| {
        e.bags()?.default_font = if let Value::Object(o) = a[0] {
            Some(vm.root(o)?)
        } else {
            None
        };
        Ok(None)
    });
    on(
        vm,
        e,
        STYLE,
        &["Internal_GetLineHeight"],
        1,
        true,
        |e, vm, a| {
            let (font, size, _) = metrics(e, vm, a[0].as_native_int()?)?;
            Ok(Some(Value::F32(text::style_line_height(
                e, vm, &font, size,
            )?)))
        },
    );
    for (argc, static_call) in [(3, true), (2, false)] {
        on(
            vm,
            e,
            STYLE,
            &["Internal_GetNumCharactersThatFitWithinWidth"],
            argc,
            static_call,
            move |e, vm, a| {
                let style = if static_call {
                    a[0].as_native_int()?
                } else {
                    ptr(vm, &a[0])?
                };
                let (font, size, flags) = metrics(e, vm, style)?;
                let mut width = f32_arg(&a[2])?;
                // get_padding in all three managed profiles selects offset index 2.
                if let Some(&offset) = e.bags()?.offsets.get(&(style, 2)) {
                    let NativeValue::Offset([left, right, _, _]) = e.native_get(offset)? else {
                        return Err(host("GUIStyle padding is not a RectOffset"));
                    };
                    width -= left.wrapping_add(right) as f32;
                }
                let units = if a[1].is_null() {
                    Vec::new()
                } else {
                    vm.string_value(&a[1])?
                };
                Ok(Some(Value::I32(text::fitting_units(
                    e, vm, &font, size, flags, &units, width,
                )?)))
            },
        );
    }
    measure::install(vm, e);
    cursor::install(vm, e);
    on(vm, e, STYLE, &["Internal_GetSelectedRenderedText_Injected"], 4, false, |e, vm, a| {
        let units = content_text(vm, &a[2])?;
        let (s, c) = (a[3].as_i32()?.max(0) as usize, a[4].as_i32()?.max(0) as usize);
        let style = ptr(vm, &a[0])?;
        let t = text::gui_units::selected_units(&units, s, c, rich_text(e, style)?);
        Ok(Some(Value::Object(vm.string_utf16(t)?)))
    });
    // The managed DrawCursor handles blinking by passing a transparent colour.
    for (name, legacy) in [("INTERNAL_CALL_Internal_DrawCursor", true), ("Internal_DrawCursor_Injected", false)] {
        on(vm, e, STYLE, &[name], if legacy { 5 } else { 4 }, legacy, move |e, vm, a| {
            let color = e.layouts.color(vm, &a[4])?;
            let style = if legacy { a[0].as_native_int()? } else { ptr(vm, &a[0])? };
            let rect = e.layouts.rect(vm, &a[1])?;
            draw_cursor(e, vm, style, rect, &a[2], a[3].as_i32()?.max(0) as usize, color)?;
            Ok(None)
        });
    }
}
