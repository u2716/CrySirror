// SPDX-License-Identifier: MPL-2.0
//! BC7 tiles are independent. Decode bands on the existing worker pool and
//! publish them directly in display order, even for a cropped final block.
use super::*;
use crysirror_image::{MAX_DECODED_BYTES, block_compressed};
use rayon::prelude::*;

pub(super) fn can_split(w: u32, h: u32) -> bool {
    h >= 32 && u64::from(w) * u64::from(h) >= 256 * 256
}

pub(super) fn bc7(w: u32, h: u32, bytes: &[u8]) -> Result<ImageSurface> {
    let pixels = u64::from(w) * u64::from(h);
    ensure!(
        pixels > 0 && pixels <= (MAX_DECODED_BYTES / 4) as u64,
        "invalid BC7 dimensions"
    );
    let data = bytes
        .get(..Block::Bc7.level_bytes(w, h))
        .context("truncated BC7 level")?;
    let stride = w as usize * 4;
    // Bound staging per task, and leave at least four bands on wide images.
    let groups = (128 * 1024 / (stride * 4)).clamp(1, (h as usize / 16).max(1));
    let mut rgba = vec![0; pixels as usize * 4];
    let band_bytes = groups * (w as usize).div_ceil(4) * 16;
    rgba.par_rchunks_mut(groups * 4 * stride)
        .zip_eq(data.par_chunks(band_bytes))
        .try_for_each(|(dst, src)| -> Result<()> {
            let rows = (dst.len() / stride) as u32;
            let band = block_compressed::decode(Block::Bc7, w, rows, src)?;
            for (out, row) in dst
                .rchunks_exact_mut(stride)
                .zip(band.rgba.chunks_exact(stride))
            {
                out.copy_from_slice(row);
            }
            Ok(())
        })?;
    Ok(ImageSurface {
        width: w,
        height: h,
        rgba,
    })
}

#[test]
fn parallel_bc7_keeps_orientation_tail_mips_and_limits() -> Result<()> {
    assert!(!can_split(128, 128));
    assert!(can_split(256, 256));
    for (w, h) in [(1, 13), (19, 17), (256, 256), (525, 499), (4096, 37)] {
        let n = Block::Bc7.level_bytes(w, h);
        let data: Vec<_> = (0..n + 32).map(|i| (i * 71 + i / 19) as u8).collect();
        let src = block_compressed::decode(Block::Bc7, w, h, &data)?;
        let got = bc7(w, h, &data)?;
        for (a, b) in src
            .rgba
            .chunks_exact(w as usize * 4)
            .zip(got.rgba.rchunks_exact(w as usize * 4))
        {
            assert_eq!(a, b);
        }
        assert!(bc7(w, h, &data[..n - 1]).is_err());
    }
    assert!(bc7(u32::MAX, u32::MAX, &[]).is_err());
    Ok(())
}
