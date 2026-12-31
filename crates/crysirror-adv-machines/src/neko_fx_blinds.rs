// SPDX-License-Identifier: MPL-2.0
//! Node 9 Blind1..6 and BlindFade1..6. Both versions draw subrectangles
//! of the incoming image at their original positions over the old scene.
//! Draw slots (+0xc) at 649CB4 + 24*i (2007), 6939BC + 28*i (2017):
//! the six plain effects come first, followed by their six fading variants.

pub(super) fn draw(kind: i32, step: u32, src: &[u8], size: [u32; 2]) -> Vec<u8> {
    let (vertical, stagger, reverse) = match kind {
        41 | 42 => (false, false, false),
        43 | 44 => (true, false, false),
        45 | 46 => (false, true, false),
        47 | 48 => (true, true, false),
        49 | 50 => (false, true, true),
        51 | 52 => (true, true, true),
        _ => unreachable!("not a blind transition: {kind}"),
    };
    // The native full-screen draw bypasses the /1024 strip math at 0x3ff.
    if step >= 1023 {
        return src.to_vec();
    }
    let mut dst = vec![0; src.len()];
    let [w, h] = size.map(|v| v as usize);
    let extent = if vertical { w } else { h };
    let band = if stagger { extent >> 4 } else { 32 };
    if step == 0 || band == 0 || w == 0 || h == 0 {
        return dst;
    }

    // 5AB3D0 / 51A02A: the initial length includes the total delay.
    // Divide before multiplying by step, even for non-integral band counts.
    let delay = if stagger { 4 } else { 0 };
    let mut length = (band + extent * delay / band) * step as usize / 1024;
    let opacity = if kind % 2 == 0 { step >> 2 } else { 255 };
    let pitch = w * 4;
    let mut copy = |begin: usize, end: usize| {
        let span = &mut dst[begin..end];
        span.copy_from_slice(&src[begin..end]);
        if opacity != 255 {
            for px in span.chunks_exact_mut(4) {
                px[3] = ((u32::from(px[3]) * opacity + 127) / 255) as u8;
            }
        }
    };
    for origin in (0..extent).step_by(band) {
        if length == 0 {
            break;
        }
        let limit = (origin + length.min(band)).min(extent);
        // 5AB630 / 51A226: measure from the far edge, including the
        // last, possibly truncated band. Do not mirror the source texture.
        let (lo, hi) = if reverse {
            (extent - limit, extent - origin)
        } else {
            (origin, limit)
        };
        if vertical {
            for row in 0..h {
                copy(row * pitch + lo * 4, row * pitch + hi * 4);
            }
        } else {
            copy(lo * pitch, hi * pitch);
        }
        length = length.saturating_sub(delay);
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::draw;

    #[test]
    fn all_twelve_midpoints_preserve_source_coordinates_and_tint() {
        // Width 70 gives band=4, initial length=(4+70)/2=37, so the
        // tenth vertical band exposes one pixel. Height 80 gives band=5,
        // initial length=(5+64)/2=34; the ninth exposes two pixels.
        let src: Vec<u8> = (0..80)
            .flat_map(|y| (0..70).flat_map(move |x| [x, y, 17, 255]))
            .collect();
        for kind in 41..=52 {
            let out = draw(kind, 512, &src, [70, 80]);
            let alpha = if kind % 2 == 0 { 128 } else { 255 };
            for (i, pixel) in out.chunks_exact(4).enumerate() {
                let x = (i % 70) as u8;
                let y = (i / 70) as u8;
                let shown = match kind {
                    41 | 42 => y % 32 < 16,
                    43 | 44 => x % 32 < 16,
                    45 | 46 => y < 42,
                    47 | 48 => x < 37,
                    49 | 50 => y >= 38,
                    51 | 52 => x >= 33,
                    _ => unreachable!(),
                };
                let want = if shown { [x, y, 17, alpha] } else { [0; 4] };
                assert_eq!(pixel, want, "kind {kind}, ({x},{y})");
            }
        }
    }

    #[test]
    fn stagger_decreases_visible_length_not_band_pitch() {
        let src = [1, 2, 3, 255].repeat(600);
        // At 600px, pitch is 37 and the initial length at half-time
        // is 50. The first four bands are fully open, the last three
        // full bands and the trailing eight pixels are still covered.
        let counts = [37, 37, 37, 37, 34, 30, 26, 22, 18, 14, 10, 6, 2, 0, 0, 0, 0];
        for kind in [45, 49] {
            let out = draw(kind, 512, &src, [1, 600]);
            for y in 0..600 {
                let at = if kind == 45 { y } else { 599 - y };
                let expected = if y % 37 < counts[y / 37] { 255 } else { 0 };
                assert_eq!(out[at * 4 + 3], expected, "kind {kind}, row {at}");
            }
            assert_eq!(draw(kind, 1022, &src, [1, 600]), src);
        }
    }

    #[test]
    fn fixed_pitch_quantization_and_terminal_draw() {
        let src = [3, 4, 5, 128].repeat(35);
        assert_eq!(draw(44, 31, &src, [35, 1]), vec![0; src.len()]);
        let first = draw(44, 32, &src, [35, 1]);
        assert_eq!(&first[..4], &[3, 4, 5, 4]);
        assert_eq!(&first[32 * 4..33 * 4], &[3, 4, 5, 4]);
        assert_eq!(first.iter().filter(|&&v| v != 0).count(), 8);
        let last = draw(44, 1022, &src, [35, 1]);
        assert_eq!(&last[31 * 4..32 * 4], &[0; 4]);
        assert_eq!(&last[32 * 4..], &src[32 * 4..]);
        for kind in 41..=52 {
            assert_eq!(draw(kind, 0, &src, [35, 1]), vec![0; src.len()]);
            assert_eq!(draw(kind, 1023, &src, [35, 1]), src);
        }
        assert_eq!(draw(45, 512, &src, [35, 1]), vec![0; src.len()]);
    }
}
