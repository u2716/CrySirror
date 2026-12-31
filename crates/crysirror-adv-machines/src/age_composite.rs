// SPDX-License-Identifier: MPL-2.0
//! SYS4 retained range commands. A finished clock still owns its ranges.
//! Only deletion returns them to the main walk and freezes the last target.
use super::*;
use crate::agf::Bitmap;

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
enum Filter {
    Crossfade,
    Movie(Mask),
    Wipe { mode: i32, thickness: i32 },
    Directional { from: [i32; 2], to: [i32; 2] },
    Radial { from: [i32; 3], to: [i32; 3] },
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct Command {
    pub slot: u32,
    pub first: [i32; 2],
    pub second: Option<[i32; 2]>,
    filter: Filter,
    delay: u32,
    duration: u32,
    elapsed: u64,
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct Mask {
    pub file: u32,
    origin: [i32; 2],
    pub size: [u32; 2],
    reveal: bool,
}

impl Mask {
    fn valid(self) -> bool {
        self.size.iter().all(|v| (1..=8192).contains(v)) && self.size[0] * self.size[1] <= 16 << 20
    }
    pub(crate) fn apply(
        self,
        source: Bitmap,
        pixels: Option<&[u8]>,
        finished: bool,
    ) -> Result<Bitmap> {
        let [w, h] = self.size.map(|x| x as usize);
        ensure!(
            self.valid() && pixels.is_none_or(|frame| frame.len() == w * h * 4),
            "invalid mask picture"
        );
        let [left, top] = self.origin.map(i64::from);
        let fill = if self.reveal == finished { 255 } else { 0 };
        let [sw, sh] = source.size.map(i64::from);
        let mut out = source.rgba.to_vec();
        for y in top.max(0)..sh.min(top + h as i64) {
            for x in left.max(0)..sw.min(left + w as i64) {
                // Decoder rows are already top-down. The mask is G, not luma.
                let i = (y - top) as usize * w + (x - left) as usize;
                let m = pixels.map_or(fill, |frame| frame[i * 4 + 1]);
                let p = &mut out[((y * sw + x) * 4) as usize..][..4];
                // AGE multiplies the high 24 bits of packed ARGB, including
                // carry from red and green, and keeps the high product byte.
                let high = u32::from_be_bytes([0, p[3], p[0], p[1]]);
                p[3] = ((high * u32::from(m)) >> 24) as u8;
            }
        }
        Ok(Bitmap {
            size: source.size,
            rgba: out.into(),
        })
    }
}

pub(crate) fn contains([start, count]: [i32; 2], id: i32) -> bool {
    id >= start && i64::from(id) - i64::from(start) < i64::from(count)
}
impl Command {
    pub(super) fn valid(&self) -> bool {
        self.slot < 4096
            && self.elapsed <= u64::from(self.delay) + u64::from(self.duration)
            && match self.filter {
                Filter::Crossfade => self.second.is_some(),
                Filter::Movie(m) => m.valid() && self.second.is_none(),
                Filter::Wipe { mode, thickness } => {
                    self.second.is_some()
                        && (mode == -1 || ((0..12).contains(&mode) && thickness > 0))
                }
                _ => self.second.is_none(),
            }
    }
    fn decode(op: u32, v: &[i32]) -> Result<Self> {
        let slot = v[1] as u32;
        ensure!(slot < 4096, "invalid command surface {slot}");
        let mut time = &v[v.len() - 2..];
        let immediate = [0, 0];
        let filter = match op {
            0x223 => Filter::Crossfade,
            0x24d => {
                let mask = Mask {
                    file: u32::try_from(v[9]).context("negative mask resource")?,
                    origin: [v[4], v[5]],
                    size: [v[6] as u32, v[7] as u32],
                    reveal: v[8] == 1,
                };
                ensure!(mask.valid(), "invalid mask dimensions");
                Filter::Movie(mask)
            }
            0x24f => {
                let mode = if v[7] <= 0 {
                    time = &immediate;
                    -1
                } else {
                    v[6]
                };
                ensure!(
                    v[7] <= 0 || (0..12).contains(&mode),
                    "invalid strip mode {mode}"
                );
                Filter::Wipe {
                    mode,
                    thickness: v[7],
                }
            }
            0x250 => Filter::Directional {
                from: [v[4], v[5]],
                to: [v[6], v[7]],
            },
            0x251 => Filter::Radial {
                from: [v[4], v[5], v[6]],
                to: [v[7], v[8], v[9]],
            },
            _ => bail!("invalid retained command {op:#x}"),
        };
        Ok(Self {
            slot,
            first: [v[2], v[3]],
            second: matches!(op, 0x223 | 0x24f).then_some([v[4], v[5]]),
            filter,
            delay: time[0].max(0) as u32,
            duration: time[1].max(0) as u32,
            elapsed: 0,
        })
    }
    pub(crate) fn mask(&self) -> Option<Mask> {
        if let Filter::Movie(m) = self.filter {
            Some(m)
        } else {
            None
        }
    }
    pub(crate) fn mask_time(&self) -> Option<(u32, u32)> {
        if self.mask().is_none() || !self.pending() || self.elapsed < u64::from(self.delay) {
            return None;
        }
        Some(((self.elapsed - u64::from(self.delay)) as u32, self.duration))
    }
    pub(crate) fn captures(&self, id: i32) -> bool {
        contains(self.first, id) || self.second.is_some_and(|r| contains(r, id))
    }
    pub(crate) fn pending(&self) -> bool {
        self.elapsed < u64::from(self.delay) + u64::from(self.duration)
    }
    pub(super) fn advance(&mut self, dt: u32) -> bool {
        if !self.pending() {
            return false;
        }
        self.elapsed =
            (self.elapsed + u64::from(dt)).min(u64::from(self.delay) + u64::from(self.duration));
        dt != 0
    }
    pub(super) fn finish(&mut self) {
        self.elapsed = u64::from(self.delay) + u64::from(self.duration);
    }
    fn fraction(&self) -> f32 {
        if !self.pending() {
            1.
        } else if self.elapsed <= self.delay as u64 {
            0.
        } else {
            (self.elapsed - self.delay as u64) as f32 / self.duration as f32
        }
    }
    pub(crate) fn capture_size(&self, canvas: [u32; 2], target: [u32; 2]) -> [u32; 2] {
        if self.second.is_some() {
            canvas
        } else {
            target
        }
    }
    pub(crate) fn render(
        &self,
        a: Bitmap,
        b: Option<Bitmap>,
        size: [u32; 2],
        rect: [i32; 4],
    ) -> Result<Bitmap> {
        let t = self.fraction();
        let [w, h] = size.map(|v| v as usize);
        ensure!(
            w > 0 && h > 0 && w <= 8192 && h <= 8192 && w * h <= 16 << 20,
            "invalid effect target size"
        );
        if let Some(b) = b {
            ensure!(a.size == b.size, "range capture size mismatch");
            let [sw, sh] = a.size.map(i64::from);
            let [left, top, rw, rh] = rect.map(i64::from);
            let mut out = vec![0; 4 * w * h];
            let wipe = if let Filter::Wipe { mode, thickness } = self.filter {
                if mode < 0 || rw <= 0 || rh <= 0 {
                    return Ok(Bitmap {
                        size,
                        rgba: out.into(),
                    });
                }
                Some(Wipe::new(
                    mode,
                    thickness,
                    if mode & 2 == 0 { rw } else { rh },
                    self.elapsed as f32 - self.delay as f32,
                    self.duration,
                    !self.pending(),
                ))
            } else {
                None
            };
            for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
                let sy = y as i64 + top;
                if sy < 0 || sy >= sh || y as i64 >= rh {
                    continue;
                }
                for (x, d) in row.chunks_exact_mut(4).enumerate() {
                    let sx = x as i64 + left;
                    if sx < 0 || sx >= sw || x as i64 >= rw {
                        continue;
                    }
                    let offset = (sy * sw + sx) as usize * 4;
                    let src = &a.rgba[offset..offset + 4];
                    let dst = &b.rgba[offset..offset + 4];
                    if let Some(pattern) = &wipe {
                        d.copy_from_slice(if pattern.revealed(x as i64, y as i64) {
                            dst
                        } else {
                            src
                        });
                    } else {
                        for i in 0..4 {
                            d[i] = (src[i] as f32 * (1. - t) + dst[i] as f32 * t).round() as u8;
                        }
                    }
                }
            }
            return Ok(Bitmap {
                size,
                rgba: out.into(),
            });
        }
        ensure!(size == a.size, "blur capture size mismatch");
        let mix = |a: i32, b: i32| a as f32 * (1. - t) + b as f32 * t;
        let (length, center, axis) = match self.filter {
            Filter::Directional { from, to } => {
                // Interpolate the unwrapped angle before converting to radians.
                let (sin, cos) = mix(from[1], to[1]).to_radians().sin_cos();
                (mix(from[0], to[0]), [0., 0.], [cos, sin])
            }
            Filter::Radial { from, to } => (
                mix(from[0], to[0]),
                [mix(from[1], to[1]), mix(from[2], to[2])],
                [0., 0.],
            ),
            _ => bail!("missing second AGE range capture"),
        };
        if length == 0. {
            return Ok(a);
        }
        // Approximate the D3D9 sampler kernel. Average in premultiplied
        // space to avoid dark edges around transparent portraits.
        let mut out = vec![0; w * h * 4];
        let radial = matches!(self.filter, Filter::Radial { .. });
        for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
            for (x, d) in row.chunks_exact_mut(4).enumerate() {
                let [dx, dy] = if radial {
                    [
                        (center[0] - x as f32) * length / 100.,
                        (center[1] - y as f32) * length / 100.,
                    ]
                } else {
                    [axis[0] * length, axis[1] * length]
                };
                let mut sum = [0u32; 4];
                const N: u32 = 13;
                for i in 0..N {
                    let f = i as f32 / (N - 1) as f32 - if radial { 0. } else { 0.5 };
                    let sx = (x as f32 + dx * f).round() as i64;
                    let sy = (y as f32 + dy * f).round() as i64;
                    if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                        continue;
                    }
                    let at = 4 * (sy as usize * w + sx as usize);
                    let c = &a.rgba[at..at + 4];
                    for j in 0..3 {
                        sum[j] += u32::from(c[j]) * u32::from(c[3]);
                    }
                    sum[3] += u32::from(c[3]);
                }
                if sum[3] > 0 {
                    for j in 0..3 {
                        d[j] = ((sum[j] + sum[3] / 2) / sum[3]) as u8;
                    }
                    d[3] = ((sum[3] + N / 2) / N) as u8;
                }
            }
        }
        Ok(Bitmap {
            size,
            rgba: out.into(),
        })
    }
}

struct Wipe {
    mode: i32,
    extent: i64,
    thickness: i64,
    q: i64,
    done: bool,
}
impl Wipe {
    fn new(mode: i32, thickness: i32, extent: i64, t: f32, duration: u32, done: bool) -> Self {
        let thickness = i64::from(thickness);
        let steps = match mode {
            0..=3 => extent / thickness + 2,
            4..=7 => thickness + 1,
            _ => thickness + extent / thickness + 1,
        };
        let q = if done {
            0
        } else {
            let period = duration.max(1) as f32 / steps as f32;
            (t / period + if matches!(mode, 1 | 3) { 1. } else { 0. }) as i64
        };
        Self {
            mode,
            extent,
            thickness,
            q,
            done,
        }
    }
    fn revealed(&self, x: i64, y: i64) -> bool {
        if self.done {
            return true;
        }
        let axis = if self.mode & 2 == 0 { x } else { y };
        let reverse = self.mode & 1 != 0;
        let distance = if reverse {
            self.extent - 1 - axis
        } else {
            axis
        };
        if self.mode < 4 {
            return distance / self.thickness < self.q;
        }
        let phase = if reverse {
            self.extent % self.thickness
        } else {
            self.thickness - self.extent % self.thickness
        };
        // First forward strip begins one quantum before the near edge
        // on an exact multiple. Reverse strips start at far - remainder.
        let pos = distance
            + if reverse {
                self.thickness - phase
            } else {
                phase
            };
        let index = pos / self.thickness;
        let lag = if self.mode >= 8 { index } else { 0 };
        pos % self.thickness < self.q.saturating_sub(lag)
    }
}

impl Script {
    pub(super) fn composite_op(&self, s: &mut State, op: u32, args: &[Arg]) -> Result<Output> {
        let mut values = [0; 12];
        for (v, a) in values.iter_mut().zip(args) {
            *v = self.num(s, *a)?;
        }
        if matches!(op, 0x223 | 0x24d | 0x24f) && self.fixed_sys4_tables() {
            ensure!(
                (values[1] as u32) < 1000,
                "invalid transition surface {}",
                values[1]
            );
        }
        let key = values[0];
        let map = &mut s.age.commands;
        match op {
            0x224 => map.clear(),
            0x225 => map.retain(|&id, _| !contains([key, values[1].max(1)], id)),
            _ => {
                ensure!(
                    map.len() < 1024 || map.contains_key(&key),
                    "AGE transition command budget"
                );
                let command = Command::decode(op, &values[..args.len()])?;
                map.insert(key, command);
            }
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn solid(w: u32, h: u32, c: [u8; 4]) -> Bitmap {
        Bitmap {
            size: [w, h],
            rgba: c.repeat((w * h) as usize).into(),
        }
    }
    #[test]
    fn movie_mask_crops_signed_rect_and_uses_packed_carry() {
        let mut cmd =
            Command::decode(0x24d, &[4, 59, 2, 1, -1, 0, 2, 1, 0, 348, 200, 800]).unwrap();
        let mask = cmd.mask().unwrap();
        let old = solid(2, 1, [255, 169, 8, 255]);
        assert_eq!(cmd.mask_time(), None);
        assert_eq!(mask.apply(old.clone(), None, false).unwrap().rgba[3], 254);
        cmd.advance(200);
        assert_eq!(cmd.mask_time(), Some((0, 800)));
        cmd.advance(400);
        let saved: Command = serde_json::from_slice(&serde_json::to_vec(&cmd).unwrap()).unwrap();
        assert_eq!(saved.mask_time(), Some((400, 800)));
        let frame = [0, 10, 0, 255, 5, 128, 243, 255];
        let result = mask.apply(old.clone(), Some(&frame), false).unwrap();
        assert_eq!(&*result.rgba, &[255, 169, 8, 127, 255, 169, 8, 255]);
        cmd.advance(400);
        assert!(!cmd.pending());
        assert_eq!(cmd.mask_time(), None);
        assert_eq!(mask.apply(old.clone(), None, true).unwrap().rgba[3], 0);
        assert!(mask.apply(old, Some(&frame[..4]), false).is_err());
    }

    #[test]
    fn movie_mask_reveal_and_invalid_dimensions() {
        let mut v = [4, 59, 2, 1, 0, 0, 1, 1, 1, 348, 0, 800];
        let mask = Command::decode(0x24d, &v).unwrap().mask().unwrap();
        let old = solid(1, 1, [255, 48, 128, 128]);
        assert_eq!(mask.apply(old.clone(), None, false).unwrap().rgba[3], 0);
        assert_eq!(mask.apply(old.clone(), None, true).unwrap().rgba[3], 128);
        assert_eq!(
            mask.apply(old, Some(&[255, 128, 0, 255]), false)
                .unwrap()
                .rgba[3],
            64
        );
        for w in [-10, 0, 8193] {
            v[6] = w;
            assert!(Command::decode(0x24d, &v).is_err());
        }
    }
    #[test]
    fn strip_directions_exact_multiple_and_stagger() {
        for mode in 0..12 {
            let w = Wipe::new(mode, 4, 16, 50., 100, false);
            let sample = |n| {
                if mode & 2 == 0 {
                    w.revealed(n, 0)
                } else {
                    w.revealed(0, n)
                }
            };
            let visible = (0..16)
                .map(|n| sample(if mode & 1 == 0 { n } else { 15 - n }))
                .collect::<Vec<_>>();
            let expected = (0..16)
                .map(|n| match mode {
                    0 | 2 => n < 12,
                    1 | 3 => true,
                    4..=7 => n % 4 < 2,
                    _ => n % 4 < 3 - n / 4,
                })
                .collect::<Vec<_>>();
            assert_eq!(visible, expected, "mode {mode}");
        }
        let partial = Wipe::new(4, 4, 14, 20., 100, false);
        assert_eq!(
            (0..14)
                .filter(|&x| partial.revealed(x, 0))
                .collect::<Vec<_>>(),
            [2, 6, 10]
        );
    }
    #[test]
    fn wipe_crops_at_command_origin_and_clears_exterior() {
        let a = solid(10, 3, [255, 0, 0, 255]);
        let mut b = solid(10, 3, [0, 255, 0, 255]);
        Arc::make_mut(&mut b.rgba)[(10 + 2) * 4 + 2] = 222;
        let mut cmd = Command::decode(0x24f, &[7, 2, 8, 1, 9, 1, 0, 1, 50, 100]).unwrap();
        let draw = |command: Command| {
            command
                .render(a.clone(), Some(b.clone()), [8, 2], [2, 1, 6, 1])
                .unwrap()
        };
        assert_eq!(&draw(cmd).rgba[..4], &[255, 0, 0, 255]);
        cmd.advance(100);
        let im = draw(cmd);
        assert_eq!(&im.rgba[..4], &[0, 255, 222, 255]);
        assert_eq!(&im.rgba[16..20], &[255, 0, 0, 255]);
        assert!(im.rgba[24..].iter().all(|&v| v == 0));
        cmd.finish();
        assert_eq!(&draw(cmd).rgba[20..24], &[0, 255, 0, 255]);
        assert!(Command::decode(0x24f, &[7, 2, 8, 1, 9, 1, 12, 1, 0, 100]).is_err());
    }
    #[test]
    fn blur_angle_interpolates_before_rotation_and_zero_is_lossless() {
        let mut a = solid(17, 17, [0; 4]);
        let center = (8 * 17 + 8) * 4;
        Arc::make_mut(&mut a.rgba)[center..center + 4].copy_from_slice(&[255, 0, 0, 255]);
        let mut cmd = Command::decode(0x250, &[1, 2, 3, 1, 12, 0, 12, 1800, 0, 100]).unwrap();
        let draw = |command: Command| command.render(a.clone(), None, a.size, [0; 4]).unwrap();
        let x = draw(cmd);
        assert!(x.rgba[center + 7] > 0 && x.rgba[center + 71] == 0);
        cmd.advance(5);
        let y = draw(cmd);
        assert!(y.rgba[center + 7] == 0 && y.rgba[center + 71] > 0);
        assert_eq!(y.rgba[center + 68], 255);
        let mut radial =
            Command::decode(0x251, &[1, 2, 3, 1, 100, 8, 8, 0, 8, 8, 100, 500]).unwrap();
        let z = draw(radial);
        assert_eq!(z.rgba[center + 3], 255);
        assert!(z.rgba[center + 11] > 0 && z.rgba[center + 139] > 0);
        radial.advance(600);
        assert_eq!(draw(radial).rgba, a.rgba);
    }
    #[test]
    fn crossfade_interpolates_between_live_inputs() {
        let mut cmd = Command::decode(0x223, &[45, 3, 8, 1, 9, 4, 120, 200]).unwrap();
        let a = solid(2, 1, [120, 100, 0, 255]);
        let b = solid(2, 1, [0, 50, 120, 255]);
        let draw =
            |c: Command, b: Bitmap| c.render(a.clone(), Some(b), [2, 1], [0, 0, 2, 1]).unwrap();
        cmd.advance(120);
        assert_eq!(draw(cmd, b.clone()).rgba, a.rgba);
        cmd.advance(100);
        assert_eq!(&draw(cmd, b.clone()).rgba[..4], &[60, 75, 60, 255]);
        cmd.advance(100);
        assert!(!cmd.pending());
        assert_eq!(draw(cmd, b.clone()).rgba, b.rgba);
        assert_eq!(draw(cmd, a.clone()).rgba, a.rgba);
    }
}
