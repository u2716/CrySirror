// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 440F80 (jump table 441908). The explicit operation is independent
//! of the regular 04040B05 file-stamp blend and uses straight alpha.

// 440FD2, 441100 and 4417D4. Both divisions by 255 are truncated before
// normalization. Zero coverage still replaces the hidden colour bytes.
fn over(front: &[u8], back: &[u8], alpha: u32) -> [u8; 4] {
    let back_alpha = u32::from(back[3]);
    let remaining = back_alpha * (255 - alpha) / 255;
    let out = alpha + back_alpha - alpha * back_alpha / 255;
    let mut pixel = [0, 0, 0, out as u8];
    for i in 0..3 {
        pixel[i] = if out == 0 {
            front[i] / 2 + back[i] / 2
        } else {
            ((u32::from(front[i]) * alpha + u32::from(back[i]) * remaining) / out) as u8
        };
    }
    pixel
}

// 441317 operates on channels still shifted in a BGRA DWORD. Keep the
// 32-bit product truncation (red's product always loses its low word pair)
// and 441399 masking the saved red accumulator when green is in range.
fn packed_screen(d: &mut [u8], s: &[u8]) {
    let mut red = d[0].saturating_add(s[0]);
    let a = u32::from(d[1]) << 8;
    let b = u32::from(s[1]) << 8;
    let green = (a + b).wrapping_sub(a * b / 255);
    let green = if green > 0xff00 {
        0xff00
    } else {
        red = 0;
        green
    };
    let a = u32::from(d[2]);
    let b = u32::from(s[2]);
    d[0] = red;
    d[1] = (green >> 8) as u8;
    d[2] = (green | (a + b - a * b / 255)) as u8;
}

pub(crate) fn pixel(d: &mut [u8], s: &[u8], op: u8) {
    match op {
        0 | 8 | 12 => {
            let result = match op {
                0 => over(s, d, s[3].into()),
                8 => over(d, s, d[3].into()),
                _ => over(s, d, (s[3] >> 1).into()),
            };
            d.copy_from_slice(&result);
        }
        1 => {
            for i in 0..3 {
                d[i] = (u16::from(d[i]) * u16::from(s[i]) / 255) as u8;
            }
        }
        2 => packed_screen(d, s),
        3 => {
            // 441462 / 44149B bypass both division AND the left shift
            // for a source byte of 255, so the term lands in blue.
            let mut rgb = [0; 3];
            for i in 0..3 {
                if s[i] == 255 {
                    rgb[2] = 255;
                } else {
                    let n = u16::from(d[i]) * 255 / u16::from(255 - s[i]);
                    rgb[i] |= n.min(255) as u8;
                }
            }
            d[..3].copy_from_slice(&rgb);
        }
        4 => d[..3].iter_mut().for_each(|v| *v = !*v),
        5 | 7 => {
            for i in 0..3 {
                d[i] = d[i].saturating_add(s[i]);
            }
        }
        6 => {
            for i in 0..3 {
                d[i] = d[i].saturating_sub(s[i]);
            }
        }
        9 => d.copy_from_slice(s),
        10 => d[3] = s[3],
        11 => d[3] = (u16::from(d[3]) * u16::from(s[3]) / 255) as u8,
        _ => unreachable!("validated by 04041206 stamp"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_stamp_jump_table() {
        let expected = [
            [137, 154, 93, 176],
            [50, 25, 37, 96],
            [240, 255, 243, 96],
            [214, 148, 255, 96],
            [175, 223, 15, 96],
            [240, 232, 255, 96],
            [0, 0, 200, 96],
            [240, 232, 255, 96],
            [115, 107, 148, 176],
            [160, 200, 40, 128],
            [80, 32, 240, 128],
            [80, 32, 240, 48],
            [117, 110, 144, 136],
        ];
        for (selector, want) in expected.into_iter().enumerate() {
            let mut dst = [80, 32, 240, 96];
            pixel(&mut dst, &[160, 200, 40, 128], selector as u8);
            assert_eq!(dst, want, "selector {selector}");
        }
    }

    #[test]
    fn exceptional_channel_paths_are_not_standard_screen_or_dodge() {
        for op in [0, 8, 12] {
            let mut dst = [5, 0, 3, 0];
            pixel(&mut dst, &[3, 5, 7, 0], op);
            assert_eq!(dst, [3, 2, 4, 0]);
        }
        let mut dst = [64, 1, 20, 44];
        pixel(&mut dst, &[220, 1, 0, 45], 2);
        assert_eq!(dst, [0, 0, 255, 44]);
        let mut dst = [50, 8, 1, 42];
        pixel(&mut dst, &[255, 0, 0, 1], 3);
        assert_eq!(dst, [0, 8, 255, 42]);
    }
}
