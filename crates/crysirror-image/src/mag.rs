// SPDX-License-Identifier: MPL-2.0
//! MAG pictures ("MAKI02"), the 16 and 256 colour format of Japanese
//! computers of the nineties.
use crate::{ImageSurface, rgba_len};
use anyhow::{Context, Result, ensure};

const MAGIC: &[u8] = b"MAKI02  ";
/// From where a unit is copied: units to the left and lines above.
const COPIES: [(usize, usize); 16] = [
    (0, 0), (1, 0), (2, 0), (4, 0), (0, 1), (1, 1), (0, 2), (1, 2),
    (2, 2), (0, 4), (1, 4), (2, 4), (0, 8), (1, 8), (2, 8), (0, 16),
];

pub fn is_mag(b: &[u8]) -> bool {
    b.starts_with(MAGIC)
}

pub fn decode(b: &[u8]) -> Result<ImageSurface> {
    ensure!(is_mag(b), "not a MAG picture");
    let start = b.iter().position(|b| *b == 0x1a).context("MAG comment does not end")? + 1;
    let b = &b[start..];
    ensure!(b.len() >= 32 && b[0] == 0, "MAG header is cut off");
    let half = |at: usize| usize::from(u16::from_le_bytes([b[at], b[at + 1]]));
    let word = |at: usize| half(at) | half(at + 2) << 16;
    let deep = b[3] & 0x80 != 0;
    let [left, top, right, bottom] = [half(4), half(6), half(8), half(10)];
    ensure!(right >= left && bottom >= top, "MAG picture has no size");
    let (width, height) = (right - left + 1, bottom - top + 1);
    let size = rgba_len(width as u32, height as u32)?;
    // Lines begin and end at a multiple of eight or four pixels.
    let align = if deep { 4 } else { 8 };
    let first = left / align * align;
    let pixels = (right / align + 1) * align - first;
    let stride = if deep { pixels } else { pixels / 2 };
    let units = stride / 2;
    let part = |at: usize, size: Option<usize>| -> Result<&[u8]> {
        let rest = b.get(word(at)..).context("MAG data is cut off")?;
        Ok(match size {
            Some(size) => rest.get(..size).unwrap_or(rest),
            None => rest,
        })
    };
    let palette = b.get(32..32 + if deep { 768 } else { 48 }).context("MAG palette is cut off")?;
    let bits = part(12, None)?;
    let mut changes = part(16, Some(word(20)))?.iter();
    let mut literals = part(24, Some(word(28)))?.chunks_exact(2);

    let mut flags = vec![0u8; units.div_ceil(2)];
    let mut lines = vec![0u8; stride * height];
    let mut bit = 0;
    for y in 0..height {
        for flag in &mut flags {
            let set = bits.get(bit / 8).context("MAG flags are cut off")? & 0x80 >> (bit % 8) != 0;
            bit += 1;
            if set {
                *flag ^= changes.next().context("MAG flag changes are cut off")?;
            }
        }
        for unit in 0..units {
            let flag = flags[unit / 2];
            let kind = if unit % 2 == 0 { flag >> 4 } else { flag & 15 };
            let to = y * stride + unit * 2;
            if kind == 0 {
                let pair = literals.next().context("MAG pixels are cut off")?;
                lines[to..to + 2].copy_from_slice(pair);
            } else {
                let (dx, dy) = COPIES[usize::from(kind)];
                let from = to.checked_sub(dy * stride + dx * 2).context("MAG copy before the picture")?;
                lines.copy_within(from..from + 2, to);
            }
        }
    }
    let mut rgba = Vec::with_capacity(size);
    for line in lines.chunks_exact(stride) {
        for x in left - first..left - first + width {
            let index = match (deep, x % 2) {
                (true, _) => line[x],
                (false, 0) => line[x / 2] >> 4,
                (false, _) => line[x / 2] & 15,
            };
            let colour = &palette[usize::from(index) * 3..][..3];
            rgba.extend([colour[1], colour[0], colour[2], 255]);
        }
    }
    Ok(ImageSurface { width: width as u32, height: height as u32, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(deep: bool, bits: &[u8], changes: &[u8], pixels: &[u8], [w, h]: [u16; 2]) -> Vec<u8> {
        let mut b = b"MAKI02  test\x1a".to_vec();
        let palette = if deep { 768 } else { 48 };
        let at = 32 + palette as u32;
        b.extend([0, 0, 0, if deep { 0x80 } else { 0 }]);
        [0, 0, w - 1, h - 1].iter().for_each(|n| b.extend(n.to_le_bytes()));
        let (flags, literals) = (at + bits.len() as u32, at + (bits.len() + changes.len()) as u32);
        for n in [at, flags, changes.len() as u32, literals, pixels.len() as u32] {
            b.extend(n.to_le_bytes());
        }
        b.extend((0..palette).map(|n| n as u8));
        [bits, changes, pixels].iter().for_each(|part| b.extend(*part));
        b
    }

    #[test]
    fn units_are_literal_or_copied_from_the_left_and_above() -> Result<()> {
        // First line: two literals; second: the unit above, then the left one.
        let b = picture(false, &[0b0100_0000], &[0x41], &[0x12, 0x34, 0x56, 0x78], [8, 2]);
        let picture = decode(&b)?;
        let reds: Vec<_> = picture.rgba.chunks_exact(4).map(|p| (p[0] - 1) / 3).collect();
        assert_eq!(reds, [1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 4, 1, 2, 3, 4]);
        Ok(())
    }

    #[test]
    fn a_picture_of_256_colours_holds_a_byte_a_pixel() -> Result<()> {
        let b = picture(true, &[0], &[], &[9, 8, 7, 6], [3, 1]);
        let picture = decode(&b)?;
        assert_eq!(picture.width, 3);
        assert_eq!(picture.rgba[..4], [28, 27, 29, 255]);
        assert!(decode(&b[..b.len() - 1]).is_err());
        Ok(())
    }
}
