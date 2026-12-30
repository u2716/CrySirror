// SPDX-License-Identifier: MPL-2.0
//! Integer colour adjustments of stored RGB with alpha kept, and averages
//! that count each texel by its alpha.
use crate::{ImageSurface, effects::MAX_EFFECT_PIXELS};
use anyhow::{Result, ensure};

impl ImageSurface {
    fn map_channels(&mut self, tables: &[[u8; 256]; 3]) {
        for texel in self.rgba.chunks_exact_mut(4) {
            for (channel, table) in texel.iter_mut().zip(tables) {
                *channel = table[usize::from(*channel)];
            }
        }
    }
    /// Contrast in percent around the middle level, and then a level added.
    pub fn adjust_contrast(&mut self, brightness: i32, contrast: i32) {
        let scale = f64::from(contrast + 100) / 100.0;
        let level = |i: usize| (128 + brightness + ((i as f64 - 128.0) * scale) as i32).clamp(0, 255) as u8;
        self.map_channels(&[std::array::from_fn(level); 3]);
    }
    /// Each channel to the power of one half as often as a hundred goes into
    /// its amount, so that more is brighter.
    pub fn adjust_levels(&mut self, amounts: [i32; 3]) {
        let table = |amount: i32| {
            let power = 0.5f64.powf(f64::from(amount) / 100.0);
            std::array::from_fn(|i| ((i as f64 / 255.0).powf(power) * 255.0) as u8)
        };
        self.map_channels(&amounts.map(table));
    }
    /// Turns the hue by degrees and changes saturation and lightness by
    /// percent, in 8-bit hexcone arithmetic.
    pub fn adjust_hsl(&mut self, hue: i32, saturation: i32, lightness: i32) {
        let gain = (saturation << 8) / 100;
        let light = 255 * lightness / 100;
        for texel in self.rgba.chunks_exact_mut(4) {
            // The hue begins with blue here.
            let [r, g, b] = [texel[0], texel[1], texel[2]].map(i32::from);
            let (high, low) = (r.max(g).max(b), r.min(g).min(b));
            let (sum, range) = (high + low, high - low);
            let middle = sum >> 1;
            let (angle, own) = if range == 0 {
                (0, 0)
            } else {
                let full = if middle <= 127 { sum } else { 510 - sum };
                let angle = if high == b {
                    60 * (g - r) / range
                } else if high == g {
                    60 * (r - b) / range + 120
                } else {
                    60 * (b - g) / range + 240
                };
                (angle, (range << 8) / full)
            };
            let strong = ((gain * if gain <= 0 { own } else { 256 - own }) >> 8) + own;
            let [b, g, r] = if strong == 0 {
                [middle; 3]
            } else {
                let turned = (angle - hue).rem_euclid(360);
                let top = if middle <= 127 {
                    (middle * (strong + 256)) >> 8
                } else {
                    strong + ((middle * (256 - strong)) >> 8)
                };
                let bottom = 2 * middle - top;
                let part = turned % 60;
                let up = bottom + part * (top - bottom) / 60;
                let down = top - part * (top - bottom) / 60;
                match turned / 60 {
                    0 => [top, up, bottom],
                    1 => [down, top, bottom],
                    2 => [bottom, top, up],
                    3 => [bottom, down, top],
                    4 => [up, bottom, top],
                    _ => [top, bottom, down],
                }
            };
            let lit = |level: i32| {
                let level = match light {
                    0 => level,
                    1.. => light + (((255 - light) * level) >> 8),
                    _ => ((255 + light) * level) >> 8,
                };
                level.clamp(0, 255) as u8
            };
            texel[..3].copy_from_slice(&[lit(r), lit(g), lit(b)]);
        }
    }
    /// The average of a window with these radii around each texel, of what is
    /// inside the image. Colours count by their alpha.
    pub fn blur_by_alpha(&self, [rx, ry]: [u16; 2], check: &dyn Fn() -> Result<()>) -> Result<Self> {
        ensure!(rx <= 8192 && ry <= 8192, "blur radius limit");
        ensure!(u64::from(self.width) * u64::from(self.height) <= MAX_EFFECT_PIXELS, "blur pixel budget");
        self.validate()?;
        let (w, h) = (self.width as usize, self.height as usize);
        if w == 0 || h == 0 || rx == 0 && ry == 0 {
            return Ok(self.clone());
        }
        let (rx, ry) = (usize::from(rx), usize::from(ry));
        let row = |y: usize| self.rgba[y * w * 4..(y + 1) * w * 4].chunks_exact(4);
        let weigh = |t: &[u8]| {
            let a = u64::from(t[3]);
            [u64::from(t[0]) * a, u64::from(t[1]) * a, u64::from(t[2]) * a, a]
        };
        // Sums of the columns inside the window of the row.
        let mut columns = vec![[0u64; 4]; w];
        let mut change = |columns: &mut [[u64; 4]], y: usize, add: bool| {
            for (sum, texel) in columns.iter_mut().zip(row(y)) {
                for (sum, value) in sum.iter_mut().zip(weigh(texel)) {
                    *sum = if add { *sum + value } else { *sum - value };
                }
            }
        };
        (0..ry.min(h)).for_each(|y| change(&mut columns, y, true));
        let mut out = Self { width: self.width, height: self.height, rgba: vec![0; self.rgba.len()] };
        for y in 0..h {
            if y % 64 == 0 {
                check()?;
            }
            if y + ry < h {
                change(&mut columns, y + ry, true);
            }
            if y > ry {
                change(&mut columns, y - ry - 1, false);
            }
            let rows = (y + ry).min(h - 1) - y.saturating_sub(ry) + 1;
            let mut sum = [0u64; 4];
            columns[..rx.min(w)].iter().for_each(|c| (0..4).for_each(|i| sum[i] += c[i]));
            for x in 0..w {
                if x + rx < w {
                    (0..4).for_each(|i| sum[i] += columns[x + rx][i]);
                }
                if x > rx {
                    (0..4).for_each(|i| sum[i] -= columns[x - rx - 1][i]);
                }
                let count = rows * ((x + rx).min(w - 1) - x.saturating_sub(rx) + 1);
                if sum[3] > 0 {
                    let to = &mut out.rgba[(y * w + x) * 4..][..4];
                    (0..3).for_each(|i| to[i] = (sum[i] / sum[3]) as u8);
                    to[3] = (sum[3] / count as u64) as u8;
                }
            }
        }
        Ok(out)
    }
    /// Cells of one colour each, counted like `blur_by_alpha`.
    pub fn mosaic_by_alpha(&mut self, cell: [u32; 2]) {
        let (w, h) = (self.width as usize, self.height as usize);
        let [cw, ch] = cell.map(|n| n.max(1) as usize);
        for top in (0..h).step_by(ch) {
            for left in (0..w).step_by(cw) {
                let (right, bottom) = ((left + cw).min(w), (top + ch).min(h));
                let mut sum = [0u64; 4];
                for y in top..bottom {
                    for t in self.rgba[(y * w + left) * 4..(y * w + right) * 4].chunks_exact(4) {
                        let a = u64::from(t[3]);
                        (0..3).for_each(|i| sum[i] += u64::from(t[i]) * a);
                        sum[3] += a;
                    }
                }
                let count = ((right - left) * (bottom - top)) as u64;
                let mean: [u8; 4] = std::array::from_fn(|i| match (i, sum[3]) {
                    (_, 0) => 0,
                    (3, all) => (all / count) as u8,
                    (_, all) => (sum[i] / all) as u8,
                });
                for y in top..bottom {
                    let row = &mut self.rgba[(y * w + left) * 4..(y * w + right) * 4];
                    row.chunks_exact_mut(4).for_each(|t| t.copy_from_slice(&mean));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, rgba: &[u8]) -> ImageSurface {
        ImageSurface { width, height: rgba.len() as u32 / 4 / width, rgba: rgba.to_vec() }
    }

    #[test]
    fn adjustments_leave_alpha_and_neutral_amounts_change_nothing_much() {
        let own = image(2, &[200, 40, 90, 7, 10, 20, 30, 255]);
        let mut same = own.clone();
        same.adjust_contrast(0, 0);
        same.adjust_levels([0; 3]);
        assert_eq!(same.rgba, own.rgba);
        same.adjust_hsl(0, 0, 0);
        assert!(same.rgba.iter().zip(&own.rgba).all(|(a, b)| a.abs_diff(*b) <= 2), "{:?}", same.rgba);
        let mut gray = own.clone();
        gray.adjust_hsl(0, -100, 0);
        assert!(gray.rgba.chunks(4).all(|t| t[0] == t[1] && t[1] == t[2]));
        assert_eq!((gray.rgba[3], gray.rgba[7]), (7, 255));
        let mut black = own;
        black.adjust_hsl(0, 0, -100);
        assert_eq!(black.rgba[..3], [0; 3]);
    }

    #[test]
    fn averages_count_by_alpha() {
        let own = image(3, &[100, 0, 0, 255, 0, 200, 0, 0, 40, 0, 0, 255]);
        let out = own.blur_by_alpha([1, 1], &|| Ok(())).unwrap();
        assert_eq!(out.rgba, [100, 0, 0, 127, 70, 0, 0, 170, 40, 0, 0, 127]);
        let mut cells = own;
        cells.mosaic_by_alpha([2, 5]);
        assert_eq!(cells.rgba, [100, 0, 0, 127, 100, 0, 0, 127, 40, 0, 0, 255]);
    }
}
