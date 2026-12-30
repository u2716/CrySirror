// SPDX-License-Identifier: MPL-2.0
//! Fixed-width LineParameters and the five packed Gradient samples in
//! TrailRenderer. The serialized layouts are in layouts/release.tsv.
use super::{Fields, GradientData, R, bake, gradient_fields, host, props};
use crate::{
    managed::Value as Field,
    native::bind::{auto, particles},
};

// A managed SetWidth/SetColors call may also address a line whose
// serialized parameters already contain curves.
fn has_curves(f: &Fields) -> bool {
    f.fields("m_Parameters").is_some_and(|p| {
        ["widthMultiplier", "widthCurve", "colorGradient"]
            .iter()
            .any(|k| p.get(k).is_some())
    })
}

pub(super) fn widths(f: &mut Fields, start: f32, end: f32) {
    if has_curves(f) {
        let fields = particles::curve_fields(&bake::width_line(start, end));
        props::set_field(f, "m_Parameters.widthCurve", Field::Struct(fields));
    } else {
        props::set_field(f, "m_Parameters.startWidth", Field::Float(start.into()));
        props::set_field(f, "m_Parameters.endWidth", Field::Float(end.into()));
    }
}

pub(super) fn colors(f: &mut Fields, start: [f32; 4], end: [f32; 4]) {
    if has_curves(f) {
        let fields = gradient_fields(&bake::color_line(&start, &end));
        props::set_field(f, "m_Parameters.colorGradient", Field::Struct(fields));
    } else {
        for (path, color) in [
            ("m_Parameters.m_StartColor.rgba", start),
            ("m_Parameters.m_EndColor.rgba", end),
        ] {
            // The corresponding Color32.op_Implicit IL performs Clamp01,
            // mul 255, conv.u1 for each channel.
            let bytes = color.map(|x| (x.clamp(0., 1.) * 255.) as u8);
            props::set_field(f, path, Field::Int(u32::from_le_bytes(bytes).into()));
        }
    }
}

pub(super) fn trail_gradient(f: &Fields) -> R<GradientData> {
    // This 20-byte Gradient has no separate time or alpha arrays. The
    // five RGBA samples span the four intervals along the trail.
    let mut colors = Vec::with_capacity(5);
    let mut alphas = Vec::with_capacity(5);
    for i in 0..5 {
        let path = format!("m_Colors.m_Color[{i}]");
        let [r, g, b, a] = auto::packed_color("UnityEngine.Color", props::field(f, &path))
            .ok_or_else(|| host(format!("invalid TrailRenderer {path}")))?;
        let t = i as f32 / 4.;
        colors.push(([r, g, b], t));
        alphas.push((a, t));
    }
    Ok(GradientData {
        colors,
        alphas,
        mode: 0,
    })
}
