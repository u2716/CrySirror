// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Picture effects: fills, saturated sums, mosaic, waves, ripples, rotation
//! with zoom, copies between pictures and the box blur of 2.50. Each keeps
//! the oddities of its handler, which are noted where they are.

use std::f64::consts::PI;

use super::pictures::Frame;
use super::surfaces::COUNT;
use super::{NEXT, Table, Vm};

/// Distance and angle from the centre for a quarter of a surface.
#[derive(Default)]
pub struct State {
    ripple: (i32, i32),
    polar: Vec<(i32, u8)>,
}

/// Sine and cosine of a step of 256 around the circle, times 256.
fn sin256(n: i32) -> i32 {
    ((f64::from(n & 0xff) * (2. * PI / 256.)).sin() * 256.) as i32
}
fn cos256(n: i32) -> i32 {
    ((f64::from(n & 0xff) * (2. * PI / 256.)).cos() * 256.) as i32
}
/// v / 256 towards zero.
fn part(v: i32) -> i32 {
    v / 256
}

/// Clip `r`, and move the edges of `follow` by those of `r`.
fn clip(r: &mut [i32; 4], follow: &mut [i32; 4], width: i32, height: i32) -> bool {
    if r[0] > width || r[1] > height {
        return false;
    }
    for k in 0..2 {
        if r[k] < 0 {
            if r[k + 2] <= 0 {
                return false;
            }
            follow[k] = follow[k].wrapping_sub(r[k]);
            follow[k + 2] = follow[k + 2].wrapping_sub(r[k + 2]);
            r[k] = 0;
        }
    }
    r[2] = r[2].min(width);
    r[3] = r[3].min(height);
    true
}
fn area(x: i32, y: i32, w: i32, h: i32) -> [i32; 4] {
    [x, y, x.wrapping_add(w), y.wrapping_add(h)]
}

/// A quotient in 32.32, truncated. i64::MIN stands for one out of range.
fn divide(value: i64, divisor: f64) -> i64 {
    if divisor == 0. || !divisor.is_finite() {
        return i64::MIN;
    }
    let bits = divisor.to_bits();
    let raw = (bits >> 52 & 0x7ff) as i32;
    let mantissa = bits & ((1 << 52) - 1) | if raw == 0 { 0 } else { 1 << 52 };
    let exponent = raw.max(1) - 1075;
    let mantissa = mantissa as u128;
    let magnitude = value.unsigned_abs();
    // Long division of value * 2^-exponent, a bit at a time.
    let bits = 64 - exponent;
    let (mut q, mut rest) = (0u128, 0u128);
    for k in 0..bits.max(0) {
        let bit = if k < 64 { magnitude >> (63 - k) & 1 } else { 0 };
        rest = rest << 1 | u128::from(bit);
        q <<= 1;
        if rest >= mantissa {
            rest -= mantissa;
            q |= 1;
        }
        if q > i64::MAX as u128 {
            return i64::MIN;
        }
    }
    if (value < 0) != (divisor < 0.) { -(q as i64) } else { q as i64 }
}
fn truncate(v: f64) -> i64 {
    if v.is_nan() || !(-9.223_372_036_854_775_8e18..9.223_372_036_854_775_8e18).contains(&v) {
        i64::MIN
    } else {
        v as i64
    }
}

impl Vm {
    fn shown_surface(&mut self, n: i32) {
        if n == self.display() {
            self.shown = true;
        }
    }
    /// For the effects that paint the window themselves.
    fn shown_area(&mut self, n: i32, [l, t, r, b]: [i32; 4]) {
        if n == self.display() {
            self.invalidate(l, t, r, b);
            self.shown = true;
        }
    }

    pub fn fill_surface(&mut self, n: i32, [l, t, r, b]: [i32; 4], bgr: [u8; 3]) {
        let s = self.surface(n);
        if s.pixels == 0 || r <= l || b <= t || !matches!(s.bytes, 3 | 4) {
            return;
        }
        let pixel = [bgr[0], bgr[1], bgr[2], 0];
        let row = pixel[..s.bytes as usize].repeat((r - l) as usize);
        for y in t..b {
            self.mem.write(s.pixels + y * s.pitch + l * s.bytes, &row);
        }
    }

    /// dst plus or minus src * a / 256, with saturation.
    fn add_subtract(&mut self, v: [i32; 9], add: bool) {
        let [dst, x, y, w, h, src, sx, sy, a] = v;
        let (d, s) = (self.surface(dst), self.surface(src));
        let (mut r, mut f) = (area(x, y, w, h), area(sx, sy, w, h));
        if !clip(&mut r, &mut f, d.width, d.height) || r[2] <= r[0] {
            return;
        }
        let bytes = (r[2] - r[0]) as usize * 3;
        let head = bytes & 7;
        let mut from = vec![0; bytes];
        for row in 0..r[3] - r[1] {
            // Rows of the source are as far apart as those of the target.
            let at = s.pixels.wrapping_add(f[0] * s.bytes + f[1] * s.pitch + row * d.pitch);
            self.mem.read(at, &mut from);
            let to = d.pixels + r[0] * d.bytes + (r[1] + row) * d.pitch;
            let Some(line) = self.mem.get_mut(to, bytes) else { continue };
            for (k, (d, s)) in line.iter_mut().zip(&from).enumerate() {
                let part = (i32::from(*s).wrapping_mul(a) >> 8) as u8;
                *d = if add {
                    d.saturating_add(part)
                } else if k >= head {
                    d.saturating_sub(part)
                } else {
                    // The first bytes are subtracted the other way round.
                    part.saturating_sub(*d)
                };
            }
        }
        self.shown_surface(dst);
    }

    /// Blocks of one colour, taken from a grid that starts at the origin of
    /// the source and not at the rectangle.
    fn mosaic(&mut self, v: [i32; 9]) {
        let [dst, x, y, w, h, src, sx, sy, size] = v;
        let (to, from) = (self.surface(dst), self.surface(src));
        let (mut s, mut d) = (area(sx, sy, w, h), area(x, y, w, h));
        if !clip(&mut s, &mut d, to.width, to.height) {
            return;
        }
        let (right, bottom) = (d[2] - d[0] + s[0], d[3] - d[1] + s[1]);
        if size < 1 {
            self.bit_blt(dst, d[0], d[1], d[2] - d[0], d[3] - d[1], src, s[0], s[1]);
        } else {
            let mut sample_row = size / 2;
            let mut top = s[1];
            while top < bottom {
                sample_row = sample_row.min(bottom - 1);
                let mut sample = size / 2;
                let mut left = s[0];
                while left < right {
                    let at = from.pixels.wrapping_add(sample * to.bytes + sample_row * to.pitch);
                    let colour = self.mem.vec(at, 3);
                    sample = (sample + size).min(right - 1);
                    let run = colour.repeat(size.min(right - left) as usize);
                    for row in top..top.saturating_add(size).min(bottom) {
                        let at = (left - s[0] + x) * to.bytes + (row - s[1] + y) * to.pitch;
                        self.mem.write(to.pixels.wrapping_add(at), &run);
                    }
                    left = left.saturating_add(size);
                }
                sample_row = sample_row.saturating_add(size);
                top = top.saturating_add(size);
            }
        }
        self.shown_area(dst, area(x, y, w, h));
    }

    /// Rows, or with bit 0 columns, turned round by a sine wave. Columns are
    /// as high as the rectangle is wide.
    fn wave(&mut self, v: [i32; 12]) {
        let [dst, x, y, w, h, src, sx, sy, phase, step, height, flags] = v;
        let to = self.surface(dst);
        let (mut r, mut s) = (area(x, y, w, h), area(sx, sy, w, h));
        if !clip(&mut r, &mut s, to.width, to.height) {
            return;
        }
        let mut phase = phase.wrapping_mul(0x100).wrapping_add(step);
        let columns = flags & 1 != 0;
        for k in 0..if columns { w } else { h } {
            let offset = sin256(phase >> 8).wrapping_mul(height) >> 16;
            phase = phase.wrapping_add(step);
            // Length, place in the target and place in the source.
            let parts = if offset < 0 {
                [(w + offset, 0, -offset), (-offset, w + offset, 0)]
            } else {
                [(offset, 0, w - offset), (w - offset, offset, 0)]
            };
            for (n, to, from) in parts {
                if columns {
                    self.bit_blt(dst, x + k, y + to, 1, n, src, sx + k, sy + from);
                } else {
                    self.bit_blt(dst, x + to, y + k, n, 1, src, sx + from, sy + k);
                }
            }
        }
        self.shown_area(dst, area(x, y, w, h));
    }

    fn polar_table(&mut self, width: i32, height: i32) {
        let half = (width / 2, height / 2);
        if self.effects.ripple == half {
            return;
        }
        self.effects.ripple = half;
        self.effects.polar.clear();
        for row in 0..half.1 {
            let dy = half.1 - row;
            for col in 0..half.0 {
                let dx = half.0 - col;
                let (fx, fy) = (f64::from(dx), f64::from(dy));
                // On the diagonal the original comes out just below 224.
                let angle = if dx == dy {
                    223
                } else {
                    ((-fy).atan2(fx) * (128. / PI) + 256.) as i32 as u8
                };
                self.effects.polar.push(((fx * fx + fy * fy).sqrt() as i32, angle));
            }
        }
    }

    /// Circular waves. Every pixel of a quarter and its mirror images move
    /// along the line from the centre.
    fn ripple(&mut self, dst: i32, src: i32, phase: i32, frequency: i32, height: i32) {
        let (d, s) = (self.surface(dst), self.surface(src));
        let (w, h) = (d.width, d.height);
        if d.pixels == 0 || s.pixels == 0 || w <= 0 || h <= 0 {
            return;
        }
        self.polar_table(w, h);
        let polar = std::mem::take(&mut self.effects.polar);
        let shift = (phase >> 8).wrapping_neg();
        let (sines, cosines): (Vec<i32>, Vec<i32>) = (0..256).map(|n| (sin256(n), cos256(n))).unzip();
        let copy = |vm: &mut Self, to: i32, from: Option<(i32, i32)>| {
            let mut p = [0; 3];
            if let Some((x, y)) = from {
                vm.mem.read(s.pixels.wrapping_add(y * d.pitch + x * 3), &mut p);
            }
            vm.mem.write(to, &p);
        };
        for (k, (distance, angle)) in polar.iter().enumerate() {
            let (row, col) = (k as i32 / (w / 2), k as i32 % (w / 2));
            let index = i32::from(distance.wrapping_add(shift) as i8) * i32::from(frequency as i8);
            let amount = part(sines[(index & 0xff) as usize].wrapping_mul(height));
            let ox = part(cosines[usize::from(*angle)].wrapping_mul(amount));
            let oy = part(sines[usize::from(*angle)].wrapping_mul(amount));
            let (left, up) = (ox + col, row - oy);
            let (right, down) = (w - 1 - left, h - 1 - up);
            let inside = left >= 0 && right < w && up >= 0 && down < h;
            // Rows of the target are packed.
            let to = |x: i32, y: i32| d.pixels.wrapping_add((y * w + x) * 3);
            for (tx, ty, x, y) in [
                (col, row, left, up),
                (w - 1 - col, row, right, up),
                (col, h - 1 - row, left, down),
                (w - 1 - col, h - 1 - row, right, down),
            ] {
                copy(self, to(tx, ty), inside.then_some((x, y)));
            }
        }
        self.effects.polar = polar;
        self.shown_area(dst, [0, 0, self.width, self.height]);
    }

    /// A rectangle of one frame into another, clipped to the target. Rows go
    /// forwards, so a frame copied onto itself repeats what was written.
    /// Two pictures of four bytes a pixel into a third, each with its weight
    /// of up to 256.
    fn mix_pictures(&mut self, v: [i32; 16]) {
        let [dst, frame, x, y, a, a_frame, ax, ay, b, b_frame, bx, by, w, h, wa, wb] = v;
        let Some(d) = self.frame(self.picture(dst), frame, false) else { return };
        let Some(p) = self.frame(self.picture(a), a_frame, false) else { return };
        let Some(q) = self.frame(self.picture(b), b_frame, false) else { return };
        if [&d, &p, &q].iter().any(|f| self.frame_bytes(f) != 4) {
            return;
        }
        // Cut the area to all three.
        let cut = |size: i32, sides: [(i32, i32); 3]| {
            let first = sides.iter().map(|s| -i64::from(s.0)).max().unwrap_or(0).max(0);
            let last = sides.iter().map(|s| i64::from(s.1) - i64::from(s.0)).min();
            (first, last.unwrap_or(0).min(size.into()))
        };
        let (x0, x1) = cut(w, [(x, d.width), (ax, p.width), (bx, q.width)]);
        let (y0, y1) = cut(h, [(y, d.height), (ay, p.height), (by, q.height)]);
        if x0 >= x1 {
            return;
        }
        let length = (x1 - x0) as usize * 4;
        let (mut left, mut right) = (vec![0; length], vec![0; length]);
        let weight = |v: u8, w: i32| (i32::from(v).wrapping_mul(w) >> 8) as u32;
        for k in y0..y1 {
            let (i, k) = (x0 as i32, k as i32);
            self.mem.read(self.pixel(&p, ax + i, ay + k, 4), &mut left);
            self.mem.read(self.pixel(&q, bx + i, by + k, 4), &mut right);
            for (l, r) in left.iter_mut().zip(&right) {
                *l = weight(*l, wa).saturating_add(weight(*r, wb)).min(255) as u8;
            }
            self.mem.write(self.pixel(&d, x + i, y + k, 4), &left);
        }
    }

    fn picture_to_picture(&mut self, v: [i32; 10]) {
        let [dst, dst_frame, x, y, w, h, src, src_frame, sx, sy] = v;
        let Some(d) = self.frame(self.picture(dst), dst_frame, false) else { return };
        let Some(s) = self.frame(self.picture(src), src_frame, false) else { return };
        let (mut r, mut to) = (area(sx, sy, w, h), area(x, y, d.width, d.height));
        if !clip(&mut r, &mut to, d.width, d.height) {
            return;
        }
        let (sb, db) = (self.frame_bytes(&s), self.frame_bytes(&d));
        let line = sb * (r[2] - r[0]);
        if line <= 0 {
            return;
        }
        let mut from = self.pixel(&s, r[0], r[1], sb);
        let mut at = self.pixel(&d, to[0], to[1], db);
        for _ in r[1]..r[3] {
            self.copy_row(at, from, line, sb, db);
            from = from.wrapping_add(s.width * sb + 8);
            at = at.wrapping_add(d.width * db + 8);
        }
    }
    fn copy_row(&mut self, to: i32, from: i32, line: i32, sb: i32, db: i32) {
        if sb == db {
            if to <= from || to >= from + line {
                self.mem.copy(to, from, line);
                return;
            }
            // rep movsd over its own output
            for k in 0..line >> 2 {
                let v = self.mem.i32(from + 4 * k);
                self.mem.set32(to + 4 * k, v);
            }
            for k in line & !3..line {
                let v = self.mem.u8(from + k);
                self.mem.set8(to + k, v);
            }
            return;
        }
        // Only as many pixels of three bytes go into four as four bytes fit
        // into the source row.
        for k in 0..(line + 3) / 4 {
            if sb == 3 {
                let mut p = [0xff; 4];
                self.mem.read(from + 3 * k, &mut p[1..]);
                self.mem.write(to + 4 * k, &p);
            } else {
                let mut p = [0; 3];
                self.mem.read(from + 4 * k + 1, &mut p);
                self.mem.write(to + 3 * k, &p);
            }
        }
    }

    /// A 32-bit frame turned and zoomed into another, in 32.32 steps.
    fn rotate_zoom(&mut self, v: [i32; 19]) {
        let [dst, dst_frame, x, y, w, h, src, src_frame, sx, sy, sw, sh, tx, ty, ..] = v;
        let Some(d) = self.frame(self.picture(dst), dst_frame, false) else { return };
        let Some(s) = self.frame(self.picture(src), src_frame, false) else { return };
        let [angle, zoom_x, zoom_y] = [14, 15, 16].map(|k| f64::from(f32::from_bits(v[k] as u32)));
        let (keep, colour) = (v[17] & 1 != 0, v[18]);
        let mut r = area(x, y, w, h);
        if !Self::clip(&mut r, &mut [], d.width, d.height) {
            return;
        }
        let cx = i64::from(-((w + x + x) / 2));
        let cy = i64::from(-((h + y + y) / 2));
        const ONE: f64 = 4_294_967_296.;
        let radians = angle * (PI / 180.);
        let (sin, cos) = (truncate(radians.sin() * ONE), truncate(radians.cos() * ONE));
        let turned = |a: i64, m: i64, b: i64, n: i64, t: i32| {
            a.wrapping_mul(m).wrapping_add(b.wrapping_mul(n)).wrapping_add(i64::from(t) << 32)
        };
        let u0 = divide(turned(cx, cos, cy.wrapping_neg(), sin, tx), zoom_x);
        let v0 = divide(turned(cy, cos, cx, sin, ty), zoom_y);
        let (dux, dvx) = (divide(cos, zoom_x), divide(sin, zoom_y));
        let quarter = radians + PI / 2.;
        let duy = truncate(quarter.cos() * ONE / zoom_x);
        let dvy = truncate(quarter.sin() * ONE / zoom_y);

        let (source, stride) = (self.pixel(&s, 0, 0, 4), s.width * 4 + 8);
        let mut row = vec![0; (r[2] - r[0]) as usize * 4];
        for line in r[1]..r[3] {
            let mut u = i64::from(line).wrapping_mul(duy).wrapping_add(u0);
            let mut v = i64::from(line).wrapping_mul(dvy).wrapping_add(v0);
            let at = self.pixel(&d, 0, 0, 4).wrapping_add(line * (d.width * 4 + 8) + r[0] * 4);
            self.mem.read(at, &mut row);
            for p in row.chunks_exact_mut(4) {
                let (fx, fy) = ((u >> 32) as i32, (v >> 32) as i32);
                if fx >= sx && fx < sx.saturating_add(sw) && fy >= sy && fy < sy.saturating_add(sh) {
                    let from = source
                        .wrapping_add(fy.wrapping_mul(stride))
                        .wrapping_add(fx.wrapping_mul(4));
                    p.copy_from_slice(&self.mem.i32(from).to_le_bytes());
                } else if !keep {
                    p.copy_from_slice(&colour.to_le_bytes());
                }
                u = u.wrapping_add(dux);
                v = v.wrapping_add(dvx);
            }
            self.mem.write(at, &row);
        }
    }

    /// The box blur of 2.50: rows into a buffer and then columns. Edges
    /// repeat the first pixel and the one four before the end, and after the
    /// first sum the window is read one left (or top) further on.
    fn box_blur(&mut self, v: [i32; 12]) -> super::R<()> {
        let [dst, dst_frame, x, y, w, h, src, src_frame, sx, sy, rx, ry] = v;
        let Some(d) = self.frame(self.picture(dst), dst_frame, false) else { return Ok(()) };
        let Some(s) = self.frame(self.picture(src), src_frame, false) else { return Ok(()) };
        let (mut to, mut from) = (area(x, y, w, h), area(sx, sy, w, h));
        if !clip(&mut to, &mut from, d.width, d.height) {
            return Ok(());
        }
        let (width, height) = (to[2] - to[0], to[3] - to[1]);
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let stride = |vm: &Self, f: &Frame| f.width * vm.frame_bytes(f) + 8;
        let (ds, ss) = (stride(self, &d), stride(self, &s));
        let target = self.pixel(&d, 0, 0, 4) + to[1] * ds + to[0] * 4;
        let source = self.pixel(&s, 0, 0, 4);
        let (rx, ry) = (rx.max(1), ry.max(1));
        let (left, top) = (from[0], from[1]);
        // Offsets of the pixels of a window, edges repeated.
        let edges = |first: i32, count: i32, window: i32, step: i32| -> Vec<i32> {
            let end = first + count;
            (0..window + count)
                .map(|k| first - window / 2 + k)
                .map(|at| step * if at < first { first } else if at >= end { end - 4 } else { at })
                .collect()
        };
        let across = edges(left, width, rx, 4);
        let bytes = s.height.saturating_mul(ss);
        let buffer = if ry == 1 { 0 } else { self.alloc(bytes)? };
        if ry == 1 {
            for row in 0..height {
                let line = source + (top + row) * ss;
                self.blur_line(line, line + left * 4, (target + row * ds, 4), width, rx, &across);
            }
            return Ok(());
        }
        if rx == 1 {
            self.mem.copy(buffer, source, bytes);
        } else {
            for row in top..top + height {
                let (line, out) = (source + row * ss, buffer + row * ss + left * 4);
                self.blur_line(line, line + left * 4, (out, 4), width, rx, &across);
            }
        }
        let down = edges(top, height, ry, ss);
        for k in 0..width {
            let line = buffer + (left + k) * 4;
            self.blur_line(line, line + top * ss, (target + k * 4, ds), height, ry, &down);
        }
        self.mem.release(buffer);
        Ok(())
    }
    fn blur_line(
        &mut self,
        first: i32,
        cursor: i32,
        (mut to, step): (i32, i32),
        count: i32,
        window: i32,
        edges: &[i32],
    ) {
        let scale = u64::from(u32::MAX / window as u32);
        let mut sums = [0u32; 4];
        for edge in &edges[..window as usize] {
            let p = self.mem.i32(first + edge).to_le_bytes();
            sums.iter_mut().zip(p).for_each(|(s, p)| *s = s.wrapping_add(p.into()));
        }
        for k in 0..count as usize {
            let out = sums.map(|s| ((scale * u64::from(s) + 0x1_0000) >> 32) as u8);
            self.mem.write(to, &out);
            to = to.wrapping_add(step);
            let leaving = self.mem.i32(cursor + edges[k]).to_le_bytes();
            let entering = self.mem.i32(cursor + edges[k + window as usize]).to_le_bytes();
            for j in 0..4 {
                sums[j] = sums[j].wrapping_sub(leaving[j].into()).wrapping_add(entering[j].into());
            }
        }
    }

    /// Change the size of the screen.
    pub(crate) fn resize(&mut self, width: i32, height: i32, remake: bool) -> super::R<()> {
        self.width = width;
        self.height = height;
        if remake {
            let pages = self.rio_int("Vram", 2).clamp(1, COUNT);
            for n in 0..pages {
                self.create_surface(n, width, height, self.bpp, 0)?;
            }
        }
        self.paint.window.clear();
        self.invalidate_all();
        self.shown = true;
        Ok(())
    }
}

pub fn register(t: &mut Table) {
    t.on(0x04d8, |vm, c, i| {
        let [n, x, y, w, h, r, g, b] = vm.vs(c, i)?;
        let s = vm.surface(n);
        let mut rect = area(x, y, w, h);
        if (0..COUNT).contains(&n) && clip(&mut rect, &mut [0; 4], s.width, s.height) {
            vm.fill_surface(n, rect, [b as u8, g as u8, r as u8]);
            vm.shown_surface(n);
        }
        Ok(NEXT)
    });
    t.on(0x04fb, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.add_subtract(v, true);
        Ok(NEXT)
    });
    t.on(0x04fc, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.add_subtract(v, false);
        Ok(NEXT)
    });
    t.on(0x0564, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.mosaic(v);
        Ok(NEXT)
    });
    t.on(0x0566, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.wave(v);
        Ok(NEXT)
    });
    t.on(0x056c, |vm, c, i| {
        let [dst, src, phase, frequency, height] = vm.vs(c, i)?;
        vm.ripple(dst, src, phase, frequency, height);
        Ok(NEXT)
    });
    t.on(0x055f, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.picture_to_picture(v);
        Ok(NEXT)
    });
    t.on(0x0563, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.mix_pictures(v);
        Ok(NEXT)
    });
    t.on(0x0574, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.rotate_zoom(v);
        Ok(NEXT)
    });
    t.on(0x1072, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.box_blur(v)?;
        Ok(NEXT)
    });
    // The renderer: 0 is GDI, 2 Direct3D and 3 OpenGL. The scripts use GDI
    // when the others are refused.
    t.on(0x04e7, |vm, c, i| {
        for (k, at) in [0x48_7f30, 0x48_2940, 0x48_2944].into_iter().enumerate() {
            vm.set(c, i, k, vm.global(at))?;
        }
        vm.set(c, i, 3, 0)
    });
    t.on(0x04e8, |vm, c, i| {
        let [mode, a, b, _] = vm.vs(c, i)?;
        if mode == 0 {
            vm.globals.extend([(0x48_2940, a), (0x48_2944, b), (0x48_7f30, 0)]);
        }
        vm.set(c, i, 4, (mode == 0).into())
    });
    // Where the window shows the picture and at what scale. The host scales.
    t.on(0x04ee, |vm, c, i| {
        for (k, v) in [0, 0, vm.width, vm.height].into_iter().enumerate() {
            vm.set(c, i, k, v)?;
        }
        Ok(NEXT)
    });
    t.on(0x04f0, |vm, c, i| {
        vm.set(c, i, 0, 1f32.to_bits() as i32)?;
        vm.set(c, i, 1, 1f32.to_bits() as i32)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotients_are_truncated_exactly() {
        assert_eq!(divide(7 << 32, 2.), 7 << 31);
        assert_eq!(divide(-(7 << 32), 2.), -(7 << 31));
        assert_eq!(divide(10, 0.1), 99);
        assert_eq!(divide(1 << 40, 0.5), 1 << 41);
        assert_eq!(divide(i64::MAX, 1.), i64::MAX);
        assert_eq!(divide(1 << 62, 0.25), i64::MIN);
        assert_eq!(divide(5, 0.), i64::MIN);
        assert_eq!(divide(3, 1e30), 0);
    }
}
