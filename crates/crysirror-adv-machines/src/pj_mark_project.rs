// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 444AB6..444CA2, sprite vertex projection for XYZ rotations.
use super::Motion;
use serde_json::{Value, json};

fn project([x, y]: [f32; 2], pivot: [f32; 2], angle: [f32; 3]) -> [f32; 2] {
    let [(sx, cx), (sy, cy), (sz, cz)] = angle.map(|a| a.to_radians().sin_cos());
    let dx = x - pivot[0];
    let dy = y - pivot[1];
    // The Z angle here is negated (498360 = -2*pi), unlike the 2D path.
    let u = dx * cz + dy * sz;
    let v = dy * cz - dx * sz;
    let z = v * sx + u * sy * cx;
    let scale = (10000. - z) / 10000.;
    [
        pivot[0] + u * cy * scale,
        pivot[1] + (v * cx - u * sy * sx) * scale,
    ]
}

pub(super) fn draw(
    layer: &mut Value,
    m: &Motion,
    pivot: [f32; 2],
    [u, v, r, b]: [f32; 4],
    tint: [i32; 4],
) {
    let [w, h] = [2, 3].map(|i| layer["rect"][i].as_i64().unwrap_or(0) as f32);
    let corners = [[0., 0.], [w, 0.], [0., h], [w, h]].map(|p| {
        // 44482F scales the local corners before rotation about 9E4/9E8.
        let scaled = std::array::from_fn(|i| pivot[i] + (p[i] - pivot[i]) * m.scale[i] / 100.);
        project(scaled, pivot, m.degrees)
    });
    let [r8, g8, b8, a8] = tint;
    let [red, green, blue] = [r8, g8, b8].map(|v| crysirror_image::color::srgb8_to_linear(v as u8));
    let color = [red, green, blue, a8 as f32 / 255.];
    let min = [0, 1].map(|i| corners.iter().map(|p| p[i]).fold(f32::MAX, f32::min));
    let size = [0, 1].map(|i| {
        let max = corners.iter().map(|p| p[i]).fold(f32::MIN, f32::max);
        (max - min[i]).ceil().clamp(1., 16384.) as u32
    });
    let vertices = corners
        .into_iter()
        .zip([[u, v], [r, v], [u, b], [r, b]])
        .map(|([x, y], uv)| {
            json!({
                "position":[x-min[0],y-min[1],0.5,1.0],"uv":uv,"color":color
            })
        })
        .collect::<Vec<_>>();
    for i in 0..2 {
        layer["rect"][i] = json!(layer["rect"][i].as_f64().unwrap_or_default() + f64::from(min[i]));
        layer["rect"][i + 2] = json!(size[i]);
    }
    let texture = layer["paint"]["asset"].take();
    layer.as_object_mut().unwrap().remove("uv");
    layer["paint"] = json!({"kind":"projected_mesh","frame":{"size":size,"parts":[{"texture":texture,"vertices":vertices,"indices":[0,1,2,2,1,3]}]}});
}

#[test]
fn pj_mark_projection_uses_depth_and_order() {
    let p = project([100., 200.], [0., 0.], [90., 90., 0.]);
    assert!(p[0].abs() < 0.001);
    assert!((p[1] + 98.).abs() < 0.001);
    let q = project([5., 15.], [5., 5.], [0., 180., 90.]);
    assert!((q[0] + 5.).abs() < 0.001 && (q[1] - 5.).abs() < 0.001);
}
