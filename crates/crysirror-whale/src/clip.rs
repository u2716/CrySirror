// SPDX-License-Identifier: MPL-2.0
//! Short films in the engine's own container: the header its other films have,
//! then JPEG pictures. They are handed on as the AVI file they once were.
use anyhow::{Context, Result, ensure};

pub(crate) const SIGNATURE: &[u8] = b"MJPG";
const HEAD: usize = 44;

fn chunk(kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
    out.extend(kind);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out.resize(out.len().next_multiple_of(2), 0);
}
fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

pub(crate) fn avi(bytes: &[u8]) -> Result<Vec<u8>> {
    let word = |at: usize| -> Result<u32> {
        let own = bytes.get(at..at + 4).context("a film is cut short")?;
        Ok(u32::from_le_bytes(own.try_into()?))
    };
    ensure!(bytes.starts_with(SIGNATURE) && bytes.get(12..16) == Some(b"fmt "), "no film of pictures");
    let (time, count, width, height, sound) = (word(20)?, word(24)?, word(28)?, word(32)?, word(40)?);
    ensure!(count > 0 && time > 0, "a film without pictures");
    let mut pictures = b"movi".to_vec();
    let mut at = HEAD + sound as usize;
    for _ in 0..count {
        // Kind, time and size, with nothing between two of them.
        ensure!(bytes.get(at..at + 4) == Some(b"00dc"), "a picture of a film is missing");
        let size = word(at + 8)? as usize;
        let data = bytes.get(at + 12..at + 12 + size).context("a film is cut short")?;
        chunk(b"00dc", data, &mut pictures);
        at += 12 + size;
    }
    let four = u32::from_le_bytes(*b"MJPG");
    let mut stream = b"strl".to_vec();
    let kind = u32::from_le_bytes(*b"vids");
    chunk(b"strh", &words(&[kind, four, 0, 0, 0, time, count * 1000, 0, count, 0, u32::MAX, 0, 0, 0]), &mut stream);
    chunk(b"strf", &words(&[40, width, height, 24 << 16 | 1, four, width * height * 3, 0, 0, 0, 0]), &mut stream);
    let mut header = b"hdrl".to_vec();
    chunk(b"avih", &words(&[time * 1000 / count, 0, 0, 0, count, 0, 1, 0, width, height, 0, 0, 0, 0]), &mut header);
    chunk(b"LIST", &stream, &mut header);
    let mut whole = b"AVI ".to_vec();
    chunk(b"LIST", &header, &mut whole);
    chunk(b"LIST", &pictures, &mut whole);
    let mut out = vec![];
    chunk(b"RIFF", &whole, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_order() {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend(words(&[0, 0, u32::from_le_bytes(*b"fmt "), 20, 200, 2, 4, 2, 0, 0]));
        for (time, data) in [(0, &b"abc"[..]), (100, b"de")] {
            bytes.extend(b"00dc");
            bytes.extend(words(&[time, data.len() as u32]));
            bytes.extend(data);
        }
        let own = avi(&bytes).unwrap();
        assert_eq!(own.len(), u32::from_le_bytes(own[4..8].try_into().unwrap()) as usize + 8);
        assert!(own.ends_with(b"movi00dc\x03\0\0\0abc\x0000dc\x02\0\0\0de"));
        assert!(avi(&bytes[..60]).is_err());
    }
}
