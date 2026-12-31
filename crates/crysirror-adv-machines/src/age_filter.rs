// SPDX-License-Identifier: MPL-2.0
//! Picture-surface operations differ from the texture workers even at
//! identical opcode numbers. Rectangles here are (x, y, width, height).
use crate::agf::{Bitmap, intersect};
use anyhow::{Result, ensure};
use std::sync::Arc;

type Rect = [i32; 4];
pub(crate) struct Filter {
    pub op: u32,
    pub legacy: bool,
    pub args: [i32; 11],
}
pub(crate) struct Write {
    pub slot: u32,
    pub image: Bitmap,
    pub release_scratch: bool,
}

fn fits(image: &Bitmap, rect: Rect) -> bool {
    rect[2] > 0 && rect[3] > 0 && intersect(rect, image.bounds()) == rect
}

// Move the opposite edge by the truncated number of pixels for each cut.
// The second ratio is recomputed after destination clipping.
fn clip_axis(src: &mut Rect, dst: &mut Rect, k: usize, limit: i32) -> bool {
    if dst[k + 2] <= 0 || src[k + 2] <= 0 {
        return false;
    }
    let ratio = src[k + 2] as f32 / dst[k + 2] as f32;
    let left = dst[k].saturating_neg().max(0);
    let right = dst[k]
        .saturating_add(dst[k + 2])
        .saturating_sub(limit)
        .max(0);
    if left.saturating_add(right) >= dst[k + 2] {
        return false;
    }
    let a = (left as f32 * ratio) as i32;
    let b = (right as f32 * ratio) as i32;
    src[k] = src[k].saturating_add(a);
    src[k + 2] = src[k + 2].saturating_sub(a).saturating_sub(b);
    dst[k] += left;
    dst[k + 2] -= left + right;
    src[k + 2] > 0
}

fn gray(source: &Bitmap, dest: &mut Bitmap, rect: Rect, legacy: bool, opaque: bool) {
    let [x, y, w, h] = rect.map(|n| n as usize);
    let data = Arc::make_mut(&mut dest.rgba);
    for row in y..y + h {
        for col in x..x + w {
            let i = (row * source.size[0] as usize + col) * 4;
            let j = (row * dest.size[0] as usize + col) * 4;
            let pixel = &source.rgba[i..i + 4];
            if legacy && pixel[..3] == [0, 255, 0] {
                data[j..j + 4].copy_from_slice(pixel);
                continue;
            }
            let v = if legacy {
                let squared = pixel[..3].iter().map(|&n| u32::from(n).pow(2)).sum::<u32>();
                (f64::from(squared).sqrt() * 0.5773502691896248) as u8
            } else {
                (pixel[1] as f32 * 0.587 + pixel[0] as f32 * 0.299 + pixel[2] as f32 * 0.114) as u8
            };
            data[j..j + 4].copy_from_slice(&[v, v, v, if opaque { 255 } else { pixel[3] }]);
        }
    }
}

// Compute positions directly in quarter pixels, rounding ties upward.
fn quarter(i: usize, source: usize, target: usize) -> usize {
    let span = (target * 4 - 1) as u64;
    ((i as u64 * (source * 4 - 1) as u64 + span / 2) / (4 * span)) as usize
}
fn scale(source: &Bitmap, dest: &mut Bitmap, src: Rect, dst: Rect, legacy: bool, opaque: bool) {
    let [sx, sy, sw, sh] = src.map(|n| n as usize);
    let [dx, dy, dw, dh] = dst.map(|n| n as usize);
    let data = Arc::make_mut(&mut dest.rgba);
    let at = |x: usize, y: usize| {
        let offset = ((sy + y) * source.size[0] as usize + sx + x) * 4;
        &source.rgba[offset..offset + 4]
    };
    let edge = |i: usize, s: usize, d: usize| (i * s) as f32 / d as f32;
    for y in 0..dh {
        let top = edge(y, sh, dh);
        let bottom = edge(y + 1, sh, dh);
        for x in 0..dw {
            let i = ((dy + y) * dest.size[0] as usize + dx + x) * 4;
            let pixel = &mut data[i..i + 4];
            let left = edge(x, sw, dw);
            let right = edge(x + 1, sw, dw);
            if (sw, sh) == (dw, dh) {
                pixel.copy_from_slice(at(x, y));
            } else if legacy {
                let mut sums = [0u32; 4];
                for v in 0..4 {
                    for u in 0..4 {
                        let p = at(quarter(x * 4 + u, sw, dw), quarter(y * 4 + v, sh, dh));
                        for c in 0..4 {
                            sums[c] += u32::from(p[c]);
                        }
                    }
                }
                pixel.copy_from_slice(&sums.map(|n| (n >> 4) as u8));
            } else if sw <= dw && sh <= dh {
                let (a, b) = ((left as usize).min(sw - 1), (top as usize).min(sh - 1));
                let (fx, fy) = (left.fract(), top.fract());
                let row = |y: usize, c: usize| {
                    at(a, y)[c] as f32 * (1. - fx) + at((a + 1).min(sw - 1), y)[c] as f32 * fx
                };
                for c in 0..4 {
                    pixel[c] =
                        (row(b, c) * (1. - fy) + row((b + 1).min(sh - 1), c) * fy + 0.5) as u8;
                }
            } else {
                let mut sum = [0f32; 4];
                let mut total = 0f32;
                for v in top as usize..(bottom.ceil() as usize).min(sh) {
                    let vy = bottom.min((v + 1) as f32) - top.max(v as f32);
                    for u in left as usize..(right.ceil() as usize).min(sw) {
                        let weight = vy * (right.min((u + 1) as f32) - left.max(u as f32));
                        let p = at(u, v);
                        for c in 0..4 {
                            sum[c] += p[c] as f32 * weight;
                        }
                        total += weight;
                    }
                }
                pixel.copy_from_slice(&sum.map(|v| (v / total + 0.5) as u8));
            }
            if opaque {
                pixel[3] = 255;
            }
        }
    }
}

impl Filter {
    pub fn apply(
        &self,
        src: &Bitmap,
        mut dst: Bitmap,
        opaque: bool,
        target: bool,
    ) -> Result<Option<Write>> {
        let [a, b, x, y, w, h, u, v, dw, dh, param] = self.args;
        let mut r = [x, y, w, h];
        let mut d = [u, v, dw, dh];
        let mut release_scratch = false;
        ensure!(src.valid() && dst.valid(), "invalid AGE filter image");
        match self.op {
            0x33 => {
                let clipped = intersect(intersect(r, src.bounds()), dst.bounds());
                if (self.legacy && clipped != r) || clipped[2] <= 0 || clipped[3] <= 0 {
                    return Ok(None);
                }
                gray(src, &mut dst, clipped, self.legacy, opaque);
            }
            0x32 => {
                if self.legacy {
                    if a == b {
                        return Ok(None);
                    }
                } else {
                    for k in 0..2 {
                        if !clip_axis(&mut r, &mut d, k, dst.size[k] as i32)
                            || !clip_axis(&mut d, &mut r, k, src.size[k] as i32)
                        {
                            return Ok(None);
                        }
                    }
                }
                if !fits(src, r) || !fits(&dst, d) {
                    return Ok(None);
                }
                if !self.legacy && (r[2] - d[2]) * (r[3] - d[3]) < 0 {
                    let size = [r[2].max(d[2]) as u32, r[3].max(d[3]) as u32];
                    ensure!(
                        size[0] * size[1] <= 16 << 20 && a != 32 && b != 32,
                        "invalid scale scratch"
                    );
                    let mut tmp = Bitmap {
                        size,
                        rgba: vec![0; (size[0] * size[1] * 4) as usize].into(),
                    };
                    let bounds = tmp.bounds();
                    scale(src, &mut tmp, r, bounds, false, opaque);
                    scale(&tmp, &mut dst, bounds, d, false, false);
                    release_scratch = true;
                } else {
                    scale(src, &mut dst, r, d, self.legacy, opaque);
                }
            }
            0x37 => {
                if a == b || param == 0 || !fits(src, r) || !fits(&dst, d) {
                    return Ok(None);
                }
                let rows = if self.legacy { dh } else { h };
                ensure!(
                    param > 0
                        && x + dw <= src.size[0] as i32
                        && y + rows <= src.size[1] as i32
                        && v + rows <= dst.size[1] as i32,
                    "unsafe blur geometry"
                );
                if self.legacy {
                    ensure!((2..=14).contains(&param), "invalid legacy blur shift");
                }
                blur(
                    src,
                    &mut dst,
                    [x, y, dw, rows],
                    [u, v],
                    param,
                    self.legacy,
                    opaque,
                    target,
                );
            }
            _ => unreachable!(),
        }
        Ok(Some(Write {
            slot: b as u32,
            image: dst,
            release_scratch,
        }))
    }
}

// Rolling sums keep the cost of a large radius proportional to the row.
// Legacy rows use two interleaved windows (even and odd columns).
fn blur(
    src: &Bitmap,
    dst: &mut Bitmap,
    rect: Rect,
    origin: [i32; 2],
    param: i32,
    legacy: bool,
    opaque: bool,
    target: bool,
) {
    let [x, y, width, height] = rect.map(i64::from);
    let [u, v] = origin.map(i64::from);
    let out = Arc::make_mut(&mut dst.rgba);
    let radius = if legacy {
        1i64 << param
    } else {
        i64::from(param)
    };
    let divisor = if legacy { radius } else { radius * 2 + 3 };
    let last = if legacy {
        i64::from(src.size[0]) - x - 1
    } else {
        width - 1
    };
    let stride = if legacy { 2 } else { 1 };
    let mut carry = [0i64; 4];
    for row in 0..height {
        let sample = |col: i64| {
            let i = (((row + y) * i64::from(src.size[0]) + x + col.clamp(0, last)) * 4) as usize;
            let mut p: [u8; 4] = src.rgba[i..i + 4].try_into().unwrap();
            if opaque {
                p[3] = 255;
            }
            if !target && p[3] == 0 && !legacy {
                p = [0; 4];
            }
            p.map(i64::from)
        };
        let mut windows = [[0i64; 4]; 2];
        for col in 0..width {
            let sum = &mut windows[(col % stride) as usize];
            if col < stride {
                let first = col - radius;
                let count = (2 * radius) / stride + 1;
                let before = ((-first).max(0) + stride - 1) / stride;
                let through = ((last - first) / stride + 1).min(count);
                let left = sample(0);
                let right = sample(last);
                for c in 0..4 {
                    sum[c] = before * left[c] + (count - through) * right[c];
                }
                for n in before..through {
                    let p = sample(first + n * stride);
                    for c in 0..4 {
                        sum[c] += p[c];
                    }
                }
            } else {
                let removed = sample(col - radius - stride);
                let added = sample(col + radius);
                for c in 0..4 {
                    sum[c] += added[c] - removed[c];
                }
            }
            let j = (((v + row) * i64::from(dst.size[0]) + u + col) * 4) as usize;
            let adjust = if legacy {
                sample(col + 2).map(|n| -n)
            } else {
                sample(col).map(|n| 2 * n)
            };
            for c in 0..4 {
                let value = sum[c] + adjust[c] + carry[c];
                out[j + c] = (value / divisor) as u8;
                if legacy {
                    carry[c] = value % divisor;
                }
            }
        }
    }
}
