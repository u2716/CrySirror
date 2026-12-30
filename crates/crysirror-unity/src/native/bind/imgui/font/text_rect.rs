// SPDX-License-Identifier: MPL-2.0
//! IMGUI text rectangle (Linux 6000.7: Internal_GetTextRectOffset and
//! layout helper 0x19f3c00). This is the offset *before* glyph alignment.
use super::{Engine, R, Runtime, STYLE, Shared, measure::Icon, on, padding, property, ptr};
use glam::Vec2;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    origin: Vec2,
    size: Vec2,
    offset: Vec2,
    image: Vec2,
    text: Vec2,
    spacing: f32,
    position: i32,
    alignment: i32,
}

pub(in super::super) struct DrawRects {
    pub image: Option<[f32; 4]>,
    pub text: Option<[f32; 4]>,
}

impl Layout {
    pub(super) fn read(
        e: &Engine,
        vm: &mut Runtime,
        style: isize,
        [x, y, w, h]: [f32; 4],
        [l, r, t, b]: [f32; 4],
        Icon {
            position,
            image,
            spacing,
        }: Icon,
        text: Vec2,
    ) -> R<Self> {
        let (alignment, offset) = {
            let bags = e.bags()?;
            (
                property(&bags, style, "alignment").as_i32().unwrap_or(0),
                property(&bags, style, "contentOffset"),
            )
        };
        let offset = if offset.is_null() {
            Vec2::ZERO
        } else {
            e.layouts.vec2(vm, &offset)?
        };
        // Align both edges separately in the player's single-pixel GUI space.
        let origin = Vec2::new(x + l, y + t).round();
        let size = Vec2::new(x + w - r, y + h - b).round() - origin;
        Ok(Self {
            origin,
            size,
            offset,
            image,
            text,
            spacing,
            position,
            alignment,
        })
    }

    pub(super) fn clip_rect(self, clip_offset: Vec2) -> [f32; 4] {
        let pos = self.origin + self.offset + clip_offset;
        [pos.x, pos.y, self.size.x.max(0.), self.size.y.max(0.)]
    }

    // ImageAbove already aligns the combined stack vertically. ImageLeft
    // takes its share of the horizontal space before the line is aligned.
    pub(super) fn line_origin(self, width: f32) -> Vec2 {
        let origin = self.text_origin();
        let reserved = origin.x - (self.origin.x + self.offset.x);
        // The glyph generator floors centered axis offsets.
        let align = |axis, room: f32| match axis {
            1 => (room * 0.5).floor(),
            2 => room,
            _ => 0.,
        };
        let x = align(self.alignment % 3, (self.size.x - reserved).max(0.) - width);
        let y = if self.position == 1 {
            0.
        } else {
            align(self.alignment / 3, self.size.y.max(0.) - self.text.y)
        };
        origin + Vec2::new(x, y)
    }

    fn fit_icon(self) -> (Vec2, f32) {
        let Self { size, image, text, spacing, position, .. } = self;
        let axis = usize::from(position == 1);
        let gap = if image[axis] == 0. || text[axis] == 0. {
            0.
        } else {
            spacing
        };
        let mut room = size;
        room[axis] -= text[axis] + gap;
        let icon = if image.x > 0. && image.y > 0. {
            let scale = (room / image).min_element().clamp(0., 1.);
            (image * scale + Vec2::splat(0.5)).floor()
        } else {
            Vec2::ZERO
        };
        (icon, gap)
    }

    fn text_origin(self) -> Vec2 {
        let Self {origin, size, offset, image, text, position, alignment, ..} = self;
        let start = origin + offset;
        let above = position == 1;
        if position == 2 || !(0..=3).contains(&position) {
            return Vec2::ZERO;
        }
        if position == 3 || (!above && image.x <= 0.) {
            return start;
        }
        let (icon, gap) = self.fit_icon();
        if above {
            let pivot = match alignment {
                3..=5 => 0.5,
                6..=8 => 1.,
                _ => 0.,
            };
            let height = icon.y + gap + text.y;
            Vec2::new(
                start.x,
                origin.y + (size.y - height) * pivot + offset.y + icon.y + gap,
            )
        } else {
            start + Vec2::X * (icon.x + gap)
        }
    }

    pub(super) fn draw_rects(mut self, has_text: bool) -> DrawRects {
        let only = self.position == 2 || !has_text;
        if only {
            self.text = Vec2::ZERO;
        }
        let start = self.origin + self.offset;
        let (icon, gap) = self.fit_icon();
        let origin = self.text_origin();
        let image = (self.position != 3 && icon.min_element() > 0.).then(|| {
            let center = start + (self.size - icon) * 0.5;
            let pos = if only {
                center
            } else if self.position == 1 {
                Vec2::new(center.x, origin.y - icon.y - gap)
            } else {
                Vec2::new(start.x, center.y)
            };
            [pos.x, pos.y, icon.x, icon.y]
        });
        let text = (!only).then(|| {
            if self.position == 1 && self.image.y > 0. {
                // ImageAbove already aligned the stack. Leave no excess
                // height for the generator to apply a second vertical shift.
                [origin.x, origin.y, self.size.x, self.text.y]
            } else {
                let x = origin.x;
                [x, start.y, self.size.x - (x - start.x), self.size.y]
            }
        });
        DrawRects { image, text }
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // The injected receiver may be GUIStyle or a marshalled pointer. The
    // managed entry point takes the same Rect, GUIContent and Vector2 in both.
    on(
        vm,
        e,
        STYLE,
        &["Internal_GetTextRectOffset"],
        3,
        false,
        |e: &Engine, vm, a| {
            let style = ptr(vm, &a[0])?;
            let rect = e.layouts.rect(vm, &a[1])?;
            let pad = padding(e, style)?;
            let icon = Icon::read(e, vm, style, &a[2], None)?;
            let text = e.layouts.vec2(vm, &a[3])?;
            let layout = Layout::read(e, vm, style, rect, pad, icon, text)?;
            Ok(Some(e.layouts.new_vec2(vm, layout.text_origin().round())?))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::super::Value;
    use super::*;
    use crate::native::{bind, session};
    use std::{fs, path::PathBuf};

    #[test]
    fn scroll_moves_text_but_keeps_the_padded_viewport_fixed() {
        let mut layout = Layout {
            origin: Vec2::new(12., 24.),
            size: Vec2::new(30., 11.),
            offset: Vec2::new(2., -1.),
            image: Vec2::ZERO,
            text: Vec2::new(50., 11.),
            spacing: 1.,
            position: 3,
            alignment: 0,
        };
        let scroll = Vec2::new(20., 3.);
        let mask = layout.clip_rect(Vec2::ZERO);
        assert_eq!(mask, [14., 23., 30., 11.]);
        layout.offset -= scroll;
        assert_eq!(layout.line_origin(50.), Vec2::new(-6., 20.));
        assert_eq!(layout.clip_rect(scroll), mask);
        layout.size.x = -2.;
        assert_eq!(layout.clip_rect(scroll)[2], 0.);
    }

    #[test]
    #[ignore = "requires Mono IMGUI with GUIStyle.Internal_GetTextRectOffset"]
    fn original_style_text_rect() -> anyhow::Result<()> {
        let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for name in [
            "Unity.Scripting",
            "UnityEngine.ScriptingModule",
            "UnityEngine.ManagedKernelModule",
            "UnityEngine.SharedInternalsModule",
            "UnityEngine.TextRenderingModule",
            "UnityEngine.TextCoreFontEngineModule",
            "UnityEngine.TextCoreTextEngineModule",
            "UnityEngine.InputLegacyModule",
        ] {
            let f = dir.join(format!("{name}.dll"));
            if f.exists() {
                vm.load_assembly(&fs::read(f)?)?;
            }
        }
        let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let gui = vm.load_assembly(&fs::read(dir.join("UnityEngine.IMGUIModule.dll"))?)?;
        let e = session::empty_engine_for_target(&version, [320, 180], Some(24));
        bind::install(&mut vm, &e);
        let ty = vm.find_type(gui, STYLE)?;
        let style = Value::Object(vm.new_object(&ty)?);
        let _root = vm.root(style.as_object()?)?;
        let ctor = vm.find_method(gui, STYLE, ".ctor", 0)?;
        vm.invoke(ctor, std::slice::from_ref(&style))?;
        let content = vm.find_type(gui, "UnityEngine.GUIContent")?;
        let content = Value::Object(vm.new_object(&content)?);
        let _content = vm.root(content.as_object()?)?;
        let tex = vm.find_type(core, "UnityEngine.Texture2D")?;
        let image = Value::Object(vm.new_object(&tex)?);
        let ctor = vm.find_method(core, "UnityEngine.Texture2D", ".ctor", 2)?;
        vm.invoke(ctor, &[image.clone(), Value::I32(16), Value::I32(8)])?;
        vm.set_field(content.as_object()?, "m_Image", image)?;
        let apply = |vm: &mut Runtime, name: &str, value: Value| -> anyhow::Result<()> {
            let method = vm.find_method(gui, STYLE, name, 1)?;
            vm.invoke(method, &[style.clone(), value])?;
            Ok(())
        };
        let shift = e.layouts.new_vec2(&mut vm, Vec2::new(2., -1.))?;
        apply(&mut vm, "set_contentOffset", shift)?;
        apply(&mut vm, "set_alignment", Value::I32(7))?;
        let get_pad = vm.find_method(gui, STYLE, "get_padding", 0)?;
        let padding = vm.invoke(get_pad, std::slice::from_ref(&style))?.unwrap();
        for (name, n) in [
            ("set_left", 3),
            ("set_right", 5),
            ("set_top", 7),
            ("set_bottom", 9),
        ] {
            let method = vm.find_method(core, "UnityEngine.RectOffset", name, 1)?;
            vm.invoke(method, &[padding.clone(), Value::I32(n)])?;
        }
        let measure = vm.find_method(gui, STYLE, "Internal_GetTextRectOffset", 3)?;
        let check =
            |vm: &mut Runtime, mode: i32, width: f32, expected: Vec2| -> anyhow::Result<()> {
                apply(vm, "set_imagePosition", Value::I32(mode))?;
                let rect = e.layouts.new_rect(vm, [10., 20., width, 80.])?;
                let size = e.layouts.new_vec2(vm, Vec2::new(24., 12.))?;
                let out = vm
                    .invoke(
                        measure.clone(),
                        &[style.clone(), rect, content.clone(), size],
                    )?
                    .unwrap();
                assert_eq!(
                    e.layouts.vec2(vm, &out)?,
                    expected,
                    "mode {mode} width {width}"
                );
                Ok(())
            };
        check(&mut vm, 3, 128., Vec2::new(15., 26.))?;
        check(&mut vm, 2, 128., Vec2::ZERO)?;
        check(&mut vm, 1, 128., Vec2::new(15., 78.))?;
        check(&mut vm, 0, 128., Vec2::new(32., 26.))?;
        check(&mut vm, 0, 39., Vec2::new(22., 26.))?;
        if let Ok(get) = vm.find_method(gui, STYLE, "get_contentSpacing", 0) {
            assert_eq!(
                vm.invoke(get, std::slice::from_ref(&style))?,
                Some(Value::F32(1.))
            );
            apply(&mut vm, "set_contentSpacing", Value::F32(4.))?;
            check(&mut vm, 0, 128., Vec2::new(35., 26.))?;
        }
        Ok(())
    }

    // Compare layout before the final GUIClip transform. The adapter writes
    // SysV stack slots into the caller's unused Win64 home area.
    #[cfg(feature = "il2cpp-guest")]
    #[test]
    #[ignore = "UNITY_TEXT_LINUX requires 6000.7.0f1 Linux release"]
    fn linux_player_style_layout_reference() -> Result<(), Box<dyn std::error::Error>> {
        use crysirror_guest_x64::Out;
        use std::sync::Arc;
        let (mut m, base) = bind::textcore_guest::player_image()?;
        let floor = m.provide(
            "floorf",
            Arc::new(|m| {
                let arg = f32::from_bits(m.float_arg(0)? as u32);
                m.return_float(u64::from(arg.floor().to_bits()));
                Ok(Out::Ret(0))
            }),
        );
        m.w64(base + 0x3126328, floor)?;
        let adapter = base + 0x3271000;
        m.write(
            adapter,
            &[
                0x4c, 0x89, 0x54, 0x24, 8, 0x4c, 0x89, 0x5c, 0x24, 16, 0x4c, 0x89, 0x64, 0x24, 24,
                0x4c, 0x89, 0x6c, 0x24, 32, 0xf3, 0x0f, 0x10, 0x47, 16, 0xf3, 0x0f, 0x10, 0x4f, 20,
                0xf3, 0x0f, 0x10, 0x57, 24, 0xff, 0xe0,
            ],
        )?;
        m.executable(adapter, 4096)?;
        m.start()?;
        let p = m.alloc(256)?;
        for position in 0..4 {
            for alignment in 0..9 {
                for (size, image) in [
                    (Vec2::new(70., 45.), Vec2::new(25., 10.)),
                    (Vec2::new(26., 18.), Vec2::new(25., 10.)),
                    (Vec2::new(70., 45.), Vec2::ZERO),
                ] {
                    let layout = Layout {
                        origin: Vec2::new(12., 8.),
                        size,
                        offset: Vec2::new(-2., 3.),
                        image,
                        text: Vec2::new(21., 11.),
                        spacing: 2.,
                        position,
                        alignment,
                    };
                    m.write(p, &[0; 256])?;
                    for (offset, v) in [
                        (0, layout.origin),
                        (8, size),
                        (16, layout.offset),
                        (24, Vec2::new(layout.spacing, 0.)),
                        (32, image),
                        (40, layout.text),
                    ] {
                        m.w32(p + offset, v.x.to_bits())?;
                        m.w32(p + offset + 4, v.y.to_bits())?;
                    }
                    m.set(7, p);
                    m.set(6, p + 32);
                    m.set(10, p + 116);
                    m.set(11, position as u64);
                    m.set(12, alignment as u64);
                    m.set(13, 0);
                    m.set(0, base + 0x19f3c00);
                    m.call(adapter, &[p + 64, p + 40, p + 80, p + 112])?;
                    let result = Vec2::new(
                        f32::from_bits(m.r32(p + 80)?),
                        f32::from_bits(m.r32(p + 84)?),
                    );
                    assert_eq!(
                        layout.text_origin(),
                        result,
                        "{position} {alignment} {size:?} {image:?}"
                    );
                }
            }
        }
        Ok(())
    }
}
