// SPDX-License-Identifier: MPL-2.0
//! SYS3's front buffer is itself a script surface. Capture both endpoints
//! before replacing slot zero, even when one of the inputs is slot zero.
use super::old_ops::{Area, Tiles, Walk};
use super::*;
use crate::agf::Bitmap;

#[derive(Clone, Copy)]
enum Endpoint {
    Picture(u32),
    Solid(u8),
}

pub(crate) struct Fade {
    region: Option<[i32; 4]>,
    pub legacy: bool,
    pub mosaic: bool,
    shake: Option<(u32, u32)>,
    from: Endpoint,
    to: Endpoint,
    interval: u32,
    quantum: u32,
}

impl Fade {
    // Only the destination is required, and a negative endpoint leaves a
    // solid engine-owned scratch surface in slot 0x20.
    // SYS4422 4399C0 / SYS4433 43A320: the fast-forward handler
    // never looks up the other picture or starts a transition service.
    pub(super) fn finalize(slot: i32, color: u8) -> Result<Self> {
        ensure!(slot < 1000, "invalid AGE final surface {slot}");
        let endpoint = if slot < 0 {
            Endpoint::Solid(color)
        } else {
            Endpoint::Picture(slot as u32)
        };
        Ok(Self {
            from: endpoint,
            to: endpoint,
            legacy: false,
            mosaic: false,
            region: None,
            shake: None,
            interval: 0,
            quantum: 1,
        })
    }
    pub(super) fn new(op: u32, first: u32, second: u32, time: u32) -> Self {
        use Endpoint::*;
        let (from, to) = match op {
            0x21 => (Solid(0), Picture(first)),
            0x22 => (Picture(first), Solid(0)),
            0x23 => (Solid(255), Picture(first)),
            0x24 => (Picture(first), Solid(255)),
            0x25 | 0x36 => (
                Picture(first),
                if op == 0x36 && second == u32::MAX {
                    Solid(0)
                } else {
                    Picture(second)
                },
            ),
            _ => unreachable!(),
        };
        let (interval, quantum) = if time <= 64 {
            (time, 16)
        } else {
            (time / 16, 1)
        };
        Self {
            region: None,
            legacy: true,
            mosaic: op == 0x36,
            shake: None,
            from,
            to,
            interval: if op == 0x36 { time } else { interval },
            quantum,
        }
    }

    pub fn with_area(mut self, rect: Option<[i32; 4]>) -> Self {
        if self.legacy && !self.mosaic {
            self.region = rect;
        }
        self
    }
    pub fn set_shake(&mut self, interval: u32, count: u32, kind: u32) {
        self.shake = Some((count, kind));
        self.interval = interval;
    }
    pub fn capture(&self, images: &BTreeMap<u32, Bitmap>, size: [u32; 2]) -> Result<Transition> {
        ensure!(
            size.into_iter().all(|x| (1..=16384).contains(&x)) && size[0] * size[1] <= 16 << 20,
            "invalid screen dimensions"
        );
        let endpoints = [self.from, self.to].into_iter().filter_map(|e| match e {
            Endpoint::Picture(slot) => Some(slot),
            Endpoint::Solid(_) => None,
        });
        let area = Area::new(self.region, images, size, endpoints)?;
        let size = area.as_ref().map_or(size, |a| a.size);
        let resolve = |end| -> Result<Bitmap> {
            match end {
                Endpoint::Picture(slot) => {
                    let image = images
                        .get(&slot)
                        .with_context(|| format!("missing transition surface {slot}"))?;
                    if let Some(area) = &area {
                        return area.crop(image, false);
                    }
                    ensure!(
                        image.size == size && image.valid(),
                        "expected a full-screen transition surface {slot}"
                    );
                    Ok(image.clone())
                }
                Endpoint::Solid(v) => {
                    let mut data = vec![v; (size[0] * size[1] * 4) as usize];
                    for a in data.iter_mut().skip(3).step_by(4) {
                        *a = 255;
                    }
                    Ok(Bitmap {
                        size,
                        rgba: data.into(),
                    })
                }
            }
        };
        Ok(Transition {
            legacy: self.legacy,
            mosaic: self.mosaic,
            shake: self.shake,
            // Only modes 0..3 own a temporary solid surface (43AA5F).
            // A direct finalization and shake keep their surfaces.
            temporary_solid: !self.legacy
                && !self.mosaic
                && self.shake.is_none()
                && matches!(
                    (self.from, self.to),
                    (Endpoint::Picture(_), Endpoint::Solid(_))
                        | (Endpoint::Solid(_), Endpoint::Picture(_))
                ),
            scratch: match (self.from, self.to) {
                (_, Endpoint::Solid(_)) => Some(true),
                (Endpoint::Solid(_), _) => Some(false),
                _ => None,
            },
            from: resolve(self.from)?,
            to: resolve(self.to)?,
            // SYS3324's fade-in and shake finalizer reads the region's
            // coordinates in the source too, unlike the intermediate draws.
            final_area: match (&area, self.from, self.to) {
                (Some(r), Endpoint::Solid(_), Endpoint::Picture(id)) => {
                    Some(r.crop(&images[&id], true)?)
                }
                _ => None,
            },
            area,
            interval: self.interval,
            quantum: self.quantum,
            elapsed: 0,
            alpha: None,
        })
    }
}

pub(crate) struct Transition {
    area: Option<Area>,
    final_area: Option<Bitmap>,
    pub legacy: bool,
    pub mosaic: bool,
    shake: Option<(u32, u32)>,
    temporary_solid: bool,
    scratch: Option<bool>,
    from: Bitmap,
    to: Bitmap,
    interval: u32,
    quantum: u32,
    elapsed: u64,
    alpha: Option<u32>,
}

impl Transition {
    pub fn release_scratch(&self) -> bool {
        self.temporary_solid && self.done()
    }
    pub fn copies(&self) -> [Bitmap; 2] {
        [self.from.clone(), self.to.clone()]
    }
    pub fn scratch(&self, skip: bool) -> Option<Bitmap> {
        if self.legacy {
            return None;
        }
        match self.scratch {
            Some(true) => Some(self.to.clone()),
            Some(false) if !skip => Some(self.from.clone()),
            _ => None,
        }
    }
    pub fn done(&self) -> bool {
        if self.mosaic {
            return self.alpha.is_some_and(|k| k >= 159);
        }
        self.alpha == Some(self.shake.map_or(256, |(count, _)| count + 1))
    }
    pub fn tick(&mut self, dt: u32, skip: bool) -> Option<Bitmap> {
        let mut frame = self.tick_inner(dt, skip)?;
        if self.done()
            && let Some(end) = self.final_area.take()
        {
            frame = end;
        }
        Some(if let Some(area) = &self.area {
            area.place(frame)
        } else {
            frame
        })
    }
    fn tick_inner(&mut self, dt: u32, skip: bool) -> Option<Bitmap> {
        self.elapsed += u64::from(dt);
        if self.mosaic {
            if self.done() {
                return None;
            }
            let k = if skip || self.interval == 0 {
                160
            } else {
                (self.elapsed / u64::from(self.interval)).min(160) as u32
            };
            if k == 0 || self.alpha.replace(k) == Some(k) {
                return None;
            }
            let (source, dot) = if k < 80 {
                (&self.from, k)
            } else {
                (&self.to, 161 - k)
            };
            if dot == 1 {
                return Some(source.clone());
            }
            let mut frame = Bitmap {
                size: source.size,
                rgba: vec![0; source.rgba.len()].into(),
            };
            frame.mosaic_pixels(source, [0, 0], source.bounds(), dot as usize, false);
            return Some(frame);
        }
        if let Some((count, kind)) = self.shake {
            let step = if skip || self.interval == 0 {
                count + 1
            } else {
                (self.elapsed / u64::from(self.interval)).min(u64::from(count + 1)) as u32
            };
            if self.alpha.replace(step) == Some(step) {
                return None;
            }
            if step > count {
                return Some(self.to.clone());
            }
            // The countdown indexes a pair of half-swings. Diagonal
            // movement resets the horizontal half every 13 positions.
            let half: [i32; 13] = [0, 5, 10, 14, 17, 19, 20, 19, 17, 14, 10, 5, 0];
            let phase = ((count - step) % 26) as usize;
            let dx = half[phase % 13];
            let signed = if phase < 13 { dx } else { -dx };
            let (dx, dy) = match kind {
                0 => (0, signed),
                1 => (signed, 0),
                _ => (dx, signed),
            };
            if (dx, dy) == (0, 0) {
                return Some(self.to.clone());
            }
            let [w, h] = self.to.size.map(|x| x as i32);
            let mut out = self.from.rgba.to_vec();
            if dx.abs() < w && dy.abs() < h {
                let len = ((w - dx.abs()) * 4) as usize;
                for y in dy.max(0)..h + dy.min(0) {
                    let i = (((y - dy) * w + (-dx).max(0)) * 4) as usize;
                    let j = ((y * w + dx.max(0)) * 4) as usize;
                    out[j..j + len].copy_from_slice(&self.to.rgba[i..i + len]);
                }
            }
            return Some(Bitmap {
                size: self.to.size,
                rgba: out.into(),
            });
        }
        let alpha = if skip || self.interval == 0 || self.done() {
            256
        } else {
            ((self.elapsed / u64::from(self.interval)).min(256) as u32 * self.quantum).min(256)
        };
        if self.alpha.replace(alpha) == Some(alpha) {
            return None;
        }
        if alpha == 0 {
            return Some(self.from.clone());
        }
        if alpha == 256 {
            return Some(self.to.clone());
        }
        let mut data = self.from.rgba.to_vec();
        for (a, &b) in data.iter_mut().zip(self.to.rgba.iter()) {
            *a = ((u32::from(*a) * (256 - alpha) + u32::from(b) * alpha) >> 8) as u8;
        }
        Some(Bitmap {
            size: self.from.size,
            rgba: data.into(),
        })
    }
}

impl Bitmap {
    // The source extent is validated, but sampling follows the size of
    // the destination rectangle. Bound the final sampled block separately.
    pub(crate) fn mosaic_copy(
        images: &BTreeMap<u32, Bitmap>,
        [s, d, x, y, w, h, u, v, dw, dh, dot]: [i32; 11],
        opaque: bool,
    ) -> Result<Option<Bitmap>> {
        let (Some(src), Some(dst)) = (images.get(&(s as u32)), images.get(&(d as u32))) else {
            return Ok(None);
        };
        let inside = |size: [u32; 2], x: i32, y: i32, w: i32, h: i32| {
            x >= 0
                && y >= 0
                && w >= 0
                && h >= 0
                && x as u32 + w as u32 <= size[0]
                && y as u32 + h as u32 <= size[1]
        };
        if s == d
            || dot == 0
            || dw == 0
            || dh == 0
            || !inside(src.size, x, y, w, h)
            || !inside(dst.size, u, v, dw, dh)
        {
            return Ok(None);
        }
        ensure!(
            dot > 0
                && src.valid()
                && dst.valid()
                && x + (dw - 1) / dot * dot < src.size[0] as i32
                && y + (dh - 1) / dot * dot < src.size[1] as i32,
            "unsafe mosaic copy bounds"
        );
        let mut output = dst.clone();
        output.mosaic_pixels(src, [x, y], [u, v, dw, dh], dot as usize, opaque);
        Ok(Some(output))
    }
    fn mosaic_pixels(
        &mut self,
        src: &Bitmap,
        origin: [i32; 2],
        rect: [i32; 4],
        dot: usize,
        opaque: bool,
    ) {
        let [sx, sy] = origin.map(|n| n as usize);
        let [x, y, w, h] = rect.map(|n| n as usize);
        let stride = self.size[0] as usize * 4;
        let data = Arc::make_mut(&mut self.rgba);
        for row in 0..h {
            let dst = (row + y) * stride + x * 4;
            if row % dot != 0 {
                data.copy_within(dst - stride..dst - stride + w * 4, dst);
                continue;
            }
            let line = ((sy + row) * src.size[0] as usize + sx) * 4;
            for col in (0..w).step_by(dot) {
                let start = line + col * 4;
                let mut color: [u8; 4] = src.rgba[start..start + 4].try_into().unwrap();
                if opaque {
                    color[3] = 255;
                }
                for pixel in data[dst + col * 4..dst + (col + dot).min(w) * 4].chunks_exact_mut(4) {
                    pixel.copy_from_slice(&color);
                }
            }
        }
    }
    pub fn flip(&mut self, horizontal: bool) {
        let [width, height] = self.size.map(|x| x as usize);
        let pixels = Arc::make_mut(&mut self.rgba);
        let stride = if horizontal { 4 } else { 4 * width };
        let count = if horizontal { width } else { height };
        for group in pixels.chunks_exact_mut(count * stride) {
            let (left, right) = group.split_at_mut(count / 2 * stride);
            for (a, b) in left
                .chunks_exact_mut(stride)
                .zip(right.rchunks_exact_mut(stride))
            {
                a.swap_with_slice(b);
            }
        }
    }
}

/// Blocking strip transitions (not the retained range filter 024F).
pub(crate) struct Pattern {
    region: Option<[i32; 4]>,
    tiles: Option<Tiles>,
    pub legacy: bool,
    pub slot: i32,
    interval: u32,
    divisions: i32,
    mode: u32,
    skip: bool,
}
pub(crate) struct Reveal {
    area: Option<Area>,
    walk: Option<Walk>,
    pub legacy: bool,
    pub old: Option<Bitmap>,
    pub new: Bitmap,
    mode: u32,
    thickness: u32,
    interval: u32,
    elapsed: u64,
    period: u32,
    end: u32,
}

impl Pattern {
    pub(super) fn tiled(legacy: bool, slot: i32, interval: u32, skip: bool, tiles: Tiles) -> Self {
        Self {
            legacy,
            slot,
            interval,
            skip,
            tiles: Some(tiles),
            region: None,
            mode: 0,
            divisions: 1,
        }
    }
    pub fn with_area(mut self, rect: Option<[i32; 4]>) -> Self {
        if self.legacy {
            self.region = rect;
        }
        self
    }
    pub fn new(
        op: u32,
        legacy: bool,
        [slot, time, divisions, selector]: [i32; 4],
        skip: bool,
    ) -> Option<Self> {
        if !(0..=4).contains(&selector) {
            return None;
        }
        let mode = (op - 0x26) * 4 + selector as u32;
        let skip = skip || divisions <= 0;
        if mode >= 12 && !skip {
            return None;
        }
        Some(Self {
            region: None,
            tiles: None,
            legacy,
            slot,
            interval: time.max(0) as u32,
            divisions,
            mode,
            skip,
        })
    }
    pub fn begin(self, images: &BTreeMap<u32, Bitmap>, size: [u32; 2]) -> Result<Option<Reveal>> {
        ensure!(
            size.iter().all(|x| (1..=16384).contains(x)) && size[0] * size[1] <= 16 << 20,
            "invalid strip dimensions"
        );
        let area = Area::new(self.region, images, size, [self.slot as u32])?;
        let size = area.as_ref().map_or(size, |a| a.size);
        let patterned = self.tiles.is_none();
        let walk = if !self.skip
            && let Some(tiles) = self.tiles
        {
            let Some(walk) = tiles.begin(size)? else {
                return Ok(None);
            };
            Some(walk)
        } else {
            None
        };
        let extent = size[((self.mode >> 1) & 1) as usize];
        let d = self.divisions.max(1) as u32;
        let (thickness, end) = if self.skip {
            (extent, 0)
        } else if self.legacy && self.mode < 4 {
            // 3.37C interprets the third argument as pixels per tick.
            (d.min(extent), extent.div_ceil(d))
        } else {
            if !extent.is_multiple_of(d) {
                return Ok(None);
            }
            let strip = extent / d;
            (
                strip,
                match self.mode {
                    0..=3 => d,
                    4..=7 => strip,
                    _ => strip + d - 1,
                },
            )
        };
        // Check the source only after begin accepted the divisions.
        // An invalid geometry returns without a single blit.
        if !self.legacy && patterned && !self.skip && self.mode >= 4 {
            ensure!(self.slot >= 0, "invalid reveal surface {}", self.slot);
        }
        let picture = |id: i32| -> Result<Bitmap> {
            if id < 0 || (self.legacy && id == 0 && !images.contains_key(&0)) {
                let mut bytes = vec![0; (size[0] * size[1] * 4) as usize];
                for a in bytes.iter_mut().skip(3).step_by(4) {
                    *a = 255;
                }
                return Ok(Bitmap {
                    size,
                    rgba: bytes.into(),
                });
            }
            ensure!(id < 1000, "invalid reveal surface {id}");
            let src = images
                .get(&(id as u32))
                .with_context(|| format!("missing reveal surface {id}"))?;
            if let Some(area) = &area {
                return area.crop(src, false);
            }
            ensure!(
                src.size == size && src.valid(),
                "expected a full-screen reveal surface {id}"
            );
            Ok(src.clone())
        };
        Ok(Some(Reveal {
            legacy: self.legacy,
            old: if let Some(r) = &area {
                Some(r.old()?)
            } else if self.legacy {
                Some(picture(0)?)
            } else {
                None
            },
            new: picture(self.slot)?,
            area,
            walk,
            mode: self.mode,
            thickness,
            interval: self.interval,
            elapsed: 0,
            period: 0,
            end,
        }))
    }
}
impl Reveal {
    pub fn scratch_image(&self) -> Bitmap {
        if let Some(area) = &self.area {
            area.place(self.new.clone())
        } else {
            self.new.clone()
        }
    }
    pub fn needs_source_on_skip(&self) -> bool {
        self.walk.is_some()
    }
    pub fn tick_with_age(
        &mut self,
        dt: u32,
        skip: bool,
        age: &mut Display,
    ) -> Result<Option<Bitmap>> {
        let frame = if let Some(walk) = &mut self.walk {
            self.elapsed += u64::from(dt);
            let periods = if self.interval == 0 {
                1
            } else {
                (self.elapsed / self.interval as u64).min(u32::MAX as u64) as u32
            };
            if periods == 0 && !skip {
                return Ok(None);
            }
            self.elapsed = self.elapsed.checked_rem(self.interval as u64).unwrap_or(0);
            let old = self
                .old
                .as_mut()
                .context("AGE tiled transition missing preceding frame")?;
            ensure!(
                old.size == self.new.size && old.valid(),
                "invalid AGE tile source"
            );
            walk.tick(age, &self.new, old, periods, skip)
        } else if let Some(frame) = self.tick(dt, skip)? {
            frame
        } else {
            return Ok(None);
        };
        Ok(Some(if let Some(area) = &self.area {
            area.place(frame)
        } else {
            frame
        }))
    }
    pub fn done(&self) -> bool {
        if let Some(walk) = &self.walk {
            return walk.done;
        }
        self.period >= self.end
    }
    pub fn tick(&mut self, dt: u32, skip: bool) -> Result<Option<Bitmap>> {
        self.elapsed += u64::from(dt);
        let p = if skip || self.interval == 0 {
            self.end
        } else {
            (self.elapsed / u64::from(self.interval)).min(u64::from(self.end)) as u32
        };
        if p == self.end {
            self.period = p;
            return Ok(Some(self.new.clone()));
        }
        if self.period == p {
            return Ok(None);
        }
        self.period = p;
        let old = self
            .old
            .as_ref()
            .context("strip transition has no preceding frame")?;
        ensure!(
            old.size == self.new.size && old.valid(),
            "invalid preceding frame"
        );
        let mut data = old.rgba.to_vec();
        let [w, h] = old.size;
        let horizontal = self.mode & 2 == 0;
        let extent = if horizontal { w } else { h };
        let t = self.thickness;
        let mut copy = |start: u32, n: u32| {
            let first = if self.mode & 1 == 0 {
                start
            } else {
                extent - start - n
            };
            let (x, y, dx, dy) = if horizontal {
                (first, 0, n, h)
            } else {
                (0, first, w, n)
            };
            for row in y..y + dy {
                let i = ((row * w + x) * 4) as usize;
                let r = i..i + dx as usize * 4;
                data[r.clone()].copy_from_slice(&self.new.rgba[r]);
            }
        };
        if self.mode < 4 {
            copy(0, p * t);
        } else {
            for strip in 0..extent / t {
                let delay = if self.mode >= 8 { strip } else { 0 };
                if p <= delay {
                    break;
                }
                copy(strip * t, (p - delay).min(t));
            }
        }
        Ok(Some(Bitmap {
            size: old.size,
            rgba: data.into(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fields() -> BTreeMap<u32, Bitmap> {
        [0, 2]
            .into_iter()
            .map(|i| {
                (
                    i,
                    Bitmap {
                        size: [8, 8],
                        rgba: [i as u8, 1, 2, 255].repeat(64).into(),
                    },
                )
            })
            .collect()
    }
    #[test]
    fn reveal_all_directions_and_periods() -> Result<()> {
        let images = fields();
        for op in 0x26..=0x28 {
            for dir in 0..4 {
                let mut walk = Pattern::new(op, false, [2, 10, 2, dir], false)
                    .unwrap()
                    .begin(&images, [8, 8])?
                    .unwrap();
                walk.old = Some(images[&0].clone());
                assert!(walk.tick(9, false)?.is_none());
                let partial = walk.tick(1, false)?.unwrap();
                let row = (0..8)
                    .map(|i| {
                        let p = if dir & 1 == 0 { i } else { 7 - i };
                        partial.rgba[p * if dir < 2 { 4 } else { 32 }]
                    })
                    .collect::<Vec<_>>();
                let expected = match op {
                    0x26 => [2, 2, 2, 2, 0, 0, 0, 0],
                    0x27 => [2, 0, 0, 0, 2, 0, 0, 0],
                    _ => [2, 0, 0, 0, 0, 0, 0, 0],
                };
                assert_eq!(row, expected);
                let n = match op {
                    0x26 => 2,
                    0x27 => 4,
                    _ => 5,
                };
                walk.tick((n - 1) * 10 - 1, false)?;
                assert!(!walk.done());
                assert_eq!(walk.tick(1, false)?.unwrap().rgba, images[&2].rgba);
                assert!(walk.done());
            }
        }
        Ok(())
    }
    #[test]
    fn reveal_aliases_skip_and_rejection() -> Result<()> {
        let images = fields();
        for (op, mode) in [(0x26, 4), (0x27, 8)] {
            let alias = Pattern::new(op, false, [2, 1, 2, 4], false)
                .unwrap()
                .begin(&images, [8, 8])?
                .unwrap();
            assert_eq!(alias.mode, mode);
        }
        assert!(Pattern::new(0x28, false, [2, 1, 2, 4], false).is_none());
        assert!(Pattern::new(0x27, false, [2, 1, 2, -1], false).is_none());
        assert!(
            Pattern::new(0x27, false, [2, 1, 3, 1], false)
                .unwrap()
                .begin(&images, [8, 8])?
                .is_none()
        );
        let mut end = Pattern::new(0x27, false, [-1, 1, 0, 0], false)
            .unwrap()
            .begin(&images, [8, 8])?
            .unwrap();
        assert_eq!(&end.tick(0, false)?.unwrap().rgba[..4], &[0, 0, 0, 255]);
        let mut force = Pattern::new(0x28, false, [2, 1, 2, 3], false)
            .unwrap()
            .begin(&images, [8, 8])?
            .unwrap();
        assert_eq!(force.tick(0, true)?.unwrap().rgba, images[&2].rgba);
        Ok(())
    }
    #[test]
    fn sys3_uses_pixel_steps_not_divisions() -> Result<()> {
        let images = fields();
        let mut walk = Pattern::new(0x26, true, [2, 5, 3, 1], false)
            .unwrap()
            .begin(&images, [8, 8])?
            .unwrap();
        let img = walk.tick(5, false)?.unwrap();
        assert_eq!(&img.rgba[..20], &images[&0].rgba[..20]);
        assert_eq!(&img.rgba[20..32], &images[&2].rgba[20..32]);
        assert_eq!(walk.tick(10, false)?.unwrap().rgba, images[&2].rgba);
        Ok(())
    }
}
