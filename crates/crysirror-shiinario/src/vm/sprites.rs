// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Sprite lists and the compositor. A list is a table of 32-byte entries:
//! picture, frame, flags, priority, x, y, value for hit tests, tint.
//! Bit 31 of the flags shows the entry, bits 26 and 27 are special modes,
//! bits 28 to 30 the blend mode and bits 0 to 8 its alpha.

use super::draw::{mix_row, step_table};
use super::pictures::Run;
use super::surfaces::COUNT;
use super::{FAIL, NEXT, Table, Vm};

pub const ENTRY: i32 = 0x20;

pub struct State {
    counts: [i32; 256],
    list: usize,
}

impl Default for State {
    fn default() -> Self {
        Self { counts: [0; 256], list: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Plain,
    Alpha,
    Tint,
    Add,
    Silhouette,
    /// Alpha left out.
    Opaque,
    /// The alpha as grey.
    Mask,
}

struct Blend {
    kind: Kind,
    alpha: i32,
    t1: [u8; 256],
    t2: [u8; 256],
    tint: [i32; 3],
    /// Share of the tint in every channel.
    part: [u8; 3],
}

impl Blend {
    fn new(flags: i32, tint: i32) -> Self {
        let alpha = flags & 0x1ff;
        let (kind, alpha) = if flags & 0x0800_0000 != 0 {
            (Kind::Opaque, 0)
        } else if flags & 0x0400_0000 != 0 {
            (Kind::Mask, 0)
        } else {
            match flags >> 28 & 7 {
                0 => (Kind::Plain, 0),
                4 => (Kind::Alpha, alpha),
                2 => (Kind::Tint, alpha.min(0x100)),
                6 => (Kind::Silhouette, alpha.min(0x100)),
                1 => (Kind::Add, alpha),
                _ => (Kind::Add, alpha.min(0x100)),
            }
        };
        let t1 = step_table(alpha, 256);
        let t2 = step_table(256 - alpha, 256);
        let tint = [tint & 0xff, tint >> 8 & 0xff, tint >> 16 & 0xff];
        Self { kind, alpha, t1, t2, tint, part: tint.map(|c| t1[c as usize]) }
    }
    fn far(&self, v: u8) -> u8 {
        self.t2[usize::from(v)]
    }
    fn near(&self, v: u8) -> u8 {
        self.t1[usize::from(v)]
    }
}

#[inline]
fn toward(d: &mut u8, s: i32, alpha: i32) {
    let v = i32::from(*d);
    *d = ((s - v) * alpha >> 8).wrapping_add(v) as u8;
}
#[inline]
fn toward3(d: &mut [u8], s: [i32; 3], alpha: i32) {
    for (d, s) in d.iter_mut().zip(s) {
        toward(d, s, alpha);
    }
}
fn add(d: &mut u8, v: i32) {
    *d = (i32::from(*d) + v).min(255) as u8;
}
fn ints(b: &[u8]) -> [i32; 3] {
    [b[0].into(), b[1].into(), b[2].into()]
}

/// `n` pixels of a run into `row`, which is at `address` in guest memory.
fn draw_run(method: i32, src: &[u8], row: &mut [u8], address: i32, b: &Blend) {
    let pixels = row.len() / 3;
    match (b.kind, method) {
        (Kind::Plain | Kind::Opaque, 2) => row.copy_from_slice(&src[..row.len()]),
        (Kind::Plain | Kind::Opaque, 3) => {
            for d in row.chunks_exact_mut(3) {
                d.copy_from_slice(&src[..3]);
            }
        }
        (Kind::Plain | Kind::Alpha, 4) => {
            for (d, s) in row.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                let a = if b.kind == Kind::Alpha { b.near(s[0]) } else { s[0] };
                match a {
                    0xff => d.copy_from_slice(&s[1..4]),
                    0 => {}
                    a => toward3(d, ints(&s[1..]), a.into()),
                }
            }
        }
        (Kind::Plain, _) | (Kind::Alpha, 5..) => {
            let a = if b.kind == Kind::Alpha { b.near(src[0]) } else { src[0] };
            for d in row.chunks_exact_mut(3) {
                toward3(d, ints(&src[1..]), a.into());
            }
        }
        (Kind::Alpha, 2) => {
            let old = row.to_vec();
            mix_row(row, &src[..old.len()], &old, address, b.alpha, &b.t1, &b.t2);
        }
        (Kind::Alpha, _) => {
            // One colour. Whole groups of 8 pixels from an aligned one do
            // not go through the table.
            let c = [0, 1, 2].map(|k| (i32::from(src[k]) * b.alpha >> 8) as u8);
            let (mut from, mut to) = (0, 0);
            if pixels >= 15 {
                while address.wrapping_add(3 * from as i32) & 7 != 0 {
                    from += 1;
                }
                to = from + ((pixels - from) & !7);
            }
            let w = 256 - b.alpha;
            for (k, d) in row.chunks_exact_mut(3).enumerate() {
                for (d, c) in d.iter_mut().zip(c) {
                    let far = if (from..to).contains(&k) {
                        (i32::from(*d) * w >> 8).min(255) as u8
                    } else {
                        b.far(*d)
                    };
                    *d = far.wrapping_add(c);
                }
            }
        }
        (Kind::Tint, 2) => {
            let (mut from, mut to) = (0, 0);
            if pixels >= 15 {
                from = (address & 3) as usize;
                if address.wrapping_add(3 * from as i32) & 4 != 0 {
                    from += 4;
                }
                to = from + ((pixels - from) & !7);
            }
            for (k, (d, s)) in row.iter_mut().zip(src).enumerate() {
                let c = i32::from(*s);
                *d = if (from..to).contains(&(k / 3)) {
                    ((((b.tint[k % 3] - c) * b.alpha & 0xffff) >> 8) + c) as u8
                } else {
                    b.far(*s).wrapping_add(b.part[k % 3])
                };
            }
        }
        (Kind::Tint, 3) => {
            for d in row.chunks_exact_mut(3) {
                for k in 0..3 {
                    d[k] = b.far(src[k]).wrapping_add(b.part[k]);
                }
            }
        }
        (Kind::Tint, _) => {
            for (n, d) in row.chunks_exact_mut(3).enumerate() {
                let s = &src[if method == 4 { 4 * n } else { 0 }..];
                let c = [0, 1, 2].map(|k| i32::from(b.far(s[k + 1])) + i32::from(b.part[k]));
                toward3(d, c, s[0].into());
            }
        }
        (Kind::Add, 2) => {
            let (mut from, mut to) = (0, 0);
            if pixels >= 5 {
                from = address.wrapping_neg() as usize & 7;
                to = from + ((row.len() - from) & !7);
            }
            for (k, (d, s)) in row.iter_mut().zip(src).enumerate() {
                let v = if (from..to).contains(&k) {
                    (i32::from(*s) * b.alpha & 0xffff) >> 8
                } else {
                    b.near(*s).into()
                };
                add(d, v);
            }
        }
        (Kind::Add, _) => {
            for (n, d) in row.chunks_exact_mut(3).enumerate() {
                let (a, s) = match method {
                    3 => (256, src),
                    4 => (i32::from(src[4 * n]), &src[4 * n + 1..]),
                    _ => (i32::from(src[0]), &src[1..]),
                };
                for k in 0..3 {
                    add(&mut d[k], i32::from(b.near(s[k])) * a >> 8);
                }
            }
        }
        (Kind::Opaque, 4) => {
            for (d, s) in row.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                d.copy_from_slice(&s[1..4]);
            }
        }
        // The original writes blue, green, blue here.
        (Kind::Opaque, _) => {
            for d in row.chunks_exact_mut(3) {
                d.copy_from_slice(&[src[1], src[2], src[1]]);
            }
        }
        (Kind::Mask, 2 | 3) => row.fill(0xff),
        (Kind::Mask, 4) => {
            for (d, s) in row.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                d.fill(s[0]);
            }
        }
        (Kind::Mask, _) => row.fill(src[0]),
        (Kind::Silhouette, _) => {
            for (n, d) in row.chunks_exact_mut(3).enumerate() {
                let a = src[if method == 4 { 4 * n } else { 0 }];
                toward3(d, b.tint, b.near(a).into());
            }
        }
    }
}

/// Opaque pixels of a silhouette. Groups before and after the aligned blocks
/// add whole words, so a carry reaches the next byte.
fn paint_solid(row: &mut [u8], address: i32, b: &Blend) {
    let mut n = row.len() / 3;
    let mut d = 0;
    let table = |row: &mut [u8], d: &mut usize, pixels: usize| {
        for k in 0..pixels * 3 {
            row[*d + k] = b.far(row[*d + k]).wrapping_add(b.part[k % 3]);
        }
        *d += pixels * 3;
    };
    let words = |row: &mut [u8], d: &mut usize| {
        for j in 0..3 {
            let (mut v, mut more) = ([0; 4], [0; 4]);
            for k in 0..4 {
                v[k] = b.far(row[*d + k]);
                more[k] = b.part[(j * 4 + k) % 3];
            }
            let sum = u32::from_le_bytes(v).wrapping_add(u32::from_le_bytes(more));
            row[*d..*d + 4].copy_from_slice(&sum.to_le_bytes());
            *d += 4;
        }
    };
    if n < 15 {
        return table(row, &mut d, n);
    }
    let head = (address & 3) as usize;
    table(row, &mut d, head);
    n -= head;
    if address.wrapping_add(d as i32) & 4 != 0 {
        words(row, &mut d);
        n -= 4;
    }
    for k in 0..(n >> 3) * 24 {
        toward(&mut row[d + k], b.tint[k % 3], b.alpha);
    }
    d += (n >> 3) * 24;
    n &= 7;
    if n >= 4 {
        words(row, &mut d);
        n -= 4;
    }
    table(row, &mut d, n);
}

/// The flags that an entry is drawn with, or None when nothing would show.
fn drawable(flags: i32) -> Option<i32> {
    if flags & 0x0c00_0000 != 0 {
        return Some(flags);
    }
    let (mode, alpha) = (flags >> 28 & 7, flags & 0x1ff);
    let plain = flags & !0x7000_0000;
    match mode {
        0 => Some(flags),
        1 | 5 | 6 | 7 => (alpha != 0).then_some(flags),
        4 if alpha == 0 => None,
        4 if alpha >= 0x100 => Some(plain),
        4 => Some(flags),
        _ if alpha == 0 => Some(plain),
        _ => Some(flags),
    }
}

pub struct Target {
    pub pixels: i32,
    pub width: i32,
    pub height: i32,
    pub pitch: i32,
}

impl Vm {
    /// Draw entries into a 24-bit picture in the order of their priority.
    pub fn compose(&mut self, entries: i32, count: i32, to: &Target, clip: Option<[i32; 4]>) {
        let [mut l, mut t, mut r, mut b] = clip.unwrap_or([0, 0, to.width, to.height]);
        l = l.max(0);
        t = t.max(0);
        r = r.min(to.width);
        b = b.min(to.height);
        if l >= r || t >= b {
            return;
        }
        let mut order = Vec::new();
        for k in 0..count {
            let e = entries.wrapping_add(k * ENTRY);
            let flags = self.mem.i32(e + 8);
            if flags < 0
                && let Some(flags) = drawable(flags)
            {
                order.push((self.mem.i32(e + 0xc) as u32, e, flags));
            }
        }
        order.sort_by_key(|(priority, ..)| *priority);
        let area = Target {
            pixels: to.pixels.wrapping_add(t * to.pitch + l * 3),
            width: r - l,
            height: b - t,
            pitch: to.pitch,
        };
        for (_, e, flags) in order {
            self.draw_entry(e, flags, &area, (l, t));
        }
    }

    fn draw_entry(&mut self, e: i32, flags: i32, to: &Target, origin: (i32, i32)) {
        let Some(area) = self.clip_entry(e, origin, to.width, to.height) else { return };
        let blend = Blend::new(flags, self.mem.i32(e + 0x1c));
        let mut parts: Vec<(i32, i32, Run)> = Vec::new();
        for k in 0..area.rows {
            let row = self.mem.i32(area.row + 4 * k);
            let dst = to.pixels.wrapping_add((area.y + k) * to.pitch + area.x * 3);
            parts.clear();
            self.runs(row, area.skip, area.visible, |x, n, run| parts.push((x, n, *run)));
            if blend.kind == Kind::Silhouette {
                self.silhouette_row(&parts, dst, &blend);
            } else {
                for (x, n, run) in &parts {
                    self.row_part(run, *n, dst.wrapping_add(x * 3), &blend);
                }
            }
        }
    }

    fn row_part(&mut self, run: &Run, n: i32, at: i32, blend: &Blend) {
        let bytes = match run.method {
            ..=1 => return,
            2 => n as usize * 3,
            3 => 3,
            4 => n as usize * 4,
            _ => 4,
        };
        let mut src = std::mem::take(&mut self.pictures.scratch);
        if src.len() < bytes {
            src.resize(bytes, 0);
        }
        self.mem.read(run.data, &mut src[..bytes]);
        if let Some(row) = self.mem.get_mut(at, n as usize * 3) {
            draw_run(run.method, &src[..bytes], row, at, blend);
        }
        self.pictures.scratch = src;
    }

    /// Opaque runs are only counted and drawn where the next run begins that
    /// is not of method 1 to 3. Runs of method 1 move the place meanwhile.
    fn silhouette_row(&mut self, parts: &[(i32, i32, Run)], dst: i32, blend: &Blend) {
        let (mut d, mut pending) = (0, 0);
        for (_, n, run) in parts {
            if pending > 0 && !matches!(run.method, 1..=3) {
                self.solid(dst.wrapping_add(d * 3), pending, blend);
                d += pending;
                pending = 0;
            }
            match run.method {
                ..=1 => d += n,
                2 | 3 => pending += n,
                _ => {
                    self.row_part(run, *n, dst.wrapping_add(d * 3), blend);
                    d += n;
                }
            }
        }
        if pending > 0 {
            self.solid(dst.wrapping_add(d * 3), pending, blend);
        }
    }
    fn solid(&mut self, at: i32, n: i32, blend: &Blend) {
        if let Some(row) = self.mem.get_mut(at, n as usize * 3) {
            paint_solid(row, at, blend);
        }
    }

    /// From the highest priority down, the value of the first entry that has
    /// a run other than transparent at a point.
    pub fn hit_test(&self, entries: i32, count: i32, x: i32, y: i32) -> i32 {
        let mut order: Vec<(u32, i32)> = (0..count)
            .rev()
            .map(|k| entries.wrapping_add(k * ENTRY))
            .map(|e| (self.mem.i32(e + 0xc) as u32, e))
            .collect();
        order.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
        for (_, e) in order {
            let v = |k: i32| self.mem.i32(e + k);
            // A missing picture ends the search.
            let Some(f) = self.frame(self.picture(v(0)), v(4), true) else { return -1 };
            let (dx, dy) = (x - f.x.wrapping_add(v(0x10)), y - f.y.wrapping_add(v(0x14)));
            if !(0..f.width).contains(&dx) || !(0..f.height).contains(&dy) {
                continue;
            }
            let row = self.mem.i32(f.row(dy));
            if row == 0 {
                continue;
            }
            let mut solid = false;
            self.runs(row, dx, 1, |_, _, run| solid = run.method != 0);
            if solid {
                return v(0x18);
            }
        }
        -1
    }

    pub(crate) fn list_entry(&self) -> (i32, i32) {
        let s = &self.sprites;
        (self.table(s.list as i32), s.counts[s.list])
    }
    pub(crate) fn add_entry(&mut self, fields: [i32; 8]) {
        let (table, count) = self.list_entry();
        let e = table.wrapping_add(count * ENTRY);
        for (k, v) in fields.into_iter().enumerate() {
            self.mem.set32(e + 4 * k as i32, v);
        }
        self.sprites.counts[self.sprites.list] = count + 1;
    }

    /// BitBlt SRCCOPY between 24-bit surfaces, clipped to both.
    #[allow(clippy::too_many_arguments)]
    pub fn bit_blt(&mut self, dst: i32, x: i32, y: i32, w: i32, h: i32, src: i32, sx: i32, sy: i32) {
        if !(0..COUNT).contains(&src) {
            return;
        }
        let (d, s) = (self.surface(dst), self.surface(src));
        if d.pixels == 0 || s.pixels == 0 {
            return;
        }
        let lx = 0.max(-x).max(-sx);
        let ly = 0.max(-y).max(-sy);
        let w = w.min(d.width - x).min(s.width - sx) - lx;
        let h = h.min(d.height - y).min(s.height - sy) - ly;
        if w <= 0 || h <= 0 {
            return;
        }
        let bytes = d.bytes.max(3);
        for row in 0..h {
            let to = d.pixels + (y + ly + row) * d.pitch + (x + lx) * bytes;
            let from = s.pixels + (sy + ly + row) * s.pitch + (sx + lx) * bytes;
            self.mem.copy(to, from, w * bytes);
        }
    }

    fn copy_pixel(&mut self, to: i32, from: i32) {
        let mut p = [0; 3];
        self.mem.read(from, &mut p);
        self.mem.write(to, &p);
    }

    /// StretchBlt SRCCOPY with the nearest pixels.
    pub fn stretch_copy(&mut self, dst: i32, to: [i32; 4], src: i32, from: [i32; 4]) {
        let ([x, y, w, h], [sx, sy, sw, sh]) = (to, from);
        if w == sw && h == sh {
            return self.bit_blt(dst, x, y, w, h, src, sx, sy);
        }
        if w == 0 || h == 0 || sw == 0 || sh == 0 {
            return;
        }
        let (d, s) = (self.surface(dst), self.surface(src));
        let scale = |k: i32, a: i32, b: i32| (i64::from(k) * i64::from(a) / i64::from(b)) as i32;
        for row in 0..h.abs() {
            let (ty, fy) = (y + row, sy + scale(row, sh, h));
            if !(0..d.height).contains(&ty) || !(0..s.height).contains(&fy) {
                continue;
            }
            for col in 0..w.abs() {
                let (tx, fx) = (x + col, sx + scale(col, sw, w));
                if (0..d.width).contains(&tx) && (0..s.width).contains(&fx) {
                    self.copy_pixel(
                        d.pixels + ty * d.pitch + tx * 3,
                        s.pixels + fy * s.pitch + fx * 3,
                    );
                }
            }
        }
    }

    /// The engine's own stretch, in steps of 16.16 with a table of the byte
    /// steps of every column. The table is not shifted with a left clip.
    fn soft_stretch(&mut self, dst: i32, to: [i32; 4], src: i32, from: [i32; 4]) {
        let ([dx, dy, dw, dh], [sx, sy, sw, sh]) = (to, from);
        if dw == 0 || dh == 0 {
            return;
        }
        let (d, s) = (self.surface(dst), self.surface(src));
        let step = |a: i32, b: i32| ((i64::from(a) << 16) / i64::from(b)) as i32;
        let (xs, ys) = (step(sw, dw), step(sh, dh));
        let mut table = Vec::new();
        let (mut previous, mut acc) = (sx * 3, 0i32);
        for _ in 0..d.width.max(0) {
            let position = ((acc >> 16) + sx) * 3;
            table.push(position - previous);
            previous = position;
            acc = acc.wrapping_add(xs);
        }
        let skip = if dx < 0 { xs.wrapping_mul(dx).wrapping_neg() >> 16 } else { 0 };
        let mut acc = if dy < 0 { ys.wrapping_mul(dy).wrapping_neg() } else { 0 };
        let base = s.pixels.wrapping_add(skip * 3 + s.pitch * sy);
        for y in dy.max(0)..(dy + dh).min(self.height) {
            let mut p = base.wrapping_add((acc >> 16) * s.pitch);
            for x in dx.max(0)..(dx + dw).min(d.width) {
                p = p.wrapping_add(table[x as usize]);
                self.copy_pixel(d.pixels + y * d.pitch + x * 3, p);
            }
            acc = acc.wrapping_add(ys);
        }
    }

    fn target(&self, n: i32) -> Option<Target> {
        let s = self.surface(n);
        ((0..COUNT).contains(&n) && s.pixels != 0).then_some(Target {
            pixels: s.pixels,
            width: s.width,
            height: s.height,
            pitch: s.pitch,
        })
    }
}

pub fn register(t: &mut Table) {
    t.on(0x04b8, |vm, c, i| {
        vm.sprites.list = (vm.v(c, i, 0)? & 0xff) as usize;
        Ok(NEXT)
    });
    t.on(0x04b7, |vm, c, i| vm.set(c, i, 0, vm.sprites.list as i32));
    t.on(0x04b9, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        vm.set(c, i, 1, vm.table(n))
    });
    t.on(0x04ba, |vm, _, _| {
        vm.sprites.counts[vm.sprites.list] = 0;
        Ok(NEXT)
    });
    t.on(0x04bb, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        vm.sprites.counts[vm.sprites.list] = n;
        Ok(NEXT)
    });
    t.on(0x04bc, |vm, c, i| {
        let n = vm.list_entry().1;
        vm.set(c, i, 0, n)
    });
    t.on(0x04bd, |vm, c, i| {
        let fields = vm.vs(c, i)?;
        vm.add_entry(fields);
        Ok(NEXT)
    });
    t.on(0x04c4, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if let Some(to) = vm.target(n) {
            let (table, count) = vm.list_entry();
            vm.compose(table, count, &to, None);
        }
        Ok(NEXT)
    });
    t.on(0x04c5, |vm, c, i| {
        let [n, l, t, r, b] = vm.vs(c, i)?;
        if let Some(to) = vm.target(n) {
            let (table, count) = vm.list_entry();
            vm.compose(table, count, &to, Some([l, t, r, b]));
        }
        Ok(NEXT)
    });
    t.on(0x04c7, |vm, c, i| {
        let [x, y] = vm.vs(c, i)?;
        let (table, count) = vm.list_entry();
        let hit = vm.hit_test(table, count, x, y);
        vm.set(c, i, 2, hit)
    });
    t.on(0x04c8, |vm, c, i| {
        let [n, frame] = vm.vs(c, i)?;
        let Some(f) = vm.frame(vm.picture(n), frame, true) else { return Ok(FAIL) };
        vm.set(c, i, 2, f.x)?;
        vm.set(c, i, 3, f.y)?;
        vm.set(c, i, 4, f.x.wrapping_add(f.width))?;
        vm.set(c, i, 5, f.y.wrapping_add(f.height))
    });
    t.on(0x04cb, |vm, c, i| {
        let [n, frame] = vm.vs(c, i)?;
        let Some(f) = vm.frame(vm.picture(n), frame, true) else { return Ok(FAIL) };
        vm.set(c, i, 2, f.width)?;
        vm.set(c, i, 3, f.height)
    });
    t.on(0x04c9, |vm, c, i| {
        let [n, frame] = vm.vs(c, i)?;
        let has = vm.frame(vm.picture(n), frame, true).is_some();
        vm.set(c, i, 2, has.into())
    });
    // Slots that run before and after a repaint.
    t.on(0x04d3, |vm, c, i| vm.set_global(c, i, 0x48_80b0));
    t.on(0x04d4, |vm, c, i| vm.set_global(c, i, 0x48_80b4));
    t.on(0x051e, |vm, c, i| {
        let [dst, x, y, w, h, src, sx, sy, sw, sh, rop] = vm.vs(c, i)?;
        let (to, from) = ([x, y, w, h], [sx, sy, sw, sh]);
        match rop {
            ..0 => vm.soft_stretch(dst, to, src, from),
            0x00cc_0020 => vm.stretch_copy(dst, to, src, from),
            _ => return Ok(FAIL),
        }
        if dst == vm.display() {
            if vm.version < 240 {
                vm.invalidate(x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h));
            } else {
                vm.presented(x, y, x + w, y + h);
            }
            vm.shown = true;
        }
        Ok(NEXT)
    });
    // Copy between surfaces, clipped to the destination only.
    t.on(0x04e2, |vm, c, i| {
        let [dst, x, y, w, h, src, sx, sy] = vm.vs(c, i)?;
        let (d, s) = (vm.surface(dst), vm.surface(src));
        let mut rect = [x, y, x.wrapping_add(w), y.wrapping_add(h)];
        let mut from = [[sx, sy]];
        if !Vm::clip(&mut rect, &mut from, d.width, d.height) {
            return Ok(NEXT);
        }
        let [[sx, sy]] = from;
        for row in 0..rect[3] - rect[1] {
            let to = d.pixels + (rect[1] + row) * d.pitch + rect[0] * d.bytes;
            let at = s.pixels.wrapping_add((sy + row) * s.pitch + sx * s.bytes);
            vm.mem.copy(to, at, (rect[2] - rect[0]) * s.bytes);
        }
        // The skipped fade of the start-up scripts relies on a repaint of
        // what was copied to the display surface.
        if dst == vm.display() {
            let [l, t, r, b] = rect;
            vm.invalidate(l, t, r, b);
            vm.shown = true;
        }
        Ok(NEXT)
    });
}

/// 04BD of 2.34: the alpha and the tint are operands of their own.
pub fn register_early(t: &mut Table) {
    t.on(0x04bd, |vm, c, i| {
        let v: [i32; 7] = vm.vs(c, i)?;
        let mut fields = [v[0], v[1], v[2], v[3], v[4], v[5], v[6], 0];
        let mut next = 7;
        if i.raw[0] != 0 {
            fields[2] |= vm.v(c, i, next)?;
            next += 1;
        }
        if i.raw[1] != 0 {
            for k in 0..3 {
                fields[7] |= (vm.v(c, i, next + k)? & 0xff) << (8 * k);
            }
        }
        vm.add_entry(fields);
        Ok(NEXT)
    });
}

