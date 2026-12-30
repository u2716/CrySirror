// SPDX-License-Identifier: MPL-2.0 AND MIT
//! WARC archives, versions 1.0 to 1.7, and the lookup of their files by the
//! names that the scripts use. The formats are from GARbro (ArcWARC.cs),
//! Copyright (C) 2015-2017 morkt, by way of OpenShiina 0.6.0 and shiinario_rs.

mod compression;
mod crypt;
mod extra_crypt;
pub mod profile;
mod program;
mod range;
pub mod recovery;
mod verify;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use crysirror_core::service::AssetReader;

use crate::vm::sjis;
use extra_crypt::ExtraCrypt;
use profile::Profile;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub unpacked_size: u32,
    pub flags: u32,
}

pub struct Archive {
    /// File name of the archive.
    pub name: String,
    pub version: u16,
    pub entries: Vec<Entry>,
    reader: Arc<dyn AssetReader>,
    profile: Arc<Profile>,
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn read(reader: &dyn AssetReader, offset: u64, length: usize) -> Result<Vec<u8>> {
    let mut data = vec![0; length];
    let mut done = 0;
    while done < length {
        match reader.read_at(offset + done as u64, &mut data[done..])? {
            0 => bail!("the file ends early"),
            n => done += n,
        }
    }
    Ok(data)
}

/// 100 for "WARC 1.0" and so on.
pub fn version(reader: &dyn AssetReader) -> Result<u16> {
    let head = read(reader, 0, 12)?;
    ensure!(head.starts_with(b"WARC 1.") && (b'0'..=b'7').contains(&head[7]), "not a WARC archive");
    Ok(100 + u16::from(head[7] - b'0') * 10)
}

impl Archive {
    pub fn open(name: &str, reader: Arc<dyn AssetReader>, profile: Arc<Profile>) -> Result<Self> {
        let version = version(&*reader)?;
        let profile = if version <= 110 { Arc::new(Profile::keyless()) } else { profile };
        let length = reader.len()?;
        let offset = u32le(&read(&*reader, 8, 4)?) ^ if version == 100 { 0 } else { 0xf182_ad82 };
        ensure!(offset >= 12 && u64::from(offset) < length, "index position");
        let largest = if version == 100 { 0xc000 } else { profile.max_index(version) };
        let present = (length - u64::from(offset)).min(largest as u64) as usize;
        let mut index = read(&*reader, offset.into(), present)?;
        if version == 100 {
            for (i, b) in index.iter_mut().enumerate() {
                *b ^= [0xfe, 0xe5][i & 1];
            }
        } else {
            // The size takes part in the encryption.
            index.resize(largest, 0);
            crypt::decrypt_index(&profile, version, offset, &mut index)?;
            index.truncate(present);
            if version >= 170 {
                ensure!(present > 8, "index is cut short");
                index = compression::zlib(&index[8..], largest).context("unpacking the index")?;
            } else if version >= 120 {
                index = range::decode(&index, largest).context("unpacking the index")?;
            }
        }
        let name_size = profile.entry_name_size;
        let mut entries = Vec::new();
        let mut names = HashSet::new();
        for record in index.chunks_exact(name_size + if version == 100 { 8 } else { 24 }) {
            let (label, rest) = record.split_at(name_size);
            let end = label.iter().position(|b| *b == 0).unwrap_or(name_size);
            let (offset, size) = (u32le(rest), u32le(&rest[4..]));
            let inside = u64::from(offset) + u64::from(size) <= length;
            if version == 100 {
                // Bytes after the last record are not records.
                if end == 0 || !inside {
                    continue;
                }
            } else {
                ensure!(inside, "an entry lies outside of the archive");
            }
            let entry = Entry {
                name: sjis(&label[..end]),
                offset,
                size,
                unpacked_size: if version == 100 { size } else { u32le(&rest[8..]) },
                flags: if version == 100 { 0 } else { u32le(&rest[20..]) },
            };
            if end != 0
                && (version == 100 || label[0] < 0x80)
                && names.insert(entry.name.to_lowercase())
            {
                entries.push(entry);
            }
        }
        ensure!(!entries.is_empty(), "the index is empty");
        Ok(Self { name: name.into(), version, entries, reader, profile })
    }

    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>> {
        self.unpack(entry).with_context(|| format!("{}: {}", self.name, entry.name))
    }

    fn unpack(&self, entry: &Entry) -> Result<Vec<u8>> {
        ensure!(entry.size as usize <= compression::MAX_OUTPUT, "entry size");
        let mut data = read(&*self.reader, entry.offset.into(), entry.size as usize)?;
        if data.len() <= 8 {
            return Ok(data);
        }
        let size = u32le(&data[4..]);
        if self.version == 100 {
            return if data.starts_with(b"Ylz") {
                compression::ylz16(&data[8..], size as usize)
            } else {
                Ok(data)
            };
        }
        let keyed = self.version > 110;
        let mut method = u32le(&data);
        if keyed {
            method ^= (size ^ 0x0082_ad82) & 0xff_ffff;
            let body = &mut data[8..];
            if entry.flags & 0x8000_0000 != 0 {
                crypt::decrypt(&self.profile, self.version, body)?;
            }
            if let Some(extra) = &self.profile.extra {
                extra.decrypt(body, false)?;
            }
            if entry.flags & 0x2000_0000 != 0 {
                crypt::decrypt2(&self.profile, body)?;
            }
        }
        if !matches!(method & 0xff_ffff, 0x31_4859 | 0x4b_5059 | 0x5a_4c59) {
            return Ok(data);
        }
        let mut data = compression::unpack(method, &mut data, size as usize)?;
        if keyed {
            if entry.flags & 0x4000_0000 != 0 {
                crypt::decrypt2(&self.profile, &mut data)?;
            }
            if let Some(extra) = &self.profile.extra {
                extra.decrypt(&mut data, true)?;
            }
        }
        Ok(data)
    }
}

/// Every archive of a game.
pub struct Archives {
    pub archives: Vec<Archive>,
    by_stem: HashMap<String, Vec<(usize, usize)>>,
    /// Archives that did not open.
    pub errors: Vec<String>,
}

fn split(path: &str) -> (String, String) {
    let path = path.trim();
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase();
    match name.rfind('.') {
        Some(dot) => (name[..dot].into(), name[dot + 1..].into()),
        None => (name, String::new()),
    }
}

impl Archives {
    pub fn new(archives: Vec<Archive>, errors: Vec<String>) -> Self {
        let mut by_stem = HashMap::<_, Vec<_>>::new();
        for (a, archive) in archives.iter().enumerate() {
            for (e, entry) in archive.entries.iter().enumerate() {
                by_stem.entry(split(&entry.name).0).or_default().push((a, e));
            }
        }
        Self { archives, by_stem, errors }
    }

    /// The directory of a script path only picks the archive, and the stored
    /// extension may be another, so files are found by their stem.
    pub fn find(&self, path: &str) -> Option<(&Archive, &Entry)> {
        let (stem, extension) = split(path);
        let found = self.by_stem.get(&stem)?;
        let entry = |&(a, e): &(usize, usize)| (&self.archives[a], &self.archives[a].entries[e]);
        found
            .iter()
            .map(entry)
            .find(|(_, e)| split(&e.name).1 == extension)
            .or_else(|| found.first().map(entry))
    }

    /// A member of one archive, which must have the extension if one is given.
    pub fn member(&self, archive: &str, path: &str) -> Option<&Entry> {
        let (stem, extension) = split(path);
        self.by_stem.get(&stem)?.iter().find_map(|&(a, e)| {
            let (archive_, entry) = (&self.archives[a], &self.archives[a].entries[e]);
            (archive_.name.eq_ignore_ascii_case(archive.trim())
                && (extension.is_empty() || split(&entry.name).1 == extension))
                .then_some(entry)
        })
    }
}

/// Open the archives of a game with the first profile that decodes them.
/// `profiles` are in order of preference, each with a name for messages.
pub fn open_all(
    files: Vec<(String, Arc<dyn AssetReader>)>,
    profiles: Vec<(String, Profile)>,
) -> Result<(Archives, String)> {
    let keyed = files.iter().filter(|(_, r)| version(&**r).is_ok_and(|v| v > 110)).count();
    let open = |profile: &Arc<Profile>| {
        let (mut archives, mut errors) = (vec![], vec![]);
        for (name, reader) in &files {
            match Archive::open(name, reader.clone(), profile.clone()) {
                Ok(archive) => archives.push(archive),
                Err(e) => errors.push(format!("{name}: {e:#}")),
            }
        }
        (archives, errors)
    };
    if keyed == 0 {
        let (archives, errors) = open(&Arc::new(Profile::keyless()));
        ensure!(!archives.is_empty(), "no archive could be opened: {}", errors.join("; "));
        return Ok((Archives::new(archives, errors), "no keys".into()));
    }
    ensure!(
        !profiles.is_empty(),
        "the archives are encrypted, and no key was found in a program of the game or in {}",
        profile::SCHEME_FILE
    );
    let mut why = Vec::new();
    for (label, profile) in profiles {
        for name_size in [profile.entry_name_size, 48 - profile.entry_name_size] {
            let mut profile = Profile { entry_name_size: name_size, ..profile.clone() };
            let (archives, errors) = open(&Arc::new(profile.clone()));
            if !archives.iter().any(|a| a.version > 110) {
                why.push(format!("{label}: {}", errors.first().map_or("", String::as_str)));
                continue;
            }
            let samples = verify::Samples::pick(&archives);
            if samples.pass(&archives) {
                return Ok((Archives::new(archives, errors), label));
            }
            // Some games have one more encryption, whose code is not read
            // from the program. Those without keys can be told by trial.
            if profile.extra.is_none() {
                for kind in ExtraCrypt::KEYLESS {
                    profile.extra = Some(ExtraCrypt::new(kind, 0, vec![])?);
                    let (archives, errors) = open(&Arc::new(profile.clone()));
                    if samples.pass(&archives) {
                        return Ok((Archives::new(archives, errors), format!("{label}, {kind:?}")));
                    }
                }
            }
            why.push(format!("{label}: the index opens, but files do not decode"));
            break;
        }
    }
    bail!("no key decodes the archives: {}", why.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::MemoryAssetReader;

    fn reader(data: Vec<u8>) -> Arc<dyn AssetReader> {
        Arc::new(MemoryAssetReader(data.into()))
    }

    #[test]
    fn range_coded_archives() {
        let files: [(u16, &[u8]); 5] = [
            (120, include_bytes!("../../tests/fixtures/warc120.war")),
            (130, include_bytes!("../../tests/fixtures/warc130.war")),
            (140, include_bytes!("../../tests/fixtures/warc140.war")),
            (150, include_bytes!("../../tests/fixtures/warc150.war")),
            (160, include_bytes!("../../tests/fixtures/warc160.war")),
        ];
        for (version, data) in files {
            let profile = Arc::new(Profile::pattern(2360));
            let a = Archive::open("a.war", reader(data.to_vec()), profile).unwrap();
            assert_eq!((a.version, a.entries.len()), (version, 1));
            assert_eq!(a.entries[0].name, "fixture.txt");
            assert_eq!(a.read(&a.entries[0]).unwrap(), b"synthetic archive payload!!\n");
        }
    }

    fn keyless(minor: u8, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut file = vec![b'W', b'A', b'R', b'C', b' ', b'1', b'.', b'0' + minor, 0, 0, 0, 0];
        let mut index = Vec::new();
        for (name, data) in entries {
            let mut record = vec![0; if minor == 0 { 24 } else { 40 }];
            record[..name.len()].copy_from_slice(name.as_bytes());
            record[16..20].copy_from_slice(&(file.len() as u32).to_le_bytes());
            record[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
            index.extend(record);
            file.extend_from_slice(data);
        }
        let offset = file.len() as u32;
        let key = if minor == 0 { [0xfe, 0xe5, 0xfe, 0xe5] } else { offset.to_le_bytes() };
        index.iter_mut().enumerate().for_each(|(i, b)| *b ^= key[i & 3]);
        file.extend(index);
        let stored = offset ^ if minor == 0 { 0 } else { 0xf182_ad82 };
        file[8..12].copy_from_slice(&stored.to_le_bytes());
        file
    }

    #[test]
    fn archives_without_keys_and_lookup() {
        for minor in [0, 1] {
            let one = keyless(minor, &[("BGM16.OGV", b"music file"), ("X.S25", b"first file")]);
            let two = keyless(minor, &[("x.txt", b"other file")]);
            let files = vec![("a_M.WAR".into(), reader(one)), ("b_D.WAR".into(), reader(two))];
            let (all, _) = open_all(files, vec![]).unwrap();
            let get = |path| all.find(path).map(|(a, e)| a.read(e).unwrap());
            assert_eq!(get("m\\bgm16.ogg").unwrap(), b"music file");
            assert_eq!(get("s/X.TXT").unwrap(), b"other file");
            assert_eq!(get("x").unwrap(), b"first file");
            assert!(get("y.s25").is_none());
            assert!(all.member("B_d.war", "x.txt").is_some());
            assert!(all.member("a_M.WAR", "x.txt").is_none());
        }
    }

    #[test]
    fn encrypted_archives_need_a_working_key() {
        let file = || vec![("a.war".into(), reader(include_bytes!("../../tests/fixtures/warc150.war").to_vec()))];
        assert!(open_all(file(), vec![]).err().unwrap().to_string().contains("encrypted"));
        let wrong = Profile { key: vec![1; 64], ..Profile::pattern(2360) };
        let right = Profile::pattern(2360);
        let (all, label) =
            open_all(file(), vec![("wrong".into(), wrong.clone()), ("right".into(), right)]).unwrap();
        assert_eq!((all.archives.len(), label.as_str()), (1, "right"));
        assert!(open_all(file(), vec![("wrong".into(), wrong)]).is_err());
    }
}
