// SPDX-License-Identifier: MPL-2.0
//! Ordinary Cyberworks DAT directories. Directory inspection must not
//! require opening or decoding unrelated payloads in the media volumes.
use crate::common::{Cursor, bytes, length, limits};
use crate::legacy::index;
use anyhow::{Context, Result, ensure};
use crysirror_core::service::AssetReader;
use crysirror_resource::DecodeContext;

/// Metadata of one path record, relative to its companion data volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CyberworksPathEntry {
    /// Native directory record width, excluding the four-byte length.
    pub width: u8,
    /// Native identifier (not an index into the filtered result).
    pub file_id: u32,
    /// The two bytes h0 or i0.
    pub kind: [u8; 2],
    /// Zero for single-volume records, explicit for 23-byte records.
    pub volume: u8,
    /// Byte offset in the companion volume.
    pub offset: u64,
    /// Length after ordinary LZSS decompression.
    pub size: u64,
    /// Number of bytes stored in the companion volume.
    pub stored_size: u64,
}

/// List h0 and i0 records in physical directory order from an eight-digit
/// DAT index. Does not access a companion volume. The caller must validate
/// ranges against the actual volume before reading a path.
pub fn cyberworks_path_entries(
    source: &dyn AssetReader,
    cx: &DecodeContext,
) -> Result<Vec<CyberworksPathEntry>> {
    let Directory::Binary(table) = directory(source, cx)? else {
        anyhow::bail!("Cyberworks path records require an eight-digit binary directory")
    };
    let mut c = Cursor::new(&table);
    let mut entries = Vec::new();
    let mut count = 0;
    while c.left() != 0 {
        count += 1;
        limits(cx, count)?;
        let entry = record_header(&mut c, false)?;
        if matches!(&entry.kind, b"h0" | b"i0") {
            ensure!(
                entry.size <= cx.limits.max_entry_size
                    && entry.stored_size <= cx.limits.max_entry_size,
                "Cyberworks path record byte limit"
            );
            entries.push(entry);
        }
    }
    Ok(entries)
}

pub(crate) enum Directory {
    Old(Vec<u8>),
    Binary(Vec<u8>),
}

pub(crate) fn number(c: &mut Cursor<'_>, digits: usize) -> Result<u64> {
    let mut n = 0u64;
    for _ in 0..digits {
        let b = c.u8()?;
        n = n.checked_mul(10).context("Cyberworks decimal overflow")?;
        ensure!(
            b == 255 || (118..=127).contains(&b),
            "invalid Cyberworks decimal digit"
        );
        if b != 255 {
            n = n
                .checked_add((b ^ 127) as u64)
                .context("Cyberworks decimal overflow")?;
        }
    }
    Ok(n)
}

pub(crate) fn directory(source: &dyn AssetReader, cx: &DecodeContext) -> Result<Directory> {
    let size = length(source)?;
    let h = bytes(source, 0, size.min(16), 16)?;
    let mut c = Cursor::new(&h);
    let original = number(&mut c, 8)?;
    // The four-digit index has a different record grammar. Select the header
    // by its exact extent, never by retrying malformed directory records.
    let (offset, output) = if size >= 16 && number(&mut c, 8).ok() == Some(size - 16) {
        (16, original)
    } else {
        let mut c = Cursor::new(&h);
        let unpacked = number(&mut c, 4)?;
        let stored = number(&mut c, 4)?;
        ensure!(
            (5..=9999).contains(&unpacked) && (1..=9999).contains(&stored) && stored == size - 8,
            "Cyberworks DAT compressed index extent"
        );
        (8, unpacked)
    };
    ensure!(
        output > 0 && output <= cx.limits.max_index_size,
        "Cyberworks index byte limit"
    );
    let packed = index(source, cx, offset, size - offset)?;
    // Neither a truncated type nor a missing volume ID may be zero-filled.
    let table = crysirror_resource::lzss::decompress_exact_12_4(&packed, usize::try_from(output)?)?;
    Ok(if offset == 8 {
        Directory::Old(table)
    } else {
        Directory::Binary(table)
    })
}

pub(crate) fn record_header(c: &mut Cursor<'_>, appendix: bool) -> Result<CyberworksPathEntry> {
    let width = c.le32()?;
    ensure!(
        if appendix {
            width == 24
        } else {
            (18..=23).contains(&width)
        },
        "Cyberworks entry size"
    );
    let mut record = Cursor::new(c.take(width as usize)?);
    let file_id = record.le32()?;
    let size = u64::from(record.le32()?);
    let stored_size = u64::from(record.le32()?);
    let offset = u64::from(record.le32()?);
    let kind = [record.u8()?, record.u8()?];
    // Short entries have zero to four opaque trailing bytes, no volume ID.
    // An appendix has inline payloads and its own 24-byte record layout.
    let volume = if width == 23 {
        record.take(4)?;
        record.u8()?
    } else {
        ensure!(
            appendix || kind[0].is_ascii_graphic(),
            "invalid Cyberworks short type"
        );
        0
    };
    Ok(CyberworksPathEntry {
        width: width as u8,
        file_id,
        kind,
        volume,
        offset,
        size,
        stored_size,
    })
}

/// Read the ordinary project parameter string from the first Arc00 block.
/// Later records are independent of this length-delimited LZSS block.
pub fn cyberworks_project_parameters(
    source: &dyn AssetReader,
    cx: &DecodeContext,
) -> Result<Vec<u8>> {
    let header = index(source, cx, 0, 16)?;
    let mut cursor = Cursor::new(&header);
    let output = number(&mut cursor, 8)?;
    let stored = number(&mut cursor, 8)?;
    let limit = cx.limits.max_index_size.min(1 << 20);
    ensure!(
        output >= 8 && output <= limit && stored > 0 && stored <= limit,
        "invalid Cyberworks project extent"
    );
    let packed = index(source, cx, 16, stored)?;
    let block = crysirror_resource::lzss::decompress_exact_12_4(&packed, usize::try_from(output)?)?;
    let mut cursor = Cursor::new(&block);
    let title_len = cursor.le32()? as usize;
    cursor.take(title_len)?;
    let settings_len = cursor.le32()? as usize;
    let settings = cursor.take(settings_len)?;
    ensure!(
        settings.starts_with(b"#W:"),
        "unexpected Cyberworks project settings"
    );
    Ok(settings.to_owned())
}

#[cfg(test)]
mod number_tests {
    use super::*;
    #[test]
    fn a_length_cannot_use_multi_digit_chunks() {
        assert_eq!(
            number(&mut Cursor::new(&[127, 255, 126, 118]), 4).unwrap(),
            19
        );
        assert!(number(&mut Cursor::new(&[127, 127, 127, 100]), 4).is_err());
    }
}
