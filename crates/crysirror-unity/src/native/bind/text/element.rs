// SPDX-License-Identifier: MPL-2.0
//! Transitional UIElements ABIs. The static painter moved to a different
//! assembly at the same time that the painter receiver disappeared.
use super::Runtime;
use crate::native::bind::matches_static_icall;
use crysirror_dotnet::clr::metadata::{
    Assembly,
    TypeSig::{self, *},
};

pub(in crate::native::bind) const TEXT: &str = "UnityEngine.Experimental.UIElements.TextNative";
pub(in crate::native::bind) const PAINTER: &str =
    "UnityEngine.Experimental.UIElements.ImmediateStylePainter";
const ELEMENTS: &str = "UnityEngine.UIElementsModule";
const SETTINGS: &str = "UnityEngine.Experimental.UIElements.TextNativeSettings";
const VERTEX: &str = "UnityEngine.Experimental.UIElements.TextVertex";

fn value(a: &Assembly, name: &str) -> Option<TypeSig> {
    let name = format!("UnityEngine.{name}");
    if let Some(t) = a.type_def_by_name(&name) {
        return Some(ValueType(t));
    }
    let r = a
        .type_refs
        .iter()
        .find(|r| a.type_name(r.token).is_ok_and(|s| s == name))?;
    let origin = a.references.iter().find(|m| m.token == r.scope)?;
    let expected = match r.name.as_str() {
        "Font" | "FontStyle" | "TextAnchor" => "UnityEngine.TextRenderingModule",
        "TextClipping" => "UnityEngine.IMGUIModule",
        _ => "UnityEngine.CoreModule",
    };
    (origin.name == expected).then_some(ValueType(r.token))
}

fn class(a: &Assembly, name: &str) -> Option<TypeSig> {
    let ValueType(token) = value(a, name)? else {
        return None;
    };
    Some(Class(token))
}

fn by_ref(t: TypeSig) -> TypeSig {
    ByRef(Box::new(t))
}

fn check(
    a: &Assembly,
    owner: &str,
    name: &str,
    instance: bool,
    params: &[TypeSig],
    ret: TypeSig,
) -> Option<()> {
    let owner = a.type_def(a.type_def_by_name(owner)?).ok()?;
    let mut methods = owner
        .methods
        .iter()
        .filter_map(|&t| a.method(t).ok())
        .filter(|m| m.name == name && m.signature.params.len() == params.len());
    let m = methods.next()?;
    if methods.next().is_some() {
        return None;
    }
    if !instance {
        return matches_static_icall(m, params, &ret).then_some(());
    }
    let s = &m.signature;
    (m.body.is_none()
        && m.flags & (0x10 | 0x0400 | 0x2000) == 0
        && m.impl_flags == 0x1000
        && s.has_this
        && !s.explicit_this
        && s.generic_arity == 0
        && s.calling_convention == 0
        && s.sentinel.is_none()
        && s.params == params
        && s.return_type == ret)
        .then_some(())
}

pub(super) fn text(vm: &Runtime) -> Option<()> {
    let (_, a) = vm.assemblies().find(|(_, a)| a.name == ELEMENTS)?;
    let settings = by_ref(ValueType(a.type_def_by_name(SETTINGS)?));
    let rect = by_ref(value(a, "Rect")?);
    let out = by_ref(value(a, "Vector2")?);
    for name in [
        "DoComputeTextWidth_Injected",
        "DoComputeTextHeight_Injected",
    ] {
        check(a, TEXT, name, false, std::slice::from_ref(&settings), R4)?;
    }
    check(
        a,
        TEXT,
        "DoGetCursorPosition_Injected",
        false,
        &[settings.clone(), rect.clone(), I4, out.clone()],
        Void,
    )?;
    check(
        a,
        TEXT,
        "DoGetOffset_Injected",
        false,
        &[settings.clone(), rect, out],
        Void,
    )?;
    check(
        a,
        TEXT,
        "GetVertices_Injected",
        false,
        &[settings, I, I4, by_ref(I4)],
        Void,
    )?;
    for (owner, fields) in [
        (
            SETTINGS,
            vec![
                ("text", String),
                ("font", class(a, "Font")?),
                ("size", I4),
                ("scaling", R4),
                ("style", value(a, "FontStyle")?),
                ("color", value(a, "Color")?),
                ("anchor", value(a, "TextAnchor")?),
                ("wordWrap", Bool),
                ("wordWrapWidth", R4),
                ("richText", Bool),
            ],
        ),
        (
            VERTEX,
            vec![
                ("position", value(a, "Vector3")?),
                ("color", value(a, "Color32")?),
                ("uv0", value(a, "Vector2")?),
            ],
        ),
    ] {
        let ty = a.type_def(a.type_def_by_name(owner)?).ok()?;
        if ty.fields.len() != fields.len() {
            return None;
        }
        for (&token, (name, sig)) in ty.fields.iter().zip(fields) {
            let field = a.field(token).ok()?;
            if field.name != name || field.ty != sig || field.flags & 0x10 != 0 {
                return None;
            }
        }
    }
    Some(())
}

// The receiver form has Init, metrics and cursor calls on StylePainter.
// Both older texture signatures are present in real players, differing by
// exactly the final usePremultiplyAlpha flag.
pub(in crate::native::bind) fn painter(vm: &Runtime, receiver: bool) -> Option<usize> {
    let (module, owner) = if receiver {
        ("UnityEngine.IMGUIModule", "UnityEngine.StylePainter")
    } else {
        (ELEMENTS, PAINTER)
    };
    let (_, a) = vm.assemblies().find(|(_, a)| a.name == module)?;
    let token = a.type_def_by_name(owner)?;
    let rect = by_ref(value(a, "Rect")?);
    let color = by_ref(value(a, "Color")?);
    let border = by_ref(value(a, "Vector4")?);
    let font = class(a, "Font")?;
    let style = value(a, "FontStyle")?;
    let anchor = value(a, "TextAnchor")?;
    if receiver {
        a.type_def(token)
            .ok()?
            .fields
            .iter()
            .filter_map(|&t| a.field(t).ok())
            .find(|f| f.name == "m_Ptr" && f.ty == I && f.flags & 0x10 == 0)?;
        check(a, owner, "Init", true, &[], Void)?;
        for name in ["ComputeTextWidth_Internal", "ComputeTextHeight_Internal"] {
            check(
                a,
                owner,
                name,
                true,
                &[
                    String,
                    R4,
                    Bool,
                    font.clone(),
                    I4,
                    style.clone(),
                    anchor.clone(),
                    Bool,
                ],
                R4,
            )?;
        }
        check(
            a,
            owner,
            "INTERNAL_CALL_GetCursorPosition_Internal",
            false,
            &[
                Class(token),
                String,
                font.clone(),
                I4,
                style.clone(),
                anchor.clone(),
                R4,
                Bool,
                rect.clone(),
                I4,
                by_ref(value(a, "Vector2")?),
            ],
            Void,
        )?;
    }
    let draw = |name: &str, mut args: Vec<TypeSig>| {
        let name = if receiver {
            args.insert(0, Class(token));
            format!("INTERNAL_CALL_{name}_Internal")
        } else {
            format!("{name}_Injected")
        };
        check(a, owner, &name, false, &args, Void)?;
        Some(args.len())
    };
    draw(
        "DrawRect",
        vec![rect.clone(), color.clone(), border.clone(), border.clone()],
    )?;
    draw(
        "DrawText",
        vec![
            rect.clone(),
            String,
            font,
            I4,
            style,
            color.clone(),
            anchor,
            Bool,
            R4,
            Bool,
            value(a, "TextClipping")?,
        ],
    )?;
    let mut tex = vec![
        rect.clone(),
        class(a, "Texture")?,
        rect,
        color,
        border.clone(),
        border,
        I4,
        I4,
        I4,
        I4,
    ];
    if receiver && let Some(n) = draw("DrawTexture", tex.clone()) {
        return Some(n);
    }
    tex.push(Bool);
    draw("DrawTexture", tex)
}
