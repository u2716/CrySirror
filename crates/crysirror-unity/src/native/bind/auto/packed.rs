// SPDX-License-Identifier: MPL-2.0
use crate::managed::Value as Field;

// ColorRGBA has two type trees. TextMesh.m_Color has one unsigned rgba
// member, whereas the floating layout stores four separate channels.
pub(in crate::native::bind) fn color(name: &str, raw: Option<&Field>) -> Option<[f32; 4]> {
    let Field::Struct(fields) = raw? else {
        return None;
    };
    let word = fields.int("rgba")? as u32;
    let channels = word.to_le_bytes().map(f32::from);
    match name {
        "UnityEngine.Color" => Some(channels.map(|c| c / 255.)),
        "UnityEngine.Color32" => Some(channels),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Fields;

    #[test]
    fn packed_color_matches_text_mesh_render_channels() {
        let raw = Field::Struct(Fields(vec![("rgba".into(), Field::Int(0xc1783e01))]));
        let fields = Fields(vec![("m_Color".into(), raw.clone())]);
        let rendered = crate::native::render::rgba_color(&fields, "m_Color", [f32::NAN; 4]);
        assert_eq!(
            color("UnityEngine.Color", Some(&raw)),
            Some(rendered.to_array())
        );
        assert_eq!(
            color("UnityEngine.Color32", Some(&raw)),
            Some([1., 62., 120., 193.])
        );
        assert!(color("UnityEngine.Vector4", Some(&raw)).is_none());
        assert!(color("UnityEngine.Color", Some(&Field::Floats(vec![0.25; 4]))).is_none());
    }

    #[test]
    fn projector_accessors_share_orthographic_state() {
        use super::super::{path_for, props};
        let mut fields = Fields::default();
        for (legacy, current, v) in [
            ("isOrthoGraphic", "orthographic", Field::Bool(true)),
            ("orthoGraphicSize", "orthographicSize", Field::Float(7.25)),
        ] {
            let path = path_for("UnityEngine.Projector", legacy, &fields);
            props::set_field(&mut fields, &path, v.clone());
            let other = path_for("UnityEngine.Projector", current, &fields);
            assert_eq!(props::field(&fields, &other), Some(&v));
        }
    }
}
