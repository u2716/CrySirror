// SPDX-License-Identifier: MPL-2.0
//! 0x445d70, 0x447810 (4.60B), 0x440530 (4.24J). Use the VM's
//! generator at each service, including the final unsuccessful draw.
use super::*;
pub(crate) struct Tiles {
    pub style: u32,
    pub step: u32,
    pub side: u32,
}
pub(crate) struct Walk {
    spec: Tiles,
    cols: u32,
    rows: u32,
    remaining: u32,
    marks: Vec<bool>,
    lanes: Vec<u32>,
    first: u32,
    spiral: [i32; 2],
    direction: usize,
    bands: Vec<(u32, u32)>,
    pub done: bool,
}

impl Tiles {
    pub(crate) fn begin(self, [w, h]: [u32; 2]) -> Result<Option<Walk>> {
        let t = self.side;
        if !w.is_multiple_of(t) && !h.is_multiple_of(t) {
            eprintln!("AGE tile side divides neither axis");
            return Ok(None);
        }
        let (cols, rows) = (w / t, h / t);
        ensure!(cols > 0 && rows > 0, "AGE tile exceeds screen");
        let (n, len) = match self.style {
            2 | 3 | 7 | 8 => (rows, cols),
            11 | 12 => (cols + rows, 0),
            _ => (cols, rows),
        };
        let mut lanes = vec![0; n as usize];
        if self.style >= 7 {
            let span = if self.style <= 8 { w } else { h };
            ensure!(
                self.step <= (i32::MAX as u32 - span) / 2,
                "AGE slide extent would overflow"
            );
            ensure!(
                (if self.style == 10 { rows } else { n }) > 1,
                "AGE slide cannot start a band"
            );
        } else if self.style == 4 {
            lanes.fill(len);
        } else if self.style < 4 {
            lanes[..=(n / 8) as usize].fill(len);
        }
        let direction = usize::from(self.style == 6);
        Ok(Some(Walk {
            spec: self,
            cols,
            rows,
            remaining: cols * rows,
            marks: vec![false; (cols * rows) as usize],
            lanes,
            first: 0,
            spiral: [0; 2],
            direction,
            bands: Vec::new(),
            done: false,
        }))
    }
}

fn copy(from: &Bitmap, out: &mut [u8], src: [u32; 2], dst: [u32; 2], size: [u32; 2]) {
    let width = from.size[0];
    let len = size[0] as usize * 4;
    for j in 0..size[1] {
        let i = ((src[1] + j) * width + src[0]) as usize * 4;
        let o = ((dst[1] + j) * width + dst[0]) as usize * 4;
        out[o..o + len].copy_from_slice(&from.rgba[i..i + len]);
    }
}

impl Walk {
    fn random(&mut self, age: &mut Display, size: [u32; 2]) -> Option<[u32; 2]> {
        let n = self.lanes.len() as u32;
        let style = self.spec.style;
        let window = if style == 4 { n } else { n / 8 + 6 };
        let mut lane = (age.extra.random() % window + self.first) % n;
        if self.remaining == 0 {
            return None;
        }
        while self.lanes[lane as usize] == 0 {
            lane = (lane + 1) % n;
        }
        self.lanes[lane as usize] -= 1;
        let horizontal = matches!(style, 2 | 3);
        let length = if horizontal { self.cols } else { self.rows };
        let mut pos = age.extra.random() % length;
        while self.marks[(lane * length + pos) as usize] {
            pos = (pos + 1) % length;
        }
        self.marks[(lane * length + pos) as usize] = true;
        self.remaining -= 1;
        if style != 4 && self.first < n && self.lanes[self.first as usize] == 0 {
            self.first += 1;
            if let Some(next) = self.lanes.get_mut((self.first + n / 8) as usize) {
                *next = length;
            }
        }
        let t = self.spec.side;
        Some(match style {
            1 => [size[0] - (lane + 1) * t, pos * t],
            2 => [pos * t, lane * t],
            3 => [pos * t, size[1] - (lane + 1) * t],
            _ => [lane * t, pos * t],
        })
    }

    fn spiral(&mut self) -> [u32; 2] {
        let [x, y] = self.spiral;
        self.marks[(y as u32 * self.cols + x as u32) as usize] = true;
        self.remaining -= 1;
        self.done = self.remaining == 0;
        if !self.done {
            for _ in 0..4 {
                let [dx, dy] = [[1, 0], [0, 1], [-1, 0], [0, -1]][self.direction];
                let (u, v) = ((x + dx) as u32, (y + dy) as u32);
                if u < self.cols && v < self.rows && !self.marks[(v * self.cols + u) as usize] {
                    self.spiral = [u as i32, v as i32];
                    break;
                }
                self.direction = (self.direction + if self.spec.style == 5 { 1 } else { 3 }) % 4;
            }
        }
        [x as u32 * self.spec.side, y as u32 * self.spec.side]
    }

    // SYS4422 tile_slide_copy_diagonal (0x43f930). At a given scanline
    // each band owns a half-open interval of x-y, where style 12 measures
    // x from the right. Intersect source AND destination before unmirroring.
    // Pixel geometry checked against OpenMaidEngine 2a4beb8fcab6d0c8,
    // LegacySlideReveal + LegacyScreenTransitionComposite.
    fn diagonal(src: &Bitmap, out: &mut [u8], lane: u32, side: u32, shift: i32, mirrored: bool) {
        let [w, h] = src.size.map(|v| v as i32);
        let side = side as i32;
        let intercept = (lane as i32 - h / side) * side + 1;
        for y in 0.max(shift)..h.min(h + shift) {
            let edge = intercept + y;
            let left = edge.max(0).max(shift);
            let right = (edge + side).min(w).min(w + shift);
            if right <= left {
                continue;
            }
            let (destination, source) = if mirrored {
                (w - right, w - right + shift)
            } else {
                (left, left - shift)
            };
            copy(
                src,
                out,
                [source as u32, (y - shift) as u32],
                [destination as u32, y as u32],
                [(right - left) as u32, 1],
            );
        }
    }

    fn slide(&mut self, age: &mut Display, src: &Bitmap, out: &mut [u8]) {
        let style = self.spec.style;
        let (horizontal, reverse) = (style < 9, style % 2 == 0);
        let span = src.size[usize::from(!horizontal)];
        let side = self.spec.side;
        let n = self.lanes.len() as u32;
        // A band already past its endpoint frees its moving slot immediately.
        // It still needs a final stationary copy on the following service.
        if self
            .bands
            .iter()
            .filter(|(_, extent)| *extent <= span)
            .count()
            < 2
        {
            let limit = if style == 10 { self.rows } else { n };
            for attempt in 1..=n {
                let lane = age.extra.random() % n;
                if self.lanes[lane as usize] == 0 {
                    if attempt < limit {
                        self.lanes[lane as usize] = 1;
                        self.bands.push((lane, 0));
                    }
                    break;
                }
            }
        }
        self.bands.retain_mut(|(lane, advance)| {
            let settled = *advance > span;
            if style >= 11 {
                let shift = if settled {
                    0
                } else {
                    *advance as i32 + side as i32 - span as i32
                };
                Self::diagonal(src, out, *lane, side, shift, style == 12);
            } else {
                let v = (*advance).min(span);
                let (from, to) = if reverse {
                    (0, span - v)
                } else {
                    (span - v, 0)
                };
                let r = *lane * side;
                if horizontal {
                    copy(src, out, [from, r], [to, r], [v, side]);
                } else {
                    copy(src, out, [r, from], [r, to], [side, v]);
                }
            }
            if settled {
                self.lanes[*lane as usize] = 2;
            } else {
                *advance += self.spec.step * 2;
            }
            !settled
        });
        self.done = self.lanes.iter().all(|&n| n == 2);
    }

    pub(crate) fn tick(
        &mut self,
        age: &mut Display,
        src: &Bitmap,
        old: &mut Bitmap,
        periods: u32,
        skip: bool,
    ) -> Bitmap {
        let style = self.spec.style;
        if skip && style >= 5 {
            self.done = true;
            return src.clone();
        }
        let out = std::sync::Arc::make_mut(&mut old.rgba);
        if style >= 7 {
            self.slide(age, src, out);
        } else {
            let steps = if skip { 0x1000_0001 } else { periods };
            let count = self.spec.step.wrapping_mul(steps) as i32;
            for _ in 0..count {
                let at = if style < 5 {
                    let Some(at) = self.random(age, src.size) else {
                        self.done = true;
                        break;
                    };
                    at
                } else {
                    self.spiral()
                };
                copy(src, out, at, at, [self.spec.side; 2]);
                if self.done {
                    break;
                }
            }
        }
        if self.done { src.clone() } else { old.clone() }
    }
}
