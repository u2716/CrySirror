// SPDX-License-Identifier: MPL-2.0
//! Whale `script.dat` and `arcN.dat`. The directory keeps the CRC-64 of a path
//! and never the path itself, so files are found by asking for their name.
//! Data is veiled with that same name. Scripts are deflated and locked with
//! the CRC of the program's title, of which one word matters; it follows from
//! the header every deflated script begins with.
// Layout reference: GARbro ArcFormats/NonColor/ArcDAT.cs, (C) 2016 morkt (MIT).
use crate::common::*;
use anyhow::{Context, Result, ensure};
use crysirror_core::service::{AssetReader, MemoryAssetReader};
use crysirror_resource::{
    Archive, ArchiveEntry, ArchiveFormat, DecodeContext, Probe, read_all, read_exact_at, subrange,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const COUNT: u32 = 0x26AC_A46E;
/// Newer archives begin with a signature and lock the offsets once more.
const SIGNED: &[u8] = b"ACV1";
const SIGNED_KEY: u32 = 0x8B6A_4E5F;
const ROW: u64 = 21;

const VEILED: u8 = 1;
const SCRIPT: u8 = 2;

pub(crate) struct Whale;

const fn table() -> [u64; 256] {
    let mut table = [0; 256];
    let mut n = 0;
    while n < 256 {
        let (mut value, mut bit) = ((n as u64) << 56, 0);
        while bit < 8 {
            value = if value >> 63 != 0 { value << 1 ^ 0x42f0_e1eb_a9ea_3693 } else { value << 1 };
            bit += 1;
        }
        table[n] = value;
        n += 1;
    }
    table
}
static CRC: [u64; 256] = table();

/// What a file is known by: the check sum of its path in CP932.
pub fn whale_hash(name: &[u8]) -> u64 {
    crc64(name)
}

fn crc64(name: &[u8]) -> u64 {
    !name.iter().fold(!0, |crc, b| crc << 8 ^ CRC[usize::from((crc >> 56) as u8 ^ b)])
}

/// Entries, where their rows begin and what locks the offsets.
fn header(source: &dyn AssetReader) -> Result<(u32, u64, u32)> {
    let mut head = [0; 8];
    read_exact_at(source, 0, &mut head[..4])?;
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap_or_default());
    let (count, at, key) = if head.starts_with(SIGNED) {
        read_exact_at(source, 4, &mut head[4..])?;
        (u32::from_le_bytes(head[4..].try_into()?) ^ SIGNED_KEY, 8, SIGNED_KEY)
    } else {
        (word(0) ^ COUNT, 4, 0)
    };
    ensure!(u64::from(count) * ROW + at <= length(source)?, "Whale directory is outside of the file");
    Ok((count, at, key))
}

#[derive(Clone, Copy)]
struct Row {
    hash: u64,
    kind: u8,
    offset: u32,
    stored: u32,
}

impl Row {
    fn word(&self) -> u32 {
        self.hash as u32
    }
}

struct Files {
    source: Arc<dyn AssetReader>,
    entries: Vec<ArchiveEntry>,
    rows: Vec<Row>,
    ids: HashMap<u64, u32>,
    /// Names that were asked for and are there.
    names: Mutex<HashMap<u32, Arc<[u8]>>>,
    key: u32,
}

fn unlock(bytes: &mut [u8], key: u32) {
    for word in bytes.chunks_exact_mut(4) {
        let key = key.to_le_bytes();
        word.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
    }
}

fn script(source: &dyn AssetReader, row: &Row, key: u32) -> Result<Vec<u8>> {
    let mut stored = bytes(source, row.offset.into(), row.stored.into(), 16 << 20)?;
    unlock(&mut stored, key ^ row.word());
    crate::files::inflate(&stored, 16 << 20)
}

/// The word scripts are locked with. The deflate header gives one half of it,
/// and the other is the one that makes a script whole.
fn recover(source: &dyn AssetReader, rows: &[Row]) -> Result<u32> {
    let mut scripts: Vec<_> = rows.iter().filter(|row| row.kind & SCRIPT != 0 && row.stored >= 16).collect();
    scripts.sort_by_key(|row| row.stored);
    let (Some(first), Some(last)) = (scripts.first(), scripts.get(1).or(scripts.first())) else { return Ok(0) };
    let mut stored = [0; 4];
    read_exact_at(source, first.offset.into(), &mut stored)?;
    let head = u32::from_le_bytes(stored) ^ first.word();
    let whole = bytes(source, first.offset.into(), first.stored.into(), 16 << 20)?;
    for level in [0x9c78u32, 0xda78, 0x0178, 0x5e78] {
        for half in 0..=0xffffu32 {
            let key = (head ^ level) & 0xffff | half << 16;
            let mut stored = whole.clone();
            unlock(&mut stored, key ^ first.word());
            // Neither reserved block kinds nor preset dictionaries occur.
            if stored[2] & 6 == 6 {
                continue;
            }
            if crate::files::inflate(&stored, 16 << 20).is_ok() && script(source, last, key).is_ok() {
                return Ok(key);
            }
        }
    }
    anyhow::bail!("the key of the Whale scripts was not found")
}

impl ArchiveFormat for Whale {
    fn id(&self) -> &'static str {
        "whale/dat"
    }
    fn probe(&self, source: &dyn AssetReader) -> Result<Probe> {
        let mut head = [0; 4];
        let signed = length(source)? >= 8 && read_exact_at(source, 0, &mut head).is_ok() && head == SIGNED;
        Ok(if signed && header(source).is_ok() { Probe::YES } else { Probe::NO })
    }
    fn open(&self, source: Arc<dyn AssetReader>, context: &DecodeContext) -> Result<Box<dyn Archive>> {
        let (count, at, lock) = header(source.as_ref())?;
        limits(context, count as usize)?;
        let table = bytes(source.as_ref(), at, u64::from(count) * ROW, context.limits.max_index_size)?;
        let total = length(source.as_ref())?;
        let mut cursor = Cursor::new(&table);
        let (mut rows, mut entries) = (Vec::with_capacity(count as usize), Vec::with_capacity(count as usize));
        let mut ids = HashMap::with_capacity(count as usize);
        for id in 0..count {
            let hash = cursor.le64()?;
            let kind = cursor.u8()? ^ hash as u8;
            ensure!(kind < 8, "unknown Whale entry kind {kind}");
            let mut word = || anyhow::Ok(cursor.le32()? ^ hash as u32);
            let row = Row { hash, kind, offset: word()? ^ lock, stored: word()? };
            word()?;
            // A name still changes the last byte of these numbers.
            let slack = if kind & SCRIPT != 0 { 0 } else { 255 };
            ensure!(u64::from(row.offset & !slack) + u64::from(row.stored & !slack) <= total, "Whale entry range");
            let path = if kind & SCRIPT != 0 { format!("_script/{id:05}-{hash:016x}.txt") } else { format!("_data/{hash:016x}") };
            entries.push(ArchiveEntry {
                id,
                path,
                size: row.stored.into(),
                stored_size: row.stored.into(),
                metadata: serde_json::Value::Null,
            });
            ids.insert(hash, id);
            rows.push(row);
        }
        let key = recover(source.as_ref(), &rows)?;
        // The directory does not tell how long a script is.
        for (row, entry) in rows.iter().zip(&mut entries).filter(|(row, _)| row.kind & SCRIPT != 0) {
            entry.size = script(source.as_ref(), row, key)?.len() as u64;
        }
        Ok(Box::new(Files { source, entries, rows, ids, names: Mutex::default(), key }))
    }
}

impl Archive for Files {
    fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }
    fn entry_metadata(&self, id: u32) -> serde_json::Value {
        let Some(row) = self.rows.get(id as usize) else { return serde_json::Value::Null };
        serde_json::json!({"format": "whale/dat", "hash": format!("{:016x}", row.hash), "native_type": row.kind})
    }
    fn resolve(&self, path: &str) -> Option<u32> {
        let (name, _, bad) = encoding_rs::SHIFT_JIS.encode(path);
        if bad || name.is_empty() {
            return None;
        }
        let id = *self.ids.get(&crc64(&name))?;
        self.names.lock().ok()?.entry(id).or_insert_with(|| name.into());
        Some(id)
    }
    fn open(&self, id: u32, context: &DecodeContext) -> Result<Arc<dyn AssetReader>> {
        let mut row = *self.rows.get(id as usize).context("Whale entry id")?;
        if row.kind & SCRIPT != 0 {
            return Ok(Arc::new(MemoryAssetReader(script(self.source.as_ref(), &row, self.key)?.into())));
        }
        let names = self.names.lock().map_err(|_| anyhow::anyhow!("Whale names"))?;
        let name = names.get(&id).context("a Whale file can only be read under its name")?.clone();
        drop(names);
        let part = |shift: usize| u32::from(name[name.len() >> shift]);
        ensure!(name.len() > 1, "Whale file name");
        (row.offset, row.stored) = (row.offset ^ part(1), row.stored ^ part(2));
        let data = subrange(self.source.clone(), row.offset.into(), row.stored.into())?;
        if row.kind & VEILED == 0 {
            return Ok(data);
        }
        let block = u64::from(row.stored) / name.len() as u64;
        Ok(Arc::new(Veiled { data, name, block }))
    }
}

/// As many blocks as the name has bytes, each changed by one of them. The
/// last block and the rest stay as they are.
struct Veiled {
    data: Arc<dyn AssetReader>,
    name: Arc<[u8]>,
    block: u64,
}

impl AssetReader for Veiled {
    fn len(&self) -> crysirror_core::Result<u64> {
        self.data.len()
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let count = self.data.read_at(offset, out)?;
        let last = self.name.len() - 1;
        for (at, b) in out[..count].iter_mut().enumerate().take_while(|_| self.block > 0) {
            let n = ((offset + at as u64) / self.block) as usize;
            if n >= last {
                break;
            }
            *b ^= self.name[n];
        }
        Ok(count)
    }
}

/// All scripts of a `script.dat`, for telling what a game is.
pub fn whale_scripts(source: Arc<dyn AssetReader>, context: &DecodeContext) -> Result<Vec<Vec<u8>>> {
    let files = Whale.open(source, context)?;
    let scripts = files.entries().iter().filter(|entry| entry.path.starts_with("_script/"));
    scripts.map(|entry| read_all(files.open(entry.id, context)?.as_ref(), entry.size)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::state::ClientId;
    use std::io::Write;

    fn archive(signed: bool, files: &[(&str, u8, &[u8])], title: u64) -> Vec<u8> {
        let (count, lock) = if signed { (SIGNED_KEY, SIGNED_KEY) } else { (COUNT, 0) };
        let mut out = if signed { SIGNED.to_vec() } else { vec![] };
        out.extend((count ^ files.len() as u32).to_le_bytes());
        let mut at = out.len() as u32 + files.len() as u32 * ROW as u32;
        let mut data = vec![];
        for (path, kind, plain) in files {
            let (name, hash) = (path.as_bytes(), crc64(path.as_bytes()));
            let mut stored = plain.to_vec();
            let mut parts = [0; 3];
            if kind & SCRIPT != 0 {
                let mut deflate = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
                deflate.write_all(plain).unwrap();
                stored = deflate.finish().unwrap();
                unlock(&mut stored, (title ^ hash) as u32);
            } else {
                parts = [1, 2, 3].map(|n| u32::from(name[name.len() >> n]));
                let block = stored.len() / name.len();
                (0..block * (name.len() - 1)).for_each(|n| stored[n] ^= name[n / block]);
            }
            out.extend(hash.to_le_bytes());
            out.push(kind ^ hash as u8);
            for (number, part) in [at ^ lock, stored.len() as u32, 77].into_iter().zip(parts) {
                out.extend((number ^ part ^ hash as u32).to_le_bytes());
            }
            at += stored.len() as u32;
            data.extend(stored);
        }
        out.extend(data);
        out
    }

    #[test]
    fn names_find_files_and_scripts_give_their_key() {
        let picture: Vec<u8> = (0..200).collect();
        let long = "*label\r\nsp 1,\"bg/a.tlg\"\r\n".repeat(40);
        let files: [(&str, u8, &[u8]); 3] =
            [("bg/a.tlg", 1, &picture), ("script/0.txt", 2, b"screen 960,540:end\r\n"), ("script/1.txt", 6, long.as_bytes())];
        let context = DecodeContext::new(ClientId(1));
        for signed in [false, true] {
            let bytes = archive(signed, &files, crc64(b"title"));
            let source: Arc<dyn AssetReader> = Arc::new(MemoryAssetReader(bytes.into()));
            let found = Whale.open(source.clone(), &context).unwrap();
            assert!(found.resolve("bg/b.tlg").is_none());
            assert!(found.open(0, &context).is_err(), "a veiled file has no name yet");
            for (path, _, plain) in files {
                let id = found.resolve(path).unwrap();
                assert_eq!(read_all(found.open(id, &context).unwrap().as_ref(), 4096).unwrap(), plain);
            }
            let mut middle = [0; 7];
            read_exact_at(found.open(0, &context).unwrap().as_ref(), 45, &mut middle).unwrap();
            assert_eq!(middle, picture[45..52]);
            assert_eq!(whale_scripts(source, &context).unwrap().len(), 2);
        }
    }
}
