// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Picture slots. An S25 file is kept in guest memory as it is, with its
//! frame and row offsets made into pointers and the rows of incremental
//! frames decoded in place. Blank pictures have the same shape.

use super::surfaces::COUNT;
use super::{FAIL, NEXT, R, Table, Vm};

pub const SLOTS: i32 = 0x401;
const REGION: i32 = 0x0930_0000;
const MAGIC: i32 = 0x0035_3253;

pub struct State {
    /// The slot frees its memory when it gets another picture.
    owned: Vec<bool>,
    pub scratch: Vec<u8>,
    /// Entry that the layer operations draw.
    pub entry: i32,
}

impl Default for State {
    fn default() -> Self {
        Self { owned: vec![false; SLOTS as usize], scratch: Vec::new(), entry: 0 }
    }
}

/// A run of pixels in a row.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    /// 0 and 1 leave the picture, 2 BGR each, 3 one BGR, 4 ABGR each, others
    /// one ABGR.
    pub method: i32,
    pub count: i32,
    pub data: i32,
}

impl Run {
    pub fn end(&self) -> i32 {
        self.data.wrapping_add(match self.method {
            ..=1 => 0,
            2 => self.count.wrapping_mul(3),
            3 => 3,
            4 => self.count.wrapping_mul(4),
            _ => 4,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// Address of the frame record.
    pub at: i32,
    pub width: i32,
    pub height: i32,
    pub x: i32,
    pub y: i32,
}

impl Frame {
    pub fn row(&self, y: i32) -> i32 {
        self.at.wrapping_add(0x14).wrapping_add(4 * y)
    }
}

impl Vm {
    pub(super) fn picture_slot(n: i32) -> i32 {
        REGION + 4 * n
    }
    pub fn picture(&self, n: i32) -> i32 {
        if (0..SLOTS).contains(&n) { self.mem.i32(Self::picture_slot(n)) } else { 0 }
    }
    fn last_slot(&self) -> i32 {
        if self.version >= 250 { 0x400 } else { 0x100 }
    }
    fn valid_slot(&self, n: i32) -> bool {
        (0..=self.last_slot()).contains(&n)
    }

    /// Frame record of a picture. The original lets the index be equal to
    /// the number of frames in most places; `strict` does not.
    pub fn frame(&self, picture: i32, n: i32, strict: bool) -> Option<Frame> {
        let count = self.mem.i32(picture.wrapping_add(4)) as u32;
        if picture == 0 || n as u32 > count || strict && n as u32 == count {
            return None;
        }
        let at = self.mem.i32(picture.wrapping_add(8).wrapping_add(4 * n));
        if at == 0 {
            return None;
        }
        let f = |k: i32| self.mem.i32(at.wrapping_add(k));
        Some(Frame { at, width: f(0), height: f(4), x: f(8), y: f(0xc) })
    }
    /// 4 when the first row holds ABGR pixels, else 3.
    pub fn frame_bytes(&self, f: &Frame) -> i32 {
        if self.mem.i32(self.mem.i32(f.row(0))) < 0 { 4 } else { 3 }
    }
    /// Address of a pixel of a raw picture.
    pub fn pixel(&self, f: &Frame, x: i32, y: i32, bytes: i32) -> i32 {
        self.mem.i32(f.row(y)).wrapping_add(8).wrapping_add(x.wrapping_mul(bytes))
    }

    pub fn run_at(&self, p: i32) -> Run {
        let p = p.wrapping_add(1) & !1;
        let code = self.mem.u16(p);
        let mut data = p.wrapping_add(2 + (code >> 11 & 3));
        let mut count = code & 0x7ff;
        if count == 0 {
            count = self.mem.i32(data);
            data = data.wrapping_add(4);
        }
        Run { method: code >> 13, count, data }
    }

    fn release_picture(&mut self, n: i32) {
        if std::mem::take(&mut self.pictures.owned[n as usize]) {
            let block = self.picture(n);
            self.free_block(block);
        }
    }
    /// The slots that show a block no longer own it.
    pub(crate) fn disown_picture(&mut self, block: i32) {
        for n in 0..SLOTS {
            if self.pictures.owned[n as usize] && self.picture(n) == block {
                self.pictures.owned[n as usize] = false;
            }
        }
    }
    pub(crate) fn put_picture(&mut self, n: i32, picture: i32, owned: bool) {
        self.release_picture(n);
        self.mem.set32(Self::picture_slot(n), picture);
        self.pictures.owned[n as usize] = owned;
    }

    /// Offsets become pointers.
    fn relocate(&mut self, picture: i32) {
        let frames = self.mem.i32(picture.wrapping_add(4)).clamp(0, 0x1_0000);
        for k in 0..frames {
            let at = picture + 8 + 4 * k;
            let offset = self.mem.i32(at);
            if offset == 0 {
                continue;
            }
            let frame = offset.wrapping_add(picture);
            self.mem.set32(at, frame);
            let height = self.mem.i32(frame.wrapping_add(4)).clamp(0, 0x1_0000);
            for y in 0..height {
                let row = frame.wrapping_add(0x14 + 4 * y);
                let v = self.mem.i32(row).wrapping_add(picture);
                self.mem.set32(row, v);
            }
        }
    }

    /// Rows of incremental frames hold differences between pixels.
    fn undelta(&mut self, picture: i32) {
        let frames = self.mem.i32(picture.wrapping_add(4)).clamp(0, 0x1_0000);
        for k in 0..frames {
            let Some(f) = self.frame(picture, k, true) else { continue };
            if self.mem.i32(f.at.wrapping_add(0x10)) >= 0 {
                continue;
            }
            for y in 0..f.height.clamp(0, 0x1_0000) {
                let mut p = self.mem.i32(f.row(y));
                if p == 0 {
                    continue;
                }
                p = p.wrapping_add(2);
                let mut left = f.width;
                while left > 0 {
                    let run = self.run_at(p);
                    if run.count as u32 > left as u32 {
                        break;
                    }
                    let step = match run.method {
                        2 => 3,
                        4 => 4,
                        _ => 0,
                    };
                    if step != 0
                        && let Some(b) = self.mem.get_mut(run.data, run.count as usize * step)
                    {
                        for x in step..b.len() {
                            b[x] = b[x].wrapping_add(b[x - step]);
                        }
                    }
                    p = run.end();
                    left -= run.count;
                    if run.count == 0 {
                        break;
                    }
                }
            }
        }
    }

    pub fn create_picture(&mut self, w: i32, h: i32, bytes: i32, frames: i32) -> R {
        let line = i64::from(w) * i64::from(bytes);
        let each = (line + 0xc) * i64::from(h);
        let whole = (each + 0x18) * i64::from(frames) + 8;
        if w < 0 || h < 0 || frames < 0 || !(0..0x1000_0000).contains(&whole) {
            return Err(self.error(0, format!("picture of {w} x {h}")));
        }
        let (line, each) = (line as i32, each as i32);
        let picture = self.alloc(whole as i32)?;
        self.mem.set32(picture + 4, frames);
        let code = match bytes {
            3 => 0x4000_0000,
            4 => i32::MIN,
            _ => h,
        } | (line + 6);
        let mut frame = picture + frames * 4 + 8;
        for k in 0..frames {
            self.mem.set32(picture + 8 + 4 * k, frame);
            self.mem.set32(frame, w);
            self.mem.set32(frame + 4, h);
            let mut row = frame + 0x14 + h * 4;
            for y in 0..h {
                self.mem.set32(frame + 0x14 + 4 * y, row);
                self.mem.set32(row, code);
                self.mem.set32(row + 4, w);
                row += line + 8;
            }
            frame += each + 0x14;
        }
        Ok(picture)
    }

    /// Fill a rectangle of a raw picture. Three byte pixels take bytes 2, 3
    /// and 1 of the colour, as the original writes them.
    fn fill_picture(&mut self, f: &Frame, x: i32, y: i32, w: i32, h: i32, colour: i32) {
        let bytes = self.frame_bytes(f);
        let c = colour.to_le_bytes();
        let pixel: &[u8] = if bytes == 4 { &c } else { &[c[2], c[3], c[1]] };
        let line = pixel.repeat(w.clamp(0, 0x1_0000) as usize);
        let mut at = self.pixel(f, x, y, bytes);
        for _ in 0..h.max(0) {
            self.mem.write(at, &line);
            at = at.wrapping_add(f.width * bytes + 8);
        }
    }

    /// Put an S25 file in memory into the form that is drawn.
    pub(crate) fn prepare_picture(&mut self, picture: i32) {
        self.relocate(picture);
        self.mem.set32(picture, 0);
        self.undelta(picture);
    }
}

pub fn register(t: &mut Table) {
    t.on(0x04b0, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let file = vm.text(c, i, 1)?;
        if !vm.valid_slot(n) {
            return Ok(FAIL);
        }
        let data = vm.read_script_file(&file);
        let magic = |d: &[u8]| d.len() >= 8 && d[..4] == MAGIC.to_le_bytes();
        let Some(data) = data.filter(|d| magic(d)) else {
            vm.put_picture(n, 0, false);
            return Ok(FAIL);
        };
        vm.put_picture(n, 0, false);
        let picture = vm.alloc_copy(&data)?;
        vm.globals.insert(0x4c_4514, data.len() as i32);
        vm.put_picture(n, picture, true);
        vm.prepare_picture(picture);
        Ok(NEXT)
    });
    t.on(0x04b1, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if !vm.valid_slot(n) {
            return Ok(FAIL);
        }
        if vm.picture(n) != 0 {
            vm.put_picture(n, 0, false);
        }
        Ok(NEXT)
    });
    // A picture that the scripts loaded themselves.
    t.on(0x04b2, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if !vm.valid_slot(n) {
            return Ok(FAIL);
        }
        vm.release_picture(n);
        let picture = vm.v(c, i, 1)?;
        let owned = vm.mem.is_block(picture);
        vm.put_picture(n, picture, owned);
        vm.relocate(picture);
        Ok(NEXT)
    });
    t.on(0x055a, |vm, c, i| {
        let [n, w, h, bytes, frames] = vm.vs(c, i)?;
        if !vm.valid_slot(n) {
            return Ok(FAIL);
        }
        vm.put_picture(n, 0, false);
        let picture = vm.create_picture(w, h, bytes, frames)?;
        vm.put_picture(n, picture, true);
        Ok(NEXT)
    });
    t.on(0x055b, |vm, c, i| {
        let [n, frame, x, y, w, h, colour] = vm.vs(c, i)?;
        if let Some(f) = vm.frame(vm.picture(n), frame, false) {
            vm.fill_picture(&f, x, y, w, h, colour);
        }
        Ok(NEXT)
    });
    // One frame with a copy of a surface.
    t.on(0x055c, |vm, c, i| {
        let [n, surface] = vm.vs(c, i)?;
        if !vm.valid_slot(n) || !(0..COUNT).contains(&surface) {
            return Ok(FAIL);
        }
        vm.put_picture(n, 0, false);
        let s = vm.surface(surface);
        let picture = vm.create_picture(s.width, s.height, s.bytes, 1)?;
        if let Some(f) = vm.frame(picture, 0, true) {
            for y in 0..s.height {
                let to = vm.pixel(&f, 0, y, s.bytes);
                vm.mem.copy(to, s.pixels + y * s.pitch, s.width * s.bytes);
            }
        }
        vm.put_picture(n, picture, true);
        Ok(NEXT)
    });
    t.on(0x0fd5, |vm, c, i| {
        let [n, frame, x, y] = vm.vs(c, i)?;
        let at = vm
            .frame(vm.picture(n), frame, false)
            .map_or(0, |f| vm.pixel(&f, x, y, vm.frame_bytes(&f)));
        vm.set(c, i, 4, at)
    });
    // Bytes from one row to the next.
    t.on(0x0fd4, |vm, c, i| {
        let [n, frame] = vm.vs(c, i)?;
        let bytes = vm
            .frame(vm.picture(n), frame, false)
            .map_or(8, |f| f.width * vm.frame_bytes(&f) + 8);
        vm.set(c, i, 2, bytes)
    });
    t.on(0x0560, |vm, c, i| {
        let [n, frame, x, y] = vm.vs(c, i)?;
        if let Some(f) = vm.frame(vm.picture(n), frame, false) {
            vm.mem.set32(f.at + 8, x);
            vm.mem.set32(f.at + 0xc, y);
        }
        Ok(NEXT)
    });
    t.on(0x0561, |vm, c, i| {
        let [n, frame] = vm.vs(c, i)?;
        let (x, y) = vm.frame(vm.picture(n), frame, false).map_or((0, 0), |f| (f.x, f.y));
        vm.set(c, i, 2, x)?;
        vm.set(c, i, 3, y)
    });
    // A surface of the size of the screen becomes black.
    t.on(0x04ce, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if (0..COUNT).contains(&n) && vm.surface(n).pixels != 0 {
            let size = vm.width * vm.height * (vm.bpp >> 3);
            vm.mem.fill(vm.surface(n).pixels, size, 0);
            if n == 0 {
                vm.shown = true;
            }
        }
        Ok(NEXT)
    });
}
