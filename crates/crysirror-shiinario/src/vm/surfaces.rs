// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Numbered surfaces: top-down bitmaps in guest memory with the descriptor
//! of the original, whose fields the scripts read.

use std::collections::HashMap;

use super::{FAIL, NEXT, R, Table, Vm};

pub const COUNT: i32 = 1024;
const REGION: i32 = 0x0800_0000;
const SIZE: i32 = 0x2c;

/// Descriptor fields.
pub const PIXELS: i32 = 2;
pub const FLAGS: i32 = 5;
pub const WIDTH: i32 = 7;
pub const HEIGHT: i32 = 8;
pub const BPP: i32 = 9;
pub const PITCH: i32 = 10;

#[derive(Default)]
pub struct State {
    made: bool,
    tables: HashMap<i32, i32>,
}

/// Geometry of a surface.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub pixels: i32,
    pub width: i32,
    pub height: i32,
    /// Bytes per pixel.
    pub bytes: i32,
    pub pitch: i32,
}

impl Vm {
    fn descriptor(n: i32) -> i32 {
        REGION.wrapping_add(n.wrapping_mul(SIZE))
    }
    pub fn field(&self, n: i32, field: i32) -> i32 {
        self.mem.i32(Self::descriptor(n).wrapping_add(4 * field))
    }
    pub fn surface(&self, n: i32) -> Surface {
        Surface {
            pixels: self.field(n, PIXELS),
            width: self.field(n, WIDTH),
            height: self.field(n, HEIGHT),
            bytes: self.field(n, BPP) >> 3,
            pitch: self.field(n, PITCH),
        }
    }

    pub fn create_surface(&mut self, n: i32, w: i32, h: i32, bpp: i32, flags: i32) -> R<()> {
        let d = Self::descriptor(n);
        let old = self.mem.i32(d + 8);
        if old != 0 {
            self.mem.release(old);
        }
        let pitch = (bpp >> 3).wrapping_mul(w);
        let size = i64::from(pitch) * i64::from(h);
        if w <= 0 || h <= 0 || size > 0x1000_0000 {
            return Err(self.error(0, format!("surface {n} of {w} x {h}")));
        }
        let pixels = self.alloc(size as i32)?;
        // Handles stand for GDI objects and are never zero.
        let fields =
            [0x2_0000 + n, 0x3_0000 + n, pixels, 0, 0, flags | 2, 0, w, h, bpp, pitch];
        for (k, v) in fields.into_iter().enumerate() {
            self.mem.set32(d + 4 * k as i32, v);
        }
        Ok(())
    }

    /// The bitmap goes, its size stays in the descriptor.
    pub fn free_surface(&mut self, n: i32) {
        let d = Self::descriptor(n);
        let pixels = self.mem.i32(d + 8);
        if pixels != 0 {
            self.mem.release(pixels);
        }
        for k in [0, 1, 2, 3, FLAGS] {
            self.mem.set32(d + 4 * k, 0);
        }
    }

    /// The pages that the engine makes with its window: 0 is shown and 1 is
    /// where the scripts compose.
    pub(crate) fn make_pages(&mut self) -> R<()> {
        if self.surfaces.made {
            return Ok(());
        }
        self.surfaces.made = true;
        let pages = self.rio_int("Vram", 2).max(1).min(COUNT);
        for n in 0..pages {
            self.create_surface(n, self.width, self.height, self.bpp, 0)?;
        }
        Ok(())
    }

    pub fn table(&self, n: i32) -> i32 {
        self.surfaces.tables.get(&n).copied().unwrap_or(0)
    }
}

pub fn register(t: &mut Table) {
    t.on(0x0546, |vm, c, i| {
        let raw = vm.v(c, i, 0)?;
        let (n, flags) = if raw < 0 { (raw & 0x3fff_ffff, raw & !0x3fff_ffff) } else { (raw, 0) };
        if n >= COUNT {
            return Ok(FAIL);
        }
        vm.create_surface(n, vm.width, vm.height, vm.bpp, flags)?;
        Ok(NEXT)
    });
    t.on(0x0548, |vm, c, i| {
        let [n, w, h, bpp, flags] = vm.vs(c, i)?;
        if !(0..COUNT).contains(&n) || w <= 0 || h <= 0 || !matches!(bpp, 24 | 32) {
            return Ok(FAIL);
        }
        vm.create_surface(n, w, h, bpp, flags)?;
        Ok(NEXT)
    });
    t.on(0x0547, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if (0..COUNT).contains(&n) && vm.field(n, FLAGS) & 2 != 0 {
            vm.free_surface(n);
        }
        Ok(NEXT)
    });
    t.on(0x0528, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let v = if (0..COUNT).contains(&n) { vm.field(n, PIXELS) } else { 0 };
        vm.set(c, i, 1, v)
    });
    // The device context. -1 is the one of the window.
    t.on(0x0529, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let v = match n {
            -1 => 0x0004_0001,
            0..COUNT => vm.field(n, 1),
            _ => 0,
        };
        vm.set(c, i, 1, v)
    });
    // Tables of 32-byte entries.
    t.on(0x04b5, |vm, c, i| {
        let [n, count] = vm.vs(c, i)?;
        let at = vm.alloc((if count == 0 { 0x400 } else { count }).saturating_mul(32))?;
        if let Some(old) = vm.surfaces.tables.insert(n, at) {
            vm.mem.release(old);
        }
        Ok(NEXT)
    });
    t.on(0x04b6, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if let Some(at) = vm.surfaces.tables.remove(&n) {
            vm.mem.release(at);
        }
        Ok(NEXT)
    });
}
