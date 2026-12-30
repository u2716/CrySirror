// SPDX-License-Identifier: MPL-2.0
//! HDRP AmbientProbeConvolution. Match the player kernel's uniform sphere
//! sequence and projected solid angle. A sky can lack the desired mip, so
//! never unpack a full-resolution six-face HDR sky just to take 256 samples.
use super::*;
use crysirror_dxbc::compute::sample_cube_linear;
use std::collections::BTreeMap;

const COUNT: u32 = 256;

pub(super) fn convolve(e: &Engine, id: i32, linear: bool, degrees: f32) -> Result<[f32; 27]> {
    let (cube, source) = cube_source(e, id)?;
    let lod = 0.5 * (6. * (cube.edge as f32).powi(2) / COUNT as f32).log2();
    let mip = (lod.round_ties_even() as u32).min(cube.levels - 1);
    let n = (cube.edge >> mip) as usize;
    let (face_bytes, skip, block) = layout(cube, mip)?;
    let block_side = if block.is_some() { 4 } else { 1 };
    let unit = block.map_or(
        if cube.format == Compression::Rgba16Float {
            8
        } else {
            4
        },
        |b| b.block_bytes(),
    );
    let mut cache = BTreeMap::new();
    let mut fetch = |face: u32, x: u32, y: u32| -> Result<[f32; 4]> {
        let (f, x, y) = (face as usize, x as usize, y as usize);
        if let Source::Runtime(chain) = &source {
            let p = chain[mip as usize]
                .get((f * n + n - 1 - y) * n + x)
                .context("invalid runtime cube extent")?;
            return Ok(rgba_sample(p, linear));
        }
        let k = (y / block_side) * n.div_ceil(block_side) + x / block_side;
        let offset = f * face_bytes + skip + k * unit;
        if let std::collections::btree_map::Entry::Vacant(entry) = cache.entry(offset) {
            let bytes = source.bytes(e, id, offset, unit)?;
            let mut colors = [[0.; 4]; 16];
            if cube.format == Compression::Bc6hUnsigned {
                let mut samples = [0.; 48];
                hdr_block(&bytes, 0, &mut samples)?;
                for (dst, p) in colors.iter_mut().zip(samples.chunks_exact(3)) {
                    *dst = [p[0], p[1], p[2], 1.];
                }
            } else if let Some(encoding) = block {
                let pixels = block_compressed::decode(encoding, 4, 4, &bytes)?;
                for (dst, p) in colors.iter_mut().zip(pixels.rgba.chunks_exact(4)) {
                    *dst = rgba_sample(p, linear);
                }
            } else if cube.format == Compression::Rgba16Float {
                colors[0] = std::array::from_fn(|i| {
                    runtime::half_to_f32(u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]))
                });
            } else {
                colors[0] = rgba_sample(&bytes, linear);
            }
            entry.insert(colors);
        }
        Ok(cache[&offset][y % block_side * block_side + x % block_side])
    };
    let to_source = glam::Mat3::from_rotation_y(degrees.to_radians());
    let mut coeff = [0.; 27];
    for i in 0..COUNT {
        let z = 1. - 2. * i as f32 / COUNT as f32;
        let xy = (1. - z * z).sqrt();
        let angle = std::f32::consts::TAU * (i.reverse_bits() as f32 / 4294967296.);
        let (s, c) = angle.sin_cos();
        let normal = Vec3::new(xy * c, xy * s, z);
        let p = sample_cube_linear(n as u32, (to_source * normal).to_array(), &mut fetch)?;
        sh::add_directional(&mut coeff, normal, [p[0], p[1], p[2]]);
    }
    // Scale AddDirectionalLight's unit peak kernel by the sample solid angle.
    for c in &mut coeff {
        *c *= 4.25 / COUNT as f32;
    }
    ensure!(
        coeff.iter().all(|c| c.is_finite()),
        "invalid ambient radiance"
    );
    Ok(coeff)
}
