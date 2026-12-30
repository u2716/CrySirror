// SPDX-License-Identifier: MPL-2.0
//! Ordinary CRID streams in the PC T-wave movie CPK. USM sizes exclude
//! the first eight bytes. The offset and trailing padding are part of the
//! chunk, not part of the elementary stream. Retain only range readers.
use super::Reader;
use anyhow::{Context, Result, ensure};
use crysirror_resource::{
    io::{concat, subrange},
    read_exact_at,
};

pub(crate) fn tracks(input: Reader) -> Result<(Reader, Option<Reader>)> {
    let len = input.len()?;
    let mut head = [0u8; 32];
    if len < 4 {
        return Ok((input, None));
    }
    read_exact_at(input.as_ref(), 0, &mut head[..4])?;
    if &head[..4] != b"CRID" {
        return Ok((input, None));
    }
    let (mut video, mut audio) = (Vec::new(), Vec::new());
    let mut at = 0u64;
    let mut chunks = 0;
    while at < len {
        chunks += 1;
        ensure!(chunks <= 131072, "USM chunk limit");
        read_exact_at(input.as_ref(), at, &mut head)?;
        let size = u64::from(u32::from_be_bytes(head[4..8].try_into()?));
        let offset = u64::from(u16::from_be_bytes(head[8..10].try_into()?));
        let pad = u64::from(u16::from_be_bytes(head[10..12].try_into()?));
        let end = at.checked_add(8 + size).context("USM extent")?;
        ensure!(
            offset >= 24 && offset + pad <= size && end <= len,
            "invalid USM packet at {at}"
        );
        if head[15] == 0 && head[12] == 0 && offset + pad < size {
            let track = match &head[..4] {
                b"@SFV" => Some(&mut video),
                b"@SFA" => Some(&mut audio),
                _ => None,
            };
            if let Some(track) = track {
                track.push(subrange(
                    input.clone(),
                    at + 8 + offset,
                    size - offset - pad,
                )?);
            }
        }
        at = end;
    }
    ensure!(!video.is_empty(), "missing USM video");
    let video = concat(video)?;
    read_exact_at(video.as_ref(), 0, &mut head[..4])?;
    ensure!(head[..4] == [0, 0, 1, 0xb3], "unsupported USM video codec");
    let audio = if audio.is_empty() {
        None
    } else {
        Some(concat(audio)?)
    };
    Ok((video, audio))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_resource::{io::memory, read_all};
    fn packet(tag: &[u8; 4], kind: u8, data: &[u8]) -> Vec<u8> {
        let mut bytes = tag.to_vec();
        bytes.extend((27 + data.len() as u32).to_be_bytes());
        bytes.extend([0, 24, 0, 3, 0, 0, 0, kind]);
        bytes.resize(32, 0);
        bytes.extend(data);
        bytes.extend([255; 3]);
        bytes
    }
    #[test]
    fn packet_ranges_exclude_metadata_and_padding() -> Result<()> {
        let mut bytes = packet(b"CRID", 1, b"index");
        bytes.extend(packet(b"@SFV", 1, b"header"));
        bytes.extend(packet(b"@SFV", 0, &[0, 0, 1, 0xb3, 5]));
        bytes.extend(packet(b"@SFA", 0, &[1, 2, 3]));
        bytes.extend(packet(b"@SFV", 0, &[6, 7, 8]));
        let (video, audio) = tracks(memory(bytes.clone()))?;
        assert_eq!(read_all(&*video, 8)?, [0, 0, 1, 0xb3, 5, 6, 7, 8]);
        assert_eq!(read_all(&*audio.unwrap(), 3)?, [1, 2, 3]);
        bytes.pop();
        assert!(tracks(memory(bytes)).is_err());
        assert!(tracks(memory(packet(b"CRID", 1, b""))).is_err());
        Ok(())
    }
}
