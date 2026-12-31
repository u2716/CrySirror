// SPDX-License-Identifier: MPL-2.0
//! Checked 2D DDS inputs: BC1/BC2/BC3, explicit RGB(A)32/R8/A8 and DX10
//! RGBA8/BGRA8/BGRX8. Only the top mip is decoded.
use crate::ImageSurface;
use anyhow::{Result, bail, ensure};
fn dds(width: u32, height: u32, fourcc: &[u8; 4], blocks: &[u8]) -> Vec<u8> {
    let mut h = Vec::with_capacity(128 + blocks.len());
    h.resize(128, 0u8);
    let mut put = |at: usize, v: u32| h[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(4, 124);
    put(8, 0x1 | 0x2 | 0x4 | 0x1000 | 0x80000);
    put(12, height);
    put(16, width);
    put(20, blocks.len() as u32);
    put(28, 1);
    put(76, 32);
    put(80, 0x4);
    put(108, 0x1000);
    h[..4].copy_from_slice(b"DDS ");
    h[84..88].copy_from_slice(fourcc);
    h.extend_from_slice(blocks);
    h
}

/// Decode a DXT1/5 level using the same validated DDS frontend as regular
/// image assets. The caller owns row orientation and color space.
pub fn decode_dxt_level(kind: crate::block_compressed::Block, width: u32, height: u32, blocks: &[u8]) -> Result<ImageSurface> {
    use crate::block_compressed::Block;
    let fourcc = match kind {
        Block::Bc1 => b"DXT1",
        Block::Bc3 => b"DXT5",
        _ => bail!("expected DXT1 or DXT5"),
    };
    crate::rgba_len(width, height)?;
    ensure!(width <= 8192 && height <= 8192 && width.is_multiple_of(4) && height.is_multiple_of(4), "DDS dimensions");
    ensure!(blocks.len() == kind.level_bytes(width, height), "DDS block count");
    let surface = crate::decode_standard(&dds(width, height, fourcc, blocks))?;
    ensure!(surface.width == width && surface.height == height, "DXT decode size");
    Ok(surface)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Option<ImageSurface>> {
    ensure!(bytes.len() >= 128, "truncated DDS header");
    let u = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    ensure!(u(4) == 124 && u(76) == 32, "DDS header sizes");
    let (w, h) = (u(16), u(12));
    ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "DDS dimensions");
    let rgba_len = crate::rgba_len(w, h)?;
    ensure!(
        u(112) & (0xfe00 | 0x200000) == 0 && u(24) <= 1,
        "DDS cubemap/volume requires explicit import"
    );
    let flags = u(80);
    let (pixels, depth, masks) = match &bytes[84..88] {
        b"DXT1" | b"DXT3" | b"DXT5" => return Ok(None),
        b"DX10" => {
            ensure!(flags & 0x4 != 0, "DDS DX10 requires DDPF_FOURCC");
            ensure!(bytes.len() >= 148, "truncated DDS DX10 header");
            ensure!(
                u(132) == 3 && u(136) == 0 && u(140) == 1 && u(8) & 0x800000 == 0,
                "DDS DX10 requires one non-cube 2D texture"
            );
            ensure!(u(144) <= 4, "invalid DDS DX10 alpha mode");
            if u(8) & 0x20000 != 0 {
                ensure!(
                    (1..=1 + w.max(h).ilog2()).contains(&u(28)),
                    "invalid DDS DX10 mip count"
                );
            }
            // UNORM and UNORM_SRGB have identical byte layouts. As with legacy
            // masks, return the stored channel values without gamma conversion.
            let masks = match u(128) {
                28 | 29 => [0xff, 0xff00, 0xff0000, 0xff000000], // R8G8B8A8
                87 | 91 => [0xff0000, 0xff00, 0xff, 0xff000000], // B8G8R8A8
                88 | 93 => [0xff0000, 0xff00, 0xff, 0],          // B8G8R8X8
                format => bail!("unsupported DDS DXGI format {format}"),
            };
            (&bytes[148..], 32, masks)
        }
        b"\0\0\0\0" => {
            ensure!(u(88) != 32 || flags & 0x40 != 0, "DDS RGB flags");
            (&bytes[128..], u(88), [u(92), u(96), u(100), u(104)])
        }
        _ => bail!("unsupported DDS FourCC"),
    };
    let pixel_bytes = depth as usize / 8;
    ensure!(matches!(depth, 8 | 32), "DDS raw bit depth");
    let tight = w as usize * pixel_bytes;
    let pitch = if u(8) & 8 != 0 { u(20) as usize } else { tight };
    ensure!(pitch >= tight && pitch <= tight + 256, "DDS row pitch");
    ensure!(pitch * h as usize <= pixels.len(), "DDS pixel range");
    let shifts = if depth == 32 {
        for mask in masks[..3].iter() {
            ensure!(
                mask.count_ones() == 8 && mask.trailing_zeros() % 8 == 0,
                "DDS RGB channel mask"
            );
        }
        ensure!(
            masks[0] & masks[1] == 0 && masks[0] & masks[2] == 0 && masks[1] & masks[2] == 0,
            "overlapping DDS RGB masks"
        );
        ensure!(
            masks[3] == 0
                || masks[3].count_ones() == 8
                    && masks[3].trailing_zeros() % 8 == 0
                    && masks[..3].iter().all(|m| m & masks[3] == 0),
            "DDS alpha mask"
        );
        masks.map(|m| m.trailing_zeros() / 8)
    } else {
        [0; 4]
    };
    let mut rgba = Vec::with_capacity(rgba_len);
    for row in pixels.chunks_exact(pitch).take(h as usize) {
        for pixel in row[..tight].chunks_exact(pixel_bytes) {
            if depth == 32 {
                for shift in &shifts[..3] {
                    rgba.push(pixel[*shift as usize]);
                }
                rgba.push(if masks[3] == 0 {
                    255
                } else {
                    pixel[shifts[3] as usize]
                });
            } else if flags & 0x20000 != 0 && masks[0] == 255 {
                rgba.extend([pixel[0], pixel[0], pixel[0], 255]);
            } else if flags & 2 != 0 {
                rgba.extend([255, 255, 255, pixel[0]]);
            } else {
                bail!("unsupported DDS 8-bit flags/mask");
            }
        }
    }
    let surface = ImageSurface {
        width: w,
        height: h,
        rgba,
    };
    surface.validate()?;
    Ok(Some(surface))
}
#[cfg(test)]
mod dx10_tests;

#[cfg(test)]
mod tests {
    use crate::decode_standard;
    fn header(width: u32, height: u32, flags: u32, depth: u32, masks: [u32; 4]) -> Vec<u8> {
        let mut b = vec![0; 128];
        b[..4].copy_from_slice(b"DDS ");
        for (at, v) in [
            (4, 124),
            (8, 0x1007),
            (76, 32),
            (12, height),
            (16, width),
            (80, flags),
            (88, depth),
            (92, masks[0]),
            (96, masks[1]),
            (100, masks[2]),
            (104, masks[3]),
        ] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    #[test]
    fn dds_raw_channels_bc1_and_invalid_headers() {
        let mut b = header(1, 1, 0x41, 32, [0xff0000, 0xff00, 0xff, 0xff000000]);
        b.extend([3, 2, 1, 4]);
        assert_eq!(decode_standard(&b).unwrap().rgba, [1, 2, 3, 4]);
        let mut bc = header(4, 4, 4, 0, [0; 4]);
        bc[84..88].copy_from_slice(b"DXT1");
        bc.extend([0x00, 0xf8, 0, 0, 0, 0, 0, 0]);
        assert!(
            decode_standard(&bc)
                .unwrap()
                .rgba
                .chunks_exact(4)
                .all(|p| p == [255, 0, 0, 255])
        );
        assert!(decode_standard(&b[..128]).is_err());
        let mut invalid = b.clone();
        invalid[112..116].copy_from_slice(&0x200u32.to_le_bytes());
        assert!(decode_standard(&invalid).is_err());
        b[16..20].copy_from_slice(&99999u32.to_le_bytes());
        assert!(decode_standard(&b).is_err());
    }
}
