// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The flat 32-bit memory of the scripts. Regions grow on demand and read as
//! zero until written, so guest pointers stay plain numbers.

pub const G: i32 = 0x0100_0000;
pub const B: i32 = 0x0200_0000;
pub const A: i32 = 0x0300_0000;
pub const S: i32 = 0x0400_0000;
pub const F: i32 = 0x0500_0000;
pub const STACK: i32 = 0x0600_0000;
pub const NAMED: i32 = 0x0700_0000;
pub const HEAP: i32 = 0x1000_0000;
pub const CODE: i32 = 0x4000_0000;

const SMALL: usize = 1 << 24;
const HEAP_LIMIT: usize = (CODE - HEAP) as usize;
const CODE_LIMIT: usize = 0x1000_0000;
/// Zero bytes kept behind a region, for accesses that begin at its last bytes.
const GUARD: usize = 16;

#[derive(Default)]
struct Region {
    data: Vec<u8>,
    limit: usize,
}

impl Region {
    fn grow(&mut self, end: usize) -> bool {
        if end <= self.data.len() {
            return true;
        }
        if end > self.limit + GUARD {
            return false;
        }
        let size = (end.max(self.data.len() * 2).max(1 << 16) + 0xffff & !0xffff)
            .min(self.limit + GUARD);
        // A new zeroed block is cheaper than extending one with written zeros.
        let mut data = vec![0; size];
        data[..self.data.len()].copy_from_slice(&self.data);
        self.data = data;
        true
    }
}

pub struct Memory {
    /// Index 0..16 for the 16 MiB parts, then the heap, the code and the rest.
    regions: Vec<Region>,
    heap_top: i32,
    blocks: std::collections::HashMap<i32, i32>,
    free: std::collections::BTreeMap<i32, i32>,
    pub in_use: i64,
}

const HEAP_AT: usize = 16;
const CODE_AT: usize = 17;

impl Default for Memory {
    fn default() -> Self {
        let mut regions: Vec<Region> = (0..16)
            .map(|_| Region { data: Vec::new(), limit: SMALL })
            .collect();
        regions.push(Region { data: Vec::new(), limit: HEAP_LIMIT });
        regions.push(Region { data: Vec::new(), limit: CODE_LIMIT });
        Self {
            regions,
            heap_top: HEAP,
            blocks: Default::default(),
            free: Default::default(),
            in_use: 0,
        }
    }
}

impl Memory {
    #[inline]
    fn locate(address: i32) -> Option<(usize, usize)> {
        let a = address as u32;
        match a >> 24 {
            n @ 0..=0x0f => Some((n as usize, (a & 0x00ff_ffff) as usize)),
            0x10..=0x3f => Some((HEAP_AT, (a - HEAP as u32) as usize)),
            0x40..=0x4f => Some((CODE_AT, (a - CODE as u32) as usize)),
            _ => None,
        }
    }

    /// Bytes to read, when all of them are backed by memory.
    #[inline]
    pub fn get(&self, address: i32, length: usize) -> Option<&[u8]> {
        let (r, at) = Self::locate(address)?;
        self.regions[r].data.get(at..at.checked_add(length)?)
    }

    /// Bytes to change in place. None for an address without memory.
    #[inline]
    pub fn get_mut(&mut self, address: i32, length: usize) -> Option<&mut [u8]> {
        let (r, at) = Self::locate(address)?;
        let end = at.checked_add(length)?;
        let region = &mut self.regions[r];
        if end > region.data.len() && !region.grow(end) {
            return None;
        }
        Some(&mut region.data[at..end])
    }

    #[inline]
    pub fn u8(&self, a: i32) -> u8 {
        self.get(a, 1).map_or(0, |b| b[0])
    }
    #[inline]
    pub fn u16(&self, a: i32) -> i32 {
        match self.get(a, 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]).into(),
            None => i32::from(self.u8(a)) | i32::from(self.u8(a.wrapping_add(1))) << 8,
        }
    }
    #[inline]
    pub fn i32(&self, a: i32) -> i32 {
        match self.get(a, 4) {
            Some(b) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => self.u16(a) | self.u16(a.wrapping_add(2)) << 16,
        }
    }
    #[inline]
    pub fn set8(&mut self, a: i32, v: u8) {
        if let Some(b) = self.get_mut(a, 1) {
            b[0] = v;
        }
    }
    #[inline]
    pub fn set16(&mut self, a: i32, v: i32) {
        self.write(a, &(v as u16).to_le_bytes());
    }
    #[inline]
    pub fn set32(&mut self, a: i32, v: i32) {
        self.write(a, &v.to_le_bytes());
    }
    pub fn write(&mut self, a: i32, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if let Some(b) = self.get_mut(a, data.len()) {
            b.copy_from_slice(data);
            return;
        }
        for (k, &v) in data.iter().enumerate() {
            if let Some(b) = self.get_mut(a.wrapping_add(k as i32), 1) {
                b[0] = v;
            }
        }
    }
    pub fn read(&self, a: i32, out: &mut [u8]) {
        if let Some(b) = self.get(a, out.len()) {
            out.copy_from_slice(b);
            return;
        }
        for (k, v) in out.iter_mut().enumerate() {
            *v = self.u8(a.wrapping_add(k as i32));
        }
    }
    pub fn vec(&self, a: i32, count: usize) -> Vec<u8> {
        let mut out = vec![0; count];
        self.read(a, &mut out);
        out
    }
    pub fn fill(&mut self, a: i32, count: i32, v: u8) {
        if count <= 0 {
            return;
        }
        if let Some(b) = self.get_mut(a, count as usize) {
            b.fill(v);
            return;
        }
        for k in 0..count {
            self.set8(a.wrapping_add(k), v);
        }
    }
    /// memmove.
    pub fn copy(&mut self, dst: i32, src: i32, count: i32) {
        if count <= 0 || dst == src {
            return;
        }
        let n = count as usize;
        if let (Some((r1, s)), Some((r2, d))) = (Self::locate(src), Self::locate(dst))
            && r1 == r2
            && self.get(src, n).is_some()
            && self.get(dst, n).is_some()
        {
            self.regions[r1].data.copy_within(s..s + n, d);
            return;
        }
        let bytes = self.vec(src, n);
        self.write(dst, &bytes);
    }
    pub fn length(&self, a: i32) -> i32 {
        let mut n = 0;
        while n < 0x100_0000 && self.u8(a.wrapping_add(n)) != 0 {
            n += 1;
        }
        n
    }
    /// A string without its terminator.
    pub fn cstr(&self, a: i32) -> Vec<u8> {
        let n = self.length(a).min(0x1_0000);
        self.vec(a, n as usize)
    }
    pub fn write_cstr(&mut self, a: i32, text: &[u8]) {
        self.write(a, text);
        self.set8(a.wrapping_add(text.len() as i32), 0);
    }

    /// Zeroed memory. None when the heap would run into the code.
    pub fn allocate(&mut self, bytes: i32) -> Option<i32> {
        let size = bytes.max(4).checked_add(15)? & !15;
        let best = self
            .free
            .iter()
            .filter(|(_, n)| **n >= size)
            .min_by_key(|(_, n)| **n)
            .map(|(a, n)| (*a, *n));
        let at = if let Some((at, length)) = best {
            self.free.remove(&at);
            if length > size {
                self.free.insert(at + size, length - size);
            }
            at
        } else {
            let at = self.heap_top;
            if i64::from(at) + i64::from(size) > i64::from(CODE) {
                return None;
            }
            self.get_mut(at, size as usize)?;
            self.heap_top = at + size;
            at
        };
        self.blocks.insert(at, size);
        self.in_use += i64::from(size);
        Some(at)
    }
    pub fn is_block(&self, a: i32) -> bool {
        self.blocks.contains_key(&a)
    }
    /// Give back a block. Any other address is ignored.
    pub fn release(&mut self, a: i32) {
        let Some(size) = self.blocks.remove(&a) else { return };
        self.in_use -= i64::from(size);
        self.fill(a, size, 0);
        let (mut start, mut end) = (a, a + size);
        if let Some((&at, &n)) = self.free.range(..start).next_back()
            && at + n == start
        {
            self.free.remove(&at);
            start = at;
        }
        if let Some(n) = self.free.remove(&end) {
            end += n;
        }
        if end == self.heap_top {
            self.heap_top = start;
        } else {
            self.free.insert(start, end - start);
        }
    }
}
