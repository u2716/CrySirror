// SPDX-License-Identifier: MPL-2.0
//! Pictures that enter a bitmap piece by piece: the 87 numbered patterns a
//! script steps itself, and the 22 that run by the clock.
use crate::{
    motion::Clock,
    player::{Answer, Args, Player, given},
    surface::{Kernel, Place, Rect, Surface, turn},
};

/// 256 bytes the native subtractive generator gives for seed zero.
fn noise() -> [u8; 256] {
    const LIMIT: i64 = 1_000_000_000;
    let wrap = |n: i64| if n < 0 { n + LIMIT } else { n };
    let mut state = [0i64; 56];
    let (mut last, mut next) = (0, 1);
    for n in 1..55 {
        let at = 21 * n % 55;
        state[at] = next;
        next = wrap(last - next);
        last = state[at];
    }
    let stir = |state: &mut [i64; 56]| {
        (1..25).for_each(|n| state[n] = wrap(state[n] - state[n + 31]));
        (25..56).for_each(|n| state[n] = wrap(state[n] - state[n - 24]));
    };
    (0..3).for_each(|_| stir(&mut state));
    let mut at = 55;
    std::array::from_fn(|_| {
        at += 1;
        if at > 55 {
            stir(&mut state);
            at = 1;
        }
        state[at] as u8
    })
}

/// Order in which the cells of a 4 by 4 pattern appear.
const SPIRALS: [[i32; 16]; 2] = [
    [0, 1, 2, 3, 11, 12, 13, 4, 10, 15, 14, 5, 9, 8, 7, 6],
    [6, 7, 8, 9, 5, 0, 1, 10, 4, 3, 2, 11, 15, 14, 13, 12],
];

fn cosine(angle: i32) -> i64 {
    (turn(angle).1 * 65536.0) as i64
}
fn sine(angle: i32) -> i64 {
    (turn(angle).0 * 65536.0) as i64
}
fn root(n: i64) -> i64 {
    (n.max(0) as f64).sqrt() as i64
}

/// Brings parts of one bitmap onto another.
struct Brush<'a> {
    to: &'a mut Surface,
    from: &'a Surface,
    at: [i32; 2],
    kernel: Kernel,
}
impl Brush<'_> {
    fn put(&mut self, x: i32, y: i32, part: Rect) {
        self.stretch(x, y, None, part);
    }
    fn stretch(&mut self, x: i32, y: i32, size: Option<[i32; 2]>, part: Rect) {
        let at = [self.at[0] + x, self.at[1] + y];
        self.to.draw(self.from, Place { at, size, from: Some(part), ..Place::default() }, self.kernel);
    }
    /// A part at its own place; an edge before the start moves to it.
    fn block(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.moved(x, y, w, h, [0, 0]);
    }
    fn moved(&mut self, x: i32, y: i32, w: i32, h: i32, by: [i64; 2]) {
        let (x, y) = (x.max(0), y.max(0));
        let part = Rect::new(x, y, x + w, y + h).cut(self.from.bounds());
        if !part.empty() {
            self.put(x + by[0] as i32, y + by[1] as i32, part);
        }
    }
    fn part(&mut self, left: i32, top: i32, right: i32, bottom: i32) {
        let part = Rect::new(left, top, right, bottom).cut(self.from.bounds());
        if !part.empty() {
            self.put(part.left, part.top, part);
        }
    }
}

fn cells(w: i32, h: i32, cw: i32, ch: i32, mut each: impl FnMut(i32, i32)) {
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            each(x, y);
            x += cw;
        }
        y += ch;
    }
}

/// Draws step `step` of pattern `kind`: nothing at 0, all of the picture from
/// 256 on. `alpha` mixes by the picture's own alpha. Results are native.
pub(crate) fn step(kind: u32, to: &mut Surface, from: &Surface, step: i32, at: [i32; 2], alpha: bool, random: &mut dyn FnMut() -> i32) -> i32 {
    if kind > 86 {
        return -1;
    }
    if step <= 0 {
        return 0;
    }
    let plain = Kernel::Mode { mode: if alpha { 2 } else { 0 }, opacity: 255, hold_alpha: false };
    let (w, h) = (from.width, from.height);
    let wide = to.width;
    let tall = to.height;
    let mut b = Brush { to, from, at, kernel: plain };
    if step >= 256 {
        b.put(0, 0, from.bounds());
        return 0;
    }
    let left = 256 - step;
    let s = step;
    match kind {
        // Mirrored until it is whole.
        0 => (0..w).for_each(|x| b.put(w - 1 - x, 0, Rect::new(x, 0, x + 1, h))),
        1 => (0..h).for_each(|y| b.put(0, h - 1 - y, Rect::new(0, y, w, y + 1))),
        // Bulges by a sine over the lines.
        2 | 3 => {
            let (lines, length) = if kind == 2 { (h, w) } else { (w, h) };
            for n in 0..lines {
                let more = 2.0 * turn(n * 256 / lines).0 * f64::from(left) / 256.0;
                let size = ((more + 1.0) * f64::from(length)) as i32;
                let back = -((more * f64::from(length >> 1)) as i32);
                if kind == 2 {
                    b.stretch(back, n, Some([size, 1]), Rect::new(0, n, w, n + 1));
                } else {
                    b.stretch(n, back, Some([1, size]), Rect::new(n, 0, n + 1, h));
                }
            }
        }
        4 => {
            for y in 0..h {
                let x = random().rem_euclid(left) - (left >> 1);
                b.put(x, y, Rect::new(0, y, w, y + 1));
            }
        }
        5 => {
            let reach = match s {
                ..128 => 10,
                128..200 => 6,
                200..230 => 4,
                _ => 2,
            };
            cells(w, h, 4, 2, |x, y| {
                if random() & 255 <= s {
                    return b.block(x, y, 4, 2);
                }
                let (cw, ch) = (4.min(w - x), 2.min(h - y));
                let [mut dx, mut dy] = [random(), random()].map(|n| n.rem_euclid(reach));
                if x + dx + cw > w {
                    dx = 0;
                }
                if y + dy + ch > h {
                    dy = 0;
                }
                b.put(x, y, Rect::new(x + dx, y + dy, x + dx + cw, y + dy + ch));
            });
        }
        // Grains; from 7 on they start at one side.
        6..=10 => cells(w, h, 4, 2, |x, y| {
            let bias = match kind {
                6 => s,
                7 => (h - 1 - y) * 256 / h + 2 * s - 256,
                8 => y * 256 / h + 2 * s - 256,
                9 => (w - 1 - x) * 256 / w + 2 * s - 256,
                _ => x * 256 / w + 2 * s - 256,
            };
            if random() & 255 <= bias {
                b.block(x, y, 4, 2);
            }
        }),
        // A growing square in the middle or a corner.
        11..=15 => {
            let size = s * w.max(h) >> 8;
            let [x, y] = match kind {
                11 => [(w >> 1) - (size >> 1), (h >> 1) - (size >> 1)],
                12 => [0, 0],
                13 => [w - size, 0],
                14 => [0, h - size],
                _ => [w - size, h - size],
            };
            b.block(x, y, size, size);
        }
        // Lines that come in turn from both sides.
        16 => {
            let size = s * w >> 8;
            for y in (0..h).step_by(2) {
                b.block(0, y, size, 1);
                b.block(w - size - 1, y + 1, w, 1);
            }
        }
        17 => {
            let size = s * h >> 8;
            for x in (0..w).step_by(2) {
                b.block(x, 0, 1, size);
                b.block(x + 1, h - size - 1, 1, h);
            }
        }
        18 | 19 => {
            let across = kind == 18;
            let (lines, length) = if across { (h, w) } else { (w, h) };
            let sizes = [s * length >> 7, length * (s - 128) >> 7];
            for (first, size) in [0, 1].into_iter().zip(sizes) {
                if first == 1 && s <= 128 {
                    break;
                }
                for n in (first..lines).step_by(4) {
                    if across {
                        b.block(0, n, size, 1);
                        b.block(w - size - 1, n + 2, w, 1);
                    } else {
                        b.block(n, 0, 1, size);
                        b.block(n + 2, h - size - 1, 1, h);
                    }
                }
            }
        }
        20 => {
            let reach = s * (w + h) >> 8;
            cells(w, h, 2, 2, |x, y| {
                let [dx, dy] = [2 * x - w, 2 * y - h].map(i64::from);
                if random() & 255 <= reach - root(dx * dx + dy * dy) as i32 {
                    b.block(x, y, 2, 2);
                }
            });
        }
        // An edge with torn lines that moves down or up.
        21 | 22 => {
            let size = s * h >> 8;
            let shifts = [-w / 9, w / 9, -(2 * w / 9), 2 * w / 9, -w / 3, w / 3];
            if kind == 21 {
                b.part(0, 0, w, size);
                for (y, x) in (size..).zip(shifts) {
                    b.put(x, y, Rect::new(0, y, w, y + 1));
                }
            } else {
                b.part(0, h - size, w, h);
                for (n, x) in (1..).zip(shifts) {
                    let y = h - size - n;
                    if y >= 0 {
                        b.put(x, y, Rect::new(0, y, w, y + 1));
                    }
                }
            }
        }
        // Lines on a wave that calms down.
        23..=26 => {
            for y in 0..h {
                let (angle, shift) = match kind {
                    23 => (y, 15),
                    24 => (y - 256, 15),
                    25 => (8 * (y & 63), 16),
                    _ => (8 * y - 256, 16),
                };
                let x = (i64::from(255 - s) * cosine(angle) >> shift) as i32;
                b.put(x, y, Rect::new(0, y, w, y + 1));
            }
        }
        // Circles from the top, the bottom, the left, the right, the middle.
        27..=31 => {
            let [wl, hl] = [w, h].map(i64::from);
            let full = match kind {
                27 | 28 => (((hl * hl + wl * wl / 4) as f64).sqrt() * 2.0) as i64,
                29 | 30 => (((wl * wl + hl * hl / 4) as f64).sqrt() * 2.0) as i64,
                _ => wl + hl,
            };
            let size = i64::from(s) * full >> 8;
            let half = if kind == 28 { size >> 1 } else { i64::from(s) * full >> 9 } as i32;
            let square = size * size / 4;
            let chord = |n: i32, both: f64| {
                ((square - i64::from(n) * i64::from(n)).max(0) as f64).sqrt().mul_add(both, 0.0) as i32
            };
            match kind {
                27 | 28 => {
                    for n in 0..half {
                        let c = chord(n, 2.0);
                        b.block((w >> 1) - (c >> 1), if kind == 27 { n } else { h - n }, c, 1);
                    }
                }
                _ => {
                    for y in (h >> 1) - half..(h >> 1) + half {
                        let n = y - (h >> 1);
                        match kind {
                            29 => b.block(0, y, chord(n, 1.0).min(w), 1),
                            30 => {
                                let c = chord(n, 1.0);
                                b.block(w - c, y, c, 1);
                            }
                            _ => {
                                let c = chord(n, 2.0);
                                b.block((w >> 1) - (c >> 1), y, c, 1);
                            }
                        }
                    }
                }
            }
        }
        32..=34 => {
            let (cell, size) = [(4, s >> 6), (8, s >> 5), (16, s >> 4)][kind as usize - 32];
            cells(w, h, cell, cell, |x, y| b.block(x, y, size, size));
        }
        // Blinds of 8 and 16 lines, from either edge of a blade.
        35..=42 => {
            let n = kind - 35;
            let (across, mask, back) = (n < 4, if n & 2 == 0 { 7 } else { 15 }, n & 1 == 1);
            let shown = s / (256 / (mask + 1));
            for line in 0..if across { w } else { h } {
                let place = if back { mask - (line & mask) } else { line & mask };
                if place <= shown {
                    if across { b.block(line, 0, 1, h) } else { b.block(0, line, w, 1) }
                }
            }
        }
        43 | 44 => {
            let (cell, size, slant) = if kind == 43 { (8, s >> 5, 7) } else { (16, s >> 4, 15) };
            for y in 0..h {
                for x in (-(y % slant)..w).step_by(cell) {
                    b.part(x, y, x + size, y + 1);
                }
            }
        }
        45..=52 => {
            let n = kind as i32 - 45;
            let cell = 1 << (n >> 1);
            let order = &SPIRALS[(n & 1) as usize];
            cells(w, h, cell, cell, |x, y| {
                if order[((4 * (y / cell) + ((x / cell) & 3)) & 15) as usize] <= s >> 4 {
                    b.block(x, y, cell, cell);
                }
            });
        }
        53 => {
            b.kernel = if alpha {
                Kernel::Mode { mode: 2, opacity: (s - 1) as u8, hold_alpha: false }
            } else {
                Kernel::Factors([left as u8; 3], [(s - 1) as u8; 3])
            };
            b.put(0, 0, from.bounds());
        }
        54..=63 => {
            let noise = noise();
            let dust = |n: i32| i64::from(noise[(n & 255) as usize]);
            let [k, cx, cy] = [w + h - (s * (w + h) >> 8), w / 2, h / 2].map(i64::from);
            let (sin, cos) = (sine(2 * left), cosine(2 * left));
            let [cw, ch] = match kind {
                56 | 60 => [2, 2],
                61 | 63 => [4, 4],
                62 => [8, 8],
                _ => [4, 2],
            };
            cells(w, h, cw, ch, |x, y| {
                let [dx, dy] = [i64::from(x) - cx, i64::from(y) - cy];
                let far = root(dx * dx + dy * dy);
                let unit = |n: i64| if far == 0 { n } else { (n << 8) / far };
                // Every line of blocks reads the noise further on.
                let grains = [dust(13 * y + x), dust(19 * y + x + 1)];
                let turned = [(dx * cos >> 16) - (dy * sin >> 16), (dx * sin >> 16) + (dy * cos >> 16)];
                let by = match kind {
                    54 => [k * dust(x + y) >> 8, k * dust(x + y + 1) >> 8],
                    55 | 56 => [k * unit(dx) * grains[0] >> 16, k * unit(dy) * grains[1] >> 16],
                    57 => [
                        cos * (k * unit(dx) * grains[0] >> 16) >> 16,
                        sin * (k * unit(dy) * grains[1] >> 16) >> 16,
                    ],
                    58 => {
                        let toward = |n: i64, by: i64| if far == 0 { n } else { ((n << 8) * by >> 16) / far };
                        [k * toward(dx, sin) >> 8, k * toward(dy, cos) >> 8]
                    }
                    59 => [cosine(2 * left >> 2) * dx * k >> 24, sin * dy * k >> 24],
                    60..=62 => [turned[0] - dx, turned[1] - dy],
                    _ => [
                        turned[0] + (cos * (k * unit(dx) * grains[0] >> 16) >> 16) - unit(dx),
                        turned[1] + (sin * (k * unit(dy) * grains[1] >> 16) >> 16) - unit(dy),
                    ],
                };
                b.moved(x, y, cw, ch, by);
            });
        }
        64..=67 => {
            let noise = noise();
            let dust = |n: i32| i32::from(noise[(n & 255) as usize]);
            let cell = [8, 16, 4, 4][kind as usize - 64];
            cells(w, h, cell, cell, |x, y| {
                if kind < 66 {
                    let grain = s + (dust(13 * y + (x >> 3)) >> 1);
                    let size = ((grain >> if kind == 64 { 4 } else { 3 }) - cell).min(cell);
                    if size > 0 {
                        b.moved(x, y, cell, size, [0, i64::from(cell - size)]);
                    }
                    return;
                }
                let [p, q] = [13, 19].map(|n| dust((x >> 2) + n * (y >> 2)));
                let by = if kind == 66 {
                    [p - 128, q - 128].map(|n| n / ((s >> 1) + 1))
                } else {
                    [left * (p - 128) >> 11, left * q >> 11]
                };
                b.moved(x, y, 4, 4, by.map(i64::from));
            });
        }
        68..=70 => {
            b.put(0, 0, from.bounds());
            let area = Some(Rect::new(at[0], at[1], at[0] + w, at[1] + h));
            return if kind == 70 {
                b.to.invert(0, area)
            } else {
                b.to.mosaic(((255 - s) >> 2) + 1, kind as i32 - 68, area)
            };
        }
        // Blinds that open one after another.
        71..=78 => {
            let n = kind - 71;
            let (across, cell, back) = (n < 4, if n & 2 == 0 { 16 } else { 8 }, n & 1 == 1);
            let length = if across { w } else { h };
            let count = (length + cell + 1) / cell;
            let open = s * (count + cell) / 256;
            for i in 0..count.min(open) {
                let size = (open - i).min(cell);
                let start = if back { length - i * cell - size } else { i * cell };
                let mut end = start + size;
                if end > length {
                    end = length - 1;
                }
                if across { b.part(start, 0, end, h) } else { b.part(0, start, w, end) }
            }
        }
        // The edge line fills what is not there yet.
        79..=82 => {
            let (across, back) = (kind < 81, kind & 1 == 1);
            let (length, room) = if across { (w, wide - at[0]) } else { (h, tall - at[1]) };
            let size = s * length >> 8;
            let (start, end) = if back { (length - size, length) } else { (0, size) };
            if across { b.part(start, 0, end, h) } else { b.part(0, start, w, end) }
            let (line, place, spread) = if back {
                ((start - 1).max(0), -at[usize::from(!across)], start + at[usize::from(!across)])
            } else {
                (end.min(length - 1), end, room - end)
            };
            if spread > 0 {
                if across {
                    b.stretch(place, 0, Some([spread, h]), Rect::new(line, 0, line + 1, h));
                } else {
                    b.stretch(0, place, Some([w, spread]), Rect::new(0, line, w, line + 1));
                }
            }
        }
        // Four blades turn from the axes.
        83 | 84 => {
            let (cx, cy) = (w >> 1, h >> 1);
            let reach = (i64::from(cx.max(cy) + 1) << 16) / 46341;
            let side = (reach * sine(s >> 1) >> 16) as i32;
            let long = (reach * cosine(s >> 1) >> 16) as i32;
            let turn = if kind == 83 { 1 } else { -1 };
            for n in 0..side {
                let near = n * long / side;
                let y = cy + turn * n;
                b.part(cx + near, y, cx + long, y + 1);
                let y = cy - turn * n;
                b.part(cx - long, y, cx - near, y + 1);
                let x = cx - turn * n;
                b.part(x, cy + near, x + 1, cy + long);
                let x = cx + turn * n;
                b.part(x, cy - long, x + 1, cy - near);
            }
            if side > long {
                if kind == 83 {
                    b.part(cx + long, cy, 2 * cx, cy + side + 1);
                    b.part(0, cy - side, cx - long, cy + 1);
                    b.part(0, cy + long, cx + 1, 2 * cy);
                    b.part(cx, 0, 2 * cx + 1, cy - long);
                } else {
                    b.part(cx + long, cy - side, 2 * cx, cy + 1);
                    b.part(0, cy, cx - long, cy + side + 1);
                    b.part(0, 0, cx + 1, cy - long);
                    b.part(cx, cy + long, 2 * cx + 1, 2 * cy);
                }
            }
        }
        // Halves slide in from both sides.
        85 => {
            let (half, size) = (w >> 1, s * (w >> 1) >> 8);
            b.put(0, 0, Rect::new(half - size, 0, half, h));
            b.put(w - size, 0, Rect::new(half, 0, half + size, h));
        }
        _ => {
            let (half, size) = (h >> 1, s * (h >> 1) >> 8);
            b.put(0, 0, Rect::new(0, half - size, w, half));
            b.put(0, h - size, Rect::new(0, half, w, half + size));
        }
    }
    0
}

/// The number scripts use for every timed wipe.
const SORT: i32 = 11000;

/// What a timed wipe leaves in the bands it reaches.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Ink {
    /// Another bitmap, by its alpha or as it is, from a rectangle of it.
    Picture { source: i32, alpha: bool, at: [i32; 2] },
    Blend { colour: [u8; 3], opacity: u8 },
    Shift { colour: [u8; 3], subtract: bool },
    Level(i32),
}

/// A change of a bitmap that runs by the clock.
#[derive(Clone, Debug)]
pub(crate) struct Timed {
    kind: u32,
    duration: u64,
    pub target: i32,
    /// The changed area, or the shown part of the picture.
    area: Rect,
    ink: Ink,
    done: [i32; 2],
    clock: Clock,
}

impl Timed {
    pub fn new(kind: u32, duration: i32, target: i32, area: Rect, ink: Ink) -> Self {
        Self { kind, duration: duration.max(1) as u64, target, area, ink, done: [0; 2], clock: Clock::default() }
    }
    pub fn source(&self) -> Option<i32> {
        if let Ink::Picture { source, .. } = self.ink { Some(source) } else { None }
    }
    fn paint(&self, to: &mut Surface, from: Option<&Surface>, bands: &[Rect]) {
        for band in bands {
            if band.empty() {
                continue;
            }
            let part = band.moved(self.area.left, self.area.top);
            match self.ink {
                Ink::Picture { alpha, at, .. } => {
                    let Some(from) = from else { continue };
                    let kernel = Kernel::Mode { mode: if alpha { 2 } else { 0 }, opacity: 255, hold_alpha: false };
                    let at = [at[0] + band.left, at[1] + band.top];
                    to.draw(from, Place { at, from: Some(part), ..Place::default() }, kernel);
                }
                Ink::Blend { colour, opacity } => {
                    to.blend_colour(colour, opacity, Some(part));
                }
                Ink::Shift { colour, subtract } => {
                    to.shift(colour, subtract, Some(part));
                }
                Ink::Level(level) => {
                    to.brightness(level, Some(part));
                }
            }
        }
    }

    pub fn hold(&mut self, pause: bool, now: u64) {
        if pause { self.clock.pause(now) } else { self.clock.resume(now) }
    }
    pub fn running(&self) -> bool {
        self.clock.running()
    }
    /// Draws what is due; true when it is over. `finish` jumps to the end.
    pub fn tick(&mut self, now: u64, finish: bool, to: &mut Surface, from: Option<&Surface>) -> bool {
        let time = self.clock.elapsed(now);
        let over = finish || time >= self.duration;
        let due = |full: i32| {
            if over { full } else { (time as f64 * f64::from(full) / self.duration as f64) as i32 }
        };
        let [w, h] = [self.area.width(), self.area.height()];
        if self.kind < 2 {
            let level = if over { 255 } else { due(255) - self.done[0] };
            if level > 0 {
                to.shift([level as u8; 3], self.kind == 0, Some(self.area));
                self.done[0] += level;
            }
            return over;
        }
        let shape = if self.kind < 14 { (self.kind - 2) % 6 } else { self.kind - 8 };
        // Shapes of columns are those of rows, turned over.
        let across = !matches!(shape, 0 | 3 | 8 | 9 | 12 | 13);
        let turned = |a: i32, b: i32| if across { Rect::new(a, 0, b, h) } else { Rect::new(0, a, w, b) };
        let length = if across { w } else { h };
        let old = self.done;
        let mut bands = vec![];
        match shape {
            // Outward from the middle, inward from the edges.
            0 | 1 | 3 | 4 => {
                let half = length >> 1;
                let new = due(half);
                self.done[0] = new;
                if shape < 2 {
                    bands.push(turned(half - new, half - old[0]));
                    bands.push(turned(half + old[0], half + new));
                    if over && length & 1 != 0 {
                        bands.push(turned(length - 1, length));
                    }
                } else {
                    bands.push(turned(old[0], new));
                    bands.push(turned(length - new, length - old[0]));
                    if over && length & 1 != 0 {
                        bands.push(turned(half, half + 1));
                    }
                }
            }
            2 | 5 => {
                let (cx, cy) = (w >> 1, h >> 1);
                let (new, [oy, ox]) = ([due(cy), due(cx)], old);
                let [ny, nx] = new;
                self.done = new;
                if shape == 2 {
                    bands.push(Rect::new(cx - nx, cy - ny, cx + nx, cy - oy));
                    bands.push(Rect::new(cx - nx, cy + oy, cx + nx, cy + ny));
                    bands.push(Rect::new(cx - nx, cy - oy, cx - ox, cy + oy));
                    bands.push(Rect::new(cx + ox, cy - oy, cx + nx, cy + oy));
                    if over && h & 1 != 0 {
                        bands.push(Rect::new(0, h - 1, w, h));
                    }
                    if over && w & 1 != 0 {
                        bands.push(Rect::new(w - 1, 0, w, h));
                    }
                } else {
                    bands.push(Rect::new(ox, oy, w - ox, ny));
                    bands.push(Rect::new(ox, h - ny, w - ox, h - oy));
                    bands.push(Rect::new(ox, ny, nx, h - ny));
                    bands.push(Rect::new(w - nx, ny, w - ox, h - ny));
                    if over && w & 1 != 0 && h & 1 != 0 {
                        bands.push(Rect::new(cx, cy, cx + 1, cy + 1));
                    }
                }
            }
            // Blades of 16 lines, at once or one after another.
            _ => {
                let blades = (length + 15) >> 4;
                let staggered = shape >= 10;
                let new = due(if staggered { blades + 15 } else { 16 });
                self.done[0] = new;
                let back = shape & 1 == 1;
                for n in 0..blades {
                    let open = |t: i32| if staggered { (t - n).clamp(0, 16) } else { t };
                    let (a, b) = (16 * n + open(old[0]), 16 * n + open(new));
                    let (a, b) = if back { (length - b, length - a) } else { (a, b) };
                    bands.push(turned(a, b).cut(Rect::new(0, 0, w, h)));
                }
            }
        }
        self.paint(to, from, &bands);
        over
    }
}

impl Player {
    /// `[kind, ms, to, from, [x, y, mode or width, …]]`; a handle, or zero.
    pub fn begin_wipe(&mut self, a: &Args) -> Answer {
        let (kind, target, source) = (a[0], a[2], a[3]);
        let Some(whole) = self.stage.bitmap(target).map(|s| s.bounds()) else { return Ok(0) };
        if !(0..22).contains(&kind) || source != 0 && self.stage.bitmap(source).is_none() {
            return Ok(0);
        }
        let place = given(a[4]).map(|x| [x, a[5]]);
        // Widths and options are 16-bit numbers.
        let word = |n: usize| a[n] & 0xFFFF;
        let more = place.is_some() && given(a[7]).is_some();
        let wipe = if kind < 2 || (8..14).contains(&kind) {
            let height = if more { word(7) } else { 0xFFFF };
            let area = place.map_or(whole, |[x, y]| Rect::new(x, y, x + word(6), y + height).cut(whole));
            let word = |n: usize| if more { word(n) } else { 0 };
            let colour = [word(9) as u8, word(10) as u8, word(11) as u8];
            let ink = match word(8) {
                n @ 1..=2 => Ink::Shift { colour, subtract: n == 2 },
                3 => Ink::Level(word(9)),
                n => Ink::Blend { colour, opacity: if (1..256).contains(&n) { n as u8 } else { 128 } },
            };
            Timed::new(kind as u32, a[1], target, area, ink)
        } else {
            let Some(size) = self.stage.bitmap(source).map(|s| s.bounds()) else { return Ok(0) };
            let part = if more {
                Rect::new(word(7), word(8), word(7) + word(9), word(8) + word(10))
            } else {
                size
            };
            let alpha = place.is_some() && word(6) & 255 != 0;
            let ink = Ink::Picture { source, alpha, at: place.unwrap_or_default() };
            Timed::new(kind as u32, a[1], target, part, ink)
        };
        let id = self.handle();
        self.wipes.insert(id, wipe);
        self.tick_wipe(id, false);
        Ok(id)
    }
    fn tick_wipe(&mut self, id: i32, finish: bool) {
        let Some(mut wipe) = self.wipes.remove(&id) else { return };
        let from = wipe.source().and_then(|id| self.source(id));
        let now = self.now;
        let gone = wipe.source().is_some() && from.is_none();
        let Some(to) = self.stage.bitmap(wipe.target).filter(|_| !gone) else { return };
        if !wipe.tick(now, finish, to, from.as_ref()) {
            self.wipes.insert(id, wipe);
        }
    }
    pub fn tick_wipes(&mut self) {
        let ids: Vec<i32> = self.wipes.iter().filter(|(_, wipe)| wipe.running()).map(|(id, _)| *id).collect();
        for id in ids {
            self.tick_wipe(id, false);
        }
    }
    /// Jumps to the end of one.
    pub fn finish_wipe(&mut self, id: i32) -> bool {
        let any = self.wipes.contains_key(&id);
        self.tick_wipe(id, true);
        any
    }
    pub fn finish_wipes(&mut self, sort: i32) {
        if sort == -1 || sort == SORT {
            for id in self.wipes.keys().copied().collect::<Vec<_>>() {
                self.tick_wipe(id, true);
            }
        }
    }
    pub fn hold_wipes(&mut self, id: i32, pause: bool) -> bool {
        let now = self.now;
        let mut any = false;
        for (_, wipe) in self.wipes.iter_mut().filter(|(n, _)| id == -1 || **n == id) {
            any = true;
            wipe.hold(pause, now);
        }
        any
    }
    pub fn hold_wipe_sort(&mut self, sort: i32, pause: bool) {
        if sort == -1 || sort == SORT {
            self.hold_wipes(-1, pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Surface {
        let mut from = Surface::new(33, 21, 32).unwrap();
        cells(33, 21, 1, 1, |x, y| from.put(x, y, [x as u8 + 1, y as u8 + 1, 9, 255]));
        from
    }

    #[test]
    fn every_pattern_ends_with_the_picture() {
        let from = picture();
        let mut seed = 1i32;
        let mut random = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 8) & 0xFFFFF
        };
        for kind in 0..87 {
            let mut to = Surface::new(33, 21, 32).unwrap();
            for n in [1, 100, 200, 255] {
                assert_eq!(step(kind, &mut to, &from, n, [0, 0], false, &mut random), 0, "{kind}");
            }
            assert_eq!(step(kind, &mut to, &from, 256, [0, 0], false, &mut random), 0);
            assert_eq!(to.upload(false), from.upload(false), "{kind}");
        }
        assert_eq!(step(87, &mut picture(), &from, 256, [0, 0], false, &mut random), -1);
    }

    #[test]
    fn timed_pictures_leave_no_gap() {
        let from = picture();
        // The last frame shape leaves the middle of one odd side, as natively.
        for kind in (2..7).chain(14..22) {
            let ink = Ink::Picture { source: 1, alpha: false, at: [0, 0] };
            let mut wipe = Timed::new(kind, 100, 2, from.bounds(), ink);
            let mut to = Surface::new(33, 21, 32).unwrap();
            let ends: Vec<bool> = [0, 13, 50, 99, 100].map(|n| wipe.tick(n, false, &mut to, Some(&from))).into();
            assert_eq!(ends, [false, false, false, false, true]);
            assert_eq!(to.upload(false), from.upload(false), "{kind}");
        }
    }
}
