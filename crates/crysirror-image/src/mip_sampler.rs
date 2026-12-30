// SPDX-License-Identifier: MPL-2.0
//! Sample an authored mip chain using texture gradients at a pixel center.
use crate::{ImageSurface, color::srgb8_to_linear};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    Repeat,
    Clamp,
    Mirror,
    MirrorOnce,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    Point,
    Bilinear,
    Trilinear,
}

#[derive(Clone, Copy)]
struct Level<'a> {
    width: u32,
    height: u32,
    rgba: &'a [u8],
}

impl<'a> From<&'a ImageSurface> for Level<'a> {
    fn from(image: &'a ImageSurface) -> Self {
        Self {
            width: image.width,
            height: image.height,
            rgba: &image.rgba,
        }
    }
}

enum Smaller<'a> {
    Surfaces(&'a [ImageSurface]),
    Borrowed(Vec<Level<'a>>),
}

impl<'a> Smaller<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Surfaces(s) => s.len(),
            Self::Borrowed(v) => v.len(),
        }
    }

    fn level(&self, i: usize) -> Level<'a> {
        match self {
            Self::Surfaces(s) => Level::from(&s[i]),
            Self::Borrowed(v) => v[i],
        }
    }
}

pub struct Sampler<'a> {
    base: Level<'a>,
    smaller: Smaller<'a>,
    pub wrap: [Wrap; 2],
    /// Optional clamp-to-border texel in the same linear space as the result.
    /// Filtering mixes edge and border taps independently.
    pub border: Option<[f32; 4]>,
    pub filter: Filter,
    pub bias: f32,
    pub srgb: bool,
    /// Stored row zero corresponds to texture coordinate V=0.
    pub bottom_up: bool,
}
impl<'a> Sampler<'a> {
    pub fn new(levels: &'a [ImageSurface]) -> anyhow::Result<Self> {
        let Some((base, smaller)) = levels.split_first() else {
            anyhow::bail!("empty mip chain");
        };
        let mut sampler = Self::from_rgba8(base.width, base.height, &base.rgba)?;
        for level in smaller {
            level.validate()?;
        }
        sampler.smaller = Smaller::Surfaces(smaller);
        Ok(sampler)
    }

    /// A single mip borrowed from shared storage, with the same row layout
    /// and validation as an ImageSurface. No staging allocation is needed.
    pub fn from_rgba8(width: u32, height: u32, rgba: &'a [u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            crate::rgba_len(width, height)? == rgba.len(),
            "RGBA length mismatch"
        );
        Ok(Self {
            base: Level {
                width,
                height,
                rgba,
            },
            smaller: Smaller::Surfaces(&[]),
            wrap: [Wrap::Repeat; 2],
            border: None,
            filter: Filter::Bilinear,
            bias: 0.,
            srgb: false,
            bottom_up: false,
        })
    }

    /// Mips borrowed from independent pixel owners, in decreasing size
    /// order. Only the descriptors for the smaller levels are allocated.
    pub fn from_rgba8_chain(
        levels: impl IntoIterator<Item = (u32, u32, &'a [u8])>,
    ) -> anyhow::Result<Self> {
        let mut iter = levels.into_iter();
        let Some((w, h, rgba)) = iter.next() else {
            anyhow::bail!("empty mip chain")
        };
        let mut s = Self::from_rgba8(w, h, rgba)?;
        let mut tail = Vec::new();
        for (width, height, rgba) in iter {
            anyhow::ensure!(
                crate::rgba_len(width, height)? == rgba.len(),
                "RGBA length mismatch"
            );
            tail.push(Level {
                width,
                height,
                rgba,
            });
        }
        s.smaller = Smaller::Borrowed(tail);
        Ok(s)
    }

    pub fn sample(&self, uv: [f32; 2], dx: [f32; 2], dy: [f32; 2]) -> [f32; 4] {
        if self.smaller.len() == 0 {
            return self.at(0, uv);
        }
        let base = self.base;
        let footprint =
            |d: [f32; 2]| (d[0] * base.width as f32).powi(2) + (d[1] * base.height as f32).powi(2);
        let lod = (0.5 * footprint(dx).max(footprint(dy)).log2() + self.bias)
            .clamp(0., self.smaller.len() as f32);
        match self.filter {
            Filter::Point | Filter::Bilinear => self.at(lod.round() as usize, uv),
            Filter::Trilinear => {
                let lo = lod.floor() as usize;
                let a = self.at(lo, uv);
                if lod.fract() == 0. || lo == self.smaller.len() {
                    return a;
                }
                let b = self.at(lo + 1, uv);
                std::array::from_fn(|i| a[i] + (b[i] - a[i]) * lod.fract())
            }
        }
    }

    fn at(&self, level: usize, uv: [f32; 2]) -> [f32; 4] {
        let image = if level == 0 {
            self.base
        } else {
            self.smaller.level(level - 1)
        };
        let texel = |x: i32, y: i32| {
            if let Some(border) = self.border
                && (x < 0 || y < 0 || x as u32 >= image.width || y as u32 >= image.height)
            {
                return border;
            }
            let x = wrapped_index(x, image.width, self.wrap[0]);
            let y = wrapped_index(y, image.height, self.wrap[1]);
            let y = if self.bottom_up {
                y
            } else {
                image.height as usize - 1 - y
            };
            let off = (y * image.width as usize + x) * 4;
            std::array::from_fn::<_, 4, _>(|i| {
                let v = image.rgba[off + i];
                if self.srgb && i < 3 {
                    srgb8_to_linear(v)
                } else {
                    v as f32 / 255.
                }
            })
        };
        let x = uv[0] * image.width as f32;
        let y = uv[1] * image.height as f32;
        if self.filter == Filter::Point {
            return texel(x.floor() as i32, y.floor() as i32);
        }
        let (u, v) = (x - 0.5, y - 0.5);
        // Aligned UV bakes land exactly at texel centers. Skip the three
        // zero-weight neighbors only for finite RGBA8 taps (border colors
        // can contain non-finite or signed-zero values).
        if self.border.is_none() && u.fract() == 0. && v.fract() == 0. {
            return texel(u as i32, v as i32);
        }
        bilinear_at(u, v, texel)
    }
}

/// Resolve a signed texel coordinate on a nonempty axis.
#[inline]
pub fn wrapped_index(n: i32, size: u32, wrap: Wrap) -> usize {
    // Almost all taps are in the base tile. Avoid both the mode switch and
    // integer division there, including when a footprint crosses one edge.
    if n >= 0 && (n as u32) < size {
        return n as usize;
    }
    let last = size - 1;
    let i = match wrap {
        Wrap::Clamp => if n < 0 { 0 } else { last },
        Wrap::Repeat if size.is_power_of_two() => n as u32 & last,
        Wrap::Repeat => i64::from(n).rem_euclid(i64::from(size)) as u32,
        Wrap::Mirror | Wrap::MirrorOnce => {
            // -1 maps to 0. Complementing instead of abs works even for MIN.
            let p = if n < 0 { !n } else { n } as u32;
            if wrap == Wrap::MirrorOnce || p < size {
                p.min(last)
            } else if (p / size) & 1 == 0 {
                p % size
            } else {
                last - p % size
            }
        }
    };
    i as usize
}

/// Four-sample interpolation in texel space, where integer positions are centers.
pub fn bilinear_at(u: f32, v: f32, texel: impl Fn(i32, i32) -> [f32; 4]) -> [f32; 4] {
    let (i, j) = (u.floor() as i32, v.floor() as i32);
    let (s, t) = (u - u.floor(), v - v.floor());
    let (a, b, c, d) = (
        texel(i, j),
        texel(i.saturating_add(1), j),
        texel(i, j.saturating_add(1)),
        texel(i.saturating_add(1), j.saturating_add(1)),
    );
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * s;
        let bottom = c[i] + (d[i] - c[i]) * s;
        top + (bottom - top) * t
    })
}

/// Area-average stored RGBA8 channels into the next mip, including odd edges.
pub fn reduce_rgba8(w: u32, h: u32, rgba: &[u8]) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        rgba.len() == crate::rgba_len(w, h)? && w > 0 && h > 0,
        "invalid mip source"
    );
    let (dw, dh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = Vec::with_capacity(crate::rgba_len(dw, dh)?);
    for y in 0..dh {
        for x in 0..dw {
            let (x0, x1) = (u64::from(x) * u64::from(w), u64::from(x + 1) * u64::from(w));
            let (y0, y1) = (u64::from(y) * u64::from(h), u64::from(y + 1) * u64::from(h));
            let mut sum = [0u64; 4];
            let (dw, dh) = (u64::from(dw), u64::from(dh));
            for sy in y0 / dh..y1.div_ceil(dh) {
                let wy = y1.min((sy + 1) * dh) - y0.max(sy * dh);
                for sx in x0 / dw..x1.div_ceil(dw) {
                    let wx = x1.min((sx + 1) * dw) - x0.max(sx * dw);
                    let at = ((sy * u64::from(w) + sx) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += u64::from(rgba[at + c]) * wx * wy;
                    }
                }
            }
            let weight = u64::from(w) * u64::from(h);
            out.extend(sum.map(|n| ((n + weight / 2) / weight) as u8));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_periods_match_signed_reference_on_both_sides_of_seams() {
        for size in [1, 2, 3, 5, 16, 127, 256, 4096, 1 << 30, u32::MAX] {
            let width = i64::from(size);
            for n in (-251..=251).chain([i32::MIN, i32::MAX, -4097, 4095, 4096]) {
                let p = i64::from(n);
                let j = p.rem_euclid(2 * width);
                for (mode, expected) in [
                    (Wrap::Repeat, p.rem_euclid(width)),
                    (Wrap::Clamp, p.clamp(0, width - 1)),
                    (Wrap::Mirror, j.min(2 * width - 1 - j)),
                    (Wrap::MirrorOnce, p.max(-p - 1).min(width - 1)),
                ] {
                    assert_eq!(wrapped_index(n, size, mode), expected as usize, "{mode:?} {n}/{size}");
                }
            }
        }
    }

    #[test]
    fn borrowed_samples_match_four_taps_at_centers_and_wrapped_edges() {
        let rgba: Vec<u8> = (0..32).map(|x| (x * 43) as u8).collect();
        assert!(Sampler::from_rgba8(4, 2, &rgba[..31]).is_err());
        assert!(Sampler::from_rgba8(0, 0, &[]).is_err());
        let mut s = Sampler::from_rgba8(4, 2, &rgba).unwrap();
        assert_eq!(s.base.rgba.as_ptr(), rgba.as_ptr());
        for wrap in [Wrap::Repeat, Wrap::Clamp, Wrap::Mirror, Wrap::MirrorOnce] {
            s.wrap = [wrap; 2];
            for srgb in [true, false] {
                s.srgb = srgb;
                for flip in [true, false] {
                    s.bottom_up = flip;
                    for (x, y) in [
                        (0., 0.),
                        (1., 1.),
                        (-1., -2.),
                        (4., 2.),
                        (-0.25, 1.25),
                        (1.125, 0.375),
                    ] {
                        let expected = bilinear_at(x, y, |a, b| {
                            let r = wrapped_index(b, 2, wrap);
                            let j = if flip { r } else { 1 - r };
                            let off = 4 * (j * 4 + wrapped_index(a, 4, wrap));
                            std::array::from_fn(|i| {
                                let c = rgba[off + i];
                                if srgb && i < 3 {
                                    srgb8_to_linear(c)
                                } else {
                                    c as f32 / 255.
                                }
                            })
                        });
                        for filter in [Filter::Bilinear, Filter::Trilinear] {
                            s.filter = filter;
                            let actual =
                                s.sample([(x + 0.5) / 4., (y + 0.5) / 2.], [1.; 2], [0.; 2]);
                            assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn border_contributes_only_to_outside_taps() {
        let levels = [ImageSurface {
            width: 1,
            height: 1,
            rgba: vec![0, 255, 0, 255],
        }];
        let mut sampler = Sampler::new(&levels).unwrap();
        let red = [1., 0., 0., 1.];
        sampler.border = Some(red);
        let at = |uv| sampler.sample(uv, [0.; 2], [0.; 2]);
        assert_eq!(at([0.5, 0.5]), [0., 1., 0., 1.]);
        assert_eq!(at([0., 0.5]), [0.5, 0.5, 0., 1.]);
        assert_eq!(at([1., 1.]), [0.75, 0.25, 0., 1.]);
        assert_eq!(at([-1., 0.5]), red);
        sampler.filter = Filter::Point;
        assert_eq!(sampler.sample([1., 0.5], [0.; 2], [0.; 2]), red);
    }

    #[test]
    fn borrowed_chain_preserves_trilinear_edges_and_rejects_short_levels() {
        let levels = [
            ImageSurface {
                width: 3,
                height: 2,
                rgba: (0u8..24).map(|v| v * 9).collect(),
            },
            ImageSurface {
                width: 1,
                height: 1,
                rgba: vec![222, 70, 15, 120],
            },
        ];
        let mut a = Sampler::new(&levels).unwrap();
        let mut b = Sampler::from_rgba8_chain(
            levels
                .iter()
                .map(|p| (p.width, p.height, p.rgba.as_slice())),
        )
        .unwrap();
        assert_eq!(b.base.rgba.as_ptr(), levels[0].rgba.as_ptr());
        assert_eq!(b.smaller.level(0).rgba.as_ptr(), levels[1].rgba.as_ptr());
        for filter in [Filter::Point, Filter::Bilinear, Filter::Trilinear] {
            for s in [&mut a, &mut b] {
                s.filter = filter;
                s.wrap = [Wrap::MirrorOnce, Wrap::Repeat];
                s.srgb = true;
                s.bias = 0.18;
                s.bottom_up = true;
            }
            for uv in [[0.5, 0.5], [-0.05, 1.4], [1.15, -0.1]] {
                for dx in [[0., 0.], [0.43, 0.], [1., 0.]] {
                    assert_eq!(a.sample(uv, dx, [0.; 2]), b.sample(uv, dx, [0.; 2]));
                }
            }
        }
        assert!(Sampler::from_rgba8_chain([]).is_err());
        assert!(
            Sampler::from_rgba8_chain([(3, 2, levels[0].rgba.as_slice()), (1, 1, &[0; 3])])
                .is_err()
        );
    }

    #[test]
    fn gradients_select_the_authored_level_and_filter_in_linear_light() {
        let levels = [
            ImageSurface {
                width: 2,
                height: 2,
                rgba: vec![
                    0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
                ],
            },
            ImageSurface {
                width: 1,
                height: 1,
                rgba: vec![32, 0, 0, 255],
            },
        ];
        let mut sampler = Sampler::new(&levels).unwrap();
        sampler.wrap = [Wrap::Repeat, Wrap::Clamp];
        sampler.srgb = true;
        sampler.bottom_up = true;
        assert_eq!(
            sampler.sample([0.5, 0.5], [0.; 2], [0.; 2]),
            [0.5, 0.5, 0.5, 1.]
        );
        assert_eq!(
            sampler.sample([0.1, 0.1], [1., 0.], [0.; 2]),
            [srgb8_to_linear(32), 0., 0., 1.]
        );
    }
}
