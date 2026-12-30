// SPDX-License-Identifier: MPL-2.0
//! Plain C,system DAT directories. Layout reference
//! b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0, ArcFormats/Cyberworks/ArcDAT.cs,
//! OldDatOpener / OldDatOpener2 / DatIndexReader. Four-digit index lengths
//! select a single volume. There is no implicit mapping to a newer VM.
use super::*;

#[cfg(test)]
mod picture_tests;

/// The one-letter b extension denotes an image, but supplies no pixel
/// format. Accept ordinary PNG (including the c wrapper) and BMP streams.
/// Keep native PNG files as bounded volume views and defer BMP conversion.
pub(super) fn plain_picture(
    cx: &DecodeContext,
    input: Arc<dyn AssetReader>,
    size: u64,
    stored: u64,
) -> Result<(u64, Plan)> {
    let limit = cx
        .limits
        .max_entry_size
        .min(crysirror_image::MAX_DECODED_BYTES as u64);
    ensure!(
        size <= limit && stored <= limit,
        "Cyberworks b image byte limit"
    );
    let load = move |reader: &dyn AssetReader| -> Result<Vec<u8>> {
        let raw = bytes(reader, 0, stored, limit)?;
        if size == stored {
            Ok(raw)
        } else {
            crysirror_resource::lzss::decompress_exact_12_4(&raw, usize::try_from(size)?)
        }
    };
    let head = bytes(input.as_ref(), 0, stored.min(4096), limit)?;
    let header = if size == stored {
        head
    } else {
        cyber_picture::unpack_head(&head, usize::try_from(size.min(4096))?)
    };
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let skip = if matches!(header.first(), Some(b'b' | b'c')) {
        cyber_picture::wrapped_png(&header, size).context("invalid Cyberworks b PNG wrapper")?
    } else {
        0
    };
    let header = &header[skip..];
    let png = header.starts_with(PNG);
    ensure!(
        png || header.starts_with(b"BM"),
        "unsupported Cyberworks b image format"
    );
    let [width, height] = if png {
        // Metadata chunks can exceed the header kept here.
        ensure!(header.get(12..16) == Some(b"IHDR"), "invalid Cyberworks b PNG");
        let mut size = Cursor::new(&header[16..]);
        [size.be32()?, size.be32()?]
    } else {
        crysirror_image::encoded_dimensions_hint(header)
            .context("invalid Cyberworks b image header")?
    };
    crysirror_image::rgba_len(width, height)?;
    if png {
        let output = size - skip as u64;
        let plan = if size == stored {
            let input = crysirror_resource::subrange(input, skip as u64, output)?;
            Plan::View(Arc::new(move |_| input.clone()))
        } else {
            decode(move |_, _| {
                let mut png = load(input.as_ref())?;
                png.drain(..skip);
                Ok(png)
            })
        };
        return Ok((output, plan));
    }
    let output = crysirror_image::png_uncompressed_len(width, height)? as u64;
    ensure!(
        output <= cx.limits.max_entry_size,
        "Cyberworks b output byte limit"
    );
    Ok((
        output,
        decode(move |_, _| {
            let image = crysirror_image::decode_standard(&load(input.as_ref())?)?;
            crysirror_image::encode_png_uncompressed(&image)
        }),
    ))
}

pub(super) fn old_rows(cx: &DecodeContext, table: &[u8]) -> Result<Vec<Row>> {
    let volumes = options(cx, "cyberworks/dat")?["data_files"]
        .as_array()
        .context("Cyberworks data_files missing")?;
    let [file] = volumes.as_slice() else {
        bail!("old Cyberworks DAT requires exactly one data volume")
    };
    let source = cx.open_sibling(file.as_str().context("Cyberworks data filename")?)?;
    let mut rows = Vec::new();
    let ordinary = options(cx, "cyberworks/dat")?["ordinary_media"].as_bool() == Some(true);
    let mut bank = cyber_picture::Bank::default();
    let mut pictures = Vec::new();
    let mut cipher = cyber_audio::Cipher::new(options(cx, "cyberworks/dat")?);
    let mut add =
        |name: &str, kind: &str, original: u32, stored: u32, offset: u32| -> Result<()> {
            limits(cx, rows.len() + 1)?;
            ensure!(
                !name.is_empty()
                    && !name.starts_with('.')
                    && !name.contains(['/', '\\', ':'])
                    && !name.chars().any(char::is_control)
                    && !kind.is_empty()
                    && kind.bytes().all(|b| b.is_ascii_alphanumeric()),
                "invalid Cyberworks entry name or type"
            );
            let audio = matches!(kind, "j" | "k" | "j0" | "k0" | "u0");
            ensure!(ordinary || !audio, "unsupported old Cyberworks audio type");
            let offset = u64::from(offset);
            let stored = u64::from(stored);
            let size = u64::from(original);
            let input = crysirror_resource::subrange(source.clone(), offset, stored)?;
            let mut tag = [0; 2];
            for (to, from) in tag.iter_mut().zip(kind.bytes()) {
                *to = from;
            }
            let entry = crate::CyberworksPathEntry {
                width: 17,
                file_id: 0,
                kind: tag,
                volume: 0,
                offset,
                size,
                stored_size: stored,
            };
            let mut unsupported = false;
            let (output_size, plan) = if audio {
                let plain = cyber_audio::plain_audio(source.clone(), offset, size, stored, cx)?;
                match plain {
                    Some(plain) => plain,
                    None => match cipher.member(source.clone(), &entry, 0, cx)? {
                        Some((size, plan, _)) => (size, plan),
                        None => {
                            unsupported = true;
                            (size, Plan::Unsupported("Cyberworks audio member requires an unavailable format profile"))
                        }
                    },
                }
            } else if kind == "b" && ordinary {
                pictures.push((rows.len(), bank.add(cx, source.clone(), &entry, true)?));
                media::picture(cx, source.clone(), offset, size, stored)?
            } else if kind == "b" {
                plain_picture(cx, input, size, stored)?
            } else if size == stored {
                (size, Plan::View(Arc::new(move |_| input.clone())))
            } else {
                ensure!(
                    size <= cx.limits.max_entry_size && stored <= cx.limits.max_entry_size,
                    "old Cyberworks compressed member exceeds budget"
                );
                (
                    size,
                    decode(move |_, _| {
                        let data = bytes(input.as_ref(), 0, stored, stored)?;
                        crysirror_resource::lzss_decompress(
                            &data,
                            original as usize,
                            &Default::default(),
                        )
                    }),
                )
            };
            let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            let file_id = stem.parse::<u32>().ok();
            let path = match (file_id, kind) {
                (Some(id), "b") => format!("{id}.png"),
                (None, "b") => format!("{stem}.png"),
                (Some(id), _) => format!("{id}.dat"),
                (None, _) => format!("{stem}.{kind}"),
            };
            let mut metadata = serde_json::json!({
                "file_id":file_id, "native_type":kind, "native_name":name, "volume_offset":offset
            });
            if unsupported {
                metadata["unsupported_audio"] = true.into();
            }
            rows.push(Row::packed(path, 0, 0, output_size, plan).meta(metadata));
            Ok(())
        };
    if table.starts_with(&17u32.to_le_bytes()) {
        let mut c = Cursor::new(table);
        while c.left() != 0 {
            ensure!(c.le32()? == 17, "Cyberworks single-type entry size");
            let id = c.le32()?;
            let original = c.le32()?;
            let stored = c.le32()?;
            let offset = c.le32()?;
            let kind = std::str::from_utf8(c.take(1)?)?;
            add(&id.to_string(), kind, original, stored, offset)?;
        }
    } else {
        let text = std::str::from_utf8(table.strip_prefix(b"\xef\xbb\xbf").unwrap_or(table))?;
        for line in text.lines() {
            let fields: Vec<_> = line.splitn(6, ',').collect();
            let [name, original, stored, offset, kind] = fields.as_slice() else {
                bail!("Cyberworks CSV requires five fields")
            };
            add(
                name,
                kind,
                original.parse()?,
                stored.parse()?,
                offset.parse()?,
            )?;
        }
    }
    ensure!(!rows.is_empty(), "empty Cyberworks directory");
    if !pictures.is_empty() {
        let bank = bank.finish(cyber_audio::uses_direct3d(cx)?);
        for (row, picture) in pictures {
            if let Some((size, plan)) = bank.plan(picture, cx) {
                rows[row].size = size;
                rows[row].plan = plan;
            }
        }
    }
    Ok(rows)
}
