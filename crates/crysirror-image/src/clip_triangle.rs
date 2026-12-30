// SPDX-License-Identifier: MPL-2.0
//! Subpixel triangle coverage, homogeneous clipping and perspective-correct
//! interpolation for CPU render targets. Clip Z is in the -W..W convention.
#[derive(Clone, Copy)]
pub struct Vertex<const N: usize> {
    pub clip: [f32; 4],
    pub attributes: [f32; N],
}

#[derive(Clone, Copy, PartialEq)]
pub enum Cull {
    None,
    Clockwise,
    CounterClockwise,
}

fn clip_distance(p: [f32; 4], plane: usize) -> f32 {
    let value = p[plane / 2];
    if plane % 2 == 0 {
        p[3] + value
    } else {
        p[3] - value
    }
}

fn interpolate<const N: usize>(a: Vertex<N>, b: Vertex<N>, t: f32) -> Vertex<N> {
    Vertex {
        clip: std::array::from_fn(|i| a.clip[i] + (b.clip[i] - a.clip[i]) * t),
        attributes: std::array::from_fn(|i| {
            a.attributes[i] + (b.attributes[i] - a.attributes[i]) * t
        }),
    }
}

/// The callback receives a top-down pixel index, a 0..1 depth, and the
/// interpolated attributes. Shared edges obey the top-left fill rule.
pub fn rasterize<const N: usize>(
    vertices: [Vertex<N>; 3],
    width: usize,
    height: usize,
    cull: Cull,
    pixel: impl FnMut(usize, f32, [f32; N], [f32; N], [f32; N]),
) {
    rasterize_sample(vertices, width, height, cull, [0.; 2], pixel);
}

/// Rasterize one sample plane. Offsets are measured from pixel centers in
/// pixels, positive right and down, in [-0.5, 0.5). Coverage and depth use
/// the sample, while attributes and quad derivatives use pixel centers.
pub fn rasterize_sample<const N: usize>(
    vertices: [Vertex<N>; 3],
    width: usize,
    height: usize,
    cull: Cull,
    offset: [f32; 2],
    mut pixel: impl FnMut(usize, f32, [f32; N], [f32; N], [f32; N]),
) {
    if width == 0
        || height == 0
        || width.checked_mul(height).is_none()
        || !offset.iter().all(|x| (-0.5..0.5).contains(x))
        || vertices
            .iter()
            .any(|v| v.clip.iter().any(|n| !n.is_finite()))
    {
        return;
    }
    // Clipping a convex triangle against six planes yields at most 9 vertices.
    let mut a = [vertices[0]; 10];
    let mut b = a;
    a[..3].copy_from_slice(&vertices);
    let mut n = 3;
    for plane in 0..6 {
        if a[..n].iter().all(|v| clip_distance(v.clip, plane) >= 0.) {
            continue;
        }
        let mut count = 0;
        let mut previous = a[n - 1];
        let mut dp = clip_distance(previous.clip, plane);
        for &current in &a[..n] {
            let dc = clip_distance(current.clip, plane);
            // Do not duplicate an endpoint lying exactly on the plane.
            if (dp < 0. && dc > 0.) || (dp > 0. && dc < 0.) {
                // Adjacent triangles traverse a shared edge in opposite
                // directions. Always start from the outside endpoint so
                // both produce the exact same clipped position.
                b[count] = if dp < 0. {
                    interpolate(previous, current, dp / (dp - dc))
                } else {
                    interpolate(current, previous, dc / (dc - dp))
                };
                count += 1;
            }
            if dc >= 0. {
                b[count] = current;
                count += 1;
            }
            previous = current;
            dp = dc;
        }
        if count < 3 {
            return;
        }
        n = count;
        std::mem::swap(&mut a, &mut b);
    }
    for i in 1..n - 1 {
        fill(
            [a[0], a[i], a[i + 1]],
            width,
            height,
            cull,
            offset,
            &mut pixel,
        );
    }
}

fn fill<const N: usize>(
    mut v: [Vertex<N>; 3],
    w: usize,
    h: usize,
    cull: Cull,
    offset: [f32; 2],
    pixel: &mut impl FnMut(usize, f32, [f32; N], [f32; N], [f32; N]),
) {
    if v.iter().any(|v| v.clip[3] <= 0.) {
        return;
    }
    let project = |v: Vertex<N>| {
        let inv = v.clip[3].recip();
        [
            (1. + v.clip[0] * inv) * (w as f32 * 0.5),
            (1. - v.clip[1] * inv) * (h as f32 * 0.5),
            v.clip[2] * inv,
            inv,
        ]
    };
    let mut p = v.map(project);
    let edge = |a: [f32; 4], b: [f32; 4], x: f32, y: f32| {
        // Center both endpoints on the sample. Reversing the edge must
        // only swap the products, even with subpixel vertex coordinates.
        (a[0] - x) * (b[1] - y) - (a[1] - y) * (b[0] - x)
    };
    let mut area = edge(p[0], p[1], p[2][0], p[2][1]);
    if area == 0.
        || (area > 0. && cull == Cull::Clockwise)
        || (area < 0. && cull == Cull::CounterClockwise)
    {
        return;
    }
    if area < 0. {
        p.swap(1, 2);
        v.swap(1, 2);
        area = -area;
    }
    let left = p[0][0].min(p[1][0]).min(p[2][0]).floor().max(0.) as usize;
    let right = (p[0][0].max(p[1][0]).max(p[2][0]).ceil() as usize).min(w);
    let top = p[0][1].min(p[1][1]).min(p[2][1]).floor().max(0.) as usize;
    let bottom = (p[0][1].max(p[1][1]).max(p[2][1]).ceil() as usize).min(h);
    let top_left = |a: [f32; 4], b: [f32; 4]| b[1] < a[1] || (b[1] == a[1] && b[0] > a[0]);
    let closed = [
        top_left(p[1], p[2]),
        top_left(p[2], p[0]),
        top_left(p[0], p[1]),
    ];
    let edges = |x, y| {
        [
            edge(p[1], p[2], x, y),
            edge(p[2], p[0], x, y),
            edge(p[0], p[1], x, y),
        ]
    };
    let centered = offset == [0.; 2];
    for row in top..bottom {
        let y = row as f32 + 0.5;
        for col in left..right {
            let x = col as f32 + 0.5;
            let sample = edges(x + offset[0], y + offset[1]);
            if (0..3).any(|i| sample[i] < 0. || (sample[i] == 0. && !closed[i])) {
                continue;
            }
            let z = (sample[0] * p[0][2] + sample[1] * p[1][2] + sample[2] * p[2][2]) / area * 0.5
                + 0.5;
            let attributes = |mut weights: [f32; 3]| -> Option<[f32; N]> {
                for i in 0..3 {
                    weights[i] *= p[i][3];
                }
                let inv = (weights.iter().sum::<f32>()).recip();
                if inv <= 0. || !inv.is_finite() {
                    return None;
                }
                let values = std::array::from_fn(|j| {
                    (weights[0] * v[0].attributes[j]
                        + weights[1] * v[1].attributes[j]
                        + weights[2] * v[2].attributes[j])
                        * inv
                });
                values.iter().all(|x| x.is_finite()).then_some(values)
            };
            // A covered sample can belong to a pixel whose center lies past
            // the perspective pole. Use that sample only for invalid centers.
            let weights = if centered { sample } else { edges(x, y) };
            let Some(a) = attributes(weights).or_else(|| attributes(sample)) else {
                continue;
            };
            // Pixel shaders take finite differences over neighboring 2x2 quads.
            let sx = if col % 2 == 0 { 1. } else { -1. };
            let sy = if row % 2 == 0 { 1. } else { -1. };
            let ax = attributes(std::array::from_fn(|i| {
                weights[i] + sx * (p[(i + 1) % 3][1] - p[(i + 2) % 3][1])
            }))
            .unwrap_or(a);
            let ay = attributes(std::array::from_fn(|i| {
                weights[i] + sy * (p[(i + 2) % 3][0] - p[(i + 1) % 3][0])
            }))
            .unwrap_or(a);
            pixel(
                row * w + col,
                z.clamp(0., 1.),
                a,
                std::array::from_fn(|i| (ax[i] - a[i]) * sx),
                std::array::from_fn(|i| (ay[i] - a[i]) * sy),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(x: f32, y: f32, z: f32, w: f32, a: f32) -> Vertex<1> {
        Vertex {
            clip: [x, y, z, w],
            attributes: [a],
        }
    }
    #[test]
    fn center_sample_matches_clipped_perspective_rasterization() {
        let triangle = [
            v(-2., 1., 0., 1., 0.),
            v(3., 3., 1., 3., 1.),
            v(-1., -1., -2., 1., 0.),
        ];
        let mut expected = Vec::new();
        rasterize(triangle, 4, 4, Cull::None, |i, z, a, dx, dy| {
            expected.push((i, z, a, dx, dy))
        });
        assert!(!expected.is_empty());
        let mut actual = Vec::new();
        rasterize_sample(triangle, 4, 4, Cull::None, [0.; 2], |i, z, a, dx, dy| {
            actual.push((i, z, a, dx, dy))
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn sample_coverage_and_depth_move_but_pixel_shading_stays_centered() {
        // In screen space the triangle covers x+y < 2. Depth = x/2,
        // attribute = x + y/2, including extrapolation on the diagonal.
        let t = [
            v(-1., 1., -1., 1., 0.),
            v(1., 1., 1., 1., 2.),
            v(-1., -1., -1., 1., 1.),
        ];
        let at = |offset| {
            let mut hit = None;
            rasterize_sample(t, 2, 2, Cull::None, offset, |i, z, a, dx, dy| {
                if i == 1 {
                    hit = Some((z, a[0], dx[0], dy[0]));
                }
            });
            hit
        };
        assert_eq!(at([0., 0.25]), None);
        assert_eq!(at([0., -0.25]), Some((0.75, 1.75, 1., 0.5)));
        assert_eq!(at([-0.25, 0.]), Some((0.625, 1.75, 1., 0.5)));
        assert_eq!(at([f32::NAN, 0.]), None);
        assert_eq!(at([-0.75, 0.]), None);
    }

    #[test]
    fn invalid_center_extrapolation_keeps_covered_sample_finite() {
        // 1/w hits zero at the pixel center, but is 3/4 at the sample.
        let t = [
            v(-1., 1., 0., 1., 0.),
            v(-1., 2., 0., 2., 1.),
            v(-1., -1., 0., 1., 0.),
        ];
        let mut hit = None;
        rasterize_sample(t, 1, 1, Cull::None, [-0.375; 2], |_, _, a, dx, dy| {
            hit = Some((a[0], dx[0], dy[0]));
        });
        assert_eq!(hit, Some((1. / 3., 0., 0.)));
    }

    #[test]
    fn each_offset_has_one_owner_on_shared_edges() {
        let p = [
            v(-1., 1., 0., 1., 0.),
            v(1., 1., 0., 1., 0.),
            v(1., -1., 0., 1., 0.),
            v(-1., -1., 0., 1., 0.),
        ];
        for offset in [[-0.25; 2], [0.25; 2], [-0.5, 0.], [0.125, -0.375]] {
            let mut hits = [0; 16];
            for t in [[p[0], p[1], p[2]], [p[0], p[2], p[3]]] {
                rasterize_sample(t, 4, 4, Cull::None, offset, |i, _, _, _, _| hits[i] += 1);
            }
            assert_eq!(hits, [1; 16]);
        }
    }

    #[test]
    fn adjacent_triangles_cover_each_pixel_once_and_cull_in_screen_space() {
        let p = [
            v(-1., 1., 0., 1., 0.),
            v(1., 1., 0., 1., 0.),
            v(1., -1., 0., 1., 0.),
            v(-1., -1., 0., 1., 0.),
        ];
        let mut counts = [0; 16];
        for t in [[p[0], p[1], p[2]], [p[0], p[2], p[3]]] {
            rasterize(t, 4, 4, Cull::CounterClockwise, |i, _, _, _, _| {
                counts[i] += 1
            });
            rasterize(t, 4, 4, Cull::Clockwise, |_, _, _, _, _| panic!("backface"));
        }
        assert_eq!(counts, [1; 16]);
    }
    #[test]
    fn fractional_billboard_edges_cover_every_center_once() {
        // A perspective-projected square, including an oversize one clipped
        // to the viewport. A one-ULP width change puts the shared edge
        // very close to pixel centers.
        for side in [0.649519, 0.6495191, 0.64951897, 0.8118988, 1.299038] {
            let p = [
                v(-side + f32::EPSILON, side, 0., 1., 0.),
                v(side - f32::EPSILON, side, 0., 1., 0.),
                v(side - f32::EPSILON, -side, 0., 1., 0.),
                v(-side + f32::EPSILON, -side, 0., 1., 0.),
            ];
            let mut hits = vec![0u8; 128 * 128];
            for t in [[p[0], p[2], p[1]], [p[0], p[3], p[2]]] {
                rasterize(t, 128, 128, Cull::None, |i, _, _, _, _| hits[i] += 1);
            }
            for y in 0..128 {
                for x in 0..128 {
                    let inside = |i: usize| (i as f32 - 63.5).abs() < 64. * side;
                    assert_eq!(
                        hits[128 * y + x],
                        u8::from(inside(x) && inside(y)),
                        "{side} ({x},{y})"
                    );
                }
            }
        }
    }
    #[test]
    fn near_clipping_retains_perspective_attributes() {
        let p = [
            v(-1., 1., 0., 1., 0.),
            v(3., 3., 0., 3., 1.),
            v(-1., -1., -2., 1., 0.),
        ];
        let mut samples = [None; 16];
        rasterize(p, 4, 4, Cull::None, |i, z, a, _, _| {
            assert!((0.0..=1.0).contains(&z));
            samples[i] = Some(a[0]);
        });
        assert!((samples[1].unwrap() - 1. / 6.).abs() < 1e-5);
        assert!(samples[12].is_none());
    }
}
