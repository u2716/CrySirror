// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Own versions of the embedded routines that work on whole pictures. They
//! give the bytes of the x86 code, with 16-bit lanes that wrap where the MMX
//! code has them. From OpenShiina 0.6.0 (ScnVm.NativeKernels.cs, Subpixel32,
//! Enlarge32, Scale32Sse and Blur32). Positions are in 1/16 pixels.

use super::Vm;
use super::memory::Memory;
use super::native::Call;

type Px = [u16; 4];

/// Rows of a picture: the first byte, the distance of the rows, and their
/// number and size.
#[derive(Clone, Copy)]
struct Rows {
    at: i32,
    pitch: i32,
    count: i32,
    bytes: i32,
}

impl Rows {
    fn new(at: i32, pitch: i32, count: i32, bytes: i32) -> Self {
        Self { at, pitch, count, bytes }
    }
    fn span(self) -> (i64, i64) {
        let last = i64::from(self.at) + i64::from(self.pitch) * i64::from(self.count - 1);
        let first = i64::from(self.at);
        (first.min(last), first.max(last) + i64::from(self.bytes))
    }
    fn apart(self, other: Self) -> bool {
        let (a, b) = (self.span(), other.span());
        a.1 <= b.0 || b.1 <= a.0
    }
    /// All of it is memory, and sizes are those of pictures.
    fn present(self, mem: &mut Memory) -> bool {
        let (from, to) = self.span();
        self.count > 0
            && self.bytes > 0
            && to - from < 1 << 28
            && i32::try_from(from).is_ok_and(|at| mem.get_mut(at, (to - from) as usize).is_some())
    }
}

fn px(row: &[u8], at: usize) -> Px {
    [0, 1, 2, 3].map(|k| u16::from(row[at * 4 + k]))
}
fn mul(a: Px, b: Px) -> Px {
    [0, 1, 2, 3].map(|k| a[k].wrapping_mul(b[k]))
}
fn add(a: Px, b: Px) -> Px {
    [0, 1, 2, 3].map(|k| a[k].wrapping_add(b[k]))
}
fn shr(a: Px, n: u32) -> Px {
    a.map(|v| v >> n)
}
fn put(row: &mut [u8], at: usize, v: Px) {
    for k in 0..4 {
        row[at * 4 + k] = v[k].min(255) as u8;
    }
}

/// Source rows as the routines read them, each kept while it is used again.
struct Source {
    rows: Rows,
    kept: [(i32, Vec<u8>); 2],
}
impl Source {
    fn new(rows: Rows) -> Self {
        Self { rows, kept: [(-1, vec![]), (-1, vec![])] }
    }
    /// Rows `y` and `y + 1`.
    fn pair(&mut self, mem: &Memory, y: i32, two: bool) -> (&[u8], &[u8]) {
        if self.kept[0].0 != y && self.kept[1].0 == y {
            self.kept.swap(0, 1);
        }
        for k in 0..1 + usize::from(two) {
            let want = y + k as i32;
            if self.kept[k].0 != want {
                let slot = &mut self.kept[k];
                slot.0 = want;
                slot.1.resize(self.rows.bytes as usize, 0);
                mem.read(self.rows.at + want * self.rows.pitch, &mut slot.1);
            }
        }
        (&self.kept[0].1, &self.kept[1].1)
    }
}

// ---- subpixel32

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Top,
    Middle,
    Bottom,
}

/// The builds of the routine differ at the last row and column.
#[derive(Clone, Copy, PartialEq)]
enum Build {
    /// The mean of four pixels in the last column.
    Mean,
    /// The same without a partly covered last row that takes two source rows.
    MeanWithoutLast,
    /// The last column has weights.
    Weighted,
}

/// A rectangle to another place without scaling. l: dst, pitch, x, y, width,
/// height, src, pitch, x, y.
fn subpixel(vm: &mut Vm, call: Call, build: Build) -> bool {
    let l = |k| vm.l(call, k);
    let (dst, dst_pitch, dx, dy, w, h) = (l(0), l(1), l(2), l(3), l(4), l(5));
    let (src, src_pitch, sx, sy) = (l(6), l(7), l(8), l(9));
    if [dx, dy, sx, sy, w, h].iter().any(|v| *v < 0) {
        return true;
    }
    let part = |v: i32| v.wrapping_neg() & 15;
    let (ax, bx, ay, by) = (part(dx), part(sx), part(dy), part(sy));
    let weights = [(bx - ax) & 15, (ax - bx) & 15, (by - ay) & 15, (ay - by) & 15].map(|v| v as u16);
    let [x0, x1, y0, y1] = weights;
    let (middle, tail_x, source_tail_x) = ((w - ax) >> 4, (w - ax) & 15, (w - bx) & 15);
    let (lines, tail_y, source_tail_y) = ((h - ay) >> 4, (h - ay) & 15, (h - by) & 15);
    if !(1..=0x4000).contains(&middle) || !(1..=0x4000).contains(&lines) {
        return false;
    }

    // Kind, whether two source rows are mixed, and the source row.
    let mut plan = Vec::new();
    let mut y = 0;
    if ay != 0 {
        plan.push((Part::Top, ay > by, y));
        y += i32::from(ay >= by);
    }
    let two = ay != by;
    plan.extend((0..lines).map(|k| (Part::Middle, two, y + k)));
    if tail_y != 0 && (build != Build::MeanWithoutLast || tail_y <= source_tail_y) {
        plan.push((Part::Bottom, tail_y > source_tail_y, y + lines));
    }

    let read = plan.iter().map(|(_, two, y)| y + 1 + i32::from(*two)).max().unwrap_or(0);

    let middle = middle as usize;
    let out = usize::from(ax != 0) + middle + usize::from(tail_x != 0);
    let source = Rows::new(
        src.wrapping_add((sy >> 4) * src_pitch + (sx >> 4) * 4),
        src_pitch,
        read,
        (middle as i32 + 3) * 4,
    );
    let target = Rows::new(
        dst.wrapping_add((dy >> 4) * dst_pitch + (dx >> 4) * 4),
        dst_pitch,
        plan.len() as i32,
        out as i32 * 4,
    );
    if !source.apart(target) || !source.present(&mut vm.mem) || !target.present(&mut vm.mem) {
        return false;
    }

    let edge = |v: i32| [16, 16, 16, v as u16];
    let mixed = |v: u16, alpha: i32| [v, v, v, alpha as u16];
    let mut source = Source::new(source);
    let mut row = vec![0; out * 4];
    for (n, (part, two, y)) in plan.into_iter().enumerate() {
        let (p, q) = source.pair(&vm.mem, y, two);
        let upper = if two && part == Part::Top { mixed(y0, by) } else { [y0; 4] };
        let lower = if two && part == Part::Bottom { mixed(y1, source_tail_y) } else { [y1; 4] };
        let covered = edge(if part == Part::Top { ay } else { tail_y });
        let down = |at: usize| add(mul(px(p, at), upper), mul(px(q, at), lower));
        // The sum of a partly covered column over one source row, or its
        // weight and the shift that go with it.
        let single = |v: Px| {
            if part == Part::Middle { shr(v, 4) } else { shr(mul(v, covered), 8) }
        };
        let (mut s, mut o) = (0, 0);
        if ax != 0 {
            if ax <= bx {
                let v = if two { shr(mul(down(s), edge(ax)), 8) } else { single(mul(px(p, s), edge(ax))) };
                put(&mut row, o, v);
                s += usize::from(ax == bx);
            } else {
                let left = mixed(x0, bx);
                if two {
                    // Stored without packing, with one product added again.
                    let again = mul(mul(px(q, s), left), lower);
                    let first = add(mul(mul(px(p, s), left), upper), again);
                    let second = mul(down(s + 1), [x1; 4]);
                    let v = add(shr(add(first, second), 8), again);
                    row[..2].copy_from_slice(&v[0].to_le_bytes());
                    row[2..4].copy_from_slice(&v[1].to_le_bytes());
                } else {
                    put(&mut row, o, single(add(mul(px(p, s), left), mul(px(p, s + 1), [x1; 4]))));
                }
                s += 1;
            }
            o += 1;
        }
        let (from, to) = (s * 4, o * 4);
        let bytes = middle * 4;
        let output = &mut row[to..to + bytes];
        let (p0, p1) = (&p[from..from + bytes], &p[from + 4..from + 4 + bytes]);
        match (two, x0 == 0) {
            (false, true) => output.copy_from_slice(p0),
            (false, false) => mix(output, 4, [(p0, x0), (p1, x1)]),
            (true, across) => {
                let (q0, q1) = (&q[from..from + bytes], &q[from + 4..from + 4 + bytes]);
                if across {
                    mix(output, 4, [(p0, y0), (q0, y1)]);
                } else {
                    let w = |a: u16, b: u16| a.wrapping_mul(b);
                    mix(output, 8, [(p0, w(x0, y0)), (p1, w(x1, y0)), (q0, w(x0, y1)), (q1, w(x1, y1))]);
                }
            }
        }
        s += middle;
        o += middle;
        if tail_x != 0 {
            if tail_x <= source_tail_x {
                let v = if two {
                    shr(mul(down(s), edge(tail_x)), 8)
                } else {
                    single(mul(px(p, s), edge(tail_x)))
                };
                put(&mut row, o, v);
            } else {
                let right = if build == Build::Weighted { mixed(x1, source_tail_x) } else { [x1; 4] };
                if two && build != Build::Weighted && part == Part::Middle {
                    // The plain mean of the four pixels.
                    let sum = add(add(px(p, s), px(q, s)), add(px(p, s + 1), px(q, s + 1)));
                    put(&mut row, o, shr(sum, 2));
                } else if two {
                    let v = shr(add(mul(down(s), [x0; 4]), mul(down(s + 1), right)), 8);
                    row[o * 4..o * 4 + 2].copy_from_slice(&v[0].to_le_bytes());
                    row[o * 4 + 2..o * 4 + 4].copy_from_slice(&v[1].to_le_bytes());
                } else {
                    put(&mut row, o, single(add(mul(px(p, s), [x0; 4]), mul(px(p, s + 1), right))));
                }
            }
        }
        vm.mem.write(target.at + n as i32 * dst_pitch, &row);
    }
    true
}

/// Bytes times their weights, summed in 16 bits, shifted and packed.
fn mix<const N: usize>(out: &mut [u8], shift: u32, from: [(&[u8], u16); N]) {
    let from = from.map(|(row, w)| (&row[..out.len()], w));
    for (i, o) in out.iter_mut().enumerate() {
        let mut sum = 0u16;
        for (row, w) in from {
            sum = sum.wrapping_add(u16::from(row[i]).wrapping_mul(w));
        }
        *o = (sum >> shift).min(255) as u8;
    }
}

pub fn subpixel32(vm: &mut Vm, call: Call) -> bool {
    subpixel(vm, call, Build::Mean)
}
pub fn subpixel32_without_last(vm: &mut Vm, call: Call) -> bool {
    subpixel(vm, call, Build::MeanWithoutLast)
}
pub fn subpixel32_weighted(vm: &mut Vm, call: Call) -> bool {
    subpixel(vm, call, Build::Weighted)
}

// ---- enlarge32

/// v * 257 / s as the reciprocal of the x86 code rounds it.
struct Divider {
    multiplier: u32,
    shift: u32,
    bias: Option<u32>,
}
impl Divider {
    fn new(s: u32) -> Self {
        let shift = s.ilog2();
        if s.is_power_of_two() {
            return Self { multiplier: 0, shift, bias: None };
        }
        let dividend = 1u64 << shift << 32;
        let bias = u32::from(dividend % u64::from(s) <= u64::from(s >> 1));
        Self { multiplier: ((dividend / u64::from(s)) as u32).wrapping_add(bias ^ 1), shift, bias: Some(bias) }
    }
    fn weight(&self, v: i32) -> Px {
        let mut t = (v as u32).wrapping_mul(257);
        if let Some(bias) = self.bias {
            t = match t.checked_add(bias) {
                Some(b) => (u64::from(b) * u64::from(self.multiplier) >> 32) as u32,
                None => self.multiplier,
            };
        }
        [(t >> self.shift) as u16; 4]
    }
}

/// Weight of one of two pixels in a partly covered column or row.
fn part_weight(part: i32, whole: i32, covered: i32) -> Px {
    let product = part as u64 * 257;
    let q = (product / whole as u64) as u16;
    let alpha = (u64::from(product as u32) * covered as u64 / whole as u64) as u32 >> 4;
    [q, q, q, alpha as u16]
}
fn full_weight(covered: i32) -> Px {
    [257, 257, 257, ((257 * covered) >> 4) as u16]
}

/// Weights of the pixel or row that is reached and of the next one, if two
/// are mixed.
type Mix = (Px, Option<Px>);

/// A step along an axis: how it takes the source and where it goes on.
struct Step {
    at: i32,
    mix: Option<Mix>,
}

/// The steps of an axis from `start` (of `d` sixteenths, `s` of the source).
/// The first and last may be covered in part.
fn steps(d: i32, s: i32, source_start: i32, from: i32, to: i32) -> Option<(Vec<Step>, bool, bool)> {
    let whole = (to >> 4) - ((from + 15) >> 4);
    if !(1..=0x4000).contains(&whole) {
        return None;
    }
    let (first, last) = ((16 - (from & 15)) & 15, to & 15);
    let divider = Divider::new(s as u32);
    let mut left = (16 - (source_start & 15)).checked_mul(d)? >> 4;
    let (mut at, mut out) = (0, Vec::with_capacity(whole as usize + 2));
    let partly = |left: i32, covered: i32| -> Option<(i32, Mix)> {
        let used = covered.checked_mul(s)? >> 4;
        Some((used, if left >= used {
            (full_weight(covered), None)
        } else {
            (part_weight(left, used, covered), Some(part_weight(used - left, used, covered)))
        }))
    };
    if first != 0 {
        let (used, mix) = partly(left, first)?;
        out.push(Step { at, mix: Some(mix) });
        left -= used;
        if left <= 0 {
            at += 1;
            left += d;
        }
    }
    for _ in 0..whole {
        let mix = (left < s).then(|| (divider.weight(left), Some(divider.weight(s - left))));
        out.push(Step { at, mix });
        left -= s;
        if left <= 0 {
            at += 1;
            left += d;
        }
    }
    if last != 0 {
        out.push(Step { at, mix: Some(partly(left, last)?.1) });
    }
    Some((out, first != 0, last != 0))
}

/// A rectangle to a larger one. l: dst, pitch, left, top, right, bottom, and
/// the same of src.
pub fn enlarge32(vm: &mut Vm, call: Call) -> bool {
    let l: [i32; 12] = std::array::from_fn(|k| vm.l(call, k as i32));
    let [dst, dst_pitch, dl, dt, dr, db, src, src_pitch, sl, st, sr, sb] = l;
    let (dw, dh, sw, sh) = (dr.wrapping_sub(dl), db.wrapping_sub(dt), sr.wrapping_sub(sl), sb.wrapping_sub(st));
    if [dw, dh, sw, sh].contains(&0) {
        return true;
    }
    if [dw, dh, sw, sh, dl, dt, sl, st].iter().any(|v| *v < 0) || dw < sw || dh < sh {
        return false;
    }
    let Some((columns, has_left, _)) = steps(dw, sw, sl, dl, dr) else { return false };
    let Some((lines, has_top, has_bottom)) = steps(dh, sh, st, dt, db) else { return false };
    let pixels = columns.last().map_or(0, |c| c.at) + 2;
    let source = Rows::new(
        src.wrapping_add((st >> 4) * src_pitch + (sl >> 4) * 4),
        src_pitch,
        lines.last().map_or(0, |c| c.at) + 2,
        pixels * 4,
    );
    let target = Rows::new(
        dst.wrapping_add((dt >> 4) * dst_pitch + (dl >> 4) * 4),
        dst_pitch,
        lines.len() as i32,
        columns.len() as i32 * 4,
    );
    if !source.apart(target) || !source.present(&mut vm.mem) || !target.present(&mut vm.mem) {
        return false;
    }
    let mut source = Source::new(source);
    let mut line = vec![[0u16; 4]; pixels as usize];
    let mut row = vec![0; columns.len() * 4];
    let count = lines.len();
    for (n, step) in lines.into_iter().enumerate() {
        let mixed = step.mix.is_some_and(|m| m.1.is_some());
        let (p, q) = source.pair(&vm.mem, step.at, mixed);
        let mut covered = None;
        match step.mix {
            Some((a, Some(b))) => {
                for (x, v) in line.iter_mut().enumerate() {
                    *v = shr(add(mul(px(p, x), a), mul(px(q, x), b)), 8);
                }
            }
            whole => {
                covered = whole.map(|m| m.0);
                for (x, v) in line.iter_mut().enumerate() {
                    *v = px(p, x);
                }
            }
        }
        debug_assert!(covered.is_none() || (n == 0 && has_top) || (n + 1 == count && has_bottom));
        // Rows of one source row take the pixel that a partly covered first
        // column used up once more, up to the next that they read.
        let again = !mixed && has_left && columns[1].at == 1 && columns[0].mix.is_some_and(|m| m.1.is_none());
        for (x, step) in columns.iter().enumerate() {
            let this = if again && step.at == 1 { line[0] } else { line[step.at as usize] };
            let v = match step.mix {
                None => this,
                Some((a, None)) => shr(mul(this, a), 8),
                Some((a, Some(b))) => shr(add(mul(this, a), mul(line[step.at as usize + 1], b)), 8),
            };
            put(&mut row, x, covered.map_or(v, |w| shr(mul(v, w), 8)));
        }
        vm.mem.write(target.at + n as i32 * dst_pitch, &row);
    }
    true
}

// ---- scale32, SSE2 build

#[derive(Clone, Copy, Default)]
struct Entry {
    first: Option<f32>,
    whole: usize,
    last: Option<f32>,
}

/// The table of an axis. None where the x86 code would not end.
fn scale_table(s: u32, d: u32, source: u32, from: u32, to: u32, columns: bool, step: f32) -> Option<Vec<Entry>> {
    const MOST: u32 = 0x4000;
    let weight = |v: u32| v as i32 as f32 * step;
    let mut taken = (source & 15).wrapping_mul(d) >> 4;
    let lead = from.wrapping_neg() & 15;
    let n = (d.wrapping_sub(lead) >> 4).wrapping_add(u32::from(lead != 0));
    if n == 0 || n > MOST {
        return None;
    }
    // Steps to make. A first column inside of one source pixel sets a bit of
    // this count, not of its flags.
    let mut left = n;
    let mut table = Vec::new();
    let mut lead = (lead != 0).then_some(lead);
    while left != 0 {
        let mut e = Entry::default();
        let mut rest;
        let mut start = true;
        if let Some(lead) = lead.take() {
            rest = lead.wrapping_mul(s) >> 4;
            let have = (16 - (source & 15)).wrapping_mul(d) >> 4;
            if rest < have {
                e.last = Some(weight(rest));
                taken = taken.wrapping_add(rest);
                table.push(e);
                left -= 1;
                continue;
            }
            if taken == 0 && rest < d {
                return None;
            }
            if taken != 0 {
                if rest == have {
                    if columns {
                        left |= 0x20;
                    }
                    e.first = Some(weight(have));
                    rest = 0;
                } else if rest >= d {
                    let have = d.wrapping_sub(taken);
                    rest = rest.wrapping_add(taken).wrapping_sub(d);
                    e.first = Some(weight(have));
                } else {
                    // Its flags have a bit more, which takes it out of the
                    // loops for two and three rows only for rows.
                    rest -= have;
                    e.first = Some(weight(d.wrapping_sub(taken)));
                }
                taken = 0;
            }
            start = false;
        } else {
            rest = s;
        }
        if start && taken != 0 {
            let have = d.wrapping_sub(taken);
            rest = rest.wrapping_add(taken).wrapping_sub(d);
            e.first = Some(weight(have));
            taken = 0;
        }
        e.whole = (rest / d) as usize;
        rest %= d;
        if e.whole > MOST as usize {
            return None;
        }
        if rest != 0 {
            e.last = Some(weight(rest));
            taken = taken.wrapping_add(rest);
        }
        table.push(e);
        left -= 1;
    }
    let mut used = n as usize;
    if to & 15 != 0 {
        used += 1;
        let mut rest = (to & 15).wrapping_mul(s) >> 4;
        let mut e = Entry::default();
        if taken != 0 {
            let have = d.wrapping_sub(taken).min(rest);
            e.first = Some(weight(have));
            rest -= have;
        }
        e.whole = (rest / d) as usize;
        if rest % d != 0 {
            e.last = Some(weight(rest % d));
        }
        table.push(e);
    }
    table.truncate(used);
    Some(table)
}

/// First source pixel of each entry, and the number of pixels.
fn places(table: &[Entry]) -> (Vec<usize>, usize) {
    let mut at = 0;
    let places = table
        .iter()
        .map(|e| {
            let here = at;
            at += e.whole + usize::from(e.first.is_some());
            here
        })
        .collect();
    (places, at + usize::from(table.last().is_some_and(|e| e.last.is_some())))
}

/// A rectangle to a smaller one, arguments as those of `enlarge32`.
pub fn scale32_sse(vm: &mut Vm, call: Call) -> bool {
    let l: [i32; 12] = std::array::from_fn(|k| vm.l(call, k as i32));
    let [dst, dst_pitch, dl, dt, dr, db, src, src_pitch, sl, st, sr, sb] = l;
    let sizes = [dr.wrapping_sub(dl), db.wrapping_sub(dt), sr.wrapping_sub(sl), sb.wrapping_sub(st)];
    if sizes.contains(&0) {
        return true;
    }
    if sizes.iter().chain(&[dl, dt, sl, st]).any(|v| *v < 0) {
        return false;
    }
    let [dw, dh, sw, sh] = sizes;
    let step = |size: i32| {
        let x = size as f32;
        let r = crysirror_x86::reciprocal(x);
        r + r - x * r * r
    };
    let (step_x, step_y) = (step(sw), step(sh));
    let (whole_x, whole_y) = (dw as f32 * step_x, dh as f32 * step_y);
    let Some(rows) = scale_table(sh as u32, dh as u32, st as u32, dt as u32, db as u32, false, step_y) else {
        return false;
    };
    let Some(columns) = scale_table(sw as u32, dw as u32, sl as u32, dl as u32, dr as u32, true, step_x) else {
        return false;
    };
    // The x86 code has the pixel of a partial first column in a register.
    if columns.windows(2).any(|c| c[1].first.is_some() && c[0].last.is_none()) {
        return false;
    }
    let ((at_x, width), (at_y, height)) = (places(&columns), places(&rows));
    let source = Rows::new(
        src.wrapping_add((st >> 4) * src_pitch + (sl >> 4) * 4),
        src_pitch,
        height as i32,
        width as i32 * 4,
    );
    let target = Rows::new(
        dst.wrapping_add((dt >> 4) * dst_pitch + (dl >> 4) * 4),
        dst_pitch,
        rows.len() as i32,
        columns.len() as i32 * 4,
    );
    if src_pitch <= 0
        || dst_pitch <= 0
        || !source.apart(target)
        || !source.present(&mut vm.mem)
        || !target.present(&mut vm.mem)
    {
        return false;
    }
    let pitch = src_pitch as usize;
    let mut output = vec![0; columns.len() * 4];
    for (n, (row, y)) in rows.iter().zip(&at_y).enumerate() {
        let lines = usize::from(row.first.is_some()) + row.whole + usize::from(row.last.is_some());
        let size = lines.saturating_sub(1) * pitch + width * 4;
        let Some(block) = vm.mem.get(source.at + *y as i32 * src_pitch, size) else { return false };
        let pixel = |line: usize, x: usize| -> [f32; 4] {
            let at = line * pitch + x * 4;
            let p: [u8; 4] = block[at..at + 4].try_into().unwrap();
            p.map(f32::from)
        };
        let sum = |acc: &mut [f32; 4], p: [f32; 4], w: f32| {
            for (a, p) in acc.iter_mut().zip(p) {
                *a += p * w;
            }
        };
        // Weights of the source rows.
        let mut down = Vec::with_capacity(lines);
        down.extend(row.first);
        down.resize(down.len() + row.whole, whole_y);
        down.extend(row.last);
        let across = row.first.is_some() && row.last.is_some() && row.whole <= 1;
        for ((c, x), out) in columns.iter().zip(&at_x).zip(output.chunks_exact_mut(4)) {
            let mut acc = [0f32; 4];
            let mut x = *x;
            if across {
                // Short sums go across the rows, column by column.
                if let Some(w) = c.first {
                    down.iter().enumerate().for_each(|(k, d)| sum(&mut acc, pixel(k, x), d * w));
                    x += 1;
                }
                for x in x..x + c.whole {
                    for (k, d) in down.iter().enumerate() {
                        sum(&mut acc, pixel(k, x), whole_x * d);
                    }
                }
                if let Some(w) = c.last {
                    for (k, _) in down.iter().enumerate() {
                        // The x86 code has these two weights the other way round.
                        let d = if down.len() == 3 { down[[1, 0, 2][k]] } else { down[k] };
                        sum(&mut acc, pixel(k, x + c.whole), d * w);
                    }
                }
            } else {
                for (k, d) in down.iter().enumerate() {
                    let mut x = x;
                    if let Some(w) = c.first {
                        sum(&mut acc, pixel(k, x), w * d);
                        x += 1;
                    }
                    let w = whole_x * d;
                    for x in x..x + c.whole {
                        sum(&mut acc, pixel(k, x), w);
                    }
                    if let Some(w) = c.last {
                        sum(&mut acc, pixel(k, x + c.whole), w * d);
                    }
                }
            }
            for (o, v) in out.iter_mut().zip(acc) {
                *o = v.round_ties_even().clamp(0.0, 255.0) as u8;
            }
        }
        vm.mem.write(target.at + n as i32 * dst_pitch, &output);
    }
    true
}

// ---- blur32

/// One step of the tent filter for lanes side by side. `ring` holds the
/// window, a line of lanes after the other.
struct Tent {
    r: usize,
    scale: f32,
    /// The weighted sum, and the plain ones up to and behind the middle.
    /// Three lists, because rustc 1.99 and 1.100 (aarch64, LLVM 23) vectorize
    /// a loop over `[i32; 3]` items to wrong results.
    sum: Vec<i32>,
    near: Vec<i32>,
    far: Vec<i32>,
    ring: Vec<i32>,
    head: usize,
}
impl Tent {
    fn new(r: usize, lanes: usize) -> Self {
        let whole = (r as i32 + 1).wrapping_mul(r as i32 + 1).wrapping_mul(255).wrapping_add(1);
        Self {
            r,
            scale: 256.0 / whole as f32,
            sum: vec![0; lanes],
            near: vec![0; lanes],
            far: vec![0; lanes],
            ring: vec![0; (2 * r + 1) * lanes],
            head: r,
        }
    }
    /// The window before the first pixel; `line` gives those after it.
    fn fill(&mut self, mut line: impl FnMut(usize, &mut [i32])) {
        let lanes = self.sum.len();
        let mut values = vec![0; lanes];
        for k in 0..=2 * self.r {
            if k == 0 || k > self.r {
                line(k.saturating_sub(self.r), &mut values);
            }
            let weight = (k + 1).min(2 * self.r + 1 - k) as i32;
            let half = if k > self.r { &mut self.far } else { &mut self.near };
            half.iter_mut().zip(&values).for_each(|(s, v)| *s += v);
            self.sum.iter_mut().zip(&values).for_each(|(s, v)| *s += v * weight);
            self.ring[k * lanes..][..lanes].copy_from_slice(&values);
        }
    }
    fn step(&mut self, incoming: &[i32], out: &mut [u8]) {
        let (lanes, size) = (self.sum.len(), 2 * self.r + 1);
        let leave = (self.head + size - self.r) % size * lanes;
        self.head = (self.head + 1) % size;
        let head = self.head * lanes;
        let scale = self.scale;
        for (o, s) in out.iter_mut().zip(&self.sum) {
            *o = (*s as f32 * scale) as u8;
        }
        for (s, near) in self.sum.iter_mut().zip(&self.near) {
            *s -= near;
        }
        let gone = &mut self.ring[leave..leave + lanes];
        for (near, v) in self.near.iter_mut().zip(gone.iter()) {
            *near -= v;
        }
        gone.copy_from_slice(incoming);
        for (far, v) in self.far.iter_mut().zip(incoming) {
            *far += v;
        }
        for (s, far) in self.sum.iter_mut().zip(&self.far) {
            *s += far;
        }
        let middle = &self.ring[head..head + lanes];
        for (near, v) in self.near.iter_mut().zip(middle) {
            *near += v;
        }
        for (far, v) in self.far.iter_mut().zip(middle) {
            *far -= v;
        }
    }
}

fn widen(from: &[u8], to: &mut [i32]) {
    to.iter_mut().zip(from).for_each(|(t, f)| *t = i32::from(*f));
}

/// l: dst, pitch, width, height, src, pitch, radius across and down.
pub fn blur32(vm: &mut Vm, call: Call) -> bool {
    let l: [i32; 8] = std::array::from_fn(|k| vm.l(call, k as i32));
    let [dst, dst_pitch, w, h, src, src_pitch, rx, ry] = l;
    if !(1..=0x4000).contains(&w) || !(1..=0x4000).contains(&h) || !(0..=0x400).contains(&rx) || !(0..=0x400).contains(&ry)
    {
        return false;
    }
    let (from, to) = (Rows::new(src, src_pitch, h, w * 4), Rows::new(dst, dst_pitch, h, w * 4));
    let same = src == dst && src_pitch == dst_pitch;
    if !(same || from.apart(to)) || !from.present(&mut vm.mem) || !to.present(&mut vm.mem) {
        return false;
    }
    let (n, last) = (w as usize, w as usize - 1);
    let mut out = vec![0; n * 4];
    let mut line = vec![0; n * 4];
    for y in 0..h {
        vm.mem.read(src + y * src_pitch, &mut out);
        if rx != 0 {
            widen(&out, &mut line);
            let mut tent = Tent::new(rx as usize, 4);
            tent.fill(|x, v| v.copy_from_slice(&line[x.min(last) * 4..][..4]));
            for (x, out) in out.chunks_exact_mut(4).enumerate() {
                tent.step(&line[(x + rx as usize + 1).min(last) * 4..][..4], out);
            }
        }
        vm.mem.write(dst + y * dst_pitch, &out);
    }
    if ry != 0 {
        let row = |y: usize| dst + y.min(h as usize - 1) as i32 * dst_pitch;
        let mut tent = Tent::new(ry as usize, n * 4);
        let mut bytes = vec![0; n * 4];
        tent.fill(|y, v| {
            vm.mem.read(row(y), &mut bytes);
            widen(&bytes, v);
        });
        // A row that is written has left the window, but the last one is
        // read again and again.
        vm.mem.read(row(ry as usize), &mut bytes);
        widen(&bytes, &mut line);
        for y in 0..h as usize {
            let next = y + ry as usize + 1;
            if next < h as usize {
                vm.mem.read(row(next), &mut bytes);
                widen(&bytes, &mut line);
            }
            tent.step(&line, &mut out);
            vm.mem.write(row(y), &out);
        }
    }
    true
}

// ---- pixel by pixel

/// Three pictures of one size: l: dst, a, b, their pitches, width, height.
fn blended(vm: &mut Vm, call: Call, pixel: impl Fn(&mut [u8], &[u8], &[u8])) -> bool {
    let l: [i32; 8] = std::array::from_fn(|k| vm.l(call, k as i32));
    let [dst, a, b, dst_pitch, a_pitch, b_pitch, w, h] = l;
    if !(1..=0x4000).contains(&w) || !(1..=0x4000).contains(&h) {
        return false;
    }
    let [to, a, b] = [(dst, dst_pitch), (a, a_pitch), (b, b_pitch)].map(|(at, pitch)| Rows::new(at, pitch, h, w * 4));
    for from in [a, b] {
        let same = from.at == to.at && from.pitch == to.pitch;
        if !(same || from.apart(to)) || !from.present(&mut vm.mem) {
            return false;
        }
    }
    if !to.present(&mut vm.mem) {
        return false;
    }
    let mut rows = [(); 3].map(|()| vec![0; w as usize * 4]);
    for y in 0..h {
        let [o, p, q] = &mut rows;
        vm.mem.read(a.at + y * a.pitch, p);
        vm.mem.read(b.at + y * b.pitch, q);
        for ((o, p), q) in o.chunks_exact_mut(4).zip(p.chunks_exact(4)).zip(q.chunks_exact(4)) {
            pixel(o, p, q);
        }
        vm.mem.write(to.at + y * to.pitch, o);
    }
    true
}

/// Two pictures by a ratio l[8] : l[9]. A clear pixel has the colour of the
/// other one.
pub fn blend32(vm: &mut Vm, call: Call) -> bool {
    let (ra, rb) = (vm.l(call, 8) as u32, vm.l(call, 9) as u32);
    let Some(sum) = ra.checked_add(rb).filter(|s| *s != 0) else { return false };
    let wa = (u64::from(rb) * 257 / u64::from(sum)) as u32;
    let wb = 257 - wa;
    blended(vm, call, |o, p, q| {
        let (clear_p, clear_q) = (p[0] == 0, q[0] == 0);
        for k in 0..4 {
            let a = if clear_p && k > 0 { q[k] } else { p[k] };
            let b = if clear_q && k > 0 { p[k] } else { q[k] };
            o[k] = ((u32::from(a) * wa + u32::from(b) * wb) as u16 >> 8) as u8;
        }
    })
}

/// Alpha from the mask b: l[8] and l[9] its upper and lower end, l[10] turns
/// it round.
pub fn rule_alpha(vm: &mut Vm, call: Call) -> bool {
    let (upper, lower, turned) = (vm.l(call, 8), vm.l(call, 9), vm.l(call, 10) != 0);
    let divisor = upper.wrapping_sub(lower).wrapping_add(1) as u32;
    if divisor == 0 {
        return false;
    }
    let factor = (0x8080 / divisor) as u16;
    let bias = if lower == 0 { 0 } else { lower.wrapping_sub(1) as u16 };
    let (upper, lower) = (upper as i16, lower as i16);
    blended(vm, call, |o, p, q| {
        let m = i16::from(if turned { 255 - q[3] } else { q[3] });
        let below = upper > m;
        let w = if below && m > lower { (m as u16).wrapping_sub(bias) } else { 0 };
        let v = (i32::from(w.wrapping_mul(factor) as i16) * i32::from(p[0])) as u32 >> 15;
        o.copy_from_slice(p);
        o[0] = v as u8 | if below { 0 } else { p[0] };
    })
}

/// l: dst, src, their pitches, width, height.
pub fn copy32(vm: &mut Vm, call: Call) -> bool {
    let l: [i32; 6] = std::array::from_fn(|k| vm.l(call, k as i32));
    let [dst, src, dst_pitch, src_pitch, w, h] = l;
    if !(1..=0x4000).contains(&w) || !(1..=0x4000).contains(&h) {
        return false;
    }
    let (from, to) = (Rows::new(src, src_pitch, h, w * 4), Rows::new(dst, dst_pitch, h, w * 4));
    if !from.apart(to) || !from.present(&mut vm.mem) || !to.present(&mut vm.mem) {
        return false;
    }
    for y in 0..h {
        vm.mem.copy(dst + y * dst_pitch, src + y * src_pitch, w * 4);
    }
    true
}

/// l: dst, src, bytes. In steps of eight pixels of three bytes.
pub fn sepia(vm: &mut Vm, call: Call) -> bool {
    let (dst, src, bytes) = (vm.l(call, 0), vm.l(call, 1), vm.l(call, 2));
    let bytes = bytes / 24 * 24;
    let (from, to) = (Rows::new(src, 0, 1, bytes), Rows::new(dst, 0, 1, bytes));
    if !(src == dst || from.apart(to)) || !from.present(&mut vm.mem) || !to.present(&mut vm.mem) {
        return false;
    }
    let mut data = vm.mem.vec(src, bytes as usize);
    for p in data.chunks_exact_mut(3) {
        let y = (u32::from(p[0]) * 151 + u32::from(p[1]) * 77 + u32::from(p[2]) * 29) >> 8;
        p.copy_from_slice(&[145, 200, 240].map(|w| (y * w >> 8) as u8));
    }
    vm.mem.write(dst, &data);
    true
}

/// l: dst, src, pixels of three bytes, change. Its tables are in the routine.
pub fn saturation(vm: &mut Vm, call: Call) -> bool {
    let (dst, src, count, change) = (vm.l(call, 0), vm.l(call, 1), vm.l(call, 2), vm.l(call, 3));
    if !(1..=0x400_0000).contains(&count) {
        return false;
    }
    let (from, to) = (Rows::new(src, 0, 1, count * 3), Rows::new(dst, 0, 1, count * 3));
    if !(src == dst || from.apart(to)) || !from.present(&mut vm.mem) || !to.present(&mut vm.mem) {
        return false;
    }
    let mut data = vm.mem.vec(src, count as usize * 3);
    let tables = call.target + 0xa72;
    for p in data.chunks_exact_mut(3) {
        let [b, g, r] = [p[0], p[1], p[2]].map(i32::from);
        // Table, index of the largest, the middle and the smallest byte.
        let (table, high, mid, low) = if b > g {
            if r > b {
                (0x1000, 2, 0, 1)
            } else if g > r {
                (0, 0, 1, 2)
            } else {
                (0x1800, 0, 2, 1)
            }
        } else if r > g {
            (0x1000, 2, 1, 0)
        } else if b > r {
            (0x800, 1, 0, 2)
        } else if g == b {
            continue;
        } else {
            (0x800, 1, 2, 0)
        };
        let v = [b, g, r];
        let range = v[high] - v[low];
        // Signed: the same table serves both orders of the other two.
        let side = match table {
            0x1000 => b - g,
            0 => g - r,
            0x1800 => g - r,
            _ => r - b,
        };
        let by = range.wrapping_mul(change);
        let entry = vm.mem.i32(tables + table + 4 * ((side << 8) / range));
        p[mid] = (v[high] - entry.wrapping_mul(by) / 0x1_0000) as u8;
        p[low] = (v[high] - by / 0x100) as u8;
    }
    vm.mem.write(dst, &data);
    true
}

/// The sixteen bytes at l[0] against those at l[1], signed, into f[0].
pub fn compare16(vm: &mut Vm, call: Call) -> bool {
    let (a, b) = (vm.l(call, 0), vm.l(call, 1));
    let order = {
        let (Some(a), Some(b)) = (vm.mem.get(a, 16), vm.mem.get(b, 16)) else { return false };
        a.iter().map(|v| *v as i8).cmp(b.iter().map(|v| *v as i8))
    };
    vm.mem.set32(call.f, order as i32);
    true
}
