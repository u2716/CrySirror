// SPDX-License-Identifier: MPL-2.0
//! Direct3D cube coordinates, top row first. D3D11.3 section 7.18.12:
//! linear taps cross onto adjacent faces. At a corner the missing fourth
//! texel gets the average of the three real corner texels.
use super::*;

fn project([x, y, z]: [f32; 3]) -> (u32, f32, f32) {
    let [a, b, c] = [x.abs(), y.abs(), z.abs()];
    let (face, u, v, n) = if c >= a && c >= b {
        if z < 0. {
            (5, -x, -y, c)
        } else {
            (4, x, -y, c)
        }
    } else if b >= a {
        if y < 0. { (3, x, -z, b) } else { (2, x, z, b) }
    } else if x < 0. {
        (1, z, -y, a)
    } else {
        (0, -z, -y, a)
    };
    (face, 0.5 * (1. + u / n), 0.5 * (1. + v / n))
}

fn direction(face: u32, u: f32, v: f32, n: f32) -> [f32; 3] {
    match face {
        0 => [n, -v, -u],
        1 => [-n, -v, u],
        2 => [u, n, v],
        3 => [u, -n, -v],
        4 => [u, -v, n],
        _ => [-u, -v, -n],
    }
}

pub(super) fn taps(image: &Image, p: Pixel, mip: usize, point: bool, map: impl Fn(Pixel) -> Pixel) -> ([Pixel; 4], [f32; 2]) {
    let offset = match image.kind {
        ImageKind::CubeArray(n) => 6 * (p[3].round_ties_even().max(0.).min((n - 1) as f32) as u32),
        _ => 0,
    };
    let fetch = |f, x, y| {
        Ok::<_, std::convert::Infallible>(
            map(image.load([x, y, offset + f, 0], mip).map(f32::from_bits)),
        )
    };
    match read_taps(image.size(mip).0 as i32, [p[0], p[1], p[2]], point, fetch) {
        Ok(v) => v,
        Err(never) => match never {},
    }
}

/// Shared by software compute and streaming radiance probes. A sparse
/// reader only needs to decode the blocks touched by the footprint.
pub fn sample_cube_linear(
    side: u32,
    dir: [f32; 3],
    fetch: impl FnMut(u32, u32, u32) -> Result<Pixel>,
) -> Result<Pixel> {
    ensure!(
        (1..=16384).contains(&side)
            && dir.iter().all(|x| x.is_finite())
            && dir.iter().any(|x| *x != 0.),
        "invalid cube sample"
    );
    let ([tl, tr, bl, br], [u, v]) = read_taps(side as i32, dir, false, fetch)?;
    Ok(mix(mix(tl, tr, u), mix(bl, br, u), v))
}

fn read_taps<E>(
    side: i32,
    dir: [f32; 3],
    point: bool,
    mut fetch: impl FnMut(u32, u32, u32) -> std::result::Result<Pixel, E>,
) -> std::result::Result<([Pixel; 4], [f32; 2]), E> {
    let (face, u, v) = project(dir);
    let n = side as f32;
    let index = |u: f32| ((u * n) as u32).min(side as u32 - 1);
    if point {
        return Ok(([fetch(face, index(u), index(v))?; 4], [0.; 2]));
    }
    let x = u * n - 0.5;
    let y = v * n - 0.5;
    let inside = |k: i32| (0..side).contains(&k);
    let mut missing = None;
    let mut values = [[0.; 4]; 4];
    for (i, value) in values.iter_mut().enumerate() {
        let col = x.floor() as i32 + (i as i32 & 1);
        let row = y.floor() as i32 + (i as i32 >> 1);
        *value = match (inside(col), inside(row)) {
            (true, true) => fetch(face, col as u32, row as u32)?,
            (false, false) => {
                missing = Some(i);
                [0.; 4]
            }
            _ => {
                // Re-project the tap one texel beyond this edge. The
                // adjacent face then has the largest direction component.
                let (adj, s, t) = project(direction(
                    face,
                    2. * col as f32 + 1. - n,
                    2. * row as f32 + 1. - n,
                    n,
                ));
                fetch(adj, index(s), index(t))?
            }
        };
    }
    if let Some(i) = missing {
        values[i] = std::array::from_fn(|c| values.iter().map(|p| p[c]).sum::<f32>() / 3.);
    }
    Ok((values, [x - x.floor(), y - y.floor()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Image {
        let mip = |n: usize, bias: f32| {
            (0..12 * n * n)
                .map(|i| {
                    [
                        bias + (i / (n * n)) as f32,
                        (i % n) as f32,
                        (i / n % n) as f32,
                        1.,
                    ]
                    .map(f32::to_bits)
                })
                .collect()
        };
        Image {
            width: 4,
            height: 4,
            channels: 4,
            kind: ImageKind::CubeArray(2),
            encoding: Encoding::Float,
            levels: vec![mip(4, 0.), mip(2, 20.), mip(1, 40.)],
        }
    }
    fn sampler(filter: Filter) -> Sampler {
        Sampler {
            filter,
            u: AddressMode::Repeat,
            v: AddressMode::Mirror,
            w: AddressMode::Clamp,
        }
    }
    #[test]
    fn axis_orientation_array_rounding_and_mip_dimensions() {
        let mut img = image();
        let point = sampler(Filter::Point);
        for (face, dir) in [
            [4., 3., 1.],
            [-4., 3., -1.],
            [-1., 4., -3.],
            [-1., -4., 3.],
            [-1., 3., 4.],
            [1., 3., -4.],
        ]
        .into_iter()
        .enumerate()
        {
            for (layer, base) in [(0., 0.), (0.5, 0.), (0.75, 6.), (2., 6.)] {
                let p = [dir[0], dir[1], dir[2], layer];
                assert_eq!(
                    img.sample(point, p, 0., [0; 3]),
                    [base + face as f32, 1., 0., 1.]
                );
                // At 1x1 any off-centre linear footprint crosses a face boundary.
                let axis = dir.map(|v| if v.abs() == 4. { v } else { 0. });
                let center = [axis[0], axis[1], axis[2], layer];
                assert_eq!(
                    img.sample(sampler(Filter::Trilinear), center, 1.5, [0; 3])[0],
                    base + face as f32 + 30.
                );
            }
        }
        assert_eq!(img.info(1, 2).unwrap(), [2, 2, 2, 3]);
        img.kind = ImageKind::Cube;
        assert_eq!(img.info(1, 2).unwrap(), [2, 2, 0, 3]);
        assert_eq!(img.sample(point, [0., 0., 1., 5.], 0., [0; 3])[0], 4.);
    }
    #[test]
    fn adjacent_faces_and_three_way_corner_preserve_layer_and_filter_order() {
        let img = image();
        let s = sampler(Filter::Bilinear);
        for (p, mean) in [
            ([1., 0., 1., 0.], 2.),
            ([1., 0., -1., 0.], 2.5),
            ([0., 1., 1., 1.], 9.),
        ] {
            assert_eq!(img.sample(s, p, 0., [0; 3])[0], mean);
        }
        // Three faces of the second cube meet here: +X, +Y and +Z.
        let c = img.sample(s, [1., 1., 1., 1.], 0., [0; 3]);
        assert!((c[0] - 8.).abs() < 1e-5);
        assert_eq!(
            img.gather(s, [0., 0., 1., 0.], [0; 3], 1)
                .map(f32::from_bits),
            [1., 2., 2., 1.]
        );
        assert_eq!(
            img.gather(s, [0., 0., 1., 0.], [0; 3], 2)
                .map(f32::from_bits),
            [2., 2., 1., 1.]
        );
    }
}
