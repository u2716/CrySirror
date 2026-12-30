// SPDX-License-Identifier: MPL-2.0
//! Standard audio files stored in companion volumes. A bank tag identifies
//! a cue namespace, not the container of every cue in that bank.
use super::*;
use crysirror_resource::lzss::{decompress_exact_12_4, decompress_prefix_12_4};

const ASF: &[u8; 16] = b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c";

fn standard(data: &[u8]) -> bool {
    data.starts_with(b"OggS")
        || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE"))
        || data.starts_with(ASF)
}

pub(super) fn plain_audio(
    reader: Arc<dyn AssetReader>,
    at: u64,
    orig: u64,
    comp: u64,
    cx: &DecodeContext,
) -> Result<Option<(u64, Plan)>> {
    cx.check_cancelled()?;
    let input = crysirror_resource::subrange(reader, at, comp)?;
    if orig < 4 || comp == 0 {
        return Ok(None);
    }
    let limit = cx.limits.max_entry_size;
    ensure!(
        orig <= limit && comp <= limit,
        "Cyberworks audio byte limit"
    );
    if orig == comp {
        let header = bytes(input.as_ref(), 0, orig.min(16), cx.limits.max_probe_bytes)?;
        return Ok(standard(&header).then(|| (orig, Plan::View(Arc::new(move |_| input.clone())))));
    }

    // At most 16 literals, two control bytes and one extra byte for a
    // final match. The strict prefix reader needs a complete token, so
    // allow up to 17 more *output* bytes when a match crosses byte 16.
    let head = bytes(input.as_ref(), 0, comp.min(19), cx.limits.max_probe_bytes)?;
    let size = usize::try_from(orig)?;
    let prefix = (size.min(16)..=size.min(33)).find_map(|n| decompress_prefix_12_4(&head, n).ok());
    if !prefix.is_some_and(|(header, _)| standard(&header)) {
        return Ok(None);
    }
    let plan = decode_context(move |_, _, active| {
        let data = crysirror_resource::io::read_all_checked(
            input.as_ref(),
            active
                .limits
                .max_entry_size
                .min(active.limits.max_resident_bytes),
            &|| active.check_cancelled(),
        )?;
        decompress_exact_12_4(&data, size)
    });
    Ok(Some((orig, plan)))
}

/// Bytes changed by the native cipher (tyou.exe 454130, Tngg.exe 47EFD0).
const CIPHERED: usize = 0xe1f;

/// The program holds the cipher text. The constant start of an Ogg Vorbis
/// stream gives its first characters, which locate the rest in the program.
pub(super) struct Cipher {
    programs: Vec<String>,
    key: Option<Arc<[u8]>>,
    /// Searches without a result. Unknown members do not repeat them forever.
    misses: u8,
}

fn programs(options: &serde_json::Value) -> Vec<String> {
    let names = options["programs"].as_array().into_iter().flatten();
    names
        .filter_map(|p| p.as_str().map(str::to_owned))
        .collect()
}

/// Direct3D programs keep the picture rows in the opposite order.
pub(super) fn uses_direct3d(cx: &DecodeContext) -> Result<bool> {
    let names = programs(options(cx, "cyberworks/dat")?);
    Ok(names.iter().any(|name| {
        let Ok(reader) = cx.open_sibling(name) else {
            return false;
        };
        let limit = cx.limits.max_index_size;
        length(reader.as_ref())
            .and_then(|n| bytes(reader.as_ref(), 0, n, limit))
            .is_ok_and(|p| {
                // d3d8.dll to d3d12.dll in the import table.
                p.windows(9).any(|w| {
                    w[..3].eq_ignore_ascii_case(b"d3d")
                        && w[3].is_ascii_digit()
                        && (w[4..8].eq_ignore_ascii_case(b".dll")
                            || w[4].is_ascii_digit() && w[5..].eq_ignore_ascii_case(b".dll"))
                })
            })
    }))
}

impl Cipher {
    pub fn new(options: &serde_json::Value) -> Self {
        Self {
            programs: programs(options),
            key: None,
            misses: 0,
        }
    }

    fn find(&self, cx: &DecodeContext, header: &[u8]) -> Option<Arc<[u8]>> {
        // Version, first-page flag and granule position.
        let mut known: [u8; 10] = header.get(4..14)?.try_into().ok()?;
        known[1] ^= 2;
        self.programs.iter().find_map(|name| {
            let reader = cx.open_sibling(name).ok()?;
            let limit = cx.limits.max_index_size;
            let program = bytes(reader.as_ref(), 0, length(reader.as_ref()).ok()?, limit).ok()?;
            let starts = (0..program.len().checked_sub(known.len())?)
                .filter(|&at| program[at..].starts_with(&known));
            starts.into_iter().find_map(|at| {
                let text = &program[at..];
                // The terminating zero is part of the cycle.
                let end = text.iter().take(4096).position(|&b| b == 0)?;
                (end > 0 && opens(header, &text[..=end])).then(|| Arc::from(&text[..=end]))
            })
        })
    }

    /// `prefix` bytes precede the stream. In the music bank these are the
    /// first and last frame of the loop and a buffer size.
    pub fn member(
        &mut self,
        volume: Arc<dyn AssetReader>,
        entry: &crate::CyberworksPathEntry,
        prefix: usize,
        cx: &DecodeContext,
    ) -> Result<Option<(u64, Plan, Vec<u8>)>> {
        let size = entry.size;
        if size != entry.stored_size || size < 58 || size > cx.limits.max_entry_size {
            return Ok(None);
        }
        // The directory size leaves out the prefix.
        let Some(left) = length(volume.as_ref())?.checked_sub(entry.offset) else {
            return Ok(None);
        };
        let size = (size + prefix as u64).min(left);
        if size < (prefix + 58) as u64 {
            return Ok(None);
        }
        let input = crysirror_resource::subrange(volume, entry.offset, size)?;
        let mut header = bytes(input.as_ref(), 0, (prefix + 58) as u64, cx.limits.max_probe_bytes)?;
        let page = header.split_off(prefix);
        let start = prefix as u64;
        if standard(&page) {
            let view = crysirror_resource::subrange(input, start, size - start)?;
            return Ok(Some((
                size - start,
                Plan::View(Arc::new(move |_| view.clone())),
                header,
            )));
        }
        // The first four bytes are a tag that differs between titles.
        if self.key.is_none() && self.misses < 8 {
            self.key = self.find(cx, &page);
            self.misses += u8::from(self.key.is_none());
        }
        let Some(key) = self.key.clone().filter(|key| opens(&page, key)) else {
            return Ok(None);
        };
        let plan = decode_context(move |_, _, active| {
            let mut data = bytes(
                input.as_ref(),
                start,
                size - start,
                active.limits.max_entry_size,
            )?;
            decipher(&mut data, &key);
            Ok(data)
        });
        Ok(Some((size - start, plan, header)))
    }
}

/// Whether the key turns this start of a member into a Vorbis stream.
fn opens(header: &[u8], key: &[u8]) -> bool {
    let mut data = header.to_vec();
    decipher(&mut data, key);
    data.get(26..28) == Some(&[1, 30]) && data.get(28..35) == Some(b"\x01vorbis".as_slice())
}

fn decipher(data: &mut [u8], key: &[u8]) {
    let cycle = key.iter().chain(key[1..].iter().cycle());
    for (byte, k) in data.iter_mut().take(CIPHERED).skip(4).zip(cycle) {
        *byte ^= k;
    }
    data[..4].copy_from_slice(b"OggS");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{service::MemoryAssetReader, state::ClientId};

    fn source(data: &[u8]) -> Arc<dyn AssetReader> {
        Arc::new(MemoryAssetReader(Arc::from(data)))
    }

    #[test]
    fn standard_members_are_bounded_volume_views() -> Result<()> {
        let cx = DecodeContext::new(ClientId(1));
        for audio in [b"OggS\0test".as_slice(), b"RIFF\x04\0\0\0WAVE", ASF] {
            let volume = [b"x".as_slice(), audio, b"tail"].concat();
            let n = audio.len() as u64;
            let (size, Plan::View(view)) = plain_audio(source(&volume), 1, n, n, &cx)?.unwrap()
            else {
                bail!("expected a direct view");
            };
            assert_eq!(size, n);
            assert_eq!(
                crysirror_resource::read_all(view(source(&[])).as_ref(), n)?,
                audio
            );
        }
        Ok(())
    }

    #[test]
    fn compressed_probe_allows_a_match_crossing_the_header() -> Result<()> {
        let cx = DecodeContext::new(ClientId(1));
        // Twelve literal bytes, followed by twelve zeroes from the initial dictionary.
        let packed = b"\xffRIFF\x10\0\0\0\x0fWAVE\0\x09";
        let mut expected = b"RIFF\x10\0\0\0WAVE".to_vec();
        expected.extend([0; 12]);
        for extra in [b"".as_slice(), b"x"] {
            let data = [packed.as_slice(), extra].concat();
            let (size, Plan::Decode(decode)) =
                plain_audio(source(&data), 0, 24, data.len() as u64, &cx)?.unwrap()
            else {
                bail!("expected a delayed decode");
            };
            let entry = ArchiveEntry {
                id: 0,
                path: "0.dat".into(),
                size,
                stored_size: 0,
                metadata: serde_json::Value::Null,
            };
            let result = decode(&[], &entry, &cx);
            if extra.is_empty() {
                assert_eq!(result?, expected);
            } else {
                assert!(result.is_err());
            }
        }
        Ok(())
    }

    struct Program(Vec<u8>);
    impl crysirror_resource::DependencyResolver for Program {
        fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
            ensure!(path == "game.exe", "unexpected file {path}");
            Ok(source(&self.0))
        }
    }

    #[test]
    fn the_cipher_text_comes_from_the_program() -> Result<()> {
        let mut plain = b"OggS\0\x02\0\0\0\0\0\0\0\0abcd\0\0\0\0efgh\x01\x1e\x01vorbis".to_vec();
        plain.extend((0..5000u32).map(|n| (n * 7) as u8));
        let key = b"0123456789 self-authored text\0";
        let mut stored = plain.clone();
        decipher(&mut stored, key);
        stored[..4].copy_from_slice(b"Tink");
        assert_eq!(stored[CIPHERED..], plain[CIPHERED..]);
        let mut volume = [5u32, 90, 1].map(u32::to_le_bytes).concat();
        volume.extend(&stored);
        // An earlier string shares the known characters.
        let program = [b"MZ0123456789 decoy\0".as_slice(), key, b"tail"].concat();
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some("Arc03.dat".into());
        cx.resolver = Some(Arc::new(Program(program)));
        let entry = |offset, size| crate::CyberworksPathEntry {
            width: 22,
            file_id: 3,
            kind: *b"u0",
            volume: 0,
            offset,
            size,
            stored_size: size,
        };
        let options = serde_json::json!({"programs":["missing.exe", "game.exe"]});
        for (offset, prefix) in [(0, 12), (12, 0)] {
            let mut cipher = Cipher::new(&options);
            let row = entry(offset, plain.len() as u64);
            let (size, Plan::Decode(run), header) =
                cipher.member(source(&volume), &row, prefix, &cx)?.unwrap()
            else {
                bail!("expected a decoder");
            };
            assert_eq!((size, header.len()), (plain.len() as u64, prefix));
            let member = ArchiveEntry {
                id: 0,
                path: "3.dat".into(),
                size,
                stored_size: 0,
                metadata: serde_json::Value::Null,
            };
            assert_eq!(run(&[], &member, &cx)?, plain);
        }
        let mut cipher = Cipher::new(&serde_json::Value::Null);
        let row = entry(12, plain.len() as u64);
        assert!(cipher.member(source(&volume), &row, 0, &cx)?.is_none());
        Ok(())
    }

    #[test]
    fn rejects_unknown_formats_and_invalid_ranges() -> Result<()> {
        let mut cx = DecodeContext::new(ClientId(1));
        let input = source(b"RIFF\x04\0\0\0AVI OggS");
        assert!(plain_audio(input.clone(), 0, 12, 12, &cx)?.is_none());
        assert!(plain_audio(input.clone(), 0, 3, 3, &cx)?.is_none());
        assert!(plain_audio(input.clone(), u64::MAX, 4, 4, &cx).is_err());
        cx.limits.max_entry_size = 32;
        assert!(plain_audio(input, 0, 33, 12, &cx).is_err());
        Ok(())
    }
}
