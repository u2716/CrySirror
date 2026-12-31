// SPDX-License-Identifier: MPL-2.0
//! Two-screen Blur1/2/3. Fixed-function paths 4F5E40, 4F62B0,
//! 4F6720 and 54FEBC, 55065F, 550E28. The optional shader path
//! in the later executable uses separate horizontal/vertical kernels.
use anyhow::{Result, ensure};
use crysirror_image::{mip_sampler::bilinear_at, rgba_len};
use std::sync::Arc;

fn grid(kind: i32, step: u32, behind: bool, [width, height]: [u32; 2]) -> [u32; 2] {
    // The two framebuffers are reduced independently. Even at the
    // midpoint both remain present, unlike the single-buffer mosaics.
    let phase = if behind { step } else { 1024 - step };
    let divisor = (phase >> 3).max(1);
    [
        if kind == 39 {
            width
        } else {
            (width / divisor).max(1)
        },
        if kind == 38 {
            height
        } else {
            (height / divisor).max(1)
        },
    ]
}

// 42B140/479602 set D3DTSS_MINFILTER and MAGFILTER to LINEAR (2)
// for both draws, then restore POINT (1). 42CF64/47815E initialize
// ADDRESSU/V to CLAMP (3). Sample stored channels at pixel centres.
// The intermediate copy (4F6042/4F6131) has byte precision.
fn pass(src: &[u8], [sw, sh]: [u32; 2], [w, h]: [u32; 2]) -> Result<Vec<u8>> {
    let mut pixels = Vec::with_capacity(rgba_len(w, h)?);
    let xy = |i: u32, s: u32, d: u32| ((2 * i + 1) * s) as f32 / (2 * d) as f32 - 0.5;
    let columns: Vec<_> = (0..w).map(|x| xy(x, sw, w)).collect();
    let tap = |x: i32, y: i32| {
        let x = x.clamp(0, sw as i32 - 1) as usize;
        let y = y.clamp(0, sh as i32 - 1) as usize;
        let offset = 4 * (y * sw as usize + x);
        std::array::from_fn(|c| f32::from(src[offset + c]))
    };
    for y in 0..h {
        let v = xy(y, sh, h);
        for &u in &columns {
            pixels.extend_from_slice(&bilinear_at(u, v, tap).map(|c| c.round() as u8));
        }
    }
    Ok(pixels)
}

pub(super) fn draw(
    kind: i32,
    step: u32,
    behind: bool,
    src: &Arc<[u8]>,
    size: [u32; 2],
) -> Result<(Arc<[u8]>, u32)> {
    ensure!(
        (38..=40).contains(&kind) && step <= 1024,
        "invalid Neko blur phase"
    );
    ensure!(
        src.len() == rgba_len(size[0], size[1])?,
        "Neko blur capture size"
    );
    // At the endpoints the scene walk draws only the selected image.
    if step == 0 || step >= 1023 {
        return Ok((src.clone(), if behind == (step == 0) { 255 } else { 0 }));
    }
    let reduced = grid(kind, step, behind, size);
    let alpha = if behind { 255 } else { step >> 2 };
    if reduced == size {
        return Ok((src.clone(), alpha));
    }
    let small = pass(src, size, reduced)?;
    Ok((pass(&small, reduced, size)?.into(), alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_reduces_and_expands_only_the_requested_axes() -> Result<()> {
        let ramp = [0, 40, 120, 160];
        let filtered = [20, 50, 110, 140];
        let src: Arc<[u8]> = ramp
            .into_iter()
            .flat_map(|y| ramp.into_iter().flat_map(move |x| [x, y, 7, x]))
            .collect::<Vec<_>>()
            .into();
        for kind in 38..=40 {
            let (pixels, alpha) = draw(kind, 16, true, &src, [4, 4])?;
            assert_eq!(alpha, 255);
            for (i, pixel) in pixels.chunks_exact(4).enumerate() {
                let x = if kind == 39 {
                    ramp[i % 4]
                } else {
                    filtered[i % 4]
                };
                let y = if kind == 38 {
                    ramp[i / 4]
                } else {
                    filtered[i / 4]
                };
                assert_eq!(pixel, [x, y, 7, x], "kind {kind} pixel {i}");
            }
            let (incoming, alpha) = draw(kind, 1008, false, &src, [4, 4])?;
            assert_eq!(alpha, 252);
            assert_eq!(incoming, pixels);
        }
        Ok(())
    }

    #[test]
    fn blur_weights_and_reciprocal_grid_sizes_use_different_shifts() -> Result<()> {
        let size = [800, 600];
        assert_eq!(grid(38, 256, true, size), [25, 600]);
        assert_eq!(grid(39, 256, false, size), [800, 6]);
        assert_eq!(grid(40, 512, true, size), [12, 9]);
        assert_eq!(grid(40, 512, false, size), [12, 9]);
        let src: Arc<[u8]> = Arc::from([0, 0, 0, 0, 50, 60, 70, 80, 100, 120, 140, 160]);
        let (old, a) = draw(38, 15, true, &src, [3, 1])?;
        assert!(Arc::ptr_eq(&old, &src));
        assert_eq!(a, 255);
        let (new, b) = draw(38, 15, false, &src, [3, 1])?;
        assert_eq!(b, 3);
        assert_eq!(&*new, [50, 60, 70, 80].repeat(3));
        let (old, a) = draw(38, 16, true, &src, [3, 1])?;
        assert_eq!(old, new);
        assert_eq!(a, 255);
        for (step, behind, want) in [
            (0, true, 255),
            (0, false, 0),
            (1023, true, 0),
            (1023, false, 255),
        ] {
            let (image, alpha) = draw(40, step, behind, &src, [3, 1])?;
            assert!(Arc::ptr_eq(&image, &src));
            assert_eq!(alpha, want);
        }
        assert!(draw(40, 512, false, &src, [3, 2]).is_err());
        Ok(())
    }
}
