// SPDX-License-Identifier: MPL-2.0
//! AGE surface screens (SYS3) and tiled screen reveals (SYS4).
use super::*;
use crate::agf::{Bitmap, intersect};
#[path = "age_old_ops_tiles.rs"]
mod tiles;
pub(super) use tiles::{Tiles, Walk};

impl Script {
    pub(super) fn old_op(&self, s: &mut State, op: u32, args: &[Arg]) -> Result<Output> {
        // SYS4433 0x41b8c0 dispatches directly to 0x43a320 in fast-forward.
        // No mask read or source capture occurs along that branch.
        if op == 0x2e {
            ensure!(
                self.bytes.starts_with(b"SYS4433") && args.len() == 5,
                "AGE 0x2e mask transition unverified for this revision"
            );
            ensure!(
                s.age.messages.skipping(),
                "AGE 0x2e mask transition playback is unsupported (draw mode {})",
                self.draw_mode
            );
            let target = self.num(s, args[2])?;
            return Ok(Output::Fade(screen::Fade::finalize(target, 0)?, true));
        }
        let mut v = [0; 12];
        for (value, &arg) in v.iter_mut().zip(args) {
            *value = self.num(s, arg)?;
        }
        let legacy = self.bytes.starts_with(b"SYS3");
        match op {
            0x31 => {
                ensure!(legacy, "AGE transition area requires a surface screen");
                s.age.transition_area = Some(v[..4].try_into().unwrap());
                Ok(Output::Continue)
            }
            0x38 => {
                ensure!(legacy, "AGE rotated copy requires a surface screen");
                let clip = s.age.clips.get(&(v[1] as u32)).copied();
                Ok(Output::RotateAge(Rotation { v, clip }))
            }
            0x2b | 0x2f | 0x30 => {
                let [slot, period, tile, increment, kind, ..] = v;
                let (style, step) = match op {
                    0x2b if (0..=4).contains(&kind) => (kind, increment),
                    0x2f if (0..=1).contains(&increment) => (5 + increment, 1),
                    0x30 if (0..=5).contains(&kind) => (7 + kind, increment),
                    _ => {
                        eprintln!("AGE {op:#x}: invalid tile reveal style");
                        return Ok(Output::Continue);
                    }
                };
                let skip = s.age.messages.skipping();
                if !skip && (tile == 0 || step == 0) {
                    eprintln!("AGE {op:#x}: zero tile or step");
                    return Ok(Output::Continue);
                }
                ensure!(
                    skip || (tile > 0 && step > 0 && period >= 0),
                    "invalid AGE tile parameters"
                );
                Ok(Output::Reveal(screen::Pattern::tiled(
                    legacy,
                    slot,
                    period.max(0) as u32,
                    skip,
                    Tiles {
                        style: style as u32,
                        step: step as u32,
                        side: tile as u32,
                    },
                )))
            }
            _ => bail!("unsupported AGE picture operation {op:#x}"),
        }
    }
}

// SYS3321 SC_DEBUG@92f0, 0x43c530. Forward bounds and inverse lookup
// each truncate the products independently, even at cardinal angles.
pub(crate) struct Rotation {
    v: [i32; 12],
    clip: Option<[i32; 4]>,
}
impl Rotation {
    pub(crate) fn apply(self, images: &BTreeMap<u32, Bitmap>) -> Result<Option<(u32, Bitmap)>> {
        let [a, b, x, y, w, h, px, py, tx, ty, angle, opaque] = self.v;
        let (Some(src), Some(dst)) = (images.get(&(a as u32)), images.get(&(b as u32))) else {
            eprintln!("AGE 38: missing rotated picture {a} or {b}");
            return Ok(None);
        };
        ensure!(src.valid() && dst.valid(), "invalid AGE rotation surface");
        if w <= 0 || h <= 0 || intersect([x, y, w, h], src.bounds()) != [x, y, w, h] {
            eprintln!("AGE 38: source rectangle outside picture");
            return Ok(None);
        }
        let (s, c) = (f64::from(angle) * 0.0174532925).sin_cos();
        let (s, c) = (s as f32, c as f32);
        let mul = |a: i64, b: f32| (a as f32 * b) as i64;
        let mut lo = [i64::MAX; 2];
        let mut hi = [i64::MIN; 2];
        for i in [x, x + w] {
            for j in [y, y + h] {
                let (u, v) = (i as i64 - px as i64, j as i64 - py as i64);
                let point = [
                    tx as i64 + mul(u, c) + mul(v, s),
                    ty as i64 - mul(u, s) + mul(v, c),
                ];
                for k in 0..2 {
                    lo[k] = lo[k].min(point[k]);
                    hi[k] = hi[k].max(point[k]);
                }
            }
        }
        let [l, t, cw, ch] = intersect(self.clip.unwrap_or(dst.bounds()), dst.bounds());
        let mut data = dst.rgba.to_vec();
        for j in lo[1].max(t as i64)..hi[1].min((t + ch) as i64) {
            for i in lo[0].max(l as i64)..hi[0].min((l + cw) as i64) {
                let (u, v) = (i - tx as i64, j - ty as i64);
                let sx = px as i64 + mul(u, c) - mul(v, s);
                let sy = py as i64 + mul(u, s) + mul(v, c);
                if !(x as i64..(x + w) as i64).contains(&sx)
                    || !(y as i64..(y + h) as i64).contains(&sy)
                {
                    continue;
                }
                let si = ((sy * src.size[0] as i64 + sx) * 4) as usize;
                let di = ((j * dst.size[0] as i64 + i) * 4) as usize;
                let pixel = &src.rgba[si..si + 4];
                if opaque != 0 || pixel[..3] != [0, 255, 0] {
                    data[di..di + 4].copy_from_slice(pixel);
                }
            }
        }
        Ok(Some((
            b as u32,
            Bitmap {
                size: dst.size,
                rgba: data.into(),
            },
        )))
    }
}

// The area is stored by 0x31 but sampled at transition begin. Keep the old
// screen separate so neither endpoint can destroy pixels outside the panel.
pub(super) struct Area {
    previous: Bitmap,
    pub(super) at: [u32; 2],
    pub(super) size: [u32; 2],
}
impl Area {
    pub(super) fn new(
        rect: Option<[i32; 4]>,
        images: &BTreeMap<u32, Bitmap>,
        size: [u32; 2],
        sources: impl IntoIterator<Item = u32>,
    ) -> Result<Option<Self>> {
        let Some(mut rect) = rect else {
            return Ok(None);
        };
        for slot in sources {
            if let Some(image) = images.get(&slot) {
                ensure!(image.valid(), "invalid AGE transition image");
                rect[2] = rect[2].min(image.size[0] as i32);
                rect[3] = rect[3].min(image.size[1] as i32);
            }
        }
        let bounds = [0, 0, size[0] as i32, size[1] as i32];
        if rect == bounds {
            return Ok(None);
        }
        ensure!(
            rect[2] > 0 && rect[3] > 0 && intersect(rect, bounds) == rect,
            "AGE transition area outside screen"
        );
        let previous = if let Some(screen) = images.get(&0) {
            ensure!(
                screen.size == size && screen.valid(),
                "invalid AGE front buffer"
            );
            screen.clone()
        } else {
            let mut data = vec![0; (size[0] * size[1] * 4) as usize];
            for a in data.iter_mut().skip(3).step_by(4) {
                *a = 255;
            }
            Bitmap {
                size,
                rgba: data.into(),
            }
        };
        Ok(Some(Self {
            previous,
            at: [rect[0] as u32, rect[1] as u32],
            size: [rect[2] as u32, rect[3] as u32],
        }))
    }
    pub(super) fn crop(&self, image: &Bitmap, screen: bool) -> Result<Bitmap> {
        let [x, y] = if screen { self.at } else { [0, 0] };
        let [w, h] = self.size;
        ensure!(
            image.valid() && x + w <= image.size[0] && y + h <= image.size[1],
            "AGE picture smaller than transition area"
        );
        let mut data = vec![0; (w * h * 4) as usize];
        for row in 0..h {
            let src = ((row + y) * image.size[0] + x) as usize * 4;
            let dst = (row * w) as usize * 4;
            let n = w as usize * 4;
            data[dst..dst + n].copy_from_slice(&image.rgba[src..src + n]);
        }
        Ok(Bitmap {
            size: self.size,
            rgba: data.into(),
        })
    }
    pub(super) fn old(&self) -> Result<Bitmap> {
        self.crop(&self.previous, true)
    }
    pub(super) fn place(&self, img: Bitmap) -> Bitmap {
        let [x, y] = self.at;
        let [w, h] = self.size;
        let mut data = self.previous.rgba.to_vec();
        for row in 0..h {
            let dst = ((row + y) * self.previous.size[0] + x) as usize * 4;
            let src = (row * w) as usize * 4;
            let n = w as usize * 4;
            data[dst..dst + n].copy_from_slice(&img.rgba[src..src + n]);
        }
        Bitmap {
            size: self.previous.size,
            rgba: data.into(),
        }
    }
}
#[cfg(test)]
#[path = "age_old_ops_tests.rs"]
mod tests;
