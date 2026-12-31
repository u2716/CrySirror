// SPDX-License-Identifier: MPL-2.0
//! Node 9 rotating transitions, 2007 and 2017.
use super::sine;

#[path = "neko_fx_triangles.rs"]
mod triangle_break;
pub(super) use triangle_break::triangles;

// The first lookup advances through two revolutions at a non-uniform rate.
// The second lookup supplies fixed-point matrix entries, including its small
// scale error. All three indices wrap at 512, not at the end of a transition.
fn rotation(phase: i32) -> (f64, f64) {
    (
        f64::from(sine(phase + 128)) / 65536.,
        f64::from(sine(phase)) / 65536.,
    )
}

fn turn(pos: u32) -> (f64, f64) {
    rotation((sine((pos / 8) as i32) as i32 * 1024) >> 16)
}

// 59F960/5A0420/59FB70/5A0650 and 51185F/512596/511AE9/512827.
// T(-center) * Rz * S(pos/1024) * T(center). Use the host quad's own
// rotation around its center, preserving the length of the tabulated axes.
pub(super) fn spin(kind: i32, step: u32, size: [u32; 2]) -> ([f64; 4], u32, f64) {
    let incoming = kind < 24;
    let step = step.min(1023);
    let pos = if matches!(step, 0 | 1023) {
        if incoming == (step == 0) { 0 } else { 1024 }
    } else if incoming {
        step
    } else {
        1024 - step
    };
    let (c, s) = turn(pos);
    let scale = f64::from(pos) / 1024. * c.hypot(s);
    let [w, h] = size.map(f64::from);
    let alpha = match kind {
        22 | 24 => 255,
        23 => step >> 2,
        25 => 255 - (step >> 2),
        _ => unreachable!("not a planar spin: {kind}"),
    };
    (
        [
            (w - w * scale) / 2.,
            (h - h * scale) / 2.,
            w * scale,
            h * scale,
        ],
        alpha,
        s.atan2(c),
    )
}

// 59FD90/5A0890/5A00D0/5A0BE0 and 511D81/512ACB/512183/512ED3:
// row vectors, center-relative Rx * Rz * Ry, then scale X and Y only.
// CD3DTexture (4D027E / 4B299E) projects each vertex about the transformed
// image center with distance = 7 * max(half-width, half-height).
fn tilted_plane(pos: u32, distance: f64) -> [[f64; 2]; 3] {
    let remaining = (1024 - pos) as i32;
    let (cx, sx) = rotation(remaining / 4);
    let (cy, sy) = rotation(remaining / 6);
    let (cz, sz) = turn(pos);
    let scale = f64::from(pos) / 1024.;
    [
        [cy * cz * scale, (sy * sx - cy * sz * cx) * scale],
        [sz * scale, cz * cx * scale],
        [-sy * cz / distance, (cy * sx + sy * sz * cx) / distance],
    ]
}

/// Project the captured scene using the native XYZRHW geometry and linear
/// sampling. A back-facing plane still draws (D3DCULL_NONE at 51211A).
pub(super) fn tilt(kind: i32, step: u32, src: &[u8], size: [u32; 2]) -> Vec<u8> {
    let incoming = match kind {
        26 | 27 => true,
        28 | 29 => false,
        _ => unreachable!("not a tilted spin: {kind}"),
    };
    if step == 0 || step >= 1023 {
        return if incoming == (step == 0) {
            vec![0; src.len()]
        } else {
            src.to_vec()
        };
    }
    let mut out = vec![0; src.len()];
    let [w, h] = size.map(|v| v as usize);
    if w == 0 || h == 0 {
        return out;
    }
    let pos = if incoming { step } else { 1024 - step };
    let alpha = match kind {
        27 => step >> 2,
        29 => 255 - (step >> 2),
        _ => 255,
    };
    let (mx, my) = (w as f64 / 2., h as f64 / 2.);
    let [[a, b], [c, d], [g, hz]] = tilted_plane(pos, 7. * mx.max(my));
    let det = a * d - b * c;
    if det == 0. || alpha == 0 {
        return out;
    }
    // Clip the work to the projected bounds. The native -0.5 offset for
    // D3D8 pixel centers is equivalent to evaluating at x+0.5 and y+0.5.
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    for x in [-mx, mx] {
        for y in [-my, my] {
            let z = 1. + g * x + hz * y;
            let px = mx + (a * x + b * y) / z;
            let py = my + (c * x + d * y) / z;
            left = left.min(px.floor() as usize);
            right = right.max(px.ceil() as usize);
            top = top.min(py.floor() as usize);
            bottom = bottom.max(py.ceil() as usize);
        }
    }
    let texel = |x: i32, y: i32| {
        let x = x.clamp(0, w as i32 - 1) as usize;
        let y = y.clamp(0, h as i32 - 1) as usize;
        std::array::from_fn(|i| f32::from(src[4 * (y * w + x) + i]))
    };
    for row in top..bottom.min(h) {
        let y = row as f64 + 0.5 - my;
        for col in left..right.min(w) {
            let x = col as f64 + 0.5 - mx;
            // Invert the plane homography, including perspective-correct UVs.
            let div = det + x * (c * hz - d * g) + y * (b * g - a * hz);
            if div == 0. {
                continue;
            }
            let u = mx + (d * x - b * y) / div;
            let v = my + (a * y - c * x) / div;
            if !(0.0..w as f64).contains(&u) || !(0.0..h as f64).contains(&v) {
                continue;
            }
            let mut pixel = crysirror_image::mip_sampler::bilinear_at(
                (u - 0.5) as f32,
                (v - 0.5) as f32,
                texel,
            );
            pixel[3] *= alpha as f32 / 255.;
            let offset = 4 * (row * w + col);
            out[offset..offset + 4].copy_from_slice(&pixel.map(|v| v.round() as u8));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_spin_uses_the_quantized_turn_and_scales_about_center() {
        let (rect, alpha, angle) = spin(22, 512, [800, 600]);
        let [x, y, w, h] = rect;
        assert_eq!((x + w / 2., y + h / 2., alpha), (400., 300., 255));
        // floor(1024*sin(pi/4)) = 724, or 212 after wrap.
        let (c, s) = rotation(212);
        assert!((angle - s.atan2(c)).abs() < 1e-10);
        assert!((w * angle.cos() - 400. * c).abs() < 1e-8);
        assert!((w * angle.sin() - 400. * s).abs() < 1e-8);
        assert_eq!(spin(22, 519, [800, 600]).2, angle);
        assert_ne!(spin(22, 520, [800, 600]).2, angle);
    }

    #[test]
    fn planar_spins_reverse_geometry_but_fade_on_the_forward_clock() {
        let size = [701, 483];
        let (rect, _, angle) = spin(22, 257, size);
        assert_eq!(spin(23, 257, size), (rect, 64, angle));
        assert_eq!(spin(24, 767, size), (rect, 255, angle));
        assert_eq!(spin(25, 767, size), (rect, 64, angle));
        assert_eq!(spin(25, 512, size).1, 127);
        assert_eq!(spin(23, 512, size).1, 128);
        assert_eq!(spin(23, 1023, size), ([0., 0., 701., 483.], 255, 0.));
        assert_eq!(spin(25, 0, size), ([0., 0., 701., 483.], 255, 0.));
    }

    #[test]
    fn tilt_preserves_the_back_face_and_projects_before_sampling() {
        let src: Vec<u8> = (0..81)
            .flat_map(|y| (0..81).flat_map(move |x| [x, y, 17, 255]))
            .collect();
        let out = tilt(26, 512, &src, [81, 81]);
        // At half-time Rx is 90 degrees. Along the horizontal centerline
        // the input x is fixed, and y is foreshortened asymmetrically
        // by the projected depth (distance = 7 * 40.5, Ry = 85/512 turns).
        let pixel = |x: usize| {
            let i = (40 * 81 + x) * 4;
            &out[i..i + 4]
        };
        assert_eq!(pixel(40), &[40, 40, 17, 255]);
        assert_eq!(pixel(50), &[40, 64, 17, 255]);
        assert_eq!(pixel(30), &[40, 18, 17, 255]);
        assert_eq!(pixel(57), &[0; 4]);
        assert_eq!(pixel(23), &[40, 3, 17, 255]);
        assert_eq!(tilt(28, 512, &src, [81, 81]), out);
        let center = (40 * 81 + 40) * 4;
        for (kind, alpha) in [(27, 128), (29, 127)] {
            let fade = tilt(kind, 512, &src, [81, 81]);
            assert_eq!(&fade[center..center + 4], &[40, 40, 17, alpha]);
        }
    }

    #[test]
    fn tilt_reverses_geometry_and_switches_to_full_draw_at_the_endpoint() {
        let src = [21, 50, 70, 255].repeat(49 * 33);
        let size = [49, 33];
        assert_eq!(tilt(26, 256, &src, size), tilt(28, 768, &src, size));
        for kind in 26..=29 {
            let (start, end) = if kind < 28 { (0, 1023) } else { (1023, 0) };
            assert_eq!(tilt(kind, start, &src, size), vec![0; src.len()]);
            assert_eq!(tilt(kind, end, &src, size), src);
        }
    }
}
