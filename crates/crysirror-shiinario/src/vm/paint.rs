// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The picture in the window. The scripts draw into the display surface; the
//! window takes over only the rectangles that were made invalid, when it is
//! painted.

use super::events::message;
use super::{R, Vm};

pub struct State {
    /// 24-bit BGR rows, or empty before the first frame.
    pub window: Vec<u8>,
    invalid: Vec<[i32; 4]>,
    pending: bool,
    /// The window changed since the host last took it.
    pub changed: bool,
    /// Brightness that the display surface was made with last.
    pub level: i32,
}

impl Default for State {
    fn default() -> Self {
        Self { window: Vec::new(), invalid: Vec::new(), pending: false, changed: false, level: -1 }
    }
}

impl Vm {
    /// The surface that the window shows.
    pub fn display(&self) -> i32 {
        self.global(0x13b_43e4)
    }

    /// InvalidateRect.
    pub fn invalidate(&mut self, l: i32, t: i32, r: i32, b: i32) {
        let area = [l.max(0), t.max(0), r.min(self.width), b.min(self.height)];
        if area[0] < area[2] && area[1] < area[3] {
            self.paint.invalid.push(area);
            self.paint.pending = true;
        }
    }
    pub fn invalidate_all(&mut self) {
        self.invalidate(0, 0, self.width, self.height);
    }

    fn window_size(&self) -> usize {
        self.width.max(0) as usize * self.height.max(0) as usize * 3
    }

    /// WM_PAINT for the invalid rectangles.
    pub fn paint_now(&mut self) -> R<()> {
        if !self.paint.pending {
            return Ok(());
        }
        self.paint.pending = false;
        // A slot that takes the message leaves the region invalid.
        if self.hook(message::PAINT, 0, 0)? {
            self.paint.pending = true;
            return Ok(());
        }
        self.run_event(0x48_80b0)?;
        let size = self.window_size();
        self.paint.window.resize(size, 0);
        let s = self.surface(self.display());
        let (width, height) = (s.width.min(self.width), s.height.min(self.height));
        let invalid = std::mem::take(&mut self.paint.invalid);
        if s.pixels != 0 && matches!(s.bytes, 3 | 4) {
            for [l, t, r, b] in invalid {
                let (r, b) = (r.min(width), b.min(height));
                if l >= r {
                    continue;
                }
                for y in t..b {
                    let from = s.pixels.wrapping_add(y * s.pitch + l * s.bytes);
                    let Some(src) = self.mem.get(from, ((r - l) * s.bytes) as usize) else {
                        continue;
                    };
                    let at = ((y * self.width + l) * 3) as usize;
                    let dst = &mut self.paint.window[at..at + ((r - l) * 3) as usize];
                    if s.bytes == 3 {
                        dst.copy_from_slice(src);
                    } else {
                        for (d, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                            d.copy_from_slice(&s[..3]);
                        }
                    }
                }
            }
        }
        self.paint.changed = true;
        self.run_event(0x48_80b4)?;
        Ok(())
    }

    /// DirectDraw's Blt onto the primary surface: a stretched rectangle goes
    /// to the window past the display surface.
    pub(crate) fn blt_to_window(&mut self, to: [i32; 4], src: i32, from: [i32; 4]) {
        let s = self.surface(src);
        let ([l, t, r, b], [sl, st, sr, sb]) = (to, from);
        if s.pixels == 0 || !matches!(s.bytes, 3 | 4) || r <= l || b <= t || sr <= sl || sb <= st {
            return;
        }
        let size = self.window_size();
        self.paint.window.resize(size, 0);
        let scale = |v: i32, from: i32, to: i32| (i64::from(v) * i64::from(from) / i64::from(to)) as i32;
        for y in t.max(0)..b.min(self.height) {
            let fy = st + scale(y - t, sb - st, b - t);
            if !(0..s.height).contains(&fy) {
                continue;
            }
            for x in l.max(0)..r.min(self.width) {
                let fx = sl + scale(x - l, sr - sl, r - l);
                if !(0..s.width).contains(&fx) {
                    continue;
                }
                let at = s.pixels.wrapping_add(fy * s.pitch + fx * s.bytes);
                if let Some(p) = self.mem.get(at, 3) {
                    let d = ((y * self.width + x) * 3) as usize;
                    self.paint.window[d..d + 3].copy_from_slice(p);
                }
            }
        }
        self.paint.changed = true;
        self.shown = true;
    }

    /// 2.50 presents the display surface with Direct3D, so a copy into it
    /// shows without InvalidateRect.
    pub(crate) fn presented(&mut self, l: i32, t: i32, r: i32, b: i32) {
        if self.version >= 250 {
            self.invalidate(l.min(r), t.min(b), l.max(r), t.max(b));
        }
    }
}
