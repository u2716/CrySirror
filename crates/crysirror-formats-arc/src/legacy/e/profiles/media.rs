// SPDX-License-Identifier: MPL-2.0
//! Normal player mounts can contain mutually independent media banks.
//! Keep the ordinal of unavailable members. Never substitute another image
//! or sound when a script requests an unavailable one.
use super::*;
use crysirror_resource::lzss::decompress_prefix_12_4;

pub(super) fn mixed(table: &[u8], cx: &DecodeContext) -> Result<bool> {
    let mut cursor = Cursor::new(table);
    let mut count = 0;
    while cursor.left() > 0 {
        count += 1;
        limits(cx, count)?;
        let row = record_header(&mut cursor, false)?;
        // Match cyber_rows' one-letter tag rule only on short records.
        // An unavailable j/k member still occupies its cue in that bank.
        let short_audio =
            row.width < 23 && matches!(row.kind[0], b'j' | b'k') && !row.kind[1].is_ascii_graphic();
        if short_audio || matches!(&row.kind, b"n0" | b"o0" | b"c0" | b"j0" | b"k0" | b"u0") {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn picture(
    cx: &DecodeContext,
    volume: Arc<dyn AssetReader>,
    offset: u64,
    size: u64,
    stored: u64,
) -> Result<(u64, Plan)> {
    cx.check_cancelled()?;
    let input = crysirror_resource::subrange(volume, offset, stored)?;
    // Read enough to distinguish ordinary PNG/BMP (including the c wrapper).
    // A match can finish up to seventeen bytes beyond the prefix.
    let mut head = bytes(input.as_ref(), 0, stored.min(17), cx.limits.max_probe_bytes)?;
    if stored != size {
        let n = usize::try_from(size)?;
        head = (n.min(13)..=n.min(30))
            .find_map(|k| decompress_prefix_12_4(&head, k).ok().map(|(v, _)| v))
            .unwrap_or_default();
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"BM")
    {
        return cyber_index::plain_picture(cx, input, size, stored);
    }
    if matches!(head.first(), Some(b'b' | b'c'))
        && let Ok(plain) = cyber_index::plain_picture(cx, input, size, stored)
    {
        return Ok(plain);
    }
    Ok((
        size,
        Plan::Unsupported("Cyberworks image member requires an unavailable format profile"),
    ))
}
