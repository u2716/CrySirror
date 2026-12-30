// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Sound files. OGV is an Ogg Vorbis stream behind a RIFF-like header, PAD is
//! 4-bit ADPCM behind a WAVE header.
//!
//! The PAD predictors are from GARbro (AudioPAD.cs), Copyright (C) 2015 morkt.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};

/// First words of the files, as the scripts' memory holds them.
pub const RIFF: i32 = i32::from_le_bytes(*b"RIFF");
pub const OGG: i32 = i32::from_le_bytes(*b"OggS");
/// Three bytes.
pub const OGV: i32 = i32::from_le_bytes(*b"OGV\0");

const LIMIT: usize = 512 * 1024 * 1024;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The Ogg stream inside of an OGV file.
pub fn ogg_stream(data: &[u8]) -> Result<&[u8]> {
    ensure!(data.get(12..16) == Some(b"fmt "), "OGV without a format chunk");
    let size = u32_at(data, 16).context("OGV header is cut short")? as usize;
    let at = size.checked_add(20).context("OGV format size")?;
    ensure!(data.get(at..at + 4) == Some(b"data"), "OGV without a data chunk");
    // The size of this chunk counts the decoded samples, not the stream.
    let stream = data.get(at + 8..).context("OGV without a stream")?;
    ensure!(stream.starts_with(b"OggS"), "OGV stream is not Ogg");
    Ok(stream)
}

/// A file that the audio service can play.
pub fn playable(data: &[u8]) -> Result<Arc<[u8]>> {
    if data.starts_with(b"RIFF") || data.starts_with(b"OggS") {
        Ok(data.into())
    } else if data.starts_with(b"OGV") {
        Ok(ogg_stream(data)?.into())
    } else if data.starts_with(b"PAD") {
        Ok(pad(data)?.into())
    } else {
        anyhow::bail!("unknown sound format {:02X?}", &data[..data.len().min(4)])
    }
}

pub fn sample_rate(data: &[u8]) -> Option<i32> {
    let rate = if data.starts_with(b"OggS") {
        let packet = 27 + usize::from(*data.get(26)?);
        if data.get(packet..packet + 7)? != b"\x01vorbis" {
            return None;
        }
        u32_at(data, packet + 12)?
    } else {
        let mut at = 12;
        while data.get(at..at + 4)? != b"fmt " {
            at = at.checked_add(8)?.checked_add(u32_at(data, at + 4)? as usize + 1 & !1)?;
        }
        u32_at(data, at + 12)?
    };
    i32::try_from(rate).ok().filter(|r| *r > 0)
}

/// Playing time of a file that [`playable`] gave.
pub fn length_ms(data: &[u8]) -> Option<i32> {
    let rate = i64::from(sample_rate(data)?);
    let frames = if data.starts_with(b"OggS") {
        // The last page with a position of its own.
        let at = data.windows(4).rposition(|w| w == b"OggS")?;
        i64::from_le_bytes(data.get(at + 6..at + 14)?.try_into().ok()?)
    } else {
        let (mut at, mut block) = (12, 0);
        while data.get(at..at + 4)? != b"data" {
            let size = u32_at(data, at + 4)? as usize;
            if &data[at..at + 4] == b"fmt " {
                block = i64::from(u16_at(data, at + 20)?);
            }
            at = at.checked_add(8)?.checked_add(size + 1 & !1)?;
        }
        i64::from(u32_at(data, at + 4)?).checked_div(block)?
    };
    i32::try_from(frames.max(0).checked_mul(1000)? / rate).ok()
}

fn pad(data: &[u8]) -> Result<Vec<u8>> {
    let header = data.get(..44).context("PAD header is cut short")?;
    let word = |at| u16_at(header, at).unwrap_or(0);
    let channels = usize::from(word(22));
    let length = u32_at(header, 40).unwrap_or(0) as usize;
    ensure!((1..=2).contains(&channels) && word(34) == 16, "PAD sample format");
    ensure!(length <= LIMIT, "PAD length");
    let filters = [
        [0.0, 0.0],
        [0.9375, 0.0],
        [1.796875, -0.8125],
        [1.53125, -0.859375],
        [1.90625, -0.9375],
    ];
    let mut out = Vec::with_capacity(44 + length);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(length as u32 + 36).to_le_bytes());
    out.extend_from_slice(&header[8..]);
    let mut past = [[0.0f64; 2]; 2];
    // Blocks of 28 samples a channel up to a byte of FF.
    for block in data[44..].chunks(16 * channels) {
        if block[0] == 0xff || block.len() < 16 * channels || out.len() >= 44 + length {
            break;
        }
        for i in 0..28 {
            for channel in 0..channels {
                let control = block[channel * 2 + 1];
                let filter = filters.get(usize::from(control >> 4)).context("PAD predictor")?;
                let pair = block[channels * 2 + channel * 14 + i / 2];
                let nibble = if i & 1 == 0 { pair & 15 } else { pair >> 4 };
                let step = f64::from(((i32::from(nibble) << 28) >> 16) >> (control & 15));
                let [last, older] = past[channel];
                let value = step + (older * filter[1] + last * filter[0]);
                past[channel] = [value, last];
                out.extend_from_slice(&((value + 0.5) as i32 as i16).to_le_bytes());
            }
        }
    }
    out.resize(44 + length, 0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad_file(channels: u16) -> Vec<u8> {
        let mut data = b"PAD\0\0\0\0\0WAVEfmt ".to_vec();
        data.extend(16u32.to_le_bytes());
        data.extend(1u16.to_le_bytes());
        data.extend(channels.to_le_bytes());
        data.extend(22050u32.to_le_bytes());
        data.extend((44100 * u32::from(channels)).to_le_bytes());
        data.extend((channels * 2).to_le_bytes());
        data.extend(16u16.to_le_bytes());
        data.extend(b"data");
        data.extend((56 * u32::from(channels)).to_le_bytes());
        for _ in 0..channels {
            data.extend([0, 12]);
        }
        data.extend([0x81; 14]);
        if channels == 2 {
            data.extend([0x27; 14]);
        }
        data.push(255);
        data
    }

    #[test]
    fn pad_nibbles_and_channels() {
        for channels in [1, 2] {
            let wav = playable(&pad_file(channels)).unwrap();
            assert_eq!(sample_rate(&wav), Some(22050));
            assert_eq!(length_ms(&wav), Some(1));
            let samples: Vec<i16> =
                wav[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let expected: &[i16] = if channels == 1 { &[1, -7] } else { &[1, 7, -7, 2] };
            assert_eq!(samples, expected.repeat(14));
        }
    }

    #[test]
    fn ogv_gives_its_stream() {
        let mut data = b"OGV\0\0\0\0\0\0\0\0\0fmt \x02\0\0\0\0\0data\x63\0\0\0".to_vec();
        data.extend(b"OggS rest");
        assert_eq!(&*playable(&data).unwrap(), b"OggS rest");
        assert!(playable(b"OGV\0").is_err());
    }
}
