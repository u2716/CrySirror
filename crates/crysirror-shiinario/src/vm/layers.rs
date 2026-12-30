// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Drawing over 32-bit pictures, whose pixels are alpha, blue, green, red.

use super::pictures::Run;
use super::{NEXT, R, Table, Vm};

/// One pixel over another, both with the alpha in the low byte.
pub fn over(dst: u32, src: u32) -> u32 {
    let (sa, da) = (src & 0xff, dst & 0xff);
    if sa == 0 {
        return dst;
    }
    if sa == 0xff || da == 0 {
        return src;
    }
    let a = (0xfe01 - (0xff - sa) * (0xff - da)).wrapping_mul(0x1_0203) >> 24;
    if a == 0 {
        return dst & 0xffff_ff00;
    }
    let inverse = 0x100_0000 / a;
    let mut out = a;
    for k in [8, 16, 24] {
        let (s, d) = (src >> k & 0xff, dst >> k & 0xff);
        let sum = s * sa * 0xff + (0xff - sa) * da * d;
        out |= ((u64::from(sum) * u64::from(inverse) >> 32) as u32) << k;
    }
    out
}

/// A sprite entry clipped to a target.
pub struct Clipped {
    /// Address of the pointer to the first visible row.
    pub row: i32,
    pub rows: i32,
    /// Position of the first visible pixel in the target.
    pub x: i32,
    pub y: i32,
    /// Pixels of a row that are left of the target.
    pub skip: i32,
    pub visible: i32,
}

impl Vm {
    pub(crate) fn clip_entry(&self, entry: i32, origin: (i32, i32), w: i32, h: i32) -> Option<Clipped> {
        let e = |k: i32| self.mem.i32(entry.wrapping_add(k));
        let f = self.frame(self.picture(e(0)), e(4), true)?;
        if f.width == 0 {
            return None;
        }
        let x = e(0x10).wrapping_sub(origin.0).wrapping_add(f.x);
        let y = e(0x14).wrapping_sub(origin.1).wrapping_add(f.y);
        let (top, left) = (y.max(0), x.max(0));
        let bottom = y.saturating_add(f.height).min(h);
        let right = x.saturating_add(f.width).min(w);
        (top < bottom && left < right).then(|| Clipped {
            row: f.row(top - y),
            rows: bottom - top,
            x: left,
            y: top,
            skip: left - x,
            visible: right - left,
        })
    }

    /// Walk the runs of a row. `draw` gets the first pixel of the row that a
    /// part covers, its length, its method and where its data is.
    pub(crate) fn runs(&self, p: i32, skip: i32, visible: i32, mut draw: impl FnMut(i32, i32, &Run)) {
        let mut p = p.wrapping_add(2);
        let mut at = -skip;
        while at < visible {
            let run = self.run_at(p);
            // Broken data would run past the row in the original.
            if run.count <= 0 {
                return;
            }
            p = run.end();
            let (from, to) = (at.max(0), at.saturating_add(run.count).min(visible));
            if from < to {
                let mut part = run;
                let cut = from - at;
                part.data = part.data.wrapping_add(match run.method {
                    2 => cut * 3,
                    4 => cut * 4,
                    _ => 0,
                });
                draw(from, to - from, &part);
            }
            at = at.saturating_add(run.count);
        }
    }

    /// Draw an entry over a frame of a 32-bit picture.
    pub fn draw_on_picture(&mut self, picture: i32, frame: i32, entry: i32) {
        let Some(f) = self.frame(picture, frame, false) else { return };
        let Some(area) = self.clip_entry(entry, (0, 0), f.width, f.height) else { return };
        let pixels = self.mem.i32(f.row(0)).wrapping_add(8);
        let pitch = f.width * 4 + 8;
        let mut parts = Vec::new();
        for k in 0..area.rows {
            let row = self.mem.i32(area.row + 4 * k);
            let dst = pixels.wrapping_add((area.y + k) * pitch + area.x * 4);
            parts.clear();
            self.runs(row, area.skip, area.visible, |x, n, run| {
                if run.method >= 2 {
                    parts.push((x, n, *run));
                }
            });
            for &(x, n, run) in &parts {
                self.draw_run_32(&run, n as usize, dst.wrapping_add(x * 4));
            }
        }
    }

    fn draw_run_32(&mut self, run: &Run, n: usize, dst: i32) {
        let bytes = match run.method {
            2 => n * 3,
            4 => n * 4,
            _ => 4,
        };
        let mut src = std::mem::take(&mut self.pictures.scratch);
        src.resize(bytes.max(src.len()), 0);
        self.mem.read(run.data, &mut src[..bytes]);
        if let Some(out) = self.mem.get_mut(dst, n * 4) {
            let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let one = word(&src);
            for (k, o) in out.chunks_exact_mut(4).enumerate() {
                let v = match run.method {
                    2 => u32::from_le_bytes([0xff, src[3 * k], src[3 * k + 1], src[3 * k + 2]]),
                    3 => one << 8 | 0xff,
                    4 => over(word(o), word(&src[4 * k..])),
                    _ => over(word(o), one),
                };
                o.copy_from_slice(&v.to_le_bytes());
            }
        }
        self.pictures.scratch = src;
    }

    /// An entry in guest memory for operations that draw one frame.
    pub(crate) fn scratch_entry(&mut self) -> R {
        if self.pictures.entry == 0 {
            self.pictures.entry = self.alloc(0x20)?;
        }
        Ok(self.pictures.entry)
    }
}

pub fn register(t: &mut Table) {
    t.on(0x0562, |vm, c, i| {
        let [n, frame, x, y, source, source_frame] = vm.vs(c, i)?;
        let e = vm.scratch_entry()?;
        let fields = [source, source_frame, i32::MIN, 0, x, y, 0, 0];
        for (k, v) in fields.into_iter().enumerate() {
            vm.mem.set32(e + 4 * k as i32, v);
        }
        vm.draw_on_picture(vm.picture(n), frame, e);
        Ok(NEXT)
    });
}
