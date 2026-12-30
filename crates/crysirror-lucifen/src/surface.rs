// SPDX-License-Identifier: MPL-2.0
//! The bitmaps scripts draw into: 32-bit colour, or an 8-bit plane with a
//! palette. Pixel arithmetic comes from the shared bitmap kernels; what is
//! native here is the clipping, the return codes and the calls' own modes.
use anyhow::Result;
use crysirror_formats_arc::images_c::elg_picture;
use crysirror_image::bitmap::{PixelMath, WholeBlend};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }
    pub fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }
    pub fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }
    pub fn moved(self, x: i32, y: i32) -> Self {
        Self::new(self.left + x, self.top + y, self.right + x, self.bottom + y)
    }
    pub fn empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }
    pub fn cut(self, by: Self) -> Self {
        Self {
            left: self.left.max(by.left),
            top: self.top.max(by.top),
            right: self.right.min(by.right),
            bottom: self.bottom.min(by.bottom),
        }
    }
    pub fn holds(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

pub(crate) type Palette = Box<[[u8; 4]; 256]>;

#[derive(Clone)]
pub(crate) enum Pixels {
    Colour(Vec<u8>),
    Plane { bytes: Vec<u8>, palette: Palette, saved: Option<Palette> },
}

#[derive(Clone)]
pub(crate) struct Surface {
    pub width: i32,
    pub height: i32,
    pub pixels: Pixels,
    /// Colour that copies skip; none by default.
    pub key: Option<[u8; 3]>,
    /// Where the picture was cut from its canvas.
    pub origin: [i32; 2],
    /// Loaded from a picture with an alpha channel.
    pub alpha: bool,
    /// Changes with every write.
    pub version: u64,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Surface({}x{}x{})", self.width, self.height, self.depth())
    }
}

/// Placement of a source on a destination.
#[derive(Clone, Copy, Default)]
pub(crate) struct Place {
    pub at: [i32; 2],
    pub size: Option<[i32; 2]>,
    pub from: Option<Rect>,
    pub flip: [bool; 2],
    pub clip: Option<Rect>,
}

/// One source pixel: its colour, and its byte for planes.
#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub colour: [u8; 4],
    pub byte: u8,
}

/// Inverse mapping of destination pixels into a source, 16.16.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mapping {
    pub origin: [i64; 2],
    pub right: [i64; 2],
    pub down: [i64; 2],
}

fn grey_palette() -> Palette {
    Box::new(std::array::from_fn(|n| [n as u8, n as u8, n as u8, 0]))
}

/// `a·b / 255`, the native multiply table.
pub(crate) fn scale(a: u8, b: u8) -> u8 {
    (u32::from(a) * u32::from(b) / 255) as u8
}
/// The native /256 weight of a coverage byte.
fn weight(coverage: u8) -> i32 {
    i32::from(coverage) + i32::from(coverage == 255)
}
fn toward(d: u8, s: u8, weight: i32) -> u8 {
    (i32::from(d) + ((i32::from(s) - i32::from(d)) * weight >> 8)) as u8
}
fn luma([r, g, b]: [u8; 3]) -> u8 {
    ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8) as u8
}

/// Channel arithmetic of the calls that do not go through a blend mode.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kernel {
    /// The numbered blend modes of layers and of the general draw calls.
    Mode { mode: u8, opacity: u8, hold_alpha: bool },
    Rgb,
    Alpha,
    /// The mean of both colours.
    Mean,
    /// A plane becomes the alpha channel.
    PlaneToAlpha,
    /// `d·first + s·second`, a factor per channel.
    Factors([u8; 3], [u8; 3]),
    Add,
    Subtract,
    Fade { subtract: bool, opacity: u8 },
    /// The source weighted by its own alpha, added or subtracted.
    Masked { subtract: bool, opacity: u8 },
    /// A solid colour through a plane: 0 blends, 1 adds, 2 subtracts.
    Stencil { kind: u8, colour: [u8; 3], opacity: u8 },
}

/// The shared kernel behind a native blend mode; `None` draws nothing.
pub(crate) fn blend_math(mode: u8, opacity: u8, hold_alpha: bool) -> Option<PixelMath> {
    use crysirror_image::bitmap::PsBlend as Ps;
    let whole = |blend| Some(PixelMath::Whole { blend, hold_alpha });
    let ps = |blend| Some(PixelMath::Ps { blend, hold_alpha });
    match mode {
        0 if opacity == 255 && !hold_alpha => Some(PixelMath::Copy),
        0 if opacity == 255 => Some(PixelMath::CopyRgb),
        0 => Some(PixelMath::OpaqueScalar256),
        1 | 15 => Some(PixelMath::OpaqueOnAlphaScalar256),
        2 if hold_alpha => Some(PixelMath::MaskHoldAlphaScalar256),
        2 => Some(PixelMath::MaskScalar256),
        3 | 14 => Some(PixelMath::AlphaOnAlphaScalar256),
        4 => whole(WholeBlend::Add),
        5 => whole(WholeBlend::Subtract),
        6 => whole(WholeBlend::Multiply),
        7 => whole(WholeBlend::ColorDodge),
        8 => whole(WholeBlend::Darken),
        9 => whole(WholeBlend::Lighten),
        10 => whole(WholeBlend::Screen),
        11 | 12 => whole(WholeBlend::AddAlpha),
        16 => ps(Ps::Normal),
        17 => ps(Ps::Additive),
        18 => ps(Ps::Subtractive),
        19 => ps(Ps::Multiplicative),
        20 => ps(Ps::Screen),
        21 => ps(Ps::Overlay),
        22 => ps(Ps::HardLight),
        23 => ps(Ps::SoftLight),
        24 => ps(Ps::ColorDodge),
        25 => ps(Ps::ColorDodge5),
        26 => ps(Ps::ColorBurn),
        27 => ps(Ps::Lighten),
        28 => ps(Ps::Darken),
        29 => ps(Ps::Difference),
        30 => ps(Ps::Difference5),
        31 => ps(Ps::Exclusion),
        _ => None,
    }
}

impl Kernel {
    fn apply(self, d: &mut [u8], s: Sample) {
        let c = s.colour;
        match self {
            Self::Mode { mode, opacity, hold_alpha } => {
                if let Some(math) = blend_math(mode, opacity, hold_alpha) {
                    math.combine(d, &c, opacity);
                }
            }
            Self::Rgb => d[..3].copy_from_slice(&c[..3]),
            Self::Alpha => d[3] = c[3],
            Self::Mean => {
                (0..3).for_each(|n| d[n] = ((u16::from(d[n]) + u16::from(c[n])) / 2) as u8);
                d[3] &= c[3];
            }
            Self::PlaneToAlpha => d[3] = s.byte,
            Self::Factors(first, second) => {
                for n in 0..3 {
                    let sum = (i32::from(d[n]) * weight(first[n]) >> 8)
                        + (i32::from(c[n]) * weight(second[n]) >> 8);
                    d[n] = sum.min(255) as u8;
                }
            }
            Self::Add => (0..3).for_each(|n| d[n] = d[n].saturating_add(c[n])),
            Self::Subtract => (0..3).for_each(|n| d[n] = d[n].saturating_sub(c[n])),
            Self::Fade { subtract, opacity } => {
                for n in 0..3 {
                    let v = (i32::from(c[n]) * weight(opacity) >> 8) as u8;
                    d[n] = if subtract { d[n].saturating_sub(v) } else { d[n].saturating_add(v) };
                }
            }
            Self::Masked { subtract, opacity } => {
                let by = weight(scale(opacity, c[3]));
                for n in 0..3 {
                    let v = (i32::from(c[n]) * by >> 8) as u8;
                    d[n] = if subtract { d[n].saturating_sub(v) } else { d[n].saturating_add(v) };
                }
            }
            Self::Stencil { kind, colour, opacity } => {
                let by = weight(scale(opacity, s.byte));
                for n in 0..3 {
                    let v = (i32::from(colour[n]) * by >> 8) as u8;
                    d[n] = match kind {
                        0 => toward(d[n], colour[n], by),
                        1 => d[n].saturating_add(v),
                        _ => d[n].saturating_sub(v),
                    };
                }
            }
        }
    }
    fn on_plane(self) -> bool {
        matches!(self, Self::PlaneToAlpha | Self::Stencil { .. })
    }
}

/// Splits a script colour: `0xAARRGGBB` into RGBA.
pub(crate) fn rgba(colour: i32) -> [u8; 4] {
    let [b, g, r, a] = colour.to_le_bytes();
    [r, g, b, a]
}

impl Surface {
    pub fn new(width: i32, height: i32, depth: i32) -> Option<Self> {
        let area = usize::try_from(width).ok()?.checked_mul(usize::try_from(height).ok()?)?;
        if area == 0 || area > 1 << 26 {
            return None;
        }
        let pixels = match depth {
            8 => Pixels::Plane { bytes: vec![0; area], palette: grey_palette(), saved: None },
            32 => Pixels::Colour(vec![0; area * 4]),
            _ => return None,
        };
        Some(Self { width, height, pixels, key: None, origin: [0; 2], alpha: false, version: 1 })
    }

    /// Loads a picture as a new bitmap of the given depth.
    pub fn load(bytes: &[u8], depth: i32) -> Result<Self> {
        let picture = elg_picture(bytes)?;
        let (width, height) = (picture.width as i32, picture.height as i32);
        let pixels = if depth == 8 {
            let (bytes, palette) = match picture.indexed {
                Some((bytes, table)) => {
                    let mut palette = grey_palette();
                    palette.iter_mut().zip(&table).for_each(|(to, from)| *to = *from);
                    (bytes, palette)
                }
                None => (
                    picture.rgba.chunks_exact(4).map(|p| luma([p[0], p[1], p[2]])).collect(),
                    grey_palette(),
                ),
            };
            Pixels::Plane { bytes, palette, saved: None }
        } else {
            let mut rgba = picture.rgba;
            if picture.depth != 32 {
                rgba.chunks_exact_mut(4).for_each(|p| p[3] = 0);
            }
            Pixels::Colour(rgba)
        };
        Ok(Self {
            width,
            height,
            pixels,
            key: None,
            origin: picture.origin,
            alpha: depth == 32 && picture.depth == 32,
            version: 1,
        })
    }

    pub fn depth(&self) -> i32 {
        if matches!(self.pixels, Pixels::Colour(_)) { 32 } else { 8 }
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn area(&self, rect: Option<Rect>) -> Rect {
        rect.map_or(self.bounds(), |r| r.cut(self.bounds()))
    }
    fn at(&self, x: i32, y: i32) -> usize {
        y as usize * self.width as usize + x as usize
    }
    pub fn sample(&self, x: i32, y: i32) -> Sample {
        let at = self.at(x, y);
        match &self.pixels {
            Pixels::Colour(p) => {
                let p = &p[at * 4..at * 4 + 4];
                Sample { colour: [p[0], p[1], p[2], p[3]], byte: p[0] }
            }
            Pixels::Plane { bytes, palette, .. } => {
                let byte = bytes[at];
                let [r, g, b, _] = palette[usize::from(byte)];
                Sample { colour: [r, g, b, 0], byte }
            }
        }
    }

    /// Sets a colour pixel while a bitmap is being made.
    pub fn put(&mut self, x: i32, y: i32, colour: [u8; 4]) {
        let at = self.at(x, y) * 4;
        if let Pixels::Colour(pixels) = &mut self.pixels {
            pixels[at..at + 4].copy_from_slice(&colour);
        }
    }

    /// The bitmap as RGBA for the GPU; planes go through their palette.
    pub fn upload(&self, opaque: bool) -> Arc<[u8]> {
        let mut out: Vec<u8> = match &self.pixels {
            Pixels::Colour(p) => p.clone(),
            Pixels::Plane { bytes, palette, .. } => {
                bytes.iter().flat_map(|b| palette[usize::from(*b)]).collect()
            }
        };
        if opaque {
            out.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        }
        if let Some(key) = self.key {
            out.chunks_exact_mut(4).filter(|p| p[..3] == key).for_each(|p| p[3] = 0);
        }
        out.into()
    }

    /// Changes colour pixels in place; keyed pixels stay.
    pub fn each(&mut self, rect: Option<Rect>, change: impl Fn(&mut [u8])) -> bool {
        let area = self.area(rect);
        let (width, key) = (self.width as usize, self.key);
        let Pixels::Colour(pixels) = &mut self.pixels else { return false };
        if area.empty() {
            return true;
        }
        for y in area.top as usize..area.bottom as usize {
            let row = &mut pixels[(y * width + area.left as usize) * 4..][..area.width() as usize * 4];
            for p in row.chunks_exact_mut(4) {
                if key.is_none_or(|key| p[..3] != key) {
                    change(p);
                }
            }
        }
        self.version += 1;
        true
    }

    /// Changes plane bytes in place.
    pub fn each_byte(&mut self, rect: Option<Rect>, change: impl Fn(u8) -> u8) -> bool {
        let area = self.area(rect);
        let width = self.width as usize;
        let Pixels::Plane { bytes, .. } = &mut self.pixels else { return false };
        if !area.empty() {
            for y in area.top as usize..area.bottom as usize {
                let row = &mut bytes[y * width + area.left as usize..][..area.width() as usize];
                row.iter_mut().for_each(|b| *b = change(*b));
            }
            self.version += 1;
        }
        true
    }

    /// Tones the palette of a plane, from the untouched one if `keep`.
    fn tone(&mut self, keep: bool, change: impl Fn([u8; 3]) -> [u8; 3]) -> bool {
        let Pixels::Plane { palette, saved, .. } = &mut self.pixels else { return false };
        let from = if keep { saved.get_or_insert_with(|| palette.clone()).clone() } else { palette.clone() };
        if !keep {
            *saved = None;
        }
        for (to, from) in palette.iter_mut().zip(from.iter()) {
            let [r, g, b] = change([from[0], from[1], from[2]]);
            *to = [r, g, b, from[3]];
        }
        self.version += 1;
        true
    }

    pub fn fill(&mut self, colour: i32, rect: Option<Rect>) -> bool {
        let colour = rgba(colour);
        let area = self.area(rect);
        if area.empty() {
            return false;
        }
        let key = self.key.take();
        let done = self.each(rect, |p| p.copy_from_slice(&colour));
        self.key = key;
        done
    }
    /// Fills a plane with the first value, or colour pixels with all three.
    pub fn fill_plain(&mut self, [r, g, b]: [u8; 3], rect: Option<Rect>) -> bool {
        if self.area(rect).empty() {
            return false;
        }
        self.each_byte(rect, |_| r) || self.each(rect, |p| p.copy_from_slice(&[r, g, b, 0]))
    }
    /// Replaces the colour and keeps the alpha channel.
    pub fn fill_rgb(&mut self, colour: [u8; 3], rect: Option<Rect>) -> bool {
        self.each(rect, |p| p[..3].copy_from_slice(&colour))
    }
    pub fn fill_alpha(&mut self, alpha: u8, rect: Option<Rect>) -> bool {
        self.each(rect, |p| p[3] = alpha)
    }

    pub fn blend_colour(&mut self, colour: [u8; 3], opacity: u8, rect: Option<Rect>) -> bool {
        opacity == 0
            || self.each(rect, |p| (0..3).for_each(|n| p[n] = toward(p[n], colour[n], weight(opacity))))
    }
    pub fn shift(&mut self, colour: [u8; 3], subtract: bool, rect: Option<Rect>) -> bool {
        self.each(rect, |p| {
            for n in 0..3 {
                p[n] = if subtract { p[n].saturating_sub(colour[n]) } else { p[n].saturating_add(colour[n]) };
            }
        })
    }

    /// 0–254 darkens, 255 leaves, up to 510 whitens.
    pub fn brightness(&mut self, level: i32, rect: Option<Rect>) -> bool {
        if !(0..=510).contains(&level) {
            return false;
        }
        let up = (level - 255).clamp(0, 255) as u8;
        let level = level.min(255) as u8;
        let change = move |v: u8| if up > 0 { up + scale(255 - up, v) } else { scale(level, v) };
        if self.depth() == 8 {
            return rect.is_none() && self.tone(true, |c| c.map(change));
        }
        (up == 0 && level == 255) || self.each(rect, |p| p[..3].iter_mut().for_each(|v| *v = change(*v)))
    }
    /// The same for coverage: the alpha channel, or the bytes of a plane.
    pub fn coverage(&mut self, level: i32, rect: Option<Rect>) -> bool {
        if !(0..=511).contains(&level) || self.area(rect).empty() {
            return false;
        }
        let up = (level - 256).clamp(0, 255) as u8;
        let raised = level >= 256;
        let level = level.min(255) as u8;
        let change = move |v: u8| if raised { up + scale(255 - up, v) } else { scale(level, v) };
        self.each_byte(rect, change) || self.each(rect, |p| p[3] = change(p[3]))
    }
    /// `v·slope/128 + offset` on the alpha channel or the plane.
    pub fn coverage_line(&mut self, slope: i32, offset: i32, rect: Option<Rect>) -> bool {
        if !(0..=256).contains(&slope) || !(-255..=255).contains(&offset) || self.area(rect).empty() {
            return false;
        }
        let change = move |v: u8| ((i32::from(v) * slope >> 7) + offset).clamp(0, 255) as u8;
        self.each_byte(rect, change) || self.each(rect, |p| p[3] = change(p[3]))
    }

    pub fn grey(&mut self, rect: Option<Rect>) -> i32 {
        let change = |c: [u8; 3]| [luma(c); 3];
        if self.depth() == 8 {
            if rect.is_some() {
                return 3;
            }
            self.tone(false, change);
        } else if !self.area(rect).empty() {
            self.each(rect, |p| {
                let y = luma([p[0], p[1], p[2]]);
                p[..3].fill(y);
            });
        }
        0
    }
    /// `v·slope/128 + offset` per channel.
    pub fn slope(&mut self, slope: [i32; 3], offset: [i32; 3], rect: Option<Rect>) -> i32 {
        if slope.iter().any(|n| !(0..=256).contains(n)) || offset.iter().any(|n| !(-255..=255).contains(n)) {
            return 3;
        }
        let change = move |c: [u8; 3]| {
            std::array::from_fn(|n| ((i32::from(c[n]) * slope[n] >> 7) + offset[n]).clamp(0, 255) as u8)
        };
        if self.depth() == 8 {
            if rect.is_some() {
                return 2;
            }
            self.tone(false, change);
        } else if !self.area(rect).empty() {
            self.each(rect, |p| {
                let c = change([p[0], p[1], p[2]]);
                p[..3].copy_from_slice(&c);
            });
        }
        0
    }
    /// 0 inverts the colour, 1 the alpha as well, 2 only the alpha.
    pub fn invert(&mut self, kind: u8, rect: Option<Rect>) -> i32 {
        if self.depth() == 8 {
            if kind != 0 {
                self.each_byte(rect, |b| !b);
            } else if rect.is_some() {
                return 2;
            } else {
                self.tone(false, |c| c.map(|v| !v));
            }
            return 0;
        }
        self.each(rect, |p| {
            if kind != 2 {
                p[..3].iter_mut().for_each(|v| *v = !*v);
            }
            if kind != 0 {
                p[3] = !p[3];
            }
        });
        0
    }

    /// Mirrors a rectangle that must lie inside the bitmap.
    pub fn mirror(&mut self, across: bool, rect: Option<Rect>) -> bool {
        let area = rect.unwrap_or(self.bounds());
        if area != area.cut(self.bounds()) || area.empty() {
            return false;
        }
        let from = self.clone();
        let unit = if self.depth() == 32 { 4 } else { 1 };
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let (sx, sy) = if across {
                    (area.left + area.right - 1 - x, y)
                } else {
                    (x, area.top + area.bottom - 1 - y)
                };
                let (to, at) = (self.at(x, y) * unit, self.at(sx, sy) * unit);
                match (&mut self.pixels, &from.pixels) {
                    (Pixels::Colour(d), Pixels::Colour(s))
                    | (Pixels::Plane { bytes: d, .. }, Pixels::Plane { bytes: s, .. }) => {
                        d[to..to + unit].copy_from_slice(&s[at..at + unit]);
                    }
                    _ => {}
                }
            }
        }
        self.version += 1;
        true
    }

    /// Mean over a window of the given reaches, clipped at the rectangle.
    pub fn blur(&mut self, reach: [i32; 2], weighted: bool, rect: Option<Rect>) -> i32 {
        let area = self.area(rect);
        let reach = reach.map(i32::abs);
        let width = self.width as usize;
        let Pixels::Colour(pixels) = &mut self.pixels else { return 2 };
        if area.empty() {
            return 3;
        }
        if reach == [0, 0] {
            return 0;
        }
        // Column sums slide down, a row window slides across them.
        let columns = area.width() as usize;
        let from = pixels.clone();
        let read = |x: usize, y: i32| -> [i64; 4] {
            let p = &from[(y as usize * width + area.left as usize + x) * 4..][..4];
            let a = i64::from(p[3]);
            let by = |v: u8| if weighted { i64::from(v) * a / 255 } else { i64::from(v) };
            [by(p[0]), by(p[1]), by(p[2]), a]
        };
        let mut sums = vec![[0i64; 4]; columns];
        let slide = |sums: &mut Vec<[i64; 4]>, y: i32, sign: i64| {
            if y >= area.top && y < area.bottom {
                for (x, sum) in sums.iter_mut().enumerate() {
                    let p = read(x, y);
                    (0..4).for_each(|n| sum[n] += sign * p[n]);
                }
            }
        };
        (area.top..area.top + reach[1]).for_each(|y| slide(&mut sums, y, 1));
        for y in area.top..area.bottom {
            slide(&mut sums, y + reach[1], 1);
            slide(&mut sums, y - reach[1] - 1, -1);
            let rows = (y + reach[1] + 1).min(area.bottom) - (y - reach[1]).max(area.top);
            let mut window = [0i64; 4];
            let add = |window: &mut [i64; 4], x: i32, sign: i64| {
                if x >= 0 && (x as usize) < columns {
                    (0..4).for_each(|n| window[n] += sign * sums[x as usize][n]);
                }
            };
            (0..reach[0]).for_each(|x| add(&mut window, x, 1));
            for x in 0..columns as i32 {
                add(&mut window, x + reach[0], 1);
                add(&mut window, x - reach[0] - 1, -1);
                let across = (x + reach[0] + 1).min(columns as i32) - (x - reach[0]).max(0);
                let count = i64::from(across) * i64::from(rows);
                let mut mean = window.map(|n| ((n + count / 2) / count).min(255));
                if weighted && mean[3] > 0 {
                    (0..3).for_each(|n| mean[n] = (mean[n] * 255 / mean[3]).min(255));
                }
                let at = (y as usize * width + area.left as usize + x as usize) * 4;
                pixels[at..at + 4].copy_from_slice(&mean.map(|n| n as u8));
            }
        }
        self.version += 1;
        0
    }

    /// Averages each pixel with its neighbours, twice as heavily with them.
    pub fn soften(&mut self, rect: Option<Rect>) -> i32 {
        let area = self.area(rect);
        if area.width() <= 3 || area.height() <= 3 {
            return 2;
        }
        let from = self.clone();
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let mut sum = [0u32; 5];
                let mut count = 0;
                let centre = [x, y];
                let edge = x == area.left || x == area.right - 1 || y == area.top || y == area.bottom - 1;
                let corner = (x == area.left || x == area.right - 1) && (y == area.top || y == area.bottom - 1);
                let own = if corner || !edge { 2 } else { 1 };
                for ([dx, dy], times) in [([0, 0], own), ([1, 0], 1), ([-1, 0], 1), ([0, 1], 1), ([0, -1], 1)] {
                    let [sx, sy] = [centre[0] + dx, centre[1] + dy];
                    if !area.holds(sx, sy) {
                        continue;
                    }
                    // Interior pixels weigh the row twice and the column once.
                    let times = if !edge && dy == 0 { 2 } else { times };
                    let s = from.sample(sx, sy);
                    (0..4).for_each(|n| sum[n] += u32::from(s.colour[n]) * times);
                    sum[4] += u32::from(s.byte) * times;
                    count += times;
                }
                let at = self.at(x, y);
                match &mut self.pixels {
                    Pixels::Colour(p) => {
                        (0..3).for_each(|n| p[at * 4 + n] = (sum[n] / count) as u8);
                        p[at * 4 + 3] = 0;
                    }
                    Pixels::Plane { bytes, .. } => bytes[at] = (sum[4] / count) as u8,
                }
            }
        }
        self.version += 1;
        0
    }

    /// Repeats the first pixel of each cell; the grid starts by `anchor`:
    /// 1 bottom-left, 2 bottom-right, 3 top-left, 4 top-right, else centred.
    pub fn mosaic(&mut self, cell: i32, anchor: i32, rect: Option<Rect>) -> i32 {
        let area = self.area(rect);
        if cell < 2 || area.width() <= 2 || area.height() <= 2 {
            return 0;
        }
        let (w, h) = (area.width(), area.height());
        let middle = |n: i32| if cell < n { ((n - cell) >> 1) % cell } else { 0 };
        let (first, row) = match anchor {
            1 => (0, 0),
            2 => (w % cell, 0),
            3 => (0, h % cell),
            4 => (w % cell, h % cell),
            _ => (middle(w), middle(h)),
        };
        let start = |n: i32, first: i32| if n < first { 0 } else { first + (n - first) / cell * cell };
        let from = self.clone();
        for y in 0..h {
            for x in 0..w {
                let s = from.sample(area.left + start(x, first), area.top + start(y, row));
                let at = self.at(area.left + x, area.top + y);
                match &mut self.pixels {
                    Pixels::Colour(p) => p[at * 4..at * 4 + 4].copy_from_slice(&s.colour),
                    Pixels::Plane { bytes, .. } => bytes[at] = s.byte,
                }
            }
        }
        self.version += 1;
        0
    }

    /// Ramps from one colour to another, across or down.
    pub fn ramp(&mut self, down: bool, from: [u8; 3], to: [u8; 3], rect: Option<Rect>) -> i32 {
        let area = self.area(rect);
        if area.empty() {
            return 0;
        }
        let steps = if down { area.height() } else { area.width() };
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let n = if down { y - area.top } else { x - area.left };
                let c: [u8; 3] = std::array::from_fn(|c| {
                    let (a, b) = (i32::from(from[c]), i32::from(to[c]));
                    (a + (b - a) * n / (steps - 1).max(1)) as u8
                });
                let at = self.at(x, y);
                match &mut self.pixels {
                    Pixels::Colour(p) => p[at * 4..at * 4 + 4].copy_from_slice(&[c[0], c[1], c[2], 0]),
                    Pixels::Plane { bytes, .. } => bytes[at] = luma(c),
                }
            }
        }
        self.version += 1;
        0
    }

    /// Lays a colour over straight alpha, or over premultiplied pixels.
    pub fn glaze(&mut self, colour: [u8; 3], opacity: u8, premultiplied: bool, rect: Option<Rect>) -> i32 {
        if self.depth() != 32 {
            return 1;
        }
        let [r, g, b] = colour;
        let key = self.key.take();
        if opacity == 255 {
            self.each(rect, |p| p.copy_from_slice(&[r, g, b, 255]));
        } else if opacity != 0 && !premultiplied {
            self.each(rect, |p| PixelMath::AlphaOnAlphaScalar256.combine(p, &[r, g, b, 255], opacity));
        } else if opacity != 0 {
            let (own, rest) = (u32::from(opacity), u32::from(!opacity));
            self.each(rect, |p| {
                for n in 0..3 {
                    p[n] = ((u32::from(p[n]) * rest >> 8) + (u32::from(colour[n]) * own >> 8)).min(255) as u8;
                }
                let alpha = u32::from(p[3]);
                p[3] = (alpha + own - (alpha * own >> 8)).min(255) as u8;
            });
        }
        self.key = key;
        0
    }
    /// Multiplies the colour by the alpha, or takes that back.
    pub fn premultiply(&mut self, on: bool) -> bool {
        self.each(None, |p| {
            let alpha = u32::from(p[3]);
            for v in &mut p[..3] {
                let c = u32::from(*v);
                *v = if on { c * alpha >> 8 } else { (c * 255).checked_div(alpha).unwrap_or(0).min(255) } as u8;
            }
        })
    }
    /// Puts a colour under the picture, which becomes opaque.
    pub fn back_with(&mut self, colour: [u8; 3]) -> bool {
        self.each(None, |p| {
            for n in 0..3 {
                p[n] = toward(colour[n], p[n], i32::from(p[3]));
            }
            p[3] = 255;
        })
    }
    /// Makes one colour transparent and everything else opaque.
    pub fn cut_out(&mut self, colour: [u8; 3]) -> bool {
        self.each(None, |p| p[3] = if p[..3] == colour { 0 } else { 255 })
    }
    pub fn palette_mut(&mut self) -> Option<&mut Palette> {
        self.version += 1;
        if let Pixels::Plane { palette, saved, .. } = &mut self.pixels {
            *saved = None;
            Some(palette)
        } else {
            None
        }
    }
    /// Changes the depth in place. 2 when there is nothing to change.
    pub fn convert(&mut self, depth: i32) -> i32 {
        if depth == self.depth() || !matches!(depth, 8 | 32) {
            return 2;
        }
        self.pixels = match &self.pixels {
            Pixels::Colour(p) => {
                self.key = None;
                let bytes = p.chunks_exact(4).map(|p| luma([p[0], p[1], p[2]])).collect();
                Pixels::Plane { bytes, palette: grey_palette(), saved: None }
            }
            Pixels::Plane { bytes, palette, .. } => Pixels::Colour(
                bytes
                    .iter()
                    .flat_map(|b| {
                        let [r, g, b, _] = palette[usize::from(*b)];
                        [r, g, b, 0]
                    })
                    .collect(),
            ),
        };
        self.version += 1;
        0
    }

    /// Changes to a source along a plane, or along the source's own alpha:
    /// `step` 1–256 brings it in, 257–511 takes it out again.
    pub fn dissolve(&mut self, src: &Self, plane: Option<&Self>, opacity: u8, step: i32, soft: i32, place: Place) -> i32 {
        if self.depth() != 32 || src.depth() != 32 {
            return 2;
        }
        if !(0..=512).contains(&step) || !(1..512).contains(&soft) {
            return 3;
        }
        if step & 511 == 0 || opacity == 0 {
            return 0;
        }
        if step == 256 {
            let kernel = if plane.is_some() {
                Kernel::Mode { mode: 2, opacity, hold_alpha: false }
            } else {
                Kernel::Factors([255 - opacity; 3], [opacity; 3])
            };
            return self.draw(src, place, kernel);
        }
        let from = place.from.unwrap_or(src.bounds());
        let (x, y) = (place.at[0] - from.left.min(0), place.at[1] - from.top.min(0));
        let from = from.cut(src.bounds());
        if let Some(plane) = plane
            && (plane.depth() != 8 || from.right > plane.width || from.bottom > plane.height)
        {
            return 4;
        }
        let (first, back) = if step > 256 { (step - 257, true) } else { (step - 1, false) };
        let table: [i32; 256] = std::array::from_fn(|n| {
            let n = n as i32;
            let level = match n - first {
                ..0 => 255,
                k if k < soft => 255 - 255 * k / soft,
                _ => 0,
            } as u8;
            weight(scale(opacity, if back { !level } else { level }))
        });
        let area = Rect::new(x, y, x + from.width(), y + from.height()).cut(self.bounds());
        for dy in area.top..area.bottom {
            for dx in area.left..area.right {
                let (sx, sy) = (from.left + dx - x, from.top + dy - y);
                let s = src.sample(sx, sy).colour;
                let by = table[usize::from(plane.map_or(s[3], |plane| plane.sample(sx, sy).byte))];
                let at = self.at(dx, dy) * 4;
                if let Pixels::Colour(p) = &mut self.pixels {
                    (0..3).for_each(|n| p[at + n] = toward(p[at + n], s[n], by));
                }
            }
        }
        self.version += 1;
        0
    }

    /// Draws a source smeared sideways, weighted by its smeared alpha if asked.
    pub fn smear(&mut self, src: &Self, reach: u8, opacity: u8, by_alpha: bool, place: Place) -> i32 {
        let reach = i32::from(reach.min(127));
        if self.depth() != 32 || src.depth() != 32 {
            return 2;
        }
        if reach == 0 {
            let kernel = if by_alpha {
                Kernel::Mode { mode: 2, opacity, hold_alpha: false }
            } else {
                Kernel::Factors([255 - opacity; 3], [opacity; 3])
            };
            return self.draw(src, place, kernel);
        }
        let from = place.from.unwrap_or(src.bounds());
        let (x, y) = (place.at[0] - from.left.min(0), place.at[1] - from.top.min(0));
        let from = from.cut(src.bounds());
        let area = Rect::new(x, y, x + from.width(), y + from.height()).cut(self.bounds());
        if opacity == 0 || area.empty() {
            return 0;
        }
        let part = 0x10000 / (2 * reach as u32 + 1);
        for dy in area.top..area.bottom {
            let read = |sx: i32| src.sample(sx.clamp(0, src.width - 1), from.top + dy - y).colour;
            let first = from.left + area.left - x;
            let mut sum = [0u32; 4];
            for n in first - reach..first + reach {
                let c = read(n);
                (0..4).for_each(|k| sum[k] += u32::from(c[k]));
            }
            for dx in area.left..area.right {
                let sx = first + dx - area.left;
                let (next, last) = (read(sx + reach), read(sx - reach));
                (0..4).for_each(|k| sum[k] += u32::from(next[k]));
                let c = sum.map(|n| (n * part + 0x8000 >> 16) as u8);
                (0..4).for_each(|k| sum[k] -= u32::from(last[k]));
                let at = self.at(dx, dy) * 4;
                let Pixels::Colour(p) = &mut self.pixels else { return 2 };
                let p = &mut p[at..at + 4];
                if by_alpha {
                    let by = weight(scale(opacity, c[3]));
                    (0..3).for_each(|k| p[k] = toward(p[k], c[k], by));
                } else if opacity == 255 {
                    p.copy_from_slice(&c);
                } else {
                    (0..3).for_each(|k| p[k] = toward(p[k], c[k], weight(opacity)));
                }
            }
        }
        self.version += 1;
        0
    }

    /// Draws a source, scaled and mirrored as asked. 0 drawn or outside,
    /// 2 for depths the kernel cannot use.
    pub fn draw(&mut self, src: &Self, place: Place, kernel: Kernel) -> i32 {
        let planes = self.depth() == 8;
        if planes && src.depth() != 8 || kernel.on_plane() && (planes || src.depth() != 8) {
            return 2;
        }
        let [x, y] = place.at;
        let mut from = place.from.unwrap_or(src.bounds());
        let (mut x, mut y) = (x, y);
        if place.size.is_none() {
            // A source rectangle that starts outside pushes the target along.
            x -= from.left.min(0);
            y -= from.top.min(0);
        }
        from = from.cut(src.bounds());
        let [w, h] = place.size.unwrap_or([from.width(), from.height()]);
        if from.empty() || w <= 0 || h <= 0 {
            return 0;
        }
        let whole = Rect::new(x, y, x.saturating_add(w), y.saturating_add(h));
        let area = place.clip.map_or(whole, |clip| whole.cut(clip)).cut(self.bounds());
        if area.empty() {
            return 0;
        }
        let pick = |n: i32, size: i32, length: i32, flip: bool| {
            let n = if flip { size - 1 - n } else { n };
            if size == length { n } else { (i64::from(n) * i64::from(length) / i64::from(size)) as i32 }
        };
        let columns: Vec<i32> = (area.left..area.right)
            .map(|dx| from.left + pick(dx - x, w, from.width(), place.flip[0]))
            .collect();
        let plain = matches!(kernel, Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false })
            && src.key.is_none()
            && w == from.width()
            && !place.flip[0];
        let width = self.width as usize;
        for dy in area.top..area.bottom {
            let sy = from.top + pick(dy - y, h, from.height(), place.flip[1]);
            let row = dy as usize * width + area.left as usize;
            if plain && let (Pixels::Colour(to), Pixels::Colour(from)) = (&mut self.pixels, &src.pixels) {
                let at = src.at(columns[0], sy) * 4;
                let bytes = columns.len() * 4;
                to[row * 4..row * 4 + bytes].copy_from_slice(&from[at..at + bytes]);
                continue;
            }
            for (n, sx) in columns.iter().enumerate() {
                let s = src.sample(*sx, sy);
                if src.key.is_some_and(|key| s.colour[..3] == key) {
                    continue;
                }
                match &mut self.pixels {
                    Pixels::Colour(p) => kernel.apply(&mut p[(row + n) * 4..(row + n) * 4 + 4], s),
                    Pixels::Plane { bytes, .. } => {
                        bytes[row + n] = match kernel {
                            Kernel::Mode { mode: 0, opacity, .. } if opacity < 255 => {
                                toward(bytes[row + n], s.byte, weight(opacity))
                            }
                            _ => s.byte,
                        }
                    }
                }
            }
        }
        self.version += 1;
        0
    }

    /// A pixel between texels; outside the rectangle counts as absent.
    fn between(&self, from: Rect, [u, v]: [i64; 2]) -> Option<Sample> {
        let (u, v) = (u - 0x8000, v - 0x8000);
        let (x, y) = ((u >> 16) as i32, (v >> 16) as i32);
        let (fx, fy) = ((u & 0xffff) as u64 >> 8, (v & 0xffff) as u64 >> 8);
        let keep = |x: i32, y: i32| {
            self.sample(x.clamp(from.left, from.right - 1), y.clamp(from.top, from.bottom - 1))
        };
        let corners = [keep(x, y), keep(x + 1, y), keep(x, y + 1), keep(x + 1, y + 1)];
        let parts = [(256 - fx) * (256 - fy), fx * (256 - fy), (256 - fx) * fy, fx * fy];
        let mix = |read: &dyn Fn(&Sample) -> u8| {
            (corners.iter().zip(parts).map(|(s, by)| u64::from(read(s)) * by).sum::<u64>() >> 16) as u8
        };
        Some(Sample { colour: std::array::from_fn(|n| mix(&|s| s.colour[n])), byte: mix(&|s| s.byte) })
    }

    /// Mixes two bitmaps by a level, or by a plane that `soft` steps blur.
    pub fn mix(&mut self, first: &Self, second: &Self, rule: Option<&Self>, level: i32, soft: i32) -> i32 {
        if [&*self, first, second].iter().any(|s| s.depth() != 32) {
            return 2;
        }
        let soft = soft.max(1);
        let phase = level * (255 + soft) / 255;
        let area = [first.bounds(), second.bounds()].into_iter().chain(rule.map(Self::bounds));
        let area = area.fold(self.bounds(), Rect::cut);
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let level = match rule {
                    Some(rule) => ((phase - i32::from(rule.sample(x, y).byte)) * 255 / soft).clamp(0, 255),
                    None => level,
                };
                let (a, b) = (first.sample(x, y).colour, second.sample(x, y).colour);
                self.put(x, y, std::array::from_fn(|n| toward(a[n], b[n], weight(level as u8))));
            }
        }
        self.version += 1;
        0
    }

    /// Draws a source through an inverse mapping over `area`.
    pub fn warp(
        &mut self,
        src: &Self,
        from: Rect,
        area: Rect,
        map: impl Fn(i32, i32) -> Option<[i64; 2]>,
        smooth: bool,
        kernel: Kernel,
    ) -> i32 {
        let from = from.cut(src.bounds());
        let area = area.cut(self.bounds());
        if self.depth() == 8 {
            return 2;
        }
        if from.empty() || area.empty() {
            return 0;
        }
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let Some([u, v]) = map(x, y) else { continue };
                let (sx, sy) = ((u >> 16) as i32, (v >> 16) as i32);
                if !from.holds(sx, sy) {
                    continue;
                }
                let s = if smooth { src.between(from, [u, v]) } else { Some(src.sample(sx, sy)) };
                let Some(s) = s else { continue };
                if src.key.is_some_and(|key| s.colour[..3] == key) {
                    continue;
                }
                let at = self.at(x, y) * 4;
                if let Pixels::Colour(p) = &mut self.pixels {
                    kernel.apply(&mut p[at..at + 4], s);
                }
            }
        }
        self.version += 1;
        0
    }
}

impl Mapping {
    /// The mapping that puts the edges of a part on three points of the
    /// target: its top-left, top-right and bottom-left corner.
    pub fn affine(points: [[f64; 2]; 3], from: Rect) -> Option<Self> {
        let [p, q, r] = points;
        let size = [f64::from(from.width()), f64::from(from.height())];
        let (a, b) = ((q[0] - p[0]) / size[0], (q[1] - p[1]) / size[0]);
        let (c, d) = ((r[0] - p[0]) / size[1], (r[1] - p[1]) / size[1]);
        let scale = a * d - b * c;
        if !scale.is_normal() {
            return None;
        }
        let fixed = |n: f64| (n * 65536.0).round() as i64;
        let (right, down) = ([d / scale, -b / scale], [-c / scale, a / scale]);
        let start = [from.left, from.top];
        Some(Self {
            origin: [0, 1].map(|n| fixed(f64::from(start[n]) - p[0] * right[n] - p[1] * down[n])),
            right: right.map(fixed),
            down: down.map(fixed),
        })
    }
    /// Where the corners of a part land, for the target area to visit.
    pub fn affine_area(points: [[f64; 2]; 3]) -> Rect {
        let [p, q, r] = points;
        let last = [0, 1].map(|n| q[n] + r[n] - p[n]);
        let all = [p, q, r, last];
        let low = |n: usize| all.iter().map(|p| p[n]).fold(f64::MAX, f64::min).floor() as i32;
        let high = |n: usize| all.iter().map(|p| p[n]).fold(f64::MIN, f64::max).ceil() as i32 + 1;
        Rect::new(low(0), low(1), high(0), high(1))
    }
    /// Turns and scales about a pivot: `pivot` of the source lands on `at`.
    /// Angles count 512 to a turn, counter-clockwise; `zoom` is a factor.
    pub fn turned(at: [f64; 2], pivot: [f64; 2], angle: i32, zoom: f64) -> Option<Self> {
        if zoom <= 0.0 || !zoom.is_finite() {
            return None;
        }
        let (sin, cos) = turn(angle);
        let fixed = |n: f64| (n * 65536.0).round() as i64;
        let (c, s) = (cos / zoom, sin / zoom);
        // The centre of a target pixel looks up the centre of a source pixel.
        let start = [0.5 - at[0], 0.5 - at[1]];
        Some(Self {
            origin: [
                fixed(pivot[0] + start[0] * c - start[1] * s),
                fixed(pivot[1] + start[0] * s + start[1] * c),
            ],
            right: [fixed(c), fixed(s)],
            down: [fixed(-s), fixed(c)],
        })
    }
    pub fn at(&self, x: i32, y: i32) -> [i64; 2] {
        std::array::from_fn(|n| self.origin[n] + self.right[n] * i64::from(x) + self.down[n] * i64::from(y))
    }
}

/// Sine and cosine of an angle of 512 steps.
pub(crate) fn turn(angle: i32) -> (f64, f64) {
    (f64::from(angle.rem_euclid(512)) * std::f64::consts::TAU / 512.0).sin_cos()
}

/// The bounds of a turned rectangle whose pivot stays on `at`.
pub(crate) fn turned_bounds(size: [i32; 2], at: [f64; 2], pivot: [f64; 2], angle: i32, zoom: f64) -> Rect {
    let (sin, cos) = turn(angle);
    let mut low = [f64::MAX; 2];
    let mut high = [f64::MIN; 2];
    for [x, y] in [[0, 0], [size[0], 0], [0, size[1]], size] {
        let (dx, dy) = ((f64::from(x) - pivot[0]) * zoom, (f64::from(y) - pivot[1]) * zoom);
        let to = [at[0] + dx * cos + dy * sin, at[1] - dx * sin + dy * cos];
        for n in 0..2 {
            low[n] = low[n].min(to[n]);
            high[n] = high[n].max(to[n]);
        }
    }
    let [l, t] = low.map(|n| (n + 0.001).floor() as i32);
    let [r, b] = high.map(|n| (n - 0.001).ceil() as i32);
    Rect::new(l, t, r, b)
}

/// Texture coordinates of a quadrilateral, found along its scanlines.
pub(crate) fn quad(corners: [[i32; 2]; 4], from: Rect) -> (Rect, impl Fn(i32, i32) -> Option<[i64; 2]>) {
    let (r, b) = (from.right - 1, from.bottom - 1);
    let texture = [[from.left, from.top], [r, from.top], [r, b], [from.left, b]];
    // The call lists top-left, top-right, bottom-left, bottom-right.
    let place = [corners[0], corners[1], corners[3], corners[2]];
    let low = |n: usize| place.iter().map(|c| c[n]).min().unwrap_or(0);
    let high = |n: usize| place.iter().map(|c| c[n]).max().unwrap_or(0) + 1;
    let area = Rect::new(low(0), low(1), high(0), high(1));
    let cross = move |y: i32| {
        let mut ends: Vec<[f64; 3]> = Vec::with_capacity(4);
        for n in 0..4 {
            let (a, b) = (n, (n + 1) % 4);
            let [ay, by] = [place[a][1], place[b][1]];
            if ay == by || y < ay.min(by) || y > ay.max(by) {
                continue;
            }
            let t = f64::from(y - ay) / f64::from(by - ay);
            let mix = |p: i32, q: i32| f64::from(p) + f64::from(q - p) * t;
            ends.push([
                mix(place[a][0], place[b][0]),
                mix(texture[a][0], texture[b][0]),
                mix(texture[a][1], texture[b][1]),
            ]);
        }
        ends.sort_by(|a, b| a[0].total_cmp(&b[0]));
        Some([*ends.first()?, *ends.last()?])
    };
    (area, move |x, y| {
        let [a, b] = cross(y)?;
        let x = f64::from(x);
        if x < a[0].floor() || x > b[0].ceil() {
            return None;
        }
        let t = if b[0] > a[0] { ((x - a[0]) / (b[0] - a[0])).clamp(0.0, 1.0) } else { 0.0 };
        Some([1, 2].map(|n| (((a[n] + (b[n] - a[n]) * t) + 0.5) * 65536.0) as i64))
    })
}
