// SPDX-License-Identifier: MPL-2.0
//! Containers of Interactive Comic Maker: the ICM95 and CMINST packages of the
//! first two generations and the CM3 packages, libraries and saves of the
//! third. See crysirror-comicmaker/SOURCE.json for the executables read.
use crate::{common, legacy::{Legacy, Plan, Row}};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::service::{AssetReader, MemoryAssetReader};
use crysirror_resource::DecodeContext;
use std::{collections::BTreeMap, io::Read, sync::Arc};

pub(crate) const FORMATS: &[Legacy] = &[
    Legacy {
        id: "comicmaker/icm95",
        probe: Some(|s| {
            let magic = common::bytes(s, 0, 8, 8)?;
            Ok(magic[..] == *b"ICM95\0\0\0" || magic[..] == *b"CMINST\0\0")
        }),
        open: |s, cx| table(s, cx, 260, false),
    },
    Legacy {
        id: "comicmaker/cm3",
        probe: Some(|s| Ok(start(s)?.is_some())),
        open: third,
    },
    // The library of the third generation in the program that installs it.
    Legacy { id: "comicmaker/runtime", probe: None, open: installed },
];

/// Name of the library that the third generation reads its menus from.
pub const LIBRARY: &str = "comicrt3.cml";

const HEADER: u64 = 268;
const RECORD: u64 = 272;
const ZLIB: u32 = 0x8000_0000;
const LOCKED: u32 = 0x0008_0000;
/// A program with a package behind it is not longer than this.
const PROGRAM: u64 = 4 << 20;

fn little(b: &[u8], at: usize) -> Result<u32> {
    let b = b.get(at..at + 4).context("truncated Comic Maker data")?;
    Ok(u32::from_le_bytes(b.try_into()?))
}
fn name(b: &[u8]) -> Result<String> {
    let b = &b[..b.iter().position(|b| *b == 0).unwrap_or(b.len())];
    Ok(common::sjis(b)?.replace('\\', "/"))
}
fn inflate(b: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(b).take(limit).read_to_end(&mut out)?;
    Ok(out)
}

/// The table of fixed records. The first generations deflate their bitmaps
/// and store the rest; in the third the flags of an entry say so.
fn table(s: &dyn AssetReader, cx: &DecodeContext, field: usize, flagged: bool) -> Result<Vec<Row>> {
    let count = little(&common::bytes(s, 264, 4, 4)?, 0)? as usize;
    common::limits(cx, count)?;
    let size = count as u64 * RECORD;
    let base = HEADER + size;
    let entries = common::bytes(s, HEADER, size, 64 << 20)?;
    let mut rows = vec![];
    for entry in entries.chunks_exact(RECORD as usize) {
        let name = name(&entry[..field])?;
        let [offset, stored] = [little(entry, 264)?, little(entry, 268)?].map(u64::from);
        let offset = base + offset;
        common::range(common::length(s)?, offset, stored)?;
        let packed = if flagged {
            ensure!(little(entry, 256)? & LOCKED == 0, "{name}: a locked entry in a fixed table");
            little(entry, 256)? & ZLIB != 0
        } else {
            let head = common::bytes(s, offset, stored.min(2), 2)?;
            name.to_ascii_lowercase().ends_with(".bmp") && head.first() == Some(&0x78) && head != b"BM"
        };
        rows.push(if packed {
            let head = common::bytes(s, offset, stored.min(4096), 4096)?;
            let raw = inflate_prefix(&head);
            // A bitmap begins with its own size.
            let size = match raw.get(..6) {
                Some(raw) if raw.starts_with(b"BM") => u64::from(little(raw, 2)?),
                _ => {
                    let stored = common::bytes(s, offset, stored, 256 << 20)?;
                    inflate(&stored, 256 << 20)?.len() as u64
                }
            };
            Row::packed(name, offset, stored, size, Plan::Zlib)
        } else {
            Row::raw(name, offset, stored)
        });
    }
    Ok(last_wins(rows))
}
/// What the first bytes of a stream give, which is cut off somewhere.
fn inflate_prefix(b: &[u8]) -> Vec<u8> {
    let mut out = [0; 16];
    let mut stream = flate2::read::ZlibDecoder::new(b);
    let mut size = 0;
    while let Ok(n @ 1..) = stream.read(&mut out[size..]) {
        size += n;
    }
    out[..size].to_vec()
}
/// Names are compared without case and the last entry of a name is found.
fn last_wins(rows: Vec<Row>) -> Vec<Row> {
    let mut found = BTreeMap::new();
    for (i, row) in rows.into_iter().enumerate() {
        found.insert(row.path.to_lowercase(), (i, row));
    }
    let mut rows: Vec<_> = found.into_values().collect();
    rows.sort_by_key(|(i, _)| *i);
    rows.into_iter().map(|(_, row)| row).collect()
}

fn third_magic(magic: &[u8]) -> bool {
    [&b"CM3PKG\0\0"[..], b"CM3LIB\0\0", b"CM3SAVE\0"].contains(&magic)
}
/// Where the package begins: at once, or in a program after a line of more
/// than 200 hyphens that a plus sign ends.
fn start(s: &dyn AssetReader) -> Result<Option<u64>> {
    let magic = common::bytes(s, 0, 8, 8)?;
    if third_magic(&magic) {
        return Ok(Some(0));
    }
    if &magic[..2] != b"MZ" {
        return Ok(None);
    }
    let (mut at, end, mut run) = (0, common::length(s)?.min(PROGRAM), 0);
    while at < end {
        let part = common::bytes(s, at, (end - at).min(1 << 16), 1 << 16)?;
        for (i, b) in part.iter().enumerate() {
            match b {
                b'-' => run += 1,
                b'+' if run > 200 => {
                    let at = at + i as u64 + 1;
                    let found = common::length(s)? >= at + 8 && third_magic(&common::bytes(s, at, 8, 8)?);
                    return Ok(found.then_some(at));
                }
                _ => run = 0,
            }
        }
        at += part.len() as u64;
    }
    Ok(None)
}

/// There is a CM3 container, by itself or behind a program.
pub fn has_cm3(s: &dyn AssetReader) -> Result<bool> {
    Ok(common::length(s)? >= 8 && start(s)?.is_some())
}

/// The checksum of headers and files. Bytes count as signed.
fn sum(state: u32, b: &[u8]) -> u32 {
    b.iter().fold(state, |state, b| state.rotate_left(1) ^ i32::from(*b as i8) as u32)
}

/// The checksum of an entry covers what the program made of it: one byte for
/// each of four flags, and numbers the other way round than they are stored.
fn entry_sum(name: &[u8], [flags, numbers @ ..]: [u32; 5]) -> u32 {
    let flags = [31, 23, 22, 20].map(|bit| (flags >> bit & 1) as u8);
    let state = sum(sum(sum(0, &[name.len() as u8]), name), &flags);
    numbers.iter().fold(state, |state, n| sum(state, &n.to_le_bytes()))
}

fn third(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let start = start(s)?.context("no CM3 package")?;
    let head = common::bytes(s, start, 536, 536)?;
    if little(&head, 264)? != 0 {
        ensure!(start == 0, "a fixed CM3 table inside a program");
        return table(s, cx, 256, true);
    }
    let checked = sum(0, &head[..276]);
    ensure!(common::Cursor::new(&head[276..]).be32()? == checked, "the CM3 header does not match its checksum");
    let pad: Arc<[u8]> = head[280..].into();
    let end = common::length(s)?;
    let mut at = start + 536;
    let mut rows = vec![];
    loop {
        let head = common::bytes(s, at, (end - at).min(282), 282)?;
        if head.starts_with(b"EP") {
            break;
        }
        ensure!(head.starts_with(b"LI"), "CM3 entry {} has no mark", rows.len());
        common::limits(cx, rows.len() + 1)?;
        let mut c = common::Cursor::new(&head[2..]);
        let checked = c.be32()?;
        let length = c.u8()?;
        let named = c.take(length.into())?;
        let own = name(named)?;
        let words = [c.be32()?, c.be32()?, c.be32()?, c.be32()?, c.be32()?];
        ensure!(entry_sum(named, words) == checked, "CM3 entry {own} does not match its checksum");
        let [flags, _time, stored, size, content] = words;
        at += c.at as u64 + 2;
        let size = if size == 0 && flags & ZLIB == 0 { stored } else { size };
        rows.push(if flags & (ZLIB | LOCKED) == 0 {
            Row::raw(own, at, stored.into())
        } else {
            let pad = pad.clone();
            Row::packed(own, at, stored.into(), size.into(), Plan::Decode(Arc::new(move |b, entry, _| {
                let b: Vec<u8> = if flags & LOCKED != 0 {
                    b.iter().zip(pad.iter().cycle()).map(|(b, pad)| b ^ pad).collect()
                } else {
                    b.to_vec()
                };
                let out = if flags & ZLIB != 0 { inflate(&b, entry.size + 1)? } else { b };
                ensure!(out.len() as u64 == entry.size, "{}: wrong size", entry.path);
                ensure!(sum(0, &out) == content, "{}: wrong checksum", entry.path);
                Ok(out)
            })))
        });
        at += u64::from(stored);
        common::range(end, at, 0)?;
    }
    Ok(last_wins(rows))
}

fn installed(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let library = crysirror_resource::installer::cabinet_file(s, LIBRARY, cx)?;
    let files = cm3_files(&library.context("no Comic Maker library in this program")?)?;
    let row = |(name, bytes): (String, Vec<u8>)| {
        let size = bytes.len() as u64;
        Row::packed(name, 0, 0, size, Plan::Decode(Arc::new(move |_, _, _| Ok(bytes.clone()))))
    };
    Ok(files.into_iter().map(row).collect())
}

/// All files of a CM3 container that is in memory, such as a save.
pub fn cm3_files(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    use crysirror_resource::ArchiveFormat as _;
    let source: Arc<dyn AssetReader> = Arc::new(MemoryAssetReader(bytes.into()));
    let format = FORMATS.iter().find(|f| f.id == "comicmaker/cm3").context("no CM3 reader")?;
    let archive = format.open(source, &DecodeContext::new(crysirror_core::state::ClientId(1)))?;
    let mut files = BTreeMap::new();
    let mut total = 0;
    for entry in archive.entries().to_vec() {
        total += entry.size;
        ensure!(total <= 64 << 20, "CM3 container is too large");
        let reader = archive.open(entry.id, &DecodeContext::new(crysirror_core::state::ClientId(1)))?;
        files.insert(entry.path.to_lowercase(), crysirror_resource::read_all(reader.as_ref(), 64 << 20)?);
    }
    Ok(files)
}

fn entry(out: &mut Vec<u8>, name: &[u8], words: [u32; 5]) {
    out.extend(b"LI");
    out.extend(entry_sum(name, words).to_be_bytes());
    out.push(name.len() as u8);
    out.extend(name);
    words.iter().for_each(|word| out.extend(word.to_be_bytes()));
}

/// Writes a save as the runtime does, with stored files.
pub fn cm3_save(files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut out = b"CM3SAVE\0".to_vec();
    out.resize(276, 0);
    let checked = sum(0, &out);
    out.extend(checked.to_be_bytes());
    out.resize(536, 0);
    for (name, data) in files {
        let (name, _, failed) = encoding_rs::SHIFT_JIS.encode(name);
        if failed || name.len() > 255 {
            bail!("a file name cannot be kept in a CM3 save");
        }
        let size = u32::try_from(data.len())?;
        entry(&mut out, &name, [0, 0, size, size, sum(0, data)]);
        out.extend(data);
    }
    out.extend(b"EP");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_reads_back_and_a_changed_byte_is_noticed() -> Result<()> {
        let files = [("layer.info", b"a=1\r\n".to_vec()), ("背景.bmp", vec![0x80, 0xff, 3])];
        let mut bytes = cm3_save(&files)?;
        let found = cm3_files(&bytes)?;
        assert_eq!(found["layer.info"], files[0].1);
        assert_eq!(found["背景.bmp"], files[1].1);
        bytes[545] ^= 1;
        assert!(cm3_files(&bytes).is_err());
        Ok(())
    }

    #[test]
    fn the_checksum_of_an_entry_is_the_one_of_the_program() {
        // From a package that its tool wrote.
        assert_eq!(entry_sum(b"comic.cf3", [0x0018_0000, 0, 0x001a_5d05, 0, 0x1bc5_26cd]), 0x6d30_6962);
    }

    #[test]
    fn a_package_behind_a_program_is_found() -> Result<()> {
        let save = cm3_save(&[("a", vec![1])])?;
        let mut bytes = b"MZ--+".to_vec();
        bytes.extend([b'-'; 201]);
        bytes.push(b'+');
        bytes.extend(&save);
        assert_eq!(cm3_files(&bytes)?["a"], [1]);
        Ok(())
    }

    #[test]
    fn locked_and_deflated_files_are_opened() -> Result<()> {
        let data = b"text text text text".to_vec();
        let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        std::io::Write::write_all(&mut packed, &data)?;
        let mut stored = packed.finish()?;
        let pad: Vec<u8> = (0..=255u8).map(|n| n.wrapping_mul(7) ^ 0x35).collect();
        stored.iter_mut().zip(&pad).for_each(|(b, pad)| *b ^= pad);
        let mut bytes = cm3_save(&[])?;
        bytes.truncate(280);
        bytes.extend(&pad);
        entry(&mut bytes, b"a", [ZLIB | LOCKED, 0, stored.len() as u32, data.len() as u32, sum(0, &data)]);
        bytes.extend(stored);
        bytes.extend(b"EP");
        assert_eq!(cm3_files(&bytes)?["a"], data);
        Ok(())
    }
}
