// SPDX-License-Identifier: MPL-2.0
//! Tmr-Hiro PAC directories. Names have no extension and each volume is its
//! own namespace. See crysirror-tmrhiro/SOURCE.json for format references.
use super::*;
use crysirror_core::service::MemoryAssetReader;
use crysirror_resource::{WaveSpec, concat};

pub(super) const FORMATS: &[Legacy] = &[
    Legacy {
        id: "tmrhiro/pac",
        probe: None,
        open: |s, c| open(s, c, false),
    },
    Legacy {
        id: "tmrhiro/mus",
        probe: None,
        open: |s, c| open(s, c, true),
    },
];

fn open(s: &dyn AssetReader, cx: &DecodeContext, music: bool) -> Result<Vec<Row>> {
    let h = bytes(s, 0, 7, 7)?;
    let count = u16::from_le_bytes([h[0], h[1]]) as usize;
    let width = h[2] as usize;
    limits(cx, count)?;
    ensure!(
        (1..=32767).contains(&count) && width > 0,
        "invalid PAC dimensions"
    );
    let base = le32(&h, 3)? as u64;
    let wide = base == 7 + (count * (width + 12)) as u64;
    let stride = width + if wide { 12 } else { 8 };
    ensure!(
        base == 7 + (stride * count) as u64,
        "invalid PAC index size"
    );
    let table = index(s, cx, 7, base - 7)?;
    let mut rows = Vec::with_capacity(count);
    for rec in table.chunks_exact(stride) {
        let name = sjis(zstr(&rec[..width]))?.replace('\\', "/");
        ensure!(!name.is_empty(), "missing PAC name");
        let rel = if wide {
            u64::from_le_bytes(rec[width..width + 8].try_into()?)
        } else {
            le32(rec, width)? as u64
        };
        let at = base.checked_add(rel).context("PAC offset overflow")?;
        let len = le32(rec, stride - 4)? as u64;
        range(length(s)?, at, len)?;
        if music && len >= 9 {
            let h = bytes(s, at, 9, 9)?;
            if h[0] == 0x44 && h[4] == 0 {
                let pcm = le32(&h, 5)?;
                ensure!(
                    len == pcm as u64 + 9 && pcm % 4 == 0,
                    "invalid Tmr-Hiro PCM size"
                );
                let spec = WaveSpec {
                    channels: 2,
                    ..Default::default()
                };
                let size = spec.encoded_len(pcm as usize)?;
                // Keep the PCM bytes seekable in the volume, even for long tracks.
                let mut header = spec.encode(&[])?;
                header[4..8].copy_from_slice(&u32::try_from(size - 8)?.to_le_bytes());
                header
                    .last_chunk_mut::<4>()
                    .context("WAVE header")?
                    .copy_from_slice(&pcm.to_le_bytes());
                let head = Arc::new(MemoryAssetReader(header.into()));
                let view = Plan::View(Arc::new(move |body| {
                    concat(vec![head.clone(), body]).expect("bounded WAVE header and PAC subrange")
                }));
                rows.push(
                    Row::packed(name, at + 9, pcm as u64, size as u64, view)
                        .meta(serde_json::json!({"native_start":le32(&h,1)?})),
                );
                continue;
            }
        }
        rows.push(Row::raw(name, at, len));
    }
    Ok(rows)
}
