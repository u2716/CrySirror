// SPDX-License-Identifier: MPL-2.0
//! Host-only incremental cache for the x64 guest. Cranelift keys the IR,
//! ISA and compiler settings. Store relocatable stencils, never executable
//! mappings or a snapshot of the guest address space.
use cranelift_jit::CacheKvStore;
use ring::{digest, hmac};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

// One append-only pack per GameAssembly image, not a file per guest block.
// Bound both the disk use and the untrusted lengths used to build the index.
const RECORD_MAX: usize = 1 << 20;
const PACK_MAX: u64 = 256 << 20;
const ENTRY_MAX: usize = 512 * 1024;
const HEADER: usize = 4 + 32 + 4; // packed length, tag, key count

fn root() -> Option<PathBuf> {
    let path = match std::env::var_os("CRYSIRROR_GUEST_CACHE") {
        Some(v) if v == "0" => return None,
        Some(v) if v != "1" => PathBuf::from(v),
        _ => {
            #[cfg(target_os = "macos")]
            let base = std::env::home_dir()?.join("Library/Caches");
            #[cfg(target_os = "linux")]
            let base = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(std::env::home_dir()?.join(".cache")))?;
            base.join("CrySirror/guest-x64-v4")
        }
    };
    path.is_absolute().then_some(path)
}

fn private(m: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
        || !(m.is_dir() || m.is_file() && m.nlink() == 1)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    opts
}

fn secret(root: &Path) -> io::Result<[u8; 32]> {
    let path = root.join("local.key");
    let mut bytes = [0; 32];
    match options().write(true).create_new(true).open(&path) {
        Ok(mut f) => {
            getrandom::fill(&mut bytes).map_err(|_| io::Error::other("guest cache key"))?;
            f.write_all(&bytes)?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let f = options().open(path)?;
            let m = f.metadata()?;
            private(&m)?;
            if m.len() != 32 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            f.read_exact_at(&mut bytes, 0)?;
        }
        Err(e) => return Err(e),
    }
    Ok(bytes)
}

// v4 packs contain independently authenticated groups. Read the small key
// tables at open, then verify an entire group before decoding any stencils.
// Layout: packed length, HMAC(count || keys || packed), count, keys,
// LZ4(size-prefixed sequence of [length, stencil] pairs).
const BATCH_BYTES: usize = 64 << 10;
const BATCH_COUNT: usize = 128;
const PACKED_MAX: usize = 4 + lz4_flex::block::get_maximum_output_size(RECORD_MAX + 4);
const RECENT: usize = 8;
type Key = [u8; 32];

#[derive(Default)]
struct Batch {
    keys: Vec<Key>,
    raw: Vec<u8>,
}

impl Batch {
    fn push(&mut self, key: Key, value: &[u8]) {
        self.keys.push(key);
        self.raw
            .extend_from_slice(&(value.len() as u32).to_le_bytes());
        self.raw.extend_from_slice(value);
    }

    fn append(&self, f: &mut impl Write, mac: &hmac::Key, size: &mut u64) -> io::Result<bool> {
        let packed = lz4_flex::block::compress_prepend_size(&self.raw);
        let keys = self.keys.as_flattened();
        let end = *size + (HEADER + keys.len() + packed.len()) as u64;
        if end > PACK_MAX {
            return Ok(false);
        }
        let count = (self.keys.len() as u32).to_le_bytes();
        let mut ctx = hmac::Context::with_key(mac);
        ctx.update(&count);
        ctx.update(keys);
        ctx.update(&packed);
        f.write_all(&(packed.len() as u32).to_le_bytes())?;
        f.write_all(ctx.sign().as_ref())?;
        f.write_all(&count)?;
        f.write_all(keys)?;
        f.write_all(&packed)?;
        *size = end;
        Ok(true)
    }
}

// Only the disk worker owns the append cursor. Guest callbacks and code
// publication stay on the VM thread. Bound queued data even on slow disks.
struct Writer {
    tx: std::sync::mpsc::SyncSender<Batch>,
    task: std::thread::JoinHandle<io::Result<(usize, u64)>>,
}

impl Writer {
    fn start(file: &File, mac: hmac::Key, mut size: u64) -> io::Result<Self> {
        let file = file.try_clone()?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Batch>(4);
        let task = std::thread::Builder::new()
            .name("guest-code-cache".into())
            .spawn(move || {
                let mut out = BufWriter::with_capacity(128 << 10, file);
                let mut written = 0;
                for batch in rx {
                    if !batch.append(&mut out, &mac, &mut size)? {
                        break;
                    }
                    written += batch.keys.len();
                }
                out.flush()?;
                Ok((written, size))
            })?;
        Ok(Self { tx, task })
    }

    fn finish(self) -> Option<(usize, u64)> {
        drop(self.tx);
        self.task.join().ok()?.ok()
    }
}

#[derive(Clone, Copy)]
struct Location {
    pos: u64,
    packed: u32,
    count: u16,
    slot: u16,
}

struct Decoded {
    pos: u64,
    table: Vec<u8>,
    offsets: Vec<std::ops::Range<usize>>,
    raw: Vec<u8>,
}

impl Decoded {
    fn read(file: &File, mac: &hmac::Key, loc: Location) -> Option<Self> {
        let count = usize::from(loc.count);
        let split = HEADER + count * 32;
        let mut block = vec![0; split + loc.packed as usize];
        file.read_exact_at(&mut block, loc.pos).ok()?;
        if block[..4] != loc.packed.to_le_bytes()
            || block[36..40] != (count as u32).to_le_bytes()
            || hmac::verify(mac, &block[36..], &block[4..36]).is_err()
        {
            return None;
        }
        let (length, input) = lz4_flex::block::uncompressed_size(&block[split..]).ok()?;
        let max = if count == 1 {
            RECORD_MAX + 4
        } else {
            BATCH_BYTES
        };
        if !(5..=max).contains(&length) {
            return None;
        }
        let mut raw = vec![0u8; length];
        if lz4_flex::block::decompress_into(input, &mut raw).ok()? != length {
            return None;
        }
        let mut offsets = Vec::with_capacity(count);
        let mut i = 0;
        for _ in 0..count {
            let len = u32::from_le_bytes(raw.get(i..i + 4)?.try_into().ok()?) as usize;
            i += 4;
            if !(1..=RECORD_MAX).contains(&len) || i + len > length {
                return None;
            }
            offsets.push(i..i + len);
            i += len;
        }
        if i != length {
            return None;
        }
        Some(Self {
            pos: loc.pos,
            table: block[HEADER..split].to_vec(),
            offsets,
            raw,
        })
    }

    fn stencil(&self, key: &[u8], loc: Location) -> Option<Vec<u8>> {
        let slot = usize::from(loc.slot);
        if self.table.get(slot * 32..slot * 32 + 32)? != key {
            return None;
        }
        Some(self.raw[self.offsets.get(slot)?.clone()].to_vec())
    }
}

// One entry per complete group in the original file, in physical order.
// The index is untrusted. Only a successful authenticated read marks a hit.
struct Group {
    start: u64,
    count: u16,
    used: AtomicBool,
}

pub(super) struct Store {
    file: File,
    replaceable: Option<PathBuf>,
    groups: Vec<Group>,
    index: HashMap<Key, Location>,
    mac: hmac::Key,
    size: u64,
    hits: AtomicUsize,
    misses: AtomicUsize,
    rejected: AtomicUsize,
    reads: AtomicUsize,
    recent: std::sync::Mutex<std::collections::VecDeque<Decoded>>,
    submitted: usize,
    requested: bool,
    writable: bool,
    batch: Batch,
    writer: Option<Writer>,
}

fn check_source(path: &Path, source: &File, size: u64) -> io::Result<()> {
    let current = fs::symlink_metadata(path)?;
    private(&current)?;
    let opened = source.metadata()?;
    private(&opened)?;
    if (current.dev(), current.ino(), opened.len()) != (opened.dev(), opened.ino(), size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

// Both tail repair and eviction replace a locked pack, never truncate it.
// Old readers retain their inode. The new inode is locked before publication.
// Copy unchanged groups without trusting, decoding or re-signing their content.
fn replace_pack(
    path: &Path,
    source: &File,
    size: u64,
    keep: impl IntoIterator<Item = std::ops::Range<u64>>,
) -> io::Result<File> {
    let root = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private(&fs::symlink_metadata(root)?)?;
    check_source(path, source, size)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".guest-")
        .make_in(root, |p| options().create_new(true).append(true).open(p))?;
    tmp.as_file().try_lock()?;
    private(&tmp.as_file().metadata()?)?;
    // The writer's cloned descriptor shares the file cursor.
    let mut buf = vec![0; 128 << 10];
    let mut last = 0;
    let mut copied = 0;
    for range in keep {
        if range.start < last || range.end < range.start || range.end > size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut at = range.start;
        while at < range.end {
            let n = (range.end - at).min(buf.len() as u64) as usize;
            source.read_exact_at(&mut buf[..n], at)?;
            tmp.as_file_mut().write_all(&buf[..n])?;
            at += n as u64;
            copied += n as u64;
        }
        last = range.end;
    }
    tmp.as_file().sync_data()?;
    check_source(tmp.path(), tmp.as_file(), copied)?;
    check_source(path, source, size)?;
    tmp.persist(path).map_err(|err| err.error)
}

impl Store {
    fn open(root: &Path, image: &[u8]) -> io::Result<Self> {
        DirBuilder::new().mode(0o700).recursive(true).create(root)?;
        private(&fs::symlink_metadata(root)?)?;
        let digest = digest::digest(&digest::SHA256, image);
        let name: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let master = hmac::Key::new(hmac::HMAC_SHA256, &secret(root)?);
        let mut context = hmac::Context::with_key(&master);
        context.update(b"CrySirror/guest-x64-v4\0");
        context.update(digest.as_ref());
        let key = context.sign();
        let mac = hmac::Key::new(hmac::HMAC_SHA256, key.as_ref());
        let path = root.join(format!("{name}.v4.pack"));
        let mut file = options().append(true).create(true).open(&path)?;
        file.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        let meta = file.metadata()?;
        private(&meta)?;
        let mut size = meta.len();
        // An opener may have obtained its descriptor just before a rename.
        check_source(&path, &file, size)?;
        if size > PACK_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut index = HashMap::new();
        let mut groups = Vec::new();
        let mut pos = 0;
        let mut malformed = false;
        let mut entries = 0;
        let mut header = [0u8; HEADER];
        let mut keys = [[0; 32]; BATCH_COUNT];
        while pos + HEADER as u64 <= size {
            file.read_exact_at(&mut header, pos)?;
            let packed = u32::from_le_bytes(header[..4].try_into().unwrap());
            let count = u32::from_le_bytes(header[36..].try_into().unwrap()) as usize;
            if !(5..=PACKED_MAX).contains(&(packed as usize))
                || !(1..=BATCH_COUNT).contains(&count)
                || entries + count > ENTRY_MAX
            {
                malformed = true;
                break;
            }
            let next = pos + (HEADER + count * 32) as u64 + u64::from(packed);
            if next > size {
                break;
            }
            let table = &mut keys[..count];
            file.read_exact_at(table.as_flattened_mut(), pos + HEADER as u64)?;
            for (i, &key) in table.iter().enumerate() {
                index.insert(
                    key,
                    Location {
                        pos,
                        packed,
                        count: count as u16,
                        slot: i as u16,
                    },
                );
            }
            groups.push(Group { start: pos, count: count as u16, used: false.into() });
            entries += count;
            pos = next;
        }
        // A malformed complete header is ambiguous; keep that pack read-only.
        // A torn final write must not permanently disable incremental caching.
        if pos < size
            && !malformed
            && let Ok(recovered) = replace_pack(&path, &file, size, std::iter::once(0..pos))
        {
            if std::env::var_os("CRYSIRROR_GUEST_CACHE_REPORT").is_some() {
                eprintln!(
                    "guest cache recovered: prefix_bytes={pos} partial_bytes={}",
                    size - pos
                );
            }
            file = recovered;
            size = pos;
        }
        Ok(Self {
            file,
            replaceable: (pos == size).then_some(path),
            groups,
            index,
            mac,
            size,
            hits: 0.into(),
            misses: 0.into(),
            rejected: 0.into(),
            reads: 0.into(),
            recent: Default::default(),
            submitted: entries,
            requested: false,
            writable: pos == size && size < PACK_MAX,
            batch: Batch::default(),
            writer: None,
        })
    }

    fn enqueue(&mut self) {
        if self.batch.keys.is_empty() || !self.writable {
            return;
        }
        if self.writer.is_none() {
            self.writer = Writer::start(&self.file, self.mac.clone(), self.size).ok();
            if self.writer.is_none() {
                self.replaceable = None;
            }
        }
        let batch = std::mem::take(&mut self.batch);
        self.writable = self
            .writer
            .as_ref()
            .is_some_and(|w| w.tx.send(batch).is_ok());
    }

    fn read_stencil(&self, key: &[u8], loc: Location) -> Option<Vec<u8>> {
        let mut recent = self.recent.lock().ok()?;
        if let Some(block) = recent.iter().find(|b| b.pos == loc.pos) {
            return block.stencil(key, loc);
        }
        self.reads.fetch_add(1, Relaxed);
        let block = Decoded::read(&self.file, &self.mac, loc)?;
        let result = block.stencil(key, loc)?;
        // Every recent-cache hit follows this path at least once.
        if let Ok(i) = self.groups.binary_search_by_key(&loc.pos, |g| g.start) {
            self.groups[i].used.store(true, Relaxed);
        }
        if recent.len() >= RECENT {
            recent.pop_back();
        }
        recent.push_front(block);
        Some(result)
    }

    // Called only after the writer has flushed and joined. Keep the entire
    // new suffix and every group used this session. Sacrifice the oldest
    // untouched groups first, stopping as soon as both budgets have room.
    fn reclaim(&self, written: usize, size: u64, budget: (u64, usize)) -> io::Result<u64> {
        let Some(path) = &self.replaceable else { return Ok(size) };
        let (byte_limit, entry_limit) = budget;
        if !self.requested || self.groups.is_empty()
            || (size < byte_limit * 7 / 8 && self.submitted < entry_limit * 7 / 8)
        {
            return Ok(size);
        }
        let entries = self.groups.iter().map(|g| usize::from(g.count)).sum::<usize>() + written;
        let blocked = written == 0 || self.submitted > entries || entries >= entry_limit;
        let lookups = self.hits.load(Relaxed).saturating_add(self.misses.load(Relaxed));
        // A short probe is poor evidence of obsolescence. Only intervene
        // if blocked, and then reserve just one maximum-size group.
        let (bytes, keys) = if lookups < (entries / 8).max(BATCH_COUNT) {
            if !blocked {
                return Ok(size);
            }
            (
                byte_limit.saturating_sub((HEADER + 32 * BATCH_COUNT + PACKED_MAX) as u64),
                entry_limit.saturating_sub(BATCH_COUNT),
            )
        } else {
            (byte_limit * 3 / 4, entry_limit * 3 / 4)
        };
        let mut left = size;
        let mut count = entries;
        let mut start = 0;
        let mut keep = Vec::new();
        for (i, group) in self.groups.iter().enumerate() {
            if left <= bytes && count <= keys {
                break;
            }
            if group.used.load(Relaxed) {
                continue;
            }
            let end = self.groups.get(i + 1).map_or(self.size, |next| next.start);
            if start < group.start {
                keep.push(start..group.start);
            }
            start = end;
            left -= end - group.start;
            count -= usize::from(group.count);
        }
        // Avoid rewriting a nearly all-hot pack on every run for a few bytes.
        if left == size
            || (!blocked && size - left < byte_limit / 32 && entries - count < entry_limit / 32)
        {
            return Ok(size);
        }
        keep.push(start..size);
        let _published = replace_pack(path, &self.file, size, keep)?;
        Ok(left)
    }
}

impl CacheKvStore for Store {
    fn get(&self, key: &[u8]) -> Option<Cow<'_, [u8]>> {
        let Some(&loc) = self.index.get(key) else {
            self.misses.fetch_add(1, Relaxed);
            return None;
        };
        let Some(data) = self.read_stencil(key, loc) else {
            self.rejected.fetch_add(1, Relaxed);
            return None;
        };
        self.hits.fetch_add(1, Relaxed);
        Some(Cow::Owned(data))
    }

    fn insert(&mut self, key: &[u8], val: Vec<u8>) {
        let Ok(key) = Key::try_from(key) else {
            return;
        };
        if !(1..=RECORD_MAX).contains(&val.len()) {
            return;
        }
        self.requested = true;
        if !self.writable || self.submitted >= ENTRY_MAX {
            return;
        }
        if self.batch.raw.len() + 4 + val.len() > BATCH_BYTES
            || self.batch.keys.len() >= BATCH_COUNT
        {
            self.enqueue();
        }
        if self.writable {
            self.batch.push(key, &val);
            self.submitted += 1;
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.enqueue();
        // Keep the file locked until all queued appends are flushed.
        let finish = self
            .writer
            .take()
            .map_or(Some((0, self.size)), Writer::finish);
        let report = std::env::var_os("CRYSIRROR_GUEST_CACHE_REPORT").is_some();
        let (written, mut size) = finish.unwrap_or((0, self.size));
        if finish.is_some() && !std::thread::panicking() {
            match self.reclaim(written, size, (PACK_MAX, ENTRY_MAX)) {
                Ok(left) => {
                    if report && left < size {
                        eprintln!("guest cache reclaimed: bytes={}", size - left);
                    }
                    size = left;
                }
                Err(err) if report => eprintln!("guest cache reclaim skipped: {err}"),
                Err(_) => {}
            }
        }
        if report {
            eprintln!(
                "guest stencils: hits={} misses={} rejected={} written={written} bytes={size} flushed={} group_reads={}",
                self.hits.load(Relaxed),
                self.misses.load(Relaxed),
                self.rejected.load(Relaxed),
                finish.is_some(),
                self.reads.load(Relaxed),
            );
        }
    }
}

pub(super) fn with_image<T>(image: &[u8], build: impl FnOnce() -> T) -> T {
    match root().and_then(|path| Store::open(&path, image).ok()) {
        Some(cache) => cranelift_jit::build_cached_module(Box::new(cache), build),
        None => build(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Files, Machine, Stat};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Arc;

    const KEY: [u8; 32] = [9; 32];

    fn pack(root: &Path) -> PathBuf {
        fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "pack"))
            .unwrap()
    }

    #[test]
    fn grouped_writes_flush_the_tail_and_random_reads_keep_slot_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        let open = || Store::open(&root, b"example").unwrap();
        let key = |i: u32| {
            let mut key = [0; 32];
            key[..4].copy_from_slice(&i.to_le_bytes());
            key
        };
        let n = (BATCH_COUNT * (RECENT + 5) + 3) as u32;
        let data = |i: u32| vec![(i % 251) as u8; 210 + i as usize % 43];
        {
            let mut cache = open();
            for i in 0..n {
                cache.insert(&key(i), data(i));
            }
            cache.insert(&key(n), vec![19; RECORD_MAX]);
            cache.insert(&key(n + 1), vec![7; RECORD_MAX + 1]);
            cache.insert(&key(n + 2), Vec::new());
            assert!(cache.writer.is_some());
        }
        let cache = open();
        assert!(fs::metadata(pack(&root)).unwrap().len() < n as u64 * 210);
        for i in (0..n).rev() {
            assert_eq!(cache.get(&key(i)).unwrap().as_ref(), data(i));
        }
        assert_eq!(
            cache.reads.load(Relaxed),
            (n as usize).div_ceil(BATCH_COUNT)
        );
        assert_eq!(cache.get(&key(n)).unwrap().as_ref(), vec![19; RECORD_MAX]);
        assert!(cache.get(&key(n + 1)).is_none());
        assert!(cache.get(&key(n + 2)).is_none());
        assert_eq!(cache.get(&key(n - 1)).unwrap().as_ref(), data(n - 1));
        assert_eq!(cache.recent.lock().unwrap().len(), RECENT);
    }

    #[test]
    fn replaced_table_or_tampered_payload_cannot_publish_any_member() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        let open = || Store::open(&root, b"test").unwrap();
        {
            let mut cache = open();
            cache.insert(&[1; 32], vec![22; 600]);
            cache.insert(&[2; 32], vec![33; 700]);
        }
        let path = pack(&root);
        let mut bytes = fs::read(&path).unwrap();
        bytes[HEADER..HEADER + 32].fill(2);
        bytes[HEADER + 32..HEADER + 64].fill(1);
        fs::write(&path, &bytes).unwrap();
        let cache = open();
        assert!(cache.get(&[1; 32]).is_none() && cache.get(&[2; 32]).is_none());
        assert_eq!(cache.rejected.load(Relaxed), 2);
        drop(cache);
        bytes[HEADER..HEADER + 32].fill(1);
        bytes[HEADER + 32..HEADER + 64].fill(2);
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(path, bytes).unwrap();
        assert!(open().get(&[1; 32]).is_none());
    }

    #[test]
    fn budget_stops_before_writing_a_partial_group() {
        let mut batch = Batch::default();
        batch.push(KEY, &[3; 1024]);
        let mac = hmac::Key::new(hmac::HMAC_SHA256, &[5; 32]);
        let mut bytes = Vec::new();
        let mut size = PACK_MAX - HEADER as u64;
        assert!(!batch.append(&mut bytes, &mac, &mut size).unwrap());
        assert!(bytes.is_empty());
        assert_eq!(size, PACK_MAX - HEADER as u64);
    }

    #[test]
    fn reclaim_keeps_authenticated_groups_new_suffix_and_recent_history() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let open = || Store::open(&root, b"guest").unwrap();
        {
            let mut store = open();
            store.insert(&[1; 32], vec![1; 64]);
            for i in 2..=7 {
                store.insert(&[i; 32], vec![i; 64]);
                store.enqueue();
            }
        }
        let path = pack(&root);
        let mut store = open();
        for _ in 0..BATCH_COUNT {
            assert!(store.get(&[1; 32]).is_some());
        }
        store.insert(&[8; 32], vec![8; 64]);
        store.enqueue();
        let (written, size) = store.writer.take().unwrap().finish().unwrap();
        let prior = File::open(&path).unwrap();
        let original = fs::read(&path).unwrap();
        // Entry pressure: retain six of eight. Slot 2 is in the same group
        // as the hit, slots 3 and 4 are the oldest untouched groups.
        let left = store.reclaim(written, size, (PACK_MAX, 8)).unwrap();
        assert!(left < size);
        assert_eq!(fs::metadata(&path).unwrap().len(), left);
        let mut still_readable = vec![0; original.len()];
        prior.read_exact_at(&mut still_readable, 0).unwrap();
        assert_eq!(still_readable, original);
        drop(store);
        let next = open();
        assert_eq!(next.submitted, 6);
        for i in 1..=8 {
            let value = next.get(&[i; 32]).map(|x| x.into_owned());
            assert_eq!(value, (!matches!(i, 3 | 4)).then(|| vec![i; 64]));
        }
    }

    #[test]
    fn reclaim_skips_short_probe_then_frees_space_for_a_blocked_write() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let open = || Store::open(&root, b"guest").unwrap();
        let mut store = open();
        for i in 1..=3 {
            store.insert(&[i; 32], vec![5; 128]);
            store.enqueue();
        }
        drop(store);
        let mut store = open();
        assert!(store.get(&[1; 32]).is_some());
        store.insert(&[4; 32], vec![5; 128]);
        store.enqueue();
        let (written, size) = store.writer.take().unwrap().finish().unwrap();
        let budget = (size, ENTRY_MAX);
        assert_eq!(store.reclaim(written, size, budget).unwrap(), size);
        drop(store);

        let mut full = open();
        full.writable = false; // As on opening an exactly full pack.
        for _ in 0..BATCH_COUNT {
            assert!(full.get(&[1; 32]).is_some());
        }
        full.insert(&[5; 32], vec![5; 128]);
        assert_eq!(full.reclaim(0, size, budget).unwrap(), size * 3 / 4);
        drop(full);
        let mut next = open();
        assert!(next.get(&[2; 32]).is_none());
        next.insert(&[5; 32], vec![5; 128]);
        drop(next);
        let next = open();
        assert_eq!(next.size, size);
        for i in [1, 3, 4, 5] {
            assert_eq!(next.get(&[i; 32]).unwrap().as_ref(), &[5; 128]);
        }
    }

    #[test]
    fn reclaim_never_replaces_a_changed_or_malformed_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let open = || Store::open(&root, b"guest").unwrap();
        open().insert(&KEY, vec![3; 16]);
        let path = pack(&root);
        let old = open();
        let bytes = fs::read(&path).unwrap();
        // Failed copy after a valid first extent must leave the source intact.
        assert!(replace_pack(&path, &old.file, old.size, [0..4, 4..old.size + 1]).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::rename(&path, root.join("old")).unwrap();
        let mut replacement = options().write(true).create_new(true).open(&path).unwrap();
        replacement.write_all(&bytes).unwrap();
        assert!(replace_pack(&path, &old.file, old.size, std::iter::empty()).is_err());
        replacement.write_all(&[0; HEADER]).unwrap();
        drop(old);
        let mut store = open();
        assert!(store.replaceable.is_none());
        store.insert(&[3; 32], vec![1; 64]);
        assert_eq!(store.reclaim(0, store.size, (store.size, 1)).unwrap(), store.size);
        assert_eq!(fs::metadata(&path).unwrap().len(), (bytes.len() + HEADER) as u64);
    }

    #[test]
    fn cache_excludes_concurrent_writers_and_other_images() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let mut first = Store::open(&root, b"first").unwrap();
        first.insert(&KEY, vec![3; 5]);
        assert!(Store::open(&root, b"first").is_err());
        drop(first);
        let a = pack(&root);
        assert_eq!(
            Store::open(&root, b"first").unwrap().get(&KEY).as_deref(),
            Some(&[3; 5][..])
        );
        let other = tmp.path().join("other");
        fs::rename(&a, &other).unwrap();
        assert!(Store::open(&root, b"other").unwrap().get(&KEY).is_none());
        fs::rename(&other, pack(&root)).unwrap();
        let second = Store::open(&root, b"other").unwrap();
        assert!(second.get(&KEY).is_none());
        assert_eq!(second.rejected.load(Relaxed), 1);
    }

    #[test]
    fn corrupt_records_rebuild_and_interrupted_tails_keep_valid_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let open = || Store::open(&root, b"guest").unwrap();
        open().insert(&KEY, vec![42; 3]);
        let path = pack(&root);
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all_at(&[0], (HEADER + 32) as u64)
            .unwrap();
        let mut cache = open();
        assert!(cache.get(&KEY).is_none());
        assert_eq!(cache.rejected.load(Relaxed), 1);
        cache.insert(&KEY, vec![8; 7]);
        drop(cache);
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&[255; HEADER])
            .unwrap();
        let mut cache = open();
        assert_eq!(cache.get(&KEY).as_deref(), Some(&[8; 7][..]));
        cache.insert(&[8; 32], vec![1; 4]);
        assert!(cache.batch.keys.is_empty() && !cache.writable);
    }

    #[test]
    fn partial_last_group_recovers_without_losing_committed_entries_or_lock() {
        for tail in [1, HEADER - 1, HEADER, HEADER + 7, HEADER + 32, HEADER + 35] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("store");
            let open = || Store::open(&root, b"test").unwrap();
            open().insert(&KEY, vec![7; 128]);
            let path = pack(&root);
            let committed = fs::read(&path).unwrap();
            let other = [31; 32];
            open().insert(&other, vec![19; 500]);
            let mut interrupted = fs::read(&path).unwrap();
            interrupted.truncate(committed.len() + tail);
            fs::write(&path, &interrupted).unwrap();
            let prior = File::open(&path).unwrap();
            let mut cache = open();
            assert!(cache.writable);
            assert_eq!(cache.size, committed.len() as u64);
            assert_eq!(prior.metadata().unwrap().len(), interrupted.len() as u64);
            assert_eq!(fs::read(&path).unwrap(), committed);
            assert!(Store::open(&root, b"test").is_err());
            assert_eq!(cache.get(&KEY).unwrap().as_ref(), &[7; 128]);
            assert!(cache.get(&other).is_none());
            cache.insert(&other, vec![42; 12]);
            drop(cache);
            let cache = open();
            assert_eq!(cache.get(&KEY).unwrap().as_ref(), &[7; 128]);
            assert_eq!(cache.get(&other).unwrap().as_ref(), &[42; 12]);
            assert_eq!(cache.hits.load(Relaxed), 2);
            assert_eq!(cache.rejected.load(Relaxed), 0);
        }
    }

    #[test]
    fn no_shared_directory_links_or_insecure_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let open = || Store::open(&root, b"guest");
        drop(open().unwrap());
        let link = tmp.path().join("link");
        symlink(&root, &link).unwrap();
        assert!(Store::open(&link, b"guest").is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(open().is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join("local.key");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(open().is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let key = tmp.path().join("moved");
        fs::rename(&path, &key).unwrap();
        symlink(key, path).unwrap();
        assert!(open().is_err());
    }

    struct Empty;
    impl Files for Empty {
        fn read(&self, _: &str) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn stat(&self, _: &str) -> Option<Stat> {
            None
        }
    }

    struct Count(Store, Arc<AtomicUsize>);
    impl CacheKvStore for Count {
        fn get(&self, k: &[u8]) -> Option<Cow<'_, [u8]>> {
            let v = self.0.get(k)?;
            self.1.fetch_add(1, Relaxed);
            Some(v)
        }
        fn insert(&mut self, k: &[u8], v: Vec<u8>) {
            self.0.insert(k, v);
        }
    }

    fn publish_completed_joins(m: &mut Machine) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while m.vm.jit.join_stats().1 != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "background compiler stalled"
            );
            m.vm.jit.publish_joins().unwrap();
            std::thread::yield_now();
        }
    }

    #[test]
    fn invalidate_during_codegen_never_restores_an_old_entry() {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        m.map(at, 0x1000).unwrap();
        // Two standalone functions returning 1 and 2.
        m.write(at, &[0x31, 0xc0, 0xff, 0xc0, 0xc3, 0xb8, 2, 0, 0, 0, 0xc3])
            .unwrap();
        m.executable(at, 0x1000).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &[]).unwrap(), 1);
        assert_eq!(m.call(at + 5, &[]).unwrap(), 2);
        let blocks = &m.vm.code.blocks;
        let ids: Vec<_> = [at, at + 5]
            .iter()
            .map(|&addr| blocks.iter().position(|b| b.entry == Some(addr)).unwrap())
            .collect();
        let old = m.vm.jit.entry_points[&at] as usize;
        assert!(m.vm.jit.queue_join(blocks, &ids, 2).unwrap());
        assert_eq!(m.vm.jit.join_stats(), (2, 1, 0, 0));
        assert_eq!(m.vm.jit.entry_points[&at] as usize, old);
        m.vm.jit.invalidate(ids[1]);
        publish_completed_joins(&mut m);
        assert_eq!(m.vm.jit.join_stats(), (2, 0, 0, 1));
        assert!(!m.vm.jit.entry_points.contains_key(&(at + 5)));
        assert_eq!(m.vm.jit.entry_points[&at] as usize, old);
        assert_eq!(m.call(at + 5, &[]).unwrap(), 2);
    }

    #[test]
    fn background_code_uses_the_new_machines_memory_and_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        for value in [17, 88] {
            let hits = Arc::new(AtomicUsize::new(0));
            let cache = Count(Store::open(&root, b"background").unwrap(), hits.clone());
            let mut m = cranelift_jit::build_cached_module(Box::new(cache), || {
                Machine::new(Box::new(Empty), true)
            })
            .unwrap();
            let at = 0x1_8000_0000;
            m.map(at, 0x1000).unwrap();
            // First function reads [rcx], second writes edx there and returns it.
            m.write(at, &[0x8b, 1, 0xc3, 0x89, 0x11, 0x89, 0xd0, 0xc3])
                .unwrap();
            m.executable(at, 0x1000).unwrap();
            m.start().unwrap();
            let cell = m.alloc(16).unwrap();
            assert_eq!(m.call(at + 3, &[cell, value]).unwrap(), value);
            assert_eq!(m.call(at, &[cell]).unwrap(), value);
            let blocks = &m.vm.code.blocks;
            let ids: Vec<_> = [at, at + 3]
                .iter()
                .map(|&addr| blocks.iter().position(|b| b.entry == Some(addr)).unwrap())
                .collect();
            let before = hits.load(Relaxed);
            assert!(m.vm.jit.queue_join(blocks, &ids, 2).unwrap());
            publish_completed_joins(&mut m);
            assert_eq!(m.vm.jit.join_stats(), (2, 0, 1, 0));
            assert_eq!(hits.load(Relaxed) - before, usize::from(value == 88));
            assert_eq!(m.call(at, &[cell]).unwrap(), value);
            assert_eq!(m.call(at + 3, &[cell, value + 1]).unwrap(), value + 1);
            assert_eq!(m.r32(cell).unwrap() as u64, value + 1);
            assert_eq!(m.call(at, &[cell]).unwrap(), value + 1);
        }
    }

    #[test]
    fn long_call_respects_an_external_instruction_limit() {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        m.map(at, 0x1000).unwrap();
        // xor eax,eax / inc eax / jmp back to inc
        m.write(at, &[0x31, 0xc0, 0xff, 0xc0, 0xeb, 0xfc]).unwrap();
        m.executable(at, 0x1000).unwrap();
        m.start().unwrap();
        let frame = m.begin_call(at, &[]).unwrap();
        let limit = (4 << 20) + 37;
        m.vm.icount_limit = limit;
        assert!(matches!(
            m.hot_loops.run(&mut m.vm),
            icicle_vm::VmExit::InstructionLimit
        ));
        assert_eq!(m.vm.cpu.icount(), limit);
        assert_eq!(m.vm.icount_limit, limit);
        assert_eq!(m.reg(0), (limit - 1) / 2);
        m.end_call(frame);
    }

    #[test]
    fn joined_read_loop_preserves_registers_on_alternate_entry_fuel_and_fault() {
        use icicle_vm::{VmExit, cpu::ExceptionCode};
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        let end = 0x5_3000_1000;
        let base = end - 24;
        m.map(at, 4096).unwrap();
        m.map(end - 4096, 4096).unwrap();
        for i in 0..3 {
            m.w64(base + i * 8, i + 51).unwrap();
        }
        // A: mov rax,[rcx]; cmp rax,r8; je done
        // B: lea rcx,[rcx+8]; cmp rcx,rdx; jb A
        // done: nop; ret
        m.write(
            at,
            &[
                0x48, 0x8b, 1, 0x4c, 0x39, 0xc0, 0x74, 9, 0x48, 0x8d, 0x49, 8, 0x48, 0x39, 0xd1,
                0x72, 0xef, 0x90, 0xc3,
            ],
        )
        .unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &[base, end, 0]).unwrap(), 53);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        let before = m.vm.jit.loop_registers();
        m.vm.jit.il_dump = Some(String::new());
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        let ir = m.vm.jit.il_dump.take().unwrap();
        let tagged = ir.lines().filter(|line| line.contains("bor_imm") && line.ends_with(", 256")).count();
        let deferred = match std::env::var_os("CRYSIRROR_GUEST_DEFER_CMP") {
            None => cfg!(all(target_os = "macos", target_arch = "aarch64")),
            Some(value) => value == "1",
        };
        if deferred {
            assert_eq!(tagged, 0, "joined comparisons should carry operands, not parity tags");
        } else {
            assert!(tagged >= 2, "both compare blocks must carry a tagged parity operand");
        }
        assert!(m.vm.jit.loop_registers() >= before + 2);
        let pf = m.vm.cpu.arch.sleigh.get_varnode("PF").unwrap();
        assert_eq!(m.call(at, &[base, end, 51]).unwrap(), 51);
        // call() restores the caller's register file. Inspect PF before end_call.
        let frame = m.begin_call(at, &[base, end, 51]).unwrap();
        assert_eq!(m.vm.step(3), VmExit::InstructionLimit);
        assert_eq!(m.vm.cpu.read_reg(pf), 1);
        m.end_call(frame);
        for n in 0u64..256 {
            // The memory load should not change a previous flag, including
            // when the block starts with only one unit of fuel.
            let frame = m.begin_call(at, &[base, end, n]).unwrap();
            m.vm.cpu.write_reg(pf, 0x5a);
            assert_eq!(m.vm.step(1), VmExit::InstructionLimit);
            assert_eq!(m.vm.cpu.read_reg(pf), 0x5a);
            m.end_call(frame);
            // Fuel must exceed the three-instruction JIT entry guard.
            // Both successors (LEA or NOP) preserve the compare flags.
            let frame = m.begin_call(at, &[base, end, n]).unwrap();
            assert_eq!(m.vm.step(4), VmExit::InstructionLimit);
            assert_eq!(m.vm.cpu.read_pc(), at + if n == 51 { 18 } else { 12 });
            let byte = 51u8.wrapping_sub(n as u8);
            assert_eq!(m.vm.cpu.read_reg(pf), u64::from(byte.count_ones() % 2 == 0));
            m.end_call(frame);
        }
        assert_eq!(m.call(at + 8, &[base, end, 51]).unwrap(), 53);
        let frame = m.begin_call(at, &[base, end, 0]).unwrap();
        assert!(matches!(m.vm.step(9), VmExit::InstructionLimit));
        assert_eq!(m.reg(0), 52);
        assert_eq!(m.reg(1), base + 8);
        assert_eq!(m.vm.cpu.read_pc(), at + 8);
        m.end_call(frame);
        let frame = m.begin_call(at, &[base, end + 8, 0]).unwrap();
        assert_eq!(
            m.vm.run(),
            VmExit::UnhandledException((ExceptionCode::ReadUnmapped, end))
        );
        assert_eq!(m.vm.cpu.read_pc(), at);
        assert_eq!(m.reg(0), 53);
        assert_eq!(m.reg(1), end);
        assert_eq!(m.vm.cpu.read_reg(pf), 0); // cmp rcx, end + 8, 0xf8
        m.end_call(frame);
    }

    #[test]
    fn joined_compare_flags_match_interpreter_at_each_exit_and_fault_retry() {
        use icicle_vm::{VmExit, cpu::ExceptionCode};
        use std::sync::atomic::Ordering;

        let at = 0x1_8000_0000;
        let end = 0x5_3000_1000;
        let base = end - 24;
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        m.map(at, 4096).unwrap();
        m.map(end - 4096, 4096).unwrap();
        // A: mov rax,[rcx]; cmp r8,rax; je done (reverse operand order)
        // B: lea rcx,[rcx+8]; cmp rcx,rdx; jb A
        // done: nop; ret. LEA and NOP preserve all five compare flags.
        m.write(at, &[
            0x48, 0x8b, 1, 0x4c, 0x3b, 0xc0, 0x74, 9, 0x48, 0x8d, 0x49, 8,
            0x48, 0x39, 0xd1, 0x72, 0xef, 0x90, 0xc3,
        ]).unwrap();
        m.executable(at, 4096).unwrap();
        for (i, x) in [u64::MAX, 1 << 63, 0].into_iter().enumerate() {
            m.w64(base + i as u64 * 8, x).unwrap();
        }
        m.start().unwrap();
        assert_eq!(m.call(at, &[base, end, 1]).unwrap(), 0);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        let flags = ["CF", "OF", "SF", "ZF", "PF"].map(|name| {
            m.vm.cpu.arch.sleigh.get_varnode(name).unwrap()
        });
        let run = |m: &mut Machine, jit, pc, key, budget, interrupt| {
            m.vm.enable_jit = jit;
            let frame = m.begin_call(pc, &[base, end, key]).unwrap();
            for (i, v) in flags.iter().enumerate() {
                m.vm.cpu.write_reg(*v, 0x50 + i as u64);
            }
            let icount = m.vm.cpu.icount();
            m.vm.interrupt_flag.store(interrupt, Ordering::Relaxed);
            let exit = m.vm.step(budget);
            m.vm.interrupt_flag.store(false, Ordering::Relaxed);
            assert_eq!(exit, if interrupt { VmExit::Interrupted } else { VmExit::InstructionLimit });
            let snapshot = (
                m.vm.cpu.icount() - icount, m.vm.cpu.read_pc(), m.reg(0), m.reg(1),
                flags.map(|v| m.vm.cpu.read_reg(v)),
            );
            m.end_call(frame);
            snapshot
        };
        for (pc, key, last) in [
            (at, u64::MAX, 4), (at, (1 << 63) - 1, 19), (at, 1 << 63, 10),
            (at + 8, 1, 16), (at + 8, 0, 13),
        ] {
            for budget in 1..=last {
                let expected = run(&mut m, false, pc, key, budget, false);
                let actual = run(&mut m, true, pc, key, budget, false);
                assert_eq!(actual, expected, "entry={pc:#x} key={key:#x} budget={budget}");
            }
        }
        let expected = run(&mut m, false, at, 1, 7, false);
        assert_eq!(run(&mut m, true, at, 1, 7, true), expected);

        // A fault before the next compare exposes B's flags. Restoring the
        // mapping and retrying that instruction must produce A's flags.
        let frame = m.begin_call(at + 8, &[end - 8, end + 16, 91]).unwrap();
        assert_eq!(m.vm.run(), VmExit::UnhandledException((ExceptionCode::ReadUnmapped, end)));
        assert_eq!((m.vm.cpu.read_pc(), m.reg(1)), (at, end));
        assert_eq!(flags.map(|v| m.vm.cpu.read_reg(v)), [1, 0, 1, 0, 1]); // low byte 0xf0
        m.map(end, 4096).unwrap();
        m.w64(end, 91).unwrap();
        m.vm.cpu.write_pc(at);
        assert_eq!(m.vm.step(4), VmExit::InstructionLimit);
        assert_eq!((m.vm.cpu.read_pc(), m.reg(0)), (at + 18, 91));
        assert_eq!(flags.map(|v| m.vm.cpu.read_reg(v)), [0, 0, 0, 1, 1]);
        m.end_call(frame);
    }

    // One dynamic RAM load per iteration. The chain supplies addresses and
    // the independent count bounds execution even if a link is wrong.
    fn joined_read_chain() -> (Machine, u64, u64) {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        let base = 0x5_3000_0000;
        m.map(at, 4096).unwrap();
        m.map(base, 4096).unwrap();
        // A: mov rcx,[rcx]; cmp rcx,r8; je done
        // B: sub rdx,1; jne A
        // done: mov rax,rcx; ret
        m.write(at, &[
            0x48, 0x8b, 0x09, 0x4c, 0x39, 0xc1, 0x74, 0x06,
            0x48, 0x83, 0xea, 0x01, 0x75, 0xf2, 0x48, 0x89, 0xc8, 0xc3,
        ]).unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        m.w64(base, base).unwrap();
        assert_eq!(m.call(at, &[base, 3, 0]).unwrap(), base);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        m.vm.jit.il_dump = Some(String::new());
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        let ir = m.vm.jit.il_dump.take().unwrap();
        // Require the full page comparison, not just the coarser TLB tag.
        assert!(ir.lines().any(|line| line.contains("iconst.i64 4089")) &&
            ir.lines().any(|line| line.contains("band_imm") && line.ends_with(", -4096")),
            "joined chain did not select the read-page fast path");
        (m, at, base)
    }

    #[test]
    fn joined_read_chain_distinguishes_pages_offsets_and_entries() {
        use icicle_vm::cpu::mem::tlb::{TLBEntry, TranslationCache};
        let (mut m, at, base) = joined_read_chain();
        let next = base + 4096;
        let conflict = next + (1 << 22);
        assert_eq!(TLBEntry::tag(base), TLBEntry::tag(next));
        assert_eq!(TranslationCache::index(next), TranslationCache::index(conflict));
        assert_ne!(TLBEntry::tag(next), TLBEntry::tag(conflict));
        m.map(next, 4096).unwrap();
        m.map(conflict, 4096).unwrap();
        // Two same-page unaligned loads, an adjacent page, a conflicting
        // TLB slot, a split load and a return to the first page.
        let links = [base + 3, base + 19, next + 19, conflict + 19, base + 4093, base + 67];
        let end = 0x0123_4567_89ab_cdef;
        for (addr, value) in links.into_iter().zip(links.into_iter().skip(1).chain([end])) {
            m.w64(addr, value).unwrap();
        }
        for (pc, extra) in [(at, 0), (at + 8, 1)] {
            for (i, expected) in links.into_iter().skip(1).chain([end]).enumerate() {
                let count = i as u64 + 1 + extra;
                assert_eq!(m.call(pc, &[links[0], count, 0]).unwrap(), expected);
            }
        }
    }

    #[test]
    fn joined_read_chain_bounds_entire_load_even_when_warm() {
        use icicle_vm::VmExit;
        let (mut m, at, base) = joined_read_chain();
        let last = base + 4096 - 8;
        // The last legal start offset, then an earlier address on the same
        // page. A one-byte overrun must fault on the unallocated next page.
        m.w64(base, last).unwrap();
        m.w64(last, base + 32).unwrap();
        m.w64(base + 32, 0x1234).unwrap();
        assert_eq!(m.call(at, &[base, 3, 0]).unwrap(), 0x1234);
        for invalid in [last + 1, base - 8, 0, 1] {
            m.w64(base, invalid).unwrap();
            let frame = m.begin_call(at, &[base, 2, u64::MAX]).unwrap();
            assert!(matches!(m.vm.run(), VmExit::UnhandledException(_)), "{invalid:x}");
            assert_eq!(m.vm.cpu.read_pc(), at);
            assert_eq!(m.reg(1), invalid);
            m.end_call(frame);
        }
    }

    #[test]
    fn joined_read_chain_checks_every_byte_on_a_warm_page() {
        use icicle_vm::{VmExit, cpu::{ExceptionCode, mem::perm}};
        for (missing, fault) in [
            (perm::READ, ExceptionCode::ReadPerm),
            (perm::INIT, ExceptionCode::ReadUninitialized),
        ] {
            let (mut m, at, base) = joined_read_chain();
            let last = base + 35;
            m.w64(base, base + 16).unwrap();
            m.w64(base + 16, last).unwrap();
            m.w64(last, 17).unwrap();
            // Two valid loads warm the translation even after update_perm
            // evicts the original TLB entry. Only the final byte is denied.
            m.vm.cpu.mem.track_uninitialized = true;
            let rw = perm::READ | perm::WRITE | perm::INIT | perm::MAP;
            m.vm.cpu.mem.update_perm(last + 7, 1, rw & !missing).unwrap();
            let frame = m.begin_call(at, &[base, 3, 0]).unwrap();
            assert_eq!(m.vm.run(), VmExit::UnhandledException((fault, last)));
            assert_eq!(m.vm.cpu.read_pc(), at);
            assert_eq!(m.reg(1), last);
            assert_eq!(m.reg(2), 1);
            m.end_call(frame);
        }
    }

    #[test]
    fn joined_read_chain_revisits_a_remapped_page_after_a_hook() {
        use icicle_vm::cpu::mem::{Mapping, Mmu, perm};
        let (mut m, at, base) = joined_read_chain();
        let hook = base + 8192;
        m.map(hook, 4096).unwrap();
        m.w64(base, base + 16).unwrap();
        m.w64(base + 16, hook).unwrap();
        m.w64(base + 32, 17).unwrap();
        // On B, replace the entire backing of A. An offset retained across
        // this slow read would return 17 from the previous physical page.
        let callback = move |mem: &mut Mmu, addr: u64, size: u8| {
            if addr != hook || size != 8 || !mem.unmap_memory_len(base, 4096) {
                return None;
            }
            let mapping = Mapping {
                perm: perm::READ | perm::WRITE | perm::INIT | perm::MAP,
                value: 0x5a,
            };
            mem.map_memory_len(base, 4096, mapping).then_some(base + 32)
        };
        m.vm.cpu.mem.add_read_hook(hook, hook + 8, Box::new(callback)).unwrap();
        assert_eq!(m.call(at + 8, &[base, 5, 0]).unwrap(), u64::from_le_bytes([0x5a; 8]));
    }

    #[test]
    fn joined_loop_can_branch_on_even_parity_after_a_wide_compare() {
        let at = 0x1_8000_0000;
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        m.map(at, 4096).unwrap();
        // A: mov rax, rcx; cmp rax, r8; jp done
        // B: add rcx, 1; cmp rcx, rdx; jb A
        // done: ret
        m.write(at, &[
            0x48, 0x89, 0xc8, 0x4c, 0x39, 0xc0, 0x7a, 9, 0x48, 0x83, 0xc1, 1,
            0x48, 0x39, 0xd1, 0x72, 0xef, 0xc3,
        ]).unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &[1, 9, 0]).unwrap(), 3);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        for i in 0..256u64 {
            let start = 0x100 + i;
            let expected = (start..start + 9)
                .find(|n| ((*n - 1) as u8).count_ones() % 2 == 0).unwrap();
            assert_eq!(m.call(at, &[start, start + 9, 1]).unwrap(), expected);
        }
    }

    #[test]
    fn joined_loop_charges_each_instruction_across_slow_memory_and_either_entry() {
        use icicle_vm::VmExit;
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        let base = 0x5_3000_0000;
        let end = base + 4096 * 5;
        m.map(at, 4096).unwrap();
        m.map(base, end - base).unwrap();
        // Each 32-bit load straddles two pages, forcing the MMU callback.
        let first = base + 4094;
        for i in 0..4 {
            m.w32(first + i * 4096, 71 + i as u32).unwrap();
        }
        // A: movsxd rax,[rcx]; cmp rax,r8; je done
        // B: add rcx,4096; cmp rcx,rdx; jb A
        // done: ret
        m.write(at, &[
            0x48, 0x63, 1, 0x4c, 0x39, 0xc0, 0x74, 12,
            0x48, 0x81, 0xc1, 0, 0x10, 0, 0, 0x48, 0x39, 0xd1, 0x72, 0xec, 0xc3,
        ]).unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        let limit = first + 4 * 4096;
        assert_eq!(m.call(at, &[first, limit, 0]).unwrap(), 74);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        let before = m.vm.jit.loop_registers();
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        assert!(m.vm.jit.loop_registers() > before);

        for start in [0_u64, 3] {
            for stop in start + 1..=24 {
                let pc = at + if start == 0 { 0 } else { 8 };
                let frame = m.begin_call(pc, &[first, limit, 0]).unwrap();
                let initial = m.vm.cpu.icount();
                assert_eq!(m.vm.step(stop - start), VmExit::InstructionLimit);
                assert_eq!(m.vm.cpu.icount() - initial, stop - start);
                let next = if stop == 24 { 20 } else { [0, 3, 6, 8, 15, 18][(stop % 6) as usize] };
                assert_eq!(m.vm.cpu.read_pc(), at + next);
                assert_eq!(m.reg(1), first + (stop + 2) / 6 * 4096);
                if start == 0 || stop > 6 {
                    assert_eq!(m.reg(0), 71 + (stop - 1) / 6);
                }
                m.end_call(frame);
            }
        }
    }

    // A record search guarded by independent status fields. Every conditional
    // fall-through is also an entry reached by the dispatcher.
    fn guarded_scan() -> (Machine, u64, [u64; 4], Vec<usize>) {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        let base = 0x5_3000_0000;
        let end = base + 65536;
        let args = [base, end, 17, end];
        m.map(at, 4096).unwrap();
        m.map(base, end - base + 4096).unwrap();
        m.write(base, &vec![0; (end - base + 4096) as usize]).unwrap();
        m.w32(base + 4, 17).unwrap();
        let mut code = Vec::new();
        let mut entries = Vec::new();
        for i in 0..9 {
            entries.push(at + code.len() as u64);
            // cmp dword ptr [r9 + field], 0 ; jne rejected
            code.extend_from_slice(&[0x41, 0x83, 0x79, 4 * i, 0, 0x75, 0]);
        }
        entries.push(at + code.len() as u64);
        code.extend_from_slice(&[0x48, 0x63, 1, 0x4c, 0x39, 0xc0, 0x74, 9]);
        entries.push(at + code.len() as u64);
        // Advance to the next row and loop until the exclusive end.
        code.extend_from_slice(&[0x48, 0x83, 0xc1, 4, 0x48, 0x39, 0xd1, 0x72, 0, 0xc3]);
        let rejected = code.len();
        code[rejected - 2] = (1u8).wrapping_sub(rejected as u8);
        for i in 1..=9 {
            code[7 * i - 1] = (rejected - 7 * i) as u8;
        }
        code.extend_from_slice(&[0xb8, 99, 0, 0, 0, 0xc3]);
        m.write(at, &code).unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &args).unwrap(), 17);
        let blocks = &m.vm.code.blocks;
        let ids = entries.iter().map(|&pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap()).collect();
        (m, at, args, ids)
    }

    #[test]
    fn joined_guarded_search_observes_each_exit_and_secondary_entry() {
        let (mut m, at, args, ids) = guarded_scan();
        let before = m.vm.jit.loop_registers();
        m.vm.jit.join_entries(&m.vm.code.blocks, &ids).unwrap();
        let promoted = m.vm.jit.loop_registers() - before;
        assert!(promoted > 0);
        for i in 0..9 {
            m.w32(args[3] + 4 * i, 1).unwrap();
            assert_eq!(m.call(at, &args).unwrap(), 99);
            // A secondary entry skips all previous guards.
            let second = [args[0] + 4, args[1], args[2], args[3]];
            assert_eq!(m.call(at + 7 * (i + 1), &second).unwrap(), 17);
            m.w32(args[3] + 4 * i, 0).unwrap();
        }
        m.w32(args[0] + 4, 0).unwrap();
        m.w32(args[1] - 4, u32::MAX).unwrap();
        assert_eq!(m.call(at, &args).unwrap(), u64::MAX);
    }

    #[test]
    #[ignore = "manual joined guarded search timing"]
    fn joined_guarded_search_timing() {
        let (mut m, at, args, ids) = guarded_scan();
        m.vm.jit.join_entries(&m.vm.code.blocks, &ids).unwrap();
        m.w32(args[0] + 4, 0).unwrap();
        m.w32(args[1] - 4, u32::MAX).unwrap();
        let mut elapsed = [0.; 7];
        for e in &mut elapsed {
            let t = std::time::Instant::now();
            for _ in 0..64 {
                assert_eq!(m.call(at, &args).unwrap(), u64::MAX);
            }
            *e = t.elapsed().as_secs_f64() * 1e9 / (64. * 16384.);
        }
        elapsed.sort_by(f64::total_cmp);
        eprintln!("guards median={:.3} ns/element", elapsed[3]);
    }

    #[test]
    #[ignore = "manual joined-loop timing and code generation diagnostic"]
    fn joined_strided_reads_timing() {
        let at = 0x1_8000_0000;
        let base = 0x5_3000_0000;
        for stride in [4u8, 12, 32] {
            let mut m = Machine::new(Box::new(Empty), true).unwrap();
            let bytes = u64::from(stride) * 16384;
            m.map(at, 4096).unwrap();
            m.map(base, bytes).unwrap();
            // Read a signed column from consecutive records, stopping at
            // the first match or the exclusive end address.
            m.write(at, &[
                0x48, 0x63, 1, 0x4c, 0x39, 0xc0, 0x74, 9,
                0x48, 0x83, 0xc1, stride, 0x48, 0x39, 0xd1, 0x72, 0xef, 0xc3,
            ]).unwrap();
            m.executable(at, 4096).unwrap();
            m.start().unwrap();
            let end = base + bytes;
            m.write(base, &vec![0u8; bytes as usize]).unwrap();
            m.w32(end - u64::from(stride), u32::MAX).unwrap();
            let args = [base, end, 1];
            assert_eq!(m.call(at, &args).unwrap(), u64::MAX);
            let blocks = &m.vm.code.blocks;
            let ids = [at, at + 8].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
            m.vm.jit.il_dump = Some(String::new());
            m.vm.jit.join_entries(blocks, &ids).unwrap();
            let ir = m.vm.jit.il_dump.take().unwrap();
            if stride == 4 {
                eprintln!("{ir}");
            }
            let mut timings = [0.; 7];
            for t in &mut timings {
                let start = std::time::Instant::now();
                for _ in 0..512 {
                    assert_eq!(m.call(at, &args).unwrap(), u64::MAX);
                }
                *t = start.elapsed().as_secs_f64() * 1e9 / (512. * 16384.);
            }
            timings.sort_by(f64::total_cmp);
            eprintln!("stride={stride} median={:.3} ns/element", timings[3]);
        }
    }

    #[test]
    fn joined_store_loop_preserves_writes_registers_and_fault_pc() {
        use icicle_vm::{VmExit, cpu::ExceptionCode};
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        let at = 0x1_8000_0000;
        let end = 0x5_3000_1000;
        let base = end - 24;
        m.map(at, 4096).unwrap();
        m.map(end - 4096, 4096).unwrap();
        // A: mov [rcx],rdx; inc rdx; cmp rdx,r8; je done
        // B: add rcx,8; jmp A
        // done: mov rax,rdx; ret
        m.write(at, &[
            0x48, 0x89, 0x11, 0x48, 0xff, 0xc2, 0x4c, 0x39, 0xc2, 0x74, 6,
            0x48, 0x83, 0xc1, 8, 0xeb, 0xef, 0x48, 0x89, 0xd0, 0xc3,
        ]).unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &[base, 11, 14]).unwrap(), 14);
        let blocks = &m.vm.code.blocks;
        let ids = [at, at + 11].map(|pc| blocks.iter().position(|b| b.entry == Some(pc)).unwrap());
        let before = m.vm.jit.loop_registers();
        m.vm.jit.join_entries(blocks, &ids).unwrap();
        assert!(m.vm.jit.loop_registers() >= before + 2);
        assert_eq!(m.call(at + 11, &[base, 20, 22]).unwrap(), 22);
        assert_eq!(m.r64(base).unwrap(), 11);
        assert_eq!(m.r64(base + 8).unwrap(), 20);
        assert_eq!(m.r64(base + 16).unwrap(), 21);

        let frame = m.begin_call(at, &[base, 30, 33]).unwrap();
        assert!(matches!(m.vm.step(10), VmExit::InstructionLimit));
        assert_eq!(m.vm.cpu.read_pc(), at + 11);
        assert_eq!((m.reg(1), m.reg(2)), (base + 8, 32));
        assert_eq!(m.r64(base + 8).unwrap(), 31);
        assert_eq!(m.r64(base + 16).unwrap(), 21);
        m.end_call(frame);

        let frame = m.begin_call(at, &[base, 40, 44]).unwrap();
        assert_eq!(m.vm.run(), VmExit::UnhandledException((ExceptionCode::WriteUnmapped, end)));
        assert_eq!(m.vm.cpu.read_pc(), at);
        assert_eq!((m.reg(1), m.reg(2)), (end, 43));
        for i in 0..3 {
            assert_eq!(m.r64(base + 8 * i).unwrap(), 40 + i);
        }
        m.end_call(frame);
    }

    #[test]
    fn sampled_loop_joins_only_the_cycle_and_invalidates_all_its_entries() {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        m.vm.jit.sample_dispatches(true);
        let at = 0x1_8000_0000;
        m.map(at, 0x1000).unwrap();
        // xor eax,eax; jmp A; A: add eax,ecx; jmp B; B: dec ecx; jne A; ret
        m.write(
            at,
            &[
                0x31, 0xc0, 0xeb, 1, 0x90, 0x01, 0xc8, 0xeb, 1, 0x90, 0xff, 0xc9, 0x75, 0xf7, 0xc3,
            ],
        )
        .unwrap();
        m.executable(at, 0x1000).unwrap();
        m.start().unwrap();
        let n = 900_000u64;
        assert_eq!(m.call(at, &[n]).unwrap(), n * (n + 1) / 2 & 0xffff_ffff);
        assert_eq!(m.hot_loops.entries(), 2);
        publish_completed_joins(&mut m);
        let before = m.vm.jit.jit_hit;
        assert_eq!(m.call(at, &[10_000]).unwrap(), 50_005_000);
        assert!(m.vm.jit.jit_hit - before < 10);
        // The alternate entry starts with dec ecx, skipping the first addition.
        assert_eq!(m.call(at + 10, &[3]).unwrap(), 3);
        let id =
            m.vm.code
                .blocks
                .iter()
                .position(|b| b.entry == Some(at + 10))
                .unwrap();
        m.vm.jit.invalidate(id);
        assert!(!m.vm.jit.entry_points.contains_key(&(at + 5)));
        assert!(!m.vm.jit.entry_points.contains_key(&(at + 10)));
        assert!(m.vm.jit.entry_points.contains_key(&at));
        assert!(m.vm.jit.entry_points.contains_key(&(at + 14)));
        assert_eq!(m.call(at, &[3]).unwrap(), 6);
    }

    #[test]
    fn a_new_vm_relocates_prior_code_and_recompiles_changed_instructions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let run = |value: u8| {
            let hits = Arc::new(AtomicUsize::new(0));
            let cache = Count(Store::open(&root, b"image").unwrap(), hits.clone());
            let mut m = cranelift_jit::build_cached_module(Box::new(cache), || {
                Machine::new(Box::new(Empty), true)
            })
            .unwrap();
            let at = 0x1_8000_0000;
            m.map(at, 0x1000).unwrap();
            m.write(at, &[0xb8, value, 0, 0, 0, 0xc3]).unwrap();
            m.executable(at, 0x1000).unwrap();
            m.start().unwrap();
            assert_eq!(m.call(at, &[]).unwrap(), u64::from(value));
            drop(m);
            hits.load(Relaxed)
        };
        assert_eq!(run(42), 0);
        assert!(run(42) > 0);
        let before = fs::metadata(pack(&root)).unwrap().len();
        run(43);
        assert!(fs::metadata(pack(&root)).unwrap().len() > before);
        assert!(run(43) > 0);
    }

    #[test]
    fn cached_fault_exits_to_the_current_block_after_a_different_lift_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        let mut ids = Vec::new();
        for extra in [false, true] {
            let hits = Arc::new(AtomicUsize::new(0));
            let cache = Count(Store::open(&root, b"fault").unwrap(), hits.clone());
            let mut m = cranelift_jit::build_cached_module(Box::new(cache), || {
                Machine::new(Box::new(Empty), true)
            })
            .unwrap();
            let at = 0x1_8000_0000;
            m.map(at, 0x1000).unwrap();
            // mov rax,[rcx] from an unmapped guest address, then ret.
            m.write(at, &[0x48, 0x8b, 0x01, 0xc3]).unwrap();
            m.write(at + 64, &[0x31, 0xc0, 0xc3]).unwrap();
            m.executable(at, 0x1000).unwrap();
            m.start().unwrap();
            if extra {
                m.vm.lift(at + 64).unwrap();
            }
            let mut frame = m.begin_call(at, &[0]).unwrap();
            assert!(m.resume_call(&mut frame).is_err());
            assert_eq!(hits.load(Relaxed) > 0, extra);
            let block = m.vm.cpu.block_id;
            assert_eq!(m.vm.code.blocks[block as usize].entry, Some(at));
            ids.push(block);
        }
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn cached_code_reads_live_registers_and_reenters_the_current_host() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private");
        for (attempt, bias) in [5u64, 29, 13].into_iter().enumerate() {
            let hits = Arc::new(AtomicUsize::new(0));
            let cache = Count(Store::open(&root, b"callback").unwrap(), hits.clone());
            let mut m = cranelift_jit::build_cached_module(Box::new(cache), || {
                Machine::new(Box::new(Empty), true)
            })
            .unwrap();
            let at = 0x1_8000_0000;
            m.map(at, 0x1000).unwrap();
            // Call through the import slot. The callback invokes the guest again,
            // where AX overrides the low half of EAX before a full RAX read.
            m.write(
                at,
                &[
                    0x48, 0x83, 0xec, 0x28, 0xff, 0x15, 6, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3,
                ],
            )
            .unwrap();
            m.write(at + 24, &[0x89, 0xc8, 0x66, 0x89, 0xd0, 0xc3])
                .unwrap();
            m.executable(at, 0x1000).unwrap();
            m.start().unwrap();
            let slot = m.provide(
                "Test::Import",
                Arc::new(move |m| {
                    let args = [m.arg(0)?, m.arg(1)?];
                    Ok(crate::Out::Ret(m.call(at + 24, &args)? + bias))
                }),
            );
            m.w64(at + 16, slot).unwrap();
            let input = 0x1234_0000 + (bias << 16);
            assert_eq!(
                m.call(at, &[input, 0xcafe_0042]).unwrap(),
                input + 0x42 + bias
            );
            assert_eq!(hits.load(Relaxed) > 0, attempt != 0);
        }
    }
}
