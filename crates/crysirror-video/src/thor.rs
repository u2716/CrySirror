// SPDX-License-Identifier: MPL-2.0
//! THOR stores a standalone Vorbis logical file before a Theora Ogg file.
//! Keep both workers confined to their own extent, including for end seeks.
use anyhow::{Result, ensure};

pub(crate) fn split(header: &[u8], len: u64) -> Result<u64> {
    ensure!(
        header.len() >= 44 && header.starts_with(b"THOR") && &header[12..16] == b"fmt ",
        "THOR header"
    );
    let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    ensure!(word(16) == 20, "unsupported THOR format record");
    let video = u64::from_le_bytes(header[4..12].try_into()?);
    let audio = u64::from(word(40));
    let offset = 44 + audio;
    ensure!(
        video >= 4 && (audio == 0 || audio >= 4) && offset.checked_add(video) == Some(len),
        "THOR stream lengths"
    );
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn separates_tracks_and_bounds() -> Result<()> {
        let mut bytes = vec![0; 44];
        bytes[..4].copy_from_slice(b"THOR");
        bytes[12..16].copy_from_slice(b"fmt ");
        bytes[16] = 20;
        bytes[4] = 5;
        bytes[40] = 6;
        bytes.extend_from_slice(b"OggSaaOggSv");
        assert_eq!(split(&bytes, 55)?, 50);
        assert!(crate::theora::is_input(&mut Cursor::new(&bytes))?);
        for n in 0..55 {
            assert!(split(&bytes[..n], n as u64).is_err());
        }
        bytes[11] = 255;
        assert!(split(&bytes, 55).is_err());
        Ok(())
    }
}
