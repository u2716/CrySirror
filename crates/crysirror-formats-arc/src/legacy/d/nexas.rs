// SPDX-License-Identifier: MPL-2.0
//! NeXAS PAC. Layouts and methods 0..4 follow GARbro b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0
//! (ArcFormats/Nexas/ArcPAC.cs). Method 7 follows GIGA_NeXAS
//! 05736f38f49ab4bd4c44830392e06b91f34bd07a (packFunc/unpack.cpp).
//! The older minato-soft/pac fixtures start entries at 8, without a method word.
use super::*;

pub(super) fn probe(s: &dyn AssetReader) -> Result<bool> {
    // The fourth byte of the signature is not fixed: later releases put any
    // value there, and then the count and the method must be plausible.
    let count = u64::from(u32_at(s, 4)?);
    Ok(magic(s, 0, b"PAC")?
        && length(s)? >= 12
        && count > 0
        && (magic(s, 3, b"\0")?
            || count * 12 < length(s)?
                && ![&b"1"[..], b"2", b"3", b"K"].iter().any(|b| magic(s, 3, b).unwrap_or(true)))
        && u32_at(s, 8)? <= 7)
}

fn huffman(input: &[u8], size: usize, cx: &DecodeContext) -> Result<Vec<u8>> {
    let mut bit = 0usize;
    let mut read = |n: usize| -> Result<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *input.get(bit / 8).context("truncated PAC Huffman stream")?;
            v = (v << 1) | u32::from((byte >> (7 - bit % 8)) & 1);
            bit += 1;
        }
        Ok(v)
    };
    let mut nodes = [[0u16; 512]; 2];
    fn tree(
        read: &mut dyn FnMut(usize) -> Result<u32>,
        nodes: &mut [[u16; 512]; 2],
        pos: &mut usize,
    ) -> Result<u16> {
        if read(1)? != 0 {
            ensure!(*pos < 512, "PAC Huffman tree overflow");
            let old = *pos;
            *pos += 1;
            nodes[0][old] = tree(read, nodes, pos)?;
            nodes[1][old] = tree(read, nodes, pos)?;
            return Ok(old as u16);
        }
        Ok(read(8)? as u16)
    }
    let mut pos = 256usize;
    let root = tree(&mut read, &mut nodes, &mut pos)?;
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        if out.len() % 65536 == 0 {
            cx.check_cancelled()?;
        }
        let mut p = root;
        while p >= 256 {
            p = nodes[read(1)? as usize][p as usize];
        }
        out.push(p as u8);
    }
    Ok(out)
}

fn zstd(input: &[u8], entry: &ArchiveEntry, cx: &DecodeContext) -> Result<Vec<u8>> {
    // Bound the history window before the decoder allocates it. Single-segment
    // frames use the advertised content size as their window.
    let mut header = Cursor::new(input);
    ensure!(header.le32()? == 0xfd2fb528, "invalid PAC Zstandard frame");
    let descriptor = header.u8()?;
    let window = if descriptor & 0x20 != 0 {
        header.take([0, 1, 2, 4][usize::from(descriptor & 3)])?;
        let len = match descriptor >> 6 {
            0 => u64::from(header.u8()?),
            1 => 256 + u64::from(header.le16()?),
            2 => u64::from(header.le32()?),
            _ => header.le64()?,
        };
        ensure!(len == entry.size, "PAC Zstandard size mismatch");
        len
    } else {
        let w = header.u8()?;
        (8 + u64::from(w & 7)) << (7 + (w >> 3))
    };
    ensure!(
        window <= cx.limits.max_resident_bytes,
        "PAC Zstandard window limit"
    );
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(input)
        .map_err(|e| anyhow::anyhow!("PAC Zstandard: {e}"))?;
    let mut output = vec![0; usize::try_from(entry.size)?];
    for part in output.chunks_mut(64 * 1024) {
        cx.check_cancelled()?;
        decoder.read_exact(part)?;
    }
    ensure!(
        decoder.read(&mut [0])? == 0 && decoder.get_ref().is_empty(),
        "extra PAC Zstandard data"
    );
    Ok(output)
}

fn rows(
    table: &[u8],
    width: usize,
    start: u64,
    end: u64,
    method: u32,
    cx: &DecodeContext,
) -> Result<Vec<Row>> {
    let mut result = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    for r in table.chunks_exact(width + 12) {
        cx.check_cancelled()?;
        // A trial of 2009 counts blank rows behind its last file.
        if r.iter().all(|b| *b == 0) {
            continue;
        }
        let name = utf8_or_sjis(zstr(&r[..width]))?;
        ensure!(
            !name.trim().is_empty() && !name.chars().any(char::is_control),
            "invalid PAC filename"
        );
        let offset = u64::from(le32(r, width)?);
        let size = u64::from(le32(r, width + 4)?);
        let stored = u64::from(le32(r, width + 8)?);
        ensure!(offset >= start, "PAC entry overlaps header or index");
        range(end, offset, stored)?;
        let plan = match method {
            0 => Plan::Raw,
            1 => Plan::Decode(Arc::new(|input, entry, _| {
                let (bytes, used) = crysirror_resource::lzss::decompress_prefix_12_4(
                    input,
                    usize::try_from(entry.size)?,
                )?;
                // Thumbnail PAC records can contain up to 15 unused bytes,
                // including nonzero data, after the final complete token.
                ensure!(input.len() - used < 16, "excessive PAC LZSS padding");
                Ok(bytes)
            })),
            2 => Plan::Decode(Arc::new(|input, entry, cx| {
                huffman(input, usize::try_from(entry.size)?, cx)
            })),
            4 | 7 if size == stored => Plan::Raw,
            3 | 4 => Plan::Zlib,
            7 => Plan::Decode(Arc::new(zstd)),
            _ => anyhow::bail!("unknown NeXAS PAC compression {method}"),
        };
        // PAC indices can repeat a path with a distinct payload. Keep the
        // first spelling for lookup and retain every subsequent row by id.
        // The generic archive mount continues to reject ambiguous paths.
        let key = name.replace('\\', "/").to_ascii_lowercase();
        let name = if paths.insert(key) {
            name
        } else {
            let alias = format!("__pac_duplicates/{}/{name}", result.len());
            ensure!(
                paths.insert(alias.replace('\\', "/").to_ascii_lowercase()),
                "PAC alias collision"
            );
            alias
        };
        result.push(Row::packed(name, offset, stored, size, plan));
    }
    ensure!(!result.is_empty(), "PAC index without files");
    Ok(result)
}

pub(super) fn open(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    ensure!(magic(s, 0, b"PAC")?, "invalid NeXAS PAC signature");
    let len = length(s)?;
    let count = u64::from(u32_at(s, 4)?);
    ensure!(count != 0, "empty PAC index");
    limits(cx, count as usize)?;
    let method = u32_at(s, 8)?;
    // Earlier releases keep fixed-width records immediately after the header.
    // Check the first range before reading a whole candidate directory.
    for width in [32u64, 64] {
        let size = count * (width + 12);
        let start = 12 + size;
        if start > len || size > cx.limits.max_index_size {
            continue;
        }
        let first = u64::from(u32_at(s, 12 + width)?);
        if !(start..=len).contains(&first) {
            continue;
        }
        let table = index(s, cx, 12, size)?;
        if let Ok(found) = rows(&table, width as usize, start, len, method, cx) {
            return Ok(found);
        }
    }
    cx.check_cancelled()?;
    let size = count * 76;
    ensure!(size <= cx.limits.max_index_size, "PAC index byte limit");
    let packed_size = u64::from(u32_at(s, len - 4)?);
    let end = (len - 4)
        .checked_sub(packed_size)
        .context("PAC index offset")?;
    ensure!(end >= 8 && packed_size > 0, "invalid PAC index range");
    let mut packed = index(s, cx, end, packed_size)?;
    packed.iter_mut().for_each(|b| *b = !*b);
    let table = huffman(&packed, usize::try_from(size)?, cx)?;
    // Only an entry at byte 8 proves the absence of the compression field.
    if table
        .chunks_exact(76)
        .any(|r| r[64..68] == 8u32.to_le_bytes())
    {
        rows(&table, 64, 8, end, 4, cx)
    } else {
        rows(&table, 64, 12, end, method, cx)
    }
}

#[test]
fn blank_index_rows_are_no_files() -> Result<()> {
    let cx = DecodeContext::new(crysirror_core::state::ClientId(12));
    let mut table = vec![0; 3 * 44];
    table[44] = b'a';
    table[44 + 32] = 12;
    table[44 + 40] = 2;
    let found = rows(&table, 32, 12, 14, 0, &cx)?;
    assert_eq!(found.len(), 1);
    assert!(rows(&table[..44], 32, 12, 14, 0, &cx).is_err());
    // Only rows without any content count as blank.
    table[2 * 44 + 32] = 12;
    assert!(rows(&table, 32, 12, 14, 0, &cx).is_err());
    Ok(())
}
