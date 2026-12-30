// SPDX-License-Identifier: MPL-2.0
//! AZ System containers: ARC archives, CPB pictures and MAP wipe masks.
//! See crysirror-azsystem/SOURCE.json for the executable they were read from.
use crate::{common, legacy::{Legacy, Plan, Row}};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::service::AssetReader;
use crysirror_image::{ImageSurface, MAX_DECODED_BYTES, rgba_len};
use crysirror_resource::DecodeContext;
use std::{io::Read, sync::Arc};

pub(crate) const FORMATS: &[Legacy] = &[Legacy {
    id: "azsystem/arc",
    probe: Some(|s| Ok(common::length(s)? >= 48 && common::bytes(s, 0, 4, 4)?[..] == b"ARC\x1a"[..])),
    open: archive,
}, Legacy {
    id: "azsystem/arc2",
    probe: Some(|s| Ok(common::length(s)? >= 48 && locked_head(s)?[..4] == *b"ARC\0")),
    open: locked_archive,
}];

fn word(b: &[u8], at: usize) -> Result<u32> {
    let b = b.get(at..at + 4).context("truncated AZ System data")?;
    Ok(u32::from_le_bytes(b.try_into()?))
}
fn half(b: &[u8], at: usize) -> Result<u32> {
    let b = b.get(at..at + 2).context("truncated AZ System data")?;
    Ok(u32::from(u16::from_le_bytes([b[0], b[1]])))
}

/// The data after a header that begins with its checksum.
fn checked(b: &[u8], header: usize) -> Result<&[u8]> {
    let sum = word(b, 0)?;
    let data = b.get(header..).context("truncated AZ System data")?;
    let mut crc = flate2::Crc::new();
    crc.update(data);
    ensure!(crc.sum() == sum, "AZ System data does not match its checksum");
    Ok(data)
}

/// A checked stream of flag bits, matches and literal runs, in three parts.
fn lz(b: &[u8], limit: usize) -> Result<Vec<u8>> {
    let [flags, matches, size] = [word(b, 4)? as usize, word(b, 8)? as usize, word(b, 16)? as usize];
    ensure!(size <= limit, "AZ System stream is larger than expected");
    let b = checked(b, 20)?;
    let flags_end = flags.min(b.len());
    let matches_end = flags_end.saturating_add(matches).min(b.len());
    let (flags, mut matches, mut runs) = (&b[..flags_end], &b[flags_end..matches_end], &b[matches_end..]);
    let mut out = Vec::with_capacity(size);
    let mut bits = flags.iter().flat_map(|byte| (0..8).map(move |bit| byte << bit & 0x80 != 0));
    while out.len() < size {
        if bits.next().context("AZ System flags end early")? {
            let code = half(matches, 0)? as usize;
            matches = &matches[2..];
            let (count, back) = ((code >> 13) + 3, (code & 0x1fff) + 1);
            ensure!(back <= out.len(), "AZ System match before the start");
            for _ in 0..count.min(size - out.len()) {
                out.push(out[out.len() - back]);
            }
        } else {
            let (&count, rest) = runs.split_first().context("AZ System runs end early")?;
            let count = usize::from(count) + 1;
            ensure!(count <= rest.len(), "AZ System run ends early");
            out.extend_from_slice(&rest[..count.min(size - out.len())]);
            runs = &rest[count..];
        }
    }
    Ok(out)
}
fn deflated(b: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(checked(b, 4)?).take(limit as u64 + 1).read_to_end(&mut out)?;
    ensure!(out.len() <= limit, "AZ System stream is larger than expected");
    Ok(out)
}

fn archive(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let head = common::bytes(s, 0, 48, 48)?;
    ensure!(head[..4] == *b"ARC\x1a", "missing ARC signature");
    let (count, packed) = (word(&head, 8)? as usize, word(&head, 12)?);
    common::limits(cx, count)?;
    common::range(common::length(s)?, 48, packed.into())?;
    let table = lz(&common::bytes(s, 48, packed.into(), 64 << 20)?, count * 64)?;
    ensure!(table.len() == count * 64, "ARC index does not hold every file");
    let base = 48 + u64::from(packed);
    table
        .chunks_exact(64)
        .map(|entry| {
            let name = &entry[16..];
            let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
            let name = common::sjis(name)?.replace('\\', "/");
            Ok(Row::raw(name, base + u64::from(word(entry, 0)?), word(entry, 4)?.into()))
        })
        .collect()
}

/// The pad of the second generation. Its table comes from the size of the file
/// or of the entry it covers, by a generator seeded with ISAAC-64.
struct Pad([u32; 256]);

impl Pad {
    fn new(size: u32) -> Self {
        let mut seed = [0u32; 512];
        seed[0] = size ^ 0x9E37_0001;
        for i in 1..512 {
            let last = seed[i - 1];
            seed[i] = (i as u32).wrapping_sub((last >> 30 ^ last).wrapping_mul(0x61C8_8647));
        }
        let seed: [u64; 256] = std::array::from_fn(|i| u64::from(seed[2 * i]) | u64::from(seed[2 * i + 1]) << 32);
        let mut s = [0x9E37_79B9_7F4A_7C13u64; 8];
        let mix = |s: &mut [u64; 8]| {
            const TURNS: [(bool, u32); 8] =
                [(false, 9), (true, 9), (false, 23), (true, 15), (false, 14), (true, 20), (false, 17), (true, 14)];
            for (i, (left, by)) in TURNS.into_iter().enumerate() {
                let (a, e, f, h) = (i, (i + 4) % 8, (i + 5) % 8, (i + 7) % 8);
                s[a] = s[a].wrapping_sub(s[e]);
                s[f] ^= if left { s[h] << by } else { s[h] >> by };
                s[h] = s[h].wrapping_add(s[a]);
            }
        };
        (0..4).for_each(|_| mix(&mut s));
        let mut memory = [0u64; 256];
        for pass in 0..2 {
            for i in (0..256).step_by(8) {
                for j in 0..8 {
                    s[j] = s[j].wrapping_add(if pass == 0 { seed[i + j] } else { memory[i + j] });
                }
                mix(&mut s);
                memory[i..i + 8].copy_from_slice(&s);
            }
        }
        let (mut a, mut b) = (0u64, 1u64);
        let mut out = [0u32; 256];
        for i in 0..256 {
            let x = memory[i];
            let turned = match i % 4 {
                0 => !(a ^ a << 21),
                1 => a ^ a >> 5,
                2 => a ^ a << 12,
                _ => a ^ a >> 33,
            };
            a = turned.wrapping_add(memory[(i + 128) % 256]);
            let y = memory[(x >> 3) as usize % 256].wrapping_add(a).wrapping_add(b);
            memory[i] = y;
            b = memory[(y >> 11) as usize % 256].wrapping_add(x);
            out[255 - i] = (b >> 32) as u32 ^ b as u32 ^ 0x0100_0193;
        }
        Self(out)
    }
    fn turn(&self, at: u64, bytes: &mut [u8]) {
        for (at, byte) in (at..).zip(bytes) {
            *byte ^= self.0[at as usize % 256].rotate_left((at >> 8) as u32 % 32) as u8;
        }
    }
}

/// A file under its pad, read in ranges.
struct Unlocked(Arc<dyn AssetReader>, Pad);
impl AssetReader for Unlocked {
    fn len(&self) -> crysirror_core::Result<u64> {
        self.0.len()
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let count = self.0.read_at(offset, out)?;
        self.1.turn(offset, &mut out[..count]);
        Ok(count)
    }
}

fn locked_head(s: &dyn AssetReader) -> Result<Vec<u8>> {
    let mut head = common::bytes(s, 0, 48, 48)?.to_vec();
    Pad::new(common::length(s)? as u32).turn(0, &mut head);
    Ok(head)
}

fn locked_archive(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let head = locked_head(s)?;
    ensure!(head[..4] == *b"ARC\0", "missing ARC signature");
    let (count, packed) = (word(&head, 8)? as usize, word(&head, 12)?);
    common::limits(cx, count)?;
    let size = common::length(s)?;
    common::range(size, 48, packed.into())?;
    let mut table = common::bytes(s, 48, packed.into(), 64 << 20)?.to_vec();
    Pad::new(size as u32).turn(48, &mut table);
    let table = inflated(&table, count * 48)?;
    let base = 48 + u64::from(packed);
    table
        .chunks_exact(48)
        .map(|entry| {
            let name = &entry[16..];
            let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
            let name = common::sjis(name)?.replace('\\', "/");
            let size = word(entry, 4)?;
            let view = Plan::View(Arc::new(move |body| Arc::new(Unlocked(body, Pad::new(size))) as Arc<dyn AssetReader>));
            Ok(Row::packed(name, base + u64::from(word(entry, 0)?), size.into(), size.into(), view))
        })
        .collect()
}

/// A plain stream that fills exactly the size expected.
fn inflated(b: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(b).take(size as u64 + 1).read_to_end(&mut out)?;
    ensure!(out.len() == size, "AZ System stream does not have the size expected");
    Ok(out)
}

pub(crate) fn is_cpb(b: &[u8]) -> bool {
    [&b"CPB\x1a"[..], b"TYP1", b"TYP2"].iter().any(|magic| b.starts_with(magic))
}

/// Pictures of the second generation: whole pixels under one stream, or a
/// quarter-size picture followed by the differences of each two by two block.
fn typed(b: &[u8]) -> Result<ImageSurface> {
    let head = b.get(..14).context("truncated CPB header")?;
    let (blocks, depth, coloured) = (head[3] == b'2', head[4], head[5] == 1);
    let (width, height) = (half(b, 6)?, half(b, 8)?);
    let size = rgba_len(width, height)?;
    let packed = word(b, 10)? as usize;
    let body = |from: usize| b.get(from..).and_then(|b| b.get(..packed)).context("truncated CPB");
    let mut rgba = vec![255; size];
    match (depth, blocks) {
        (8, false) => {
            let palette = b.get(14..14 + 1024).context("truncated CPB palette")?;
            for (to, index) in rgba.chunks_exact_mut(4).zip(inflated(body(14 + 1024)?, size / 4)?) {
                // Without colours the index itself is a level.
                let colour = &palette[usize::from(index) * 4..][..4];
                let own = [colour[2], colour[1], colour[0], colour[3]];
                to.copy_from_slice(&if coloured { own } else { [index, index, index, 255] });
            }
        }
        (24 | 32, _) => {
            let mut data = inflated(body(14)?, size)?;
            if blocks {
                ensure!(width % 2 == 0 && height % 2 == 0, "odd TYP2 size");
                data = joined(&data, width as usize);
            }
            for (to, from) in rgba.chunks_exact_mut(4).zip(data.chunks_exact(4)) {
                to.copy_from_slice(&[from[2], from[1], from[0], if depth == 32 { from[3] } else { 255 }]);
            }
        }
        _ => bail!("unknown CPB depth {depth}"),
    }
    Ok(ImageSurface { width, height, rgba })
}

fn joined(data: &[u8], width: usize) -> Vec<u8> {
    let stride = width * 4;
    let (means, rest) = data.split_at(data.len() / 4);
    let mut out = vec![0; data.len()];
    for (n, (mean, rest)) in means.chunks_exact(4).zip(rest.chunks_exact(12)).enumerate() {
        let at = n / (width / 2) * 2 * stride + n % (width / 2) * 8;
        for i in 0..4 {
            let [a, b, c, d] = [mean[i], rest[i], rest[i + 4], rest[i + 8]].map(|v| i32::from(v as i8));
            let corners = [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d];
            for (to, value) in [0, 4, stride, stride + 4].into_iter().zip(corners) {
                out[at + to + i] = (value * 3).clamp(0, 255) as u8;
            }
        }
    }
    for pixel in out.chunks_exact_mut(4) {
        let (u, v, y) = (i32::from(pixel[0] as i8), i32::from(pixel[1] as i8), i32::from(pixel[2]));
        let level = |value: i32| value.clamp(0, 255) as u8;
        pixel[2] = level(y + (1436 * u >> 10));
        pixel[1] = level(y + ((-352 * v - 731 * u) >> 10));
        pixel[0] = level(y + (1815 * v >> 10));
    }
    out
}
pub(crate) fn is_map(b: &[u8]) -> bool {
    b.starts_with(b"MAP\x1a")
}

/// Planes in the order red, green, blue, alpha; or a palette with indices.
pub fn cpb(b: &[u8]) -> Result<ImageSurface> {
    if b.starts_with(b"TYP") {
        return typed(b);
    }
    ensure!(b.len() >= 32 && is_cpb(b), "invalid CPB header");
    let (version, depth) = (b[4], b[5]);
    let (width, height) = (half(b, 8)?, half(b, 10)?);
    let pixels = rgba_len(width, height)? / 4;
    let unpack = match version {
        1 => deflated,
        3 => lz,
        _ => bail!("unknown CPB version {version}"),
    };
    let unpack = |part: &[u8]| -> Result<Vec<u8>> {
        let plane = unpack(part, pixels)?;
        ensure!(plane.len() == pixels, "CPB plane does not fill the picture");
        Ok(plane)
    };
    let mut rgba = vec![255; pixels * 4];
    match depth {
        8 => {
            let palette = b.get(32..32 + 1024).context("truncated CPB palette")?;
            let end = 32 + 1024 + word(b, 12)? as usize;
            let indices = unpack(b.get(32 + 1024..end).context("truncated CPB")?)?;
            for (to, index) in rgba.chunks_exact_mut(4).zip(indices) {
                let colour = &palette[usize::from(index) * 4..][..3];
                to[..3].copy_from_slice(&[colour[2], colour[1], colour[0]]);
            }
        }
        24 | 32 => {
            let mut at = 32;
            for channel in 0..usize::from(depth / 8) {
                let end = at + word(b, 16 + channel * 4)? as usize;
                let plane = unpack(b.get(at..end).context("truncated CPB plane")?)?;
                at = end;
                for (to, value) in rgba.chunks_exact_mut(4).zip(plane) {
                    to[channel] = value;
                }
            }
        }
        _ => bail!("unknown CPB depth {depth}"),
    }
    Ok(ImageSurface { width, height, rgba })
}

/// The order in which a wipe reaches each pixel, as grey levels.
pub fn map(b: &[u8]) -> Result<ImageSurface> {
    // Rows up and pairs of pixels left that a nibble copies from.
    const FROM: [[usize; 2]; 16] = [
        [0, 0], [0, 1], [0, 2], [0, 4], [1, 0], [1, 1], [2, 0], [2, 1],
        [2, 2], [4, 0], [4, 1], [4, 2], [8, 0], [8, 1], [8, 2], [16, 0],
    ];
    ensure!(b.len() >= 24 && is_map(b), "invalid MAP header");
    let (width, height) = (word(b, 4)?, word(b, 8)?);
    let pixels = rgba_len(width, height)? / 4;
    ensure!(width % 4 == 0 && pixels <= MAX_DECODED_BYTES, "unsupported MAP width");
    let (flags, codes) = (word(b, 12)? as usize, word(b, 16)? as usize);
    let body = &b[24..];
    let codes_at = flags;
    let words_at = flags.checked_add(codes).context("MAP range")?;
    let flags = body.get(..codes_at).context("truncated MAP")?;
    let mut codes = body.get(codes_at..words_at).context("truncated MAP")?.iter();
    let mut words = body[words_at..].chunks_exact(2);
    let w = width as usize;
    let mut row = vec![0u8; w / 4];
    let mut out: Vec<u8> = Vec::with_capacity(pixels);
    for group in 0..pixels / 4 {
        let code = &mut row[group % (w / 4)];
        if flags.get(group / 8).context("MAP flags end early")? & (0x80 >> (group % 8)) == 0 {
            *code = *codes.next().context("MAP codes end early")?;
        }
        for nibble in [*code >> 4, *code & 15] {
            let [up, left] = FROM[usize::from(nibble)];
            let back = up * w + left * 2;
            if back == 0 {
                out.extend_from_slice(words.next().context("MAP pixels end early")?);
            } else {
                let at = out.len().checked_sub(back).context("MAP copy before the start")?;
                out.extend_from_within(at..at + 2);
            }
        }
    }
    let rgba = out.iter().flat_map(|v| [*v, *v, *v, 255]).collect();
    Ok(ImageSurface { width, height, rgba })
}
