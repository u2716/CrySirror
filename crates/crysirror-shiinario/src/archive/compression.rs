// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Packing of WARC entries: YH1 (Huffman), YPK (zlib), YLZ and WARC 1.0 LZ.
//! From GARbro (ArcWARC.cs), Copyright (C) 2015-2017 morkt, by way of
//! shiinario_rs.

use anyhow::{Result, bail, ensure};

/// Control words and literals share one cursor. Refill occurs before the next literal.
pub(crate) struct InterleavedBits<'a> {
    input: &'a [u8],
    pos: usize,
    cache: u32,
    left: u32,
    width: u32,
    lsb: bool,
}
impl<'a> InterleavedBits<'a> {
    pub(crate) fn new(input: &'a [u8], pos: usize, width: u32, lsb: bool) -> Result<Self> {
        let mut bits = Self {
            input,
            pos,
            cache: 0,
            left: 0,
            width,
            lsb,
        };
        bits.fill()?;
        Ok(bits)
    }
    pub(crate) fn position(&self) -> usize {
        self.pos
    }
    pub(crate) fn byte(&mut self) -> Result<u8> {
        let b = *self
            .input
            .get(self.pos)
            .ok_or_else(|| anyhow::anyhow!("truncated interleaved stream"))?;
        self.pos += 1;
        Ok(b)
    }
    fn fill(&mut self) -> Result<()> {
        self.cache = 0;
        for shift in (0..self.width).step_by(8) {
            self.cache |= u32::from(self.byte()?) << shift;
        }
        self.left = self.width;
        Ok(())
    }
    pub(crate) fn bit(&mut self) -> Result<u32> {
        self.left -= 1;
        let bit = if self.lsb {
            let bit = self.cache & 1;
            self.cache >>= 1;
            bit
        } else {
            (self.cache >> self.left) & 1
        };
        if self.left == 0 {
            self.fill()?;
        }
        Ok(bit)
    }
}

pub(crate) fn copy_match(
    output: &mut [u8],
    dst: &mut usize,
    offset: i32,
    count: usize,
) -> Result<()> {
    ensure!(
        offset < 0 && (-offset) as usize <= *dst,
        "invalid LZ match offset"
    );
    ensure!(
        count <= output.len().saturating_sub(*dst),
        "LZ match exceeds output"
    );
    let source = *dst - (-offset) as usize;
    for i in 0..count {
        output[*dst + i] = output[source + i];
    }
    *dst += count;
    Ok(())
}

pub(crate) fn ylz16(input: &[u8], length: usize) -> Result<Vec<u8>> {
    ensure!(length <= MAX_OUTPUT, "YLZ16 output exceeds cap");
    let input: Vec<_> = input.iter().map(|b| b ^ 0xe6).collect();
    let mut bits = InterleavedBits::new(&input, 0, 16, true)?;
    let mut output = vec![0; length];
    let mut dst = 0;
    while dst < length {
        if bits.bit()? != 0 {
            output[dst] = bits.byte()?;
            dst += 1;
        } else {
            let (offset, count) = if bits.bit()? == 0 {
                let count = (bits.bit()? * 2 + bits.bit()? + 2) as usize;
                (i32::from(bits.byte()?) - 0x100, count)
            } else {
                let lo = bits.byte()?;
                let hi = bits.byte()?;
                let offset = i32::from(lo) | i32::from(hi & !7) << 5 | -0x2000;
                let count = if hi & 7 == 0 {
                    let count = bits.byte()? as usize;
                    ensure!(count != 0, "YLZ16 stream ended before declared output");
                    count + 9
                } else {
                    usize::from(hi & 7) + 2
                };
                (offset, count)
            };
            copy_match(&mut output, &mut dst, offset, count)?;
        }
    }
    Ok(output)
}

pub(crate) const MAX_OUTPUT: usize = 256 * 1024 * 1024;
pub(crate) fn zlib(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    ensure!(
        limit <= MAX_OUTPUT,
        "decompression limit exceeds safety cap"
    );
    let mut output = Vec::new();
    let mut decoder = flate2::Decompress::new(true);
    loop {
        let mut chunk = [0u8; 65536];
        let before_in = decoder.total_in();
        let before_out = decoder.total_out();
        let status = decoder.decompress(
            &input[before_in as usize..],
            &mut chunk,
            flate2::FlushDecompress::None,
        )?;
        let produced = (decoder.total_out() - before_out) as usize;
        ensure!(
            output.len() + produced <= limit,
            "zlib output exceeds limit {limit}"
        );
        output.extend_from_slice(&chunk[..produced]);
        if status == flate2::Status::StreamEnd {
            return Ok(output);
        }
        ensure!(
            decoder.total_in() != before_in || produced != 0,
            "truncated zlib stream"
        );
    }
}
struct Bits<'a> {
    input: &'a [u8],
    pos: usize,
    cache: u32,
    left: u32,
    eager: bool,
}
impl<'a> Bits<'a> {
    fn new(input: &'a [u8], eager: bool) -> Self {
        Self {
            input,
            pos: 0,
            cache: 0,
            left: 0,
            eager,
        }
    }
    fn byte(&mut self) -> Result<u8> {
        let b = *self
            .input
            .get(self.pos)
            .ok_or_else(|| anyhow::anyhow!("truncated compressed stream at {:#x}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }
    fn fill(&mut self) -> Result<()> {
        let n = (self.input.len() - self.pos).min(4);
        ensure!(n > 0, "truncated bit stream");
        ensure!(!self.eager || n == 4, "truncated YLZ control word");
        self.cache = 0;
        for i in 0..n {
            self.cache |= (self.byte()? as u32) << (8 * i);
        }
        self.left = 32;
        Ok(())
    }
    fn bits(&mut self, n: u32) -> Result<u32> {
        let mut result = 0;
        for _ in 0..n {
            if self.left == 0 {
                self.fill()?;
            }
            self.left -= 1;
            result = (result << 1) | ((self.cache >> self.left) & 1);
            if self.eager && self.left == 0 {
                self.fill()?;
            }
        }
        Ok(result)
    }
    fn bit(&mut self) -> Result<bool> {
        Ok(self.bits(1)? != 0)
    }
}
pub(crate) fn yh1(input: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(size <= MAX_OUTPUT, "YH1 output exceeds cap");
    let mut bits = Bits::new(input, false);
    let mut tree = Vec::<[usize; 2]>::new();
    fn node(b: &mut Bits<'_>, t: &mut Vec<[usize; 2]>, depth: usize) -> Result<usize> {
        ensure!(depth <= 255, "Huffman tree too deep");
        if !b.bit()? {
            return Ok(b.bits(8)? as usize);
        }
        ensure!(t.len() < 255, "Huffman tree too large");
        let i = t.len();
        t.push([0, 0]);
        let l = node(b, t, depth + 1)?;
        let r = node(b, t, depth + 1)?;
        t[i] = [l, r];
        Ok(i + 256)
    }
    let root = node(&mut bits, &mut tree, 0)?;
    let mut out = Vec::with_capacity(size);
    for _ in 0..size {
        let mut symbol = root;
        while symbol >= 256 {
            symbol = tree[symbol - 256][bits.bit()? as usize];
        }
        out.push(symbol as u8);
    }
    Ok(out)
}
pub(crate) fn ylz(input: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(size <= MAX_OUTPUT, "YLZ output exceeds cap");
    let mut b = Bits::new(input, true);
    b.fill()?;
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        if b.bit()? {
            out.push(b.byte()?);
            continue;
        }
        let next = b.bit()?;
        let mut offset = b.byte()? as i32 | !0xffff;
        let mut ah = 255i32;
        let count = if next {
            if b.bit()? {
                ah = (ah << 1) | b.bits(1)? as i32;
            } else if b.bit()? {
                ah = (ah << 1) | b.bits(1)? as i32;
                offset -= 0x200;
            } else if b.bit()? {
                ah = (ah << 2) | b.bits(2)? as i32;
                offset -= 0x400;
            } else if b.bit()? {
                ah = (ah << 3) | b.bits(3)? as i32;
                offset -= 0x800;
            } else {
                ah = (ah << 4) | b.bits(4)? as i32;
                offset -= 0x1000;
            }
            if b.bit()? {
                3
            } else if b.bit()? {
                4
            } else if b.bit()? {
                5 + b.bits(1)? as usize
            } else if b.bit()? {
                7 + b.bits(2)? as usize
            } else if b.bit()? {
                11 + b.bits(3)? as usize
            } else {
                19 + b.byte()? as usize
            }
        } else if b.bit()? {
            ah = ((ah << 3) | b.bits(3)? as i32) - 1;
            ah &= 255;
            2
        } else if offset & 255 == 255 {
            bail!("premature YLZ terminator: {} of {size} bytes", out.len());
        } else {
            2
        };
        offset += (ah & 255) << 8;
        ensure!(
            offset < 0 && (-offset) as usize <= out.len(),
            "invalid YLZ backreference {offset} at {}",
            out.len()
        );
        ensure!(count <= size - out.len(), "YLZ match exceeds output");
        for _ in 0..count {
            out.push(out[(out.len() as i64 + offset as i64) as usize]);
        }
    }
    Ok(out)
}
pub(crate) fn unpack(sig: u32, input: &mut [u8], size: usize) -> Result<Vec<u8>> {
    ensure!(input.len() > 8, "entry header truncated");
    let method = sig & 0xffffff;
    if !matches!(method, 0x314859 | 0x4b5059 | 0x5a4c59) {
        return Ok(input.to_vec());
    }
    ensure!(size <= MAX_OUTPUT, "entry output exceeds cap");
    if input[3] != 0 {
        let key: u32 = match method {
            0x314859 => 0x6393528e ^ 0x4b4d,
            0x4b5059 => !0x4b4d4b4d,
            0x5a4c59 => 0x4b4d4b4d,
            _ => return Ok(input.to_vec()),
        };
        let end = input.len() / 4 * 4;
        for (i, byte) in input[8..end].iter_mut().enumerate() {
            *byte ^= key.to_le_bytes()[i % 4];
        }
        if method == 0x4b5059 {
            for d in &mut input[end..] {
                *d ^= key as u8;
            }
        }
        if method == 0x5a4c59 {
            for (i, d) in input[end..].iter_mut().enumerate() {
                *d ^= key.to_le_bytes()[i];
            }
        }
    }
    match method {
        0x314859 => yh1(&input[8..], size),
        0x4b5059 => {
            let out = zlib(&input[8..], size)?;
            ensure!(
                out.len() == size,
                "YPK length mismatch: {} != {size}",
                out.len()
            );
            Ok(out)
        }
        0x5a4c59 => ylz(&input[8..], size),
        _ => Ok(input.to_vec()),
    }
}
