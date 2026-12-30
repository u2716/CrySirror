// SPDX-License-Identifier: MPL-2.0
//! Lossless storage for filtered, linear model textures. The same component
//! selection must work at every mip so it commutes with texture filtering.
use wgpu::TextureFormat;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Pack {
    Rgba,
    Srgb,
    R001,
    Rg01,
    Rrb1,
    OneGb1,
    OneOneB1,
    Rg11,
    Rr11,
    Rr01,
    OneG01,
}

impl Pack {
    pub(super) fn rgba(srgb: bool) -> Self {
        if srgb { Self::Srgb } else { Self::Rgba }
    }

    #[cfg(test)]
    pub(super) fn direct(format: TextureFormat) -> Self {
        match format {
            TextureFormat::Rgba8Unorm => Self::Rgba,
            TextureFormat::Rgba8UnormSrgb => Self::Srgb,
            TextureFormat::R8Unorm => Self::R001,
            TextureFormat::Rg8Unorm => Self::Rg01,
            _ => unreachable!("expected a normalized 8-bit model texture"),
        }
    }

    pub(super) fn format(self) -> TextureFormat {
        match self {
            Self::Rgba => TextureFormat::Rgba8Unorm,
            Self::Srgb => TextureFormat::Rgba8UnormSrgb,
            Self::R001 | Self::OneOneB1 | Self::Rr11 | Self::Rr01 | Self::OneG01 => {
                TextureFormat::R8Unorm
            }
            Self::Rg01 | Self::Rrb1 | Self::OneGb1 | Self::Rg11 => TextureFormat::Rg8Unorm,
        }
    }

    /// RGB indices into the sampled vec4. Only compact formats use B and A
    /// as constants (0, 1). Direct RGBA keeps the actual B, including sRGB.
    pub(super) fn swizzle(self) -> [u32; 3] {
        match self {
            Self::Rgba | Self::Srgb | Self::R001 | Self::Rg01 => [0, 1, 2],
            Self::Rrb1 => [0, 0, 1],
            Self::OneGb1 => [3, 0, 1],
            Self::OneOneB1 => [3, 3, 0],
            Self::Rg11 => [0, 1, 3],
            Self::Rr11 => [0, 0, 3],
            Self::Rr01 => [0, 0, 2],
            Self::OneG01 => [3, 0, 2],
        }
    }

    #[cfg(test)]
    pub(super) fn code(self) -> u32 {
        match self {
            Self::Rgba | Self::Srgb | Self::R001 | Self::Rg01 => 0,
            Self::Rrb1 => 1,
            Self::OneGb1 => 2,
            Self::OneOneB1 => 3,
            Self::Rg11 => 4,
            Self::Rr11 => 5,
            Self::Rr01 => 6,
            Self::OneG01 => 7,
        }
    }

    pub(super) fn pack<'a>(self, data: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
        if matches!(self, Self::Rgba | Self::Srgb) {
            return data;
        }
        let (pixels, tail) = data.as_chunks::<4>();
        assert!(tail.is_empty());
        scratch.clear();
        match self {
            Self::R001 | Self::Rr11 | Self::Rr01 => scratch.extend(pixels.iter().map(|p| p[0])),
            Self::OneG01 => scratch.extend(pixels.iter().map(|p| p[1])),
            Self::OneOneB1 => scratch.extend(pixels.iter().map(|p| p[2])),
            Self::Rg01 | Self::Rg11 | Self::Rrb1 | Self::OneGb1 => {
                let (i, j) = match self {
                    Self::Rrb1 => (0, 2),
                    Self::OneGb1 => (1, 2),
                    _ => (0, 1),
                };
                scratch.reserve(pixels.len() * 2);
                for p in pixels {
                    scratch.extend_from_slice(&[p[i], p[j]]);
                }
            }
            Self::Rgba | Self::Srgb => unreachable!(),
        }
        scratch
    }
}

pub(super) fn detect(levels: &[Vec<u8>], srgb: bool) -> Pack {
    if srgb || levels.is_empty() {
        return Pack::rgba(srgb);
    }
    let mut all = u32::MAX;
    let mut any = 0u32;
    let mut different = 0u32;
    for level in levels {
        let (pixels, tail) = level.as_chunks::<4>();
        if !tail.is_empty() || pixels.is_empty() {
            return Pack::Rgba;
        }
        // Reduce in blocks so ordinary full-colour maps can exit early,
        // while keeping the per-pixel checks branch-free on large masks.
        for block in pixels.chunks(256) {
            for &pixel in block {
                let p = u32::from_le_bytes(pixel);
                all &= p;
                any |= p;
                different |= p ^ (p >> 8);
            }
            let [r, _, b, a] = all.to_le_bytes();
            let blue_constant = b == 255 || any.to_le_bytes()[2] == 0;
            if a != 255 || (!blue_constant && r != 255 && different as u8 != 0) {
                return Pack::Rgba;
            }
        }
    }
    let [r, g, b, _] = all.to_le_bytes();
    let [_, g_any, b_any, _] = any.to_le_bytes();
    let same_rg = different as u8 == 0;
    // Prefer one stored byte over two when multiple rules apply.
    if r == 255 && g == 255 {
        return Pack::OneOneB1;
    }
    match (b_any, b) {
        (0, _) if g_any == 0 => Pack::R001,
        (0, _) if same_rg => Pack::Rr01,
        (0, _) if r == 255 => Pack::OneG01,
        (0, _) => Pack::Rg01,
        (_, 255) if same_rg => Pack::Rr11,
        (_, 255) => Pack::Rg11,
        _ if same_rg => Pack::Rrb1,
        _ if r == 255 => Pack::OneGb1,
        _ => Pack::Rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat::*;

    // Reconstruct from the GPU format and shader code only, independently
    // of the CPU's choice of source channels.
    fn check_round_trip(levels: &[Vec<u8>], srgb: bool, format: TextureFormat, code: u32) {
        let plan = detect(levels, srgb);
        assert_eq!((plan.format(), plan.code()), (format, code));
        let stride = format.block_copy_size(None).unwrap() as usize;
        let mut scratch = vec![91; 29];
        for level in levels {
            let packed = plan.pack(level, &mut scratch);
            assert_eq!(packed.len() * 4, level.len() * stride);
            for (raw, expected) in packed.chunks_exact(stride).zip(level.chunks_exact(4)) {
                let r = raw[0];
                let g = raw.get(1).copied().unwrap_or(0);
                let b = raw.get(2).copied().unwrap_or(0);
                let a = raw.get(3).copied().unwrap_or(255);
                let sample = [r, g, b, a];
                let rgb = plan.swizzle().map(|i| sample[i as usize]);
                assert_eq!([rgb[0], rgb[1], rgb[2], a].as_slice(), expected);
                let decoded = match code {
                    0 if stride == 4 => [r, g, raw[2], raw[3]],
                    0 => [r, g, 0, 255],
                    1 => [r, r, g, 255],
                    2 => [255, r, g, 255],
                    3 => [255, 255, r, 255],
                    4 => [r, g, 255, 255],
                    5 => [r, r, 255, 255],
                    6 => [r, r, 0, 255],
                    7 => [255, r, 0, 255],
                    _ => panic!("bad shader code"),
                };
                assert_eq!(decoded.as_slice(), expected);
            }
        }
    }

    #[test]
    fn linear_channel_pack_round_trips_every_code_and_mip() {
        for (format, code, pixel) in [
            (R8Unorm, 0, [37, 0, 0, 255]),
            (Rg8Unorm, 0, [37, 91, 0, 255]),
            (Rg8Unorm, 1, [37, 37, 91, 255]),
            (Rg8Unorm, 2, [255, 37, 91, 255]),
            (R8Unorm, 3, [255, 255, 37, 255]),
            (Rg8Unorm, 4, [37, 91, 255, 255]),
            (R8Unorm, 5, [37, 37, 255, 255]),
            (R8Unorm, 6, [37, 37, 0, 255]),
            (R8Unorm, 7, [255, 37, 0, 255]),
            (Rgba8Unorm, 0, [37, 91, 72, 255]),
            (Rgba8Unorm, 0, [37, 37, 0, 254]),
        ] {
            let vary = |v| pixel.map(|x| if x == 37 { v } else { x });
            let levels = vec![
                [pixel, vary(0), vary(255), vary(172)].concat(),
                [vary(8), vary(237)].concat(),
                vary(129).to_vec(),
            ];
            check_round_trip(&levels, false, format, code);
            check_round_trip(&levels, true, Rgba8UnormSrgb, 0);
        }
    }

    #[test]
    fn linear_channel_pack_checks_tail_pixels_and_lower_mips() {
        let mut levels = vec![[8, 8, 0, 255].repeat(257), vec![121, 121, 7, 255]];
        check_round_trip(&levels, false, Rg8Unorm, 1);
        levels[0][256 * 4 + 1] = 9;
        check_round_trip(&levels, false, Rgba8Unorm, 0);
        levels[1][2] = 0;
        check_round_trip(&levels, false, Rg8Unorm, 0);
        levels[1][3] = 254;
        check_round_trip(&levels, false, Rgba8Unorm, 0);
        levels[1].pop();
        assert_eq!(detect(&levels, false), Pack::Rgba);
        levels[1].clear();
        assert_eq!(detect(&levels, false), Pack::Rgba);
        assert_eq!(detect(&[], false), Pack::Rgba);
    }

    #[test]
    fn direct_channel_pack_preserves_default_views() {
        for format in [R8Unorm, Rg8Unorm, Rgba8Unorm, Rgba8UnormSrgb] {
            let plan = Pack::direct(format);
            assert_eq!(plan.format(), format);
            assert_eq!(plan.code(), 0);
            assert_eq!(plan.swizzle(), [0, 1, 2]);
        }
        check_round_trip(&[vec![255; 4]], false, R8Unorm, 3);
        check_round_trip(&[vec![255, 65, 27, 255]], false, Rg8Unorm, 2);
    }
}
