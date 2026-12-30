// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Picture kernels with the arithmetic of the original's MMX path. Whole
//! blocks go through 16-bit lanes and the ends through tables, which can
//! differ by one, so both are kept.

use super::surfaces::{HEIGHT, PITCH, WIDTH};
use super::{NEXT, Table, Vm};

/// table[v] is about v * weight / total, stepped as the original steps it.
pub fn step_table(weight: i32, total: i32) -> [u8; 256] {
    let mut table = [0; 256];
    if weight == 0 {
        return table;
    }
    let (weight, total) = (weight as u32, total as u32);
    let (mut counter, mut value) = (total >> 1, 0u32);
    for t in &mut table {
        *t = value as u8;
        if counter >= weight {
            counter -= weight;
        } else {
            counter = counter.wrapping_sub(weight).wrapping_add(total);
            value = value.wrapping_add(1);
        }
    }
    table
}

/// The part of `n` bytes at an address that goes in 4 and 8 byte blocks.
pub fn blocks(n: usize, address: i32) -> (usize, usize) {
    let head = address.wrapping_neg() as usize & 7;
    let start = (head & 3).min(n);
    let mut rest = n - start;
    if rest >= 4 && head & 4 != 0 {
        rest -= 4;
    }
    (start, n - rest % 4)
}

/// out = a * m + b * (256 - m), with tables at the ends.
pub fn mix_row(out: &mut [u8], a: &[u8], b: &[u8], address: i32, m: i32, ta: &[u8; 256], tb: &[u8; 256]) {
    let (start, end) = blocks(out.len(), address);
    let w = 256 - m;
    for (k, o) in out.iter_mut().enumerate().zip(a.iter().zip(b)).map(|((k, o), (a, b))| (k, (o, a, b))) {
        let (o, a, b) = o;
        *o = if k >= start && k < end {
            (((i32::from(*a) * m).wrapping_add(i32::from(*b) * w) & 0xffff) >> 8) as u8
        } else {
            ta[usize::from(*a)].wrapping_add(tb[usize::from(*b)])
        };
    }
}

impl Vm {
    /// dst = a * wa / (wa + wb) + b * wb / (wa + wb) for 24-bit rows that all
    /// have one pitch. `b` below 0x100 is a grey level.
    pub fn blend_rows(&mut self, dst: i32, a: i32, b: i32, wa: i32, wb: i32, size: (i32, i32), pitch: i32) {
        let sum = wa.wrapping_add(wb);
        let (width, height) = size;
        if sum == 0 || width <= 0 || height <= 0 {
            return;
        }
        let n = width as usize * 3;
        let (ua, ub, us) = (wa as u32 as u64, wb as u32 as u64, u64::from(sum as u32));
        let m = (ua * 256 / us) as i32;
        let grey = (b as u32) < 0x100;
        let (mut ta, tb);
        let k = (ub * u64::from(b as u32) / us) as i32;
        if grey {
            ta = [0; 256];
            for (v, t) in ta.iter_mut().enumerate() {
                *t = ((u64::from(b as u32) * ub + ua * v as u64) / us) as u8;
            }
            tb = [0; 256];
        } else {
            ta = step_table(wa, sum);
            tb = step_table(wb, sum);
        }
        let (mut ra, mut rb) = (vec![0; n], vec![0; n]);
        for y in 0..height {
            let line = y.wrapping_mul(pitch);
            self.mem.read(a.wrapping_add(line), &mut ra);
            if !grey {
                self.mem.read(b.wrapping_add(line), &mut rb);
            }
            let at = dst.wrapping_add(line);
            let Some(out) = self.mem.get_mut(at, n) else { continue };
            if grey {
                let (start, end) = blocks(n, at);
                for (i, (o, v)) in out.iter_mut().zip(&ra).enumerate() {
                    *o = if i >= start && i < end {
                        ((i32::from(*v) * m >> 8) + k).min(255) as u8
                    } else {
                        ta[usize::from(*v)]
                    };
                }
            } else {
                mix_row(out, &ra, &rb, at, m, &ta, &tb);
            }
        }
    }

    /// Surface 0 from another one at a brightness from 0 to 255.
    pub(crate) fn show_at_level(&mut self, source: i32, level: i32) {
        let (to, from) = (self.surface(0), self.surface(source));
        let size = to.pitch.wrapping_mul(to.height);
        match level {
            0 => self.mem.fill(to.pixels, size, 0),
            255 => self.mem.copy(to.pixels, from.pixels, size),
            _ => {
                let area = (to.width, to.height);
                self.blend_rows(to.pixels, from.pixels, 0, level, 255 - level, area, to.pitch);
            }
        }
    }

    /// Transition through a rule picture. Bit 31 of `t` inverts the rule and
    /// bit 30 makes a hard edge. `b` of zero stands for black.
    pub fn rule_blend(&mut self, dst: i32, a: i32, b: i32, rule: i32, pixels: i32, t: i32) {
        let n = (pixels.wrapping_mul(3) as u32 >> 2) as usize * 4;
        if n == 0 || n > 0x1000_0000 {
            return;
        }
        let (invert, hard, value) = (t < 0, t & 0x4000_0000 != 0, t & 0x3fff_ffff);
        let threshold = i32::from((0x100 - value) as i16);
        // One entry for each byte of the rule.
        let mut weight = [0i32; 256];
        for (r, w) in weight.iter_mut().enumerate() {
            let r = r as i32 ^ if invert { 0xff } else { 0 };
            let sum = r + value;
            *w = if hard {
                (r > threshold).into()
            } else if sum >> 16 != 0 {
                255
            } else {
                ((sum & 0xffff) - 255).clamp(0, 255)
            };
        }
        const PART: usize = 1 << 14;
        let (mut r, mut x, mut y) = (vec![0; PART], vec![0; PART], vec![0; PART]);
        for at in (0..n).step_by(PART) {
            let len = PART.min(n - at);
            let step = at as i32;
            self.mem.read(rule.wrapping_add(step), &mut r[..len]);
            self.mem.read(a.wrapping_add(step), &mut x[..len]);
            if b != 0 {
                self.mem.read(b.wrapping_add(step), &mut y[..len]);
            }
            let Some(out) = self.mem.get_mut(dst.wrapping_add(step), len) else { return };
            for (((o, r), x), y) in out.iter_mut().zip(&r).zip(&x).zip(&y) {
                let k = weight[usize::from(*r)];
                *o = if hard {
                    if k != 0 { *x } else { *y }
                } else {
                    let far = if b == 0 { 0 } else { i32::from(*y) * (256 - k) };
                    ((i32::from(*x) * k + far).min(0xffff) >> 8) as u8
                };
            }
        }
    }

    /// Clip a rectangle to a surface size, moving the source origins along.
    pub(crate) fn clip(rect: &mut [i32; 4], from: &mut [[i32; 2]], w: i32, h: i32) -> bool {
        if w < rect[0] || h < rect[1] {
            return false;
        }
        for k in 0..2 {
            if rect[k] < 0 {
                if rect[k + 2] < 1 {
                    return false;
                }
                for f in from.iter_mut() {
                    f[k] -= rect[k];
                }
                rect[k] = 0;
            }
        }
        rect[2] = rect[2].min(w);
        rect[3] = rect[3].min(h);
        rect[2] > rect[0] && rect[3] > rect[1]
    }
}

pub fn register(t: &mut Table) {
    // Surface 0 from surface 1 at a brightness. The same level again and
    // 256 change nothing.
    t.on(0x0500, |vm, c, i| {
        let level = vm.v(c, i, 0)?;
        vm.globals.insert(0x48_80d8, level);
        if level != 0x100 && level != vm.paint.level {
            vm.paint.level = level;
            vm.show_at_level(1, level);
        }
        Ok(NEXT)
    });
    // Any surface at the brightness of the last 0500, and then a repaint.
    t.on(0x04c6, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if n != 0 {
            let level = vm.global_or(0x48_80d8, 0x100);
            vm.paint.level = -1;
            if !matches!(level, 0x100 | -1) {
                vm.paint.level = level;
                vm.show_at_level(n, level);
            }
        }
        if vm.v(c, i, 1)? != 0 {
            vm.invalidate_all();
            vm.shown = true;
        }
        Ok(NEXT)
    });
    // Two surfaces, or one and a grey level, mixed into a rectangle.
    t.on(0x04f6, |vm, c, i| {
        let [dst, x, y, a, ax, ay, b, bx, by, w, h, wa, wb] = vm.vs(c, i)?;
        let to = vm.surface(dst);
        let sa = vm.surface(a);
        let mut rect = [x, y, x.wrapping_add(w), y.wrapping_add(h)];
        let mut from = [[ax, ay], [bx, by]];
        if !Vm::clip(&mut rect, &mut from, to.width, to.height) {
            return Ok(NEXT);
        }
        let at = to.pixels.wrapping_add(to.bytes * rect[0] + to.pitch * rect[1]);
        let pa = sa.pixels.wrapping_add(sa.pitch * from[0][1] + sa.bytes * from[0][0]);
        let shift = sa.bytes * from[1][0];
        let pb = if b < 0 {
            (b & 0xff).wrapping_add(shift)
        } else {
            let sb = vm.surface(b & 0xff);
            sb.pixels.wrapping_add(sb.pitch * from[1][1] + shift)
        };
        let size = (rect[2] - rect[0], rect[3] - rect[1]);
        vm.blend_rows(at, pa, pb, wa, wb, size, to.pitch);
        if dst == vm.display() {
            vm.shown = true;
        }
        Ok(NEXT)
    });
    // A rule transition between surfaces.
    t.on(0x0568, |vm, c, i| {
        let [dst, a, b, rule, t] = vm.vs(c, i)?;
        let t = if t & 0x3fff_ffff > 0x200 { (t & 0x3fff_f000) + 0x200 } else { t };
        let pixels = vm.field(dst, HEIGHT).wrapping_mul(vm.field(dst, WIDTH));
        let of = |n: i32| vm.surface(n).pixels;
        let (d, a, r) = (of(dst), of(a), of(rule));
        let b = if b == -1 { 0 } else { of(b) };
        debug_assert!(vm.field(dst, PITCH) >= 0);
        vm.rule_blend(d, a, b, r, pixels, t);
        if dst == vm.display() {
            vm.invalidate_all();
            vm.shown = true;
        }
        Ok(NEXT)
    });
    t.on(0x07d0, |vm, c, i| {
        let [l, t, r, b] = vm.vs(c, i)?;
        vm.invalidate(l, t, r, b);
        vm.shown = true;
        Ok(NEXT)
    });
    // Sleep ends the frame. The host waits for the time.
    t.on(0x002a, |vm, c, i| {
        let ms = vm.v(c, i, 0)?;
        vm.sleep = vm.sleep.max(ms);
        vm.shown = true;
        Ok(NEXT)
    });
}
