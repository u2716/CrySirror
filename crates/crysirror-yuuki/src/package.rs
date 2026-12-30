// SPDX-License-Identifier: MPL-2.0
//! YuukiNovelRun PackageFile2, exposed as read-only ranges over the PE overlay.
use super::*;
use crysirror_core::{service::AssetReader, vfs::VfsProvider};
use crysirror_resource::{read_exact_at, subrange};

const MARK: &[u8] = b"\x0cPackageFile2";
const RECORD: usize = 264;

fn word(bytes: &[u8], pos: usize) -> u64 {
    u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()).into()
}
fn short(bytes: &[u8], pos: usize) -> usize {
    u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap()).into()
}

// Read only section metadata, not code, resources, or arbitrary tail scans.
fn directory(src: &dyn AssetReader) -> Result<Option<(u64, usize)>> {
    let len = src.len()?;
    if len < 64 {
        return Ok(None);
    }
    let mut dos = [0; 64];
    read_exact_at(src, 0, &mut dos)?;
    let pe = word(&dos, 60);
    if &dos[..2] != b"MZ" || pe < 64 || pe + 26 > len {
        return Ok(None);
    }
    let mut header = [0; 26];
    read_exact_at(src, pe, &mut header)?;
    let n = short(&header, 6);
    let opt = short(&header, 20);
    let start = pe + 24 + opt as u64;
    if &header[..4] != b"PE\0\0"
        || !(1..=96).contains(&n)
        || opt < 2
        || short(&header, 24) != 0x10b
        || start + 40 * n as u64 > len
    {
        return Ok(None);
    }
    let mut sections = vec![0; n * 40];
    read_exact_at(src, start, &mut sections)?;
    let end = sections
        .chunks_exact(40)
        .filter(|s| word(s, 16) > 0)
        .map(|s| word(s, 20) + word(s, 16))
        .max()
        .unwrap_or(0);
    if end < start + sections.len() as u64 || end + 15 > len {
        return Ok(None);
    }
    let mut tag = [0; 15];
    read_exact_at(src, end, &mut tag)?;
    if &tag[..13] != MARK {
        return Ok(None);
    }
    Ok(Some((end + 15, short(&tag, 13))))
}

pub fn recognizes_package(src: &dyn AssetReader) -> Result<bool> {
    Ok(directory(src)?.is_some())
}

pub struct Package {
    source: Arc<dyn AssetReader>,
    files: Map<(u64, u64)>,
}
impl Package {
    pub fn index(source: Arc<dyn AssetReader>) -> Result<Self> {
        let (table, count) = directory(&*source)?.context("missing Yuuki!Novel PackageFile2")?;
        let len = source.len()?;
        let start = table + (count * RECORD) as u64;
        ensure!(
            (1..=32767).contains(&count) && start <= len,
            "invalid PackageFile2 directory"
        );
        let mut data = vec![0; count * RECORD];
        read_exact_at(&*source, table, &mut data)?;
        let mut files = Map::new();
        for row in data.chunks_exact(RECORD) {
            let name = work::asset(&work::decode(&row[1..1 + row[0] as usize])?)?;
            let offset = word(row, 256);
            let size = word(row, 260);
            ensure!(
                !name.is_empty()
                    && offset <= i32::MAX as u64
                    && size <= i32::MAX as u64
                    && start + offset + size <= len,
                "invalid PackageFile2 entry {name}"
            );
            ensure!(
                files.insert(name.clone(), (start + offset, size)).is_none(),
                "duplicate PackageFile2 entry {name}"
            );
        }
        let &(at, size) = files
            .get("autorun.yne")
            .context("PackageFile2 missing autorun.yne")?;
        ensure!(
            (20..=MAX_WORK).contains(&size),
            "invalid PackageFile2 autorun.yne length"
        );
        let mut signature = [0; 20];
        read_exact_at(&*source, at, &mut signature)?;
        ensure!(
            recognizes(&signature),
            "Yuuki!Novel PackageFile2 autorun.yne is not a plain WorkFile (protected or unknown encoding)"
        );
        Ok(Self { source, files })
    }
}
impl VfsProvider for Package {
    fn kind(&self) -> &'static str {
        "yuuki-package2"
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        crysirror_resource::read_all(
            &*self.open(path)?,
            crysirror_core::limits::LARGE_ASSET_BYTES,
        )
        .map_err(|e| Error::Io(e.to_string()))
    }
    fn open(&self, path: &str) -> crysirror_core::Result<Arc<dyn AssetReader>> {
        let &(offset, size) = self
            .files
            .get(&path.to_ascii_lowercase())
            .ok_or(Error::NotFound)?;
        subrange(self.source.clone(), offset, size).map_err(|e| Error::Io(e.to_string()))
    }
    fn exists(&self, path: &str) -> bool {
        self.files.contains_key(&path.to_ascii_lowercase())
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        Ok(self.files.keys().cloned().collect())
    }
}
