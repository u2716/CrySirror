// SPDX-License-Identifier: MPL-2.0
//! GUIStyle measurement for split text/texture and GUIContent signatures.
use super::{
    Engine, R, Runtime, STYLE, Shared, Value, content_text, f32_arg, metrics, on, padding,
    property, ptr, rich_text, text, word_wrap,
};
use crate::native::{bind::material::texture_size, host, math::put};
use glam::Vec2;

#[derive(Clone, Copy)]
pub(super) struct Icon {
    pub position: i32,
    pub image: Vec2,
    pub spacing: f32,
}

impl Icon {
    pub(super) fn read(
        e: &Engine,
        vm: &mut Runtime,
        style: isize,
        content: &Value,
        separate: Option<&Value>,
    ) -> R<Self> {
        let texture = match (separate, content) {
            (Some(texture), _) => texture.clone(),
            (None, Value::Object(_)) if vm.runtime_type(content)? == vm.builtin("System.String") => {
                Value::Null
            }
            (None, Value::Object(o)) => vm.get_field(*o, "m_Image")?,
            _ => Value::Null,
        };
        let id = e.world()?.try_id(&texture);
        Self::resolved(e, style, id)
    }

    pub(super) fn resolved(e: &Engine, style: isize, id: Option<i32>) -> R<Self> {
        let (position, spacing) = {
            let bags = e.bags()?;
            // An unmodified style uses ImageLeft and a one-pixel content gap.
            let position = match property(&bags, style, "imagePosition") {
                Value::Null => 0,
                v => v.as_i32()?,
            };
            let spacing = match property(&bags, style, "contentSpacing") {
                Value::Null => 1.,
                v => v.as_f32()?,
            };
            (position, spacing)
        };
        if !(0..=3).contains(&position) {
            return Err(host(format!("GUIStyle invalid ImagePosition {position}")));
        }
        let image = if let Some(id) = id.filter(|_| position != 3) {
            let (width, height) = texture_size(e, id)?;
            Vec2::new(width as f32, height as f32)
        } else {
            Vec2::ZERO
        };
        Ok(Self {
            position,
            image,
            spacing,
        })
    }

    pub(super) fn text_width(self, inner: f32) -> f32 {
        let reserved = if self.position == 0 && self.image.x > 0. {
            self.image.x + self.spacing
        } else {
            0.
        };
        (inner - reserved).max(0.)
    }

    fn combined(self, text: Vec2) -> Vec2 {
        match self.position {
            2 => self.image,
            3 => text,
            _ => {
                let axis = usize::from(self.position == 1);
                let mut size = self.image.max(text);
                if self.image[axis] > 0. && text[axis] > 0. {
                    size[axis] = self.image[axis] + self.spacing + text[axis];
                }
                size
            }
        }
    }
}

struct Measurement {
    size: Vec2,
    min_width: f32,
}

fn measure(
    e: &Engine,
    vm: &mut Runtime,
    style: isize,
    content: &Value,
    separate: Option<&Value>,
    width: Option<f32>,
) -> R<Measurement> {
    let icon = Icon::read(e, vm, style, content, separate)?;
    let [l, r, t, b] = padding(e, style)?;
    let pad = Vec2::new(l + r, t + b);
    let units = content_text(vm, content)?;
    if icon.position == 2 || (units.is_empty() && icon.image != Vec2::ZERO) {
        let size = icon.image + pad;
        return Ok(Measurement {
            size,
            min_width: size.x,
        });
    }
    let (font, size, flags) = metrics(e, vm, style)?;
    if font.is_null() {
        let size = icon.image + pad;
        return Ok(Measurement {
            size,
            min_width: size.x,
        });
    }
    let wrap = word_wrap(e, style);
    let inner = width.filter(|_| wrap).map(|w| icon.text_width(w - pad.x));
    let run = text::gui_units::Text::read(
        e,
        vm,
        &font,
        size,
        flags,
        &units,
        rich_text(e, style)?,
        inner,
    )?;
    let size = icon.combined(run.size) + pad;
    let min_width = if wrap {
        icon.combined(Vec2::new(run.min_width, run.size.y)).x + pad.x
    } else {
        size.x
    };
    Ok(Measurement { size, min_width })
}

#[derive(Clone, Copy, PartialEq)]
enum Receiver {
    Split,
    Pointer,
    Instance,
}

impl Receiver {
    fn measure(
        self,
        e: &Engine,
        vm: &mut Runtime,
        a: &[Value],
        width: Option<f32>,
    ) -> R<Measurement> {
        let style = if self == Self::Instance {
            ptr(vm, &a[0])?
        } else {
            a[0].as_native_int()?
        };
        let separate = (self == Self::Split).then(|| &a[2]);
        measure(e, vm, style, &a[1], separate, width)
    }

    fn install(self, vm: &mut Runtime, e: &Shared) {
        // Split form: (IntPtr, string, Texture, ...). Pointer form combines
        // the string and texture into a GUIContent. Instance form receives
        // the style object and writes the two widths as a single Vector2.
        let (size, min_max, count) = match self {
            Self::Split => ("Internal_CalcSize", "Internal_CalcMinMaxWidth", 4),
            Self::Pointer => ("Internal_CalcSize", "Internal_CalcMinMaxWidth", 3),
            Self::Instance => (
                "Internal_CalcSize_Injected",
                "Internal_CalcMinMaxWidth_Injected",
                2,
            ),
        };
        let is_static = self != Self::Instance;
        let out = count - usize::from(is_static);
        on(vm, e, STYLE, &[size], count, is_static, move |e, vm, a| {
            let m = self.measure(e, vm, a, None)?;
            e.layouts.put_vec2(vm, &a[out], m.size)?;
            Ok(None)
        });
        on(
            vm,
            e,
            STYLE,
            &["Internal_CalcHeight"],
            count,
            is_static,
            move |e, vm, a| {
                let m = self.measure(e, vm, a, Some(f32_arg(&a[out])?))?;
                Ok(Some(Value::F32(m.size.y)))
            },
        );
        on(
            vm,
            e,
            STYLE,
            &[min_max],
            count + usize::from(is_static),
            is_static,
            move |e, vm, a| {
                let m = self.measure(e, vm, a, None)?;
                if is_static {
                    put(vm, &a[out], Value::F32(m.min_width))?;
                    put(vm, &a[out + 1], Value::F32(m.size.x))?;
                } else {
                    e.layouts
                        .put_vec2(vm, &a[out], Vec2::new(m.min_width, m.size.x))?;
                }
                Ok(None)
            },
        );
        let constrained = match self {
            Self::Split => return,
            Self::Pointer => "INTERNAL_CALL_Internal_CalcSizeWithConstraints",
            Self::Instance => "Internal_CalcSizeWithConstraints_Injected",
        };
        on(
            vm,
            e,
            STYLE,
            &[constrained],
            count + 1,
            is_static,
            move |e, vm, a| {
                let max = e.layouts.vec2(vm, &a[2])?;
                let mut size = self.measure(e, vm, a, (max.x > 0.).then_some(max.x))?.size;
                for axis in 0..2 {
                    if max[axis] > 0. {
                        size[axis] = size[axis].min(max[axis]);
                    }
                }
                e.layouts.put_vec2(vm, &a[3], size)?;
                Ok(None)
            },
        );
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    Receiver::Pointer.install(vm, e);
    Receiver::Instance.install(vm, e);
}

pub(super) fn install_split_content(vm: &mut Runtime, e: &Shared) {
    Receiver::Split.install(vm, e);
}

#[test]
fn image_position_shares_space_only_along_the_layout_axis() {
    let text = Vec2::new(21., 13.);
    let image = Vec2::new(16., 20.);
    let icon = |position| Icon {
        position,
        image,
        spacing: 3.,
    };
    assert_eq!(icon(0).combined(text), Vec2::new(40., 20.));
    assert_eq!(icon(0).text_width(40.), 21.);
    assert_eq!(icon(1).combined(text), Vec2::new(21., 36.));
    assert_eq!(icon(1).text_width(40.), 40.);
    assert_eq!(icon(2).combined(text), image);
    assert_eq!(icon(3).combined(text), text);
    for position in [0, 1] {
        assert_eq!(icon(position).combined(Vec2::ZERO), image);
        assert_eq!(
            Icon {
                image: Vec2::ZERO,
                ..icon(position)
            }
            .combined(text),
            text
        );
    }
}

#[test]
#[ignore = "requires original Mono GUIStyle and Texture2D assemblies"]
fn original_gui_style_image_measurement_without_a_font() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use std::{fs, path::PathBuf};

    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    if dir.join("UnityEngine.IMGUIModule.dll").exists() {
        for module in ["SharedInternals", "Core", "TextRendering", "IMGUI"] {
            vm.load_assembly(&fs::read(
                dir.join(format!("UnityEngine.{module}Module.dll")),
            )?)?;
        }
    } else {
        vm.load_assembly(&fs::read(dir.join("UnityEngine.dll"))?)?;
    }
    let e = session::empty_engine(&version, [320, 180]);
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, STYLE)?;
    let style = Value::Object(vm.new_object(&ty)?);
    let _style = vm.root(style.as_object()?)?;
    let method = |vm: &Runtime, name, arity| vm.find_method(ty.assembly, STYLE, name, arity);
    vm.invoke(method(&vm, ".ctor", 0)?, &[style.clone()])?;
    let content = e.managed_type(&vm, "UnityEngine.GUIContent")?;
    let content = Value::Object(vm.new_object(&content)?);
    let _content = vm.root(content.as_object()?)?;
    let tex = e.managed_type(&vm, "UnityEngine.Texture2D")?;
    let image = Value::Object(vm.new_object(&tex)?);
    let _image = vm.root(image.as_object()?)?;
    bind::material::create_texture(&e, &mut vm, &image, 27, 11, 4)?;
    vm.set_field(content.as_object()?, "m_Image", image)?;
    let set_mode = method(&vm, "set_imagePosition", 1)?;
    let args = [style.clone(), content.clone()];
    for position in [0, 1, 2] {
        vm.invoke(set_mode.clone(), &[style.clone(), Value::I32(position)])?;
        let result = vm.invoke(method(&vm, "CalcSize", 1)?, &args)?.unwrap();
        assert_eq!(e.layouts.vec2(&mut vm, &result)?, Vec2::new(27., 11.));
    }
    let label = e.string(&mut vm, "hidden")?.unwrap();
    vm.set_field(content.as_object()?, "m_Text", label)?;
    assert_eq!(
        vm.invoke(
            method(&vm, "CalcHeight", 2)?,
            &[style.clone(), content.clone(), Value::F32(80.)]
        )?,
        Some(Value::F32(11.))
    );
    let single = vm.builtin("System.Single");
    let array = vm.new_array(single, vec![Value::F32(-1.); 2])?;
    let _widths = vm.root(array)?;
    let out = |index| Value::ByRef(ManagedByRef::ArrayElement { array, index });
    vm.invoke(
        method(&vm, "CalcMinMaxWidth", 3)?,
        &[style.clone(), content.clone(), out(0), out(1)],
    )?;
    assert_eq!(
        vm.array_values(&Value::Object(array))?,
        [Value::F32(27.), Value::F32(27.)]
    );
    if let Ok(constrained) = method(&vm, "CalcSizeWithConstraints", 2) {
        let limit = e.layouts.new_vec2(&mut vm, Vec2::new(15., 0.))?;
        let result = vm.invoke(constrained, &[style, content, limit])?.unwrap();
        assert_eq!(e.layouts.vec2(&mut vm, &result)?, Vec2::new(15., 11.));
    }
    Ok(())
}
