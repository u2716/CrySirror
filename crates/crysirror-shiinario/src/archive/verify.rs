// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Tells whether files came out of the archives right. An index can open with
//! the key of another game, and an unknown extra encryption changes only a few
//! bytes near the start of a file, so the check covers those bytes.

use super::{Archive, Entry};
use crate::audio;

const EACH: usize = 3;

pub struct Samples(Vec<(String, String)>);

impl Samples {
    /// Files of the formats that can be checked, the shortest that every
    /// encryption stage applies to.
    pub fn pick(archives: &[Archive]) -> Self {
        let mut out = Vec::new();
        for extensions in [&["s25"][..], &["ogv", "ogg"]] {
            let mut found: Vec<(&Archive, &Entry)> = archives
                .iter()
                .filter(|a| a.version > 110)
                .flat_map(|a| a.entries.iter().map(move |e| (a, e)))
                .filter(|(_, e)| {
                    let name = e.name.to_lowercase();
                    e.size >= 0x800
                        && e.unpacked_size >= 0x800
                        && extensions.iter().any(|x| name.ends_with(&format!(".{x}")))
                })
                .collect();
            found.sort_by_key(|(_, e)| e.size);
            out.extend(found.iter().take(EACH).map(|(a, e)| (a.name.clone(), e.name.clone())));
        }
        Self(out)
    }

    pub fn pass(&self, archives: &[Archive]) -> bool {
        self.0.iter().all(|(archive, name)| {
            let Some(a) = archives.iter().find(|a| a.name == *archive) else { return false };
            let Some(e) = a.entries.iter().find(|e| e.name == *name) else { return false };
            a.read(e).is_ok_and(|data| whole(&data))
        })
    }
}

fn whole(data: &[u8]) -> bool {
    if data.starts_with(b"S25\0") {
        picture(data).is_some()
    } else if data.starts_with(b"OGV") {
        audio::ogg_stream(data).is_ok_and(ogg)
    } else {
        ogg(data)
    }
}

/// Checksums of the first pages of an Ogg stream.
fn ogg(data: &[u8]) -> bool {
    let mut at = 0;
    while at < data.len().min(0x1000) {
        let page = &data[at..];
        if !page.starts_with(b"OggS") || page.len() < 27 {
            // Encoders of the games leave zeros after the last page.
            return at > 0 && page.iter().all(|b| *b == 0);
        }
        let table = 27 + usize::from(page[26]);
        let Some(lacing) = page.get(27..table) else { return false };
        let size = table + lacing.iter().map(|b| usize::from(*b)).sum::<usize>();
        let Some(page) = page.get(..size) else { return false };
        let mut crc = 0u32;
        for (i, b) in page.iter().enumerate() {
            crc ^= u32::from(if (22..26).contains(&i) { 0 } else { *b }) << 24;
            for _ in 0..8 {
                crc = crc << 1 ^ if crc >> 31 != 0 { 0x04c1_1db7 } else { 0 };
            }
        }
        if crc.to_le_bytes() != page[22..26] {
            return false;
        }
        at += size;
    }
    true
}

/// Walk the rows of every frame of a picture.
fn picture(data: &[u8]) -> Option<()> {
    let word = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
    let half = |at: usize| Some(usize::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    let mut any = false;
    for slot in 0..word(4)?.min(0x1000) {
        let frame = word(8 + 4 * slot)?;
        if frame == 0 {
            continue;
        }
        let (width, height) = (word(frame)?, word(frame + 4)?);
        if width > 16384 || height > 16384 {
            return None;
        }
        // Fonts of pictures have empty frames for what they lack.
        if width == 0 || height == 0 {
            continue;
        }
        for y in 0..height {
            let mut at = word(frame + 0x14 + 4 * y)?;
            let end = at + 2 + half(at)?;
            at += 2;
            let mut left = width;
            while left > 0 {
                at += at & 1;
                let head = half(at)?;
                at += 2 + (head >> 11 & 3);
                let mut count = head & 0x7ff;
                if count == 0 {
                    count = word(at)?;
                    at += 4;
                }
                at += match head >> 13 {
                    2 => 3 * count,
                    3 => 3,
                    4 => 4 * count,
                    5 => 4,
                    _ => 0,
                };
                left = left.checked_sub(count).filter(|_| count > 0 && at <= end + 1)?;
            }
        }
        any = true;
    }
    any.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_byte_in_an_ogg_page_is_seen() {
        let mut page = b"OggS\0\x02".to_vec();
        page.resize(26, 0);
        page.extend([1, 4, 1, 2, 3, 4]);
        // CRC of this page, worked out by the polynomial bit by bit.
        let mut crc = 0u32;
        for b in &page {
            crc ^= u32::from(*b) << 24;
            for _ in 0..8 {
                crc = if crc >> 31 != 0 { crc << 1 ^ 0x04c1_1db7 } else { crc << 1 };
            }
        }
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        assert!(ogg(&page));
        page[29] ^= 1;
        assert!(!ogg(&page));
    }

    /// Every picture and sound of the game in `SHIINARIO_GAME`.
    #[test]
    #[ignore = "needs an installed game"]
    fn files_of_an_installed_game() {
        use crate::archive::recovery;
        use crysirror_core::service::{AssetReader, MemoryAssetReader};
        use std::sync::Arc;
        let folder = std::env::var("SHIINARIO_GAME").unwrap();
        let entries: Vec<_> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
        let with = |x: &str| {
            let x = x.to_owned();
            entries.iter().filter(move |p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(&x)))
        };
        let profiles = with("exe")
            .filter_map(|p| Some((p.display().to_string(), recovery::from_executable(&std::fs::read(p).unwrap()).ok()?)))
            .collect();
        let files = with("war")
            .map(|p| {
                let data: Arc<dyn AssetReader> = Arc::new(MemoryAssetReader(std::fs::read(p).unwrap().into()));
                (p.file_name().unwrap().to_string_lossy().into_owned(), data)
            })
            .collect();
        // The same choice of keys and of the extra encryption as in a game.
        let (all, label) = crate::archive::open_all(files, profiles).unwrap();
        println!("{label}; {:?}", all.errors);
        std::thread::scope(|scope| {
            for a in &all.archives {
                scope.spawn(move || {
                    let name = &a.name;
                    let (mut good, mut other, mut bad) = (0, std::collections::BTreeMap::new(), vec![]);
                    for e in &a.entries {
                        match a.read(e) {
                            Err(why) => bad.push(format!("{why:#}")),
                            Ok(d) if d.starts_with(b"S25") || d.starts_with(b"OGV") || d.starts_with(b"OggS") => {
                                if whole(&d) { good += 1 } else {
                                    bad.push(format!("{} {:08x} {} {:02x?}", e.name, e.flags, d.len(), &d[..48.min(d.len())]))
                                }
                            }
                            Ok(d) => {
                                let ext = e.name.rsplit('.').next().unwrap_or("").to_lowercase();
                                let head = String::from_utf8_lossy(&d[..4.min(d.len())]).into_owned();
                                *other.entry((ext, head)).or_insert(0) += 1;
                            }
                        }
                    }
                    println!("{name}: {} entries, {good} whole, others {:?}, {} bad: {:#?}", a.entries.len(), other.iter().take(12).collect::<Vec<_>>(), bad.len(), &bad[..bad.len().min(6)]);
                });
            }
        });
    }

    #[test]
    fn rows_must_fill_the_width() {
        let mut s25 = b"S25\0\x01\0\0\0\x0c\0\0\0".to_vec();
        for v in [5u32, 2, 0, 0, 0, 0x28, 0x28] {
            s25.extend(v.to_le_bytes());
        }
        // One run of five pixels of one colour.
        s25.extend([5, 0, 5, 0x60, 1, 2, 3, 0]);
        assert!(picture(&s25).is_some());
        let mut bad = s25.clone();
        bad[0x24] = 0x29;
        assert!(picture(&bad).is_none());
        s25[0x2a] = 4;
        assert!(picture(&s25).is_none());
    }
}
