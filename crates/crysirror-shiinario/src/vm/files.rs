// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Files, the background loader and settings files.

use std::collections::HashMap;
use std::sync::Arc;

use super::{FAIL, Instruction, Load, NEXT, R, Table, Vm, memory, sjis};

#[derive(Default)]
pub struct State {
    /// The settings file that 0104 chose.
    ini: String,
    open: HashMap<i32, File>,
    next: i32,
    /// Sizes of the blocks that opcodes made for the scripts (GlobalSize).
    pub sizes: HashMap<i32, i32>,
    loading: bool,
    loaded: i32,
    /// Root of the disc that 0A30 found.
    disc: Option<String>,
}

struct File {
    data: Arc<[u8]>,
    at: usize,
    /// Name to write to, for a file that is open for writing.
    path: Option<String>,
    changed: bool,
}

const GENERIC_WRITE: i32 = 0x4000_0000;

/// Where a path of the scripts leads.
pub enum Place {
    Save(String),
    Game(String),
}

/// Save folder as the scripts see it. It never names a folder of the host.
pub const DATA_PATH: &str = "C:\\ShiinaRio\\";
const DISC: &str = "Q:\\";

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}
fn strip_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let head = path.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &path[prefix.len()..])
}

/// Value of a key, looked up as GetPrivateProfileString does it.
pub fn ini_value(data: &[u8], section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for raw in sjis(data).split('\n') {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name.eq_ignore_ascii_case(section);
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim().eq_ignore_ascii_case(key)
        {
            return Some(value.to_owned());
        }
    }
    None
}
/// The first section, where the engine keeps its own settings.
pub fn first_section(data: &[u8]) -> Option<String> {
    sjis(data).split('\n').find_map(|l| {
        l.trim().strip_prefix('[')?.strip_suffix(']').map(str::to_owned)
    })
}
pub fn ini_int(data: &[u8], section: &str, key: &str) -> Option<i32> {
    ini_value(data, section, key).map(|v| super::core::atoi(v.as_bytes()))
}

const LIMIT: usize = 0x1000_0000;

/// Address and bytes of the banks in a flag file.
const GAME: [(i32, usize); 2] = [(memory::S, 1000), (memory::A, 4000)];
const SYSTEM: [(i32, usize); 1] = [(memory::B, 4000)];

impl Vm {
    /// 0136 turns the coding of flag files off.
    fn codes_flags(&self) -> bool {
        self.global_or(0x48_80d0, 1) != 0
    }
    fn read_flags(&mut self, c: usize, i: &Instruction, banks: &[(i32, usize)]) -> R {
        let path = self.text(c, i, 0)?;
        let size: usize = banks.iter().map(|b| b.1).sum();
        let data = self.read_script_file(&path).filter(|d| d.len() == size + 8);
        let Some(data) = data else { return Ok(FAIL) };
        // The original does not look at the sum behind the seed.
        let key = if self.codes_flags() { data[size] ^ 0xb1 ^ 0xf4 } else { 0 };
        let mut at = 0;
        for &(address, bytes) in banks {
            let bank: Vec<u8> = data[at..at + bytes].iter().map(|b| b ^ key).collect();
            self.mem.write(address, &bank);
            at += bytes;
        }
        Ok(NEXT)
    }
    fn write_flags(&mut self, c: usize, i: &Instruction, banks: &[(i32, usize)]) -> R {
        let path = self.text(c, i, 0)?;
        let mut data = Vec::new();
        for &(address, bytes) in banks {
            data.extend(self.mem.vec(address, bytes));
        }
        let mut tail = [0; 8];
        if self.codes_flags() {
            let seed = self.rand() as u8;
            let sum: u32 = data.iter().map(|b| u32::from(b ^ 0xd3)).sum();
            data.iter_mut().for_each(|b| *b ^= seed ^ 0xf4);
            tail[0] = seed ^ 0xb1;
            tail[4..].copy_from_slice(&(sum ^ 0x4bc5_7d21).to_le_bytes());
        }
        data.extend(tail);
        Ok(if self.write_script_file(&path, &data) { NEXT } else { FAIL })
    }

    pub fn place(&self, path: &str) -> Option<Place> {
        if strip_prefix(path, DATA_PATH).is_some() {
            return Some(Place::Save(file_name(path).into()));
        }
        // Any other absolute path is refused.
        (!path.contains(':')).then(|| Place::Game(path.into()))
    }

    pub(crate) fn read_archive(&mut self, name: &str) -> Option<Arc<[u8]>> {
        self.host.read_file(name)
    }

    pub fn read_script_file(&mut self, path: &str) -> Option<Arc<[u8]>> {
        match self.place(path)? {
            Place::Save(name) => self.host.read_save(&name).map(Into::into),
            Place::Game(name) => {
                self.host.read_file(&name).or_else(|| self.host.read_loose(&name))
            }
        }
    }
    pub fn script_file_size(&mut self, path: &str) -> Option<u64> {
        match self.place(path)? {
            Place::Save(name) => self.host.read_save(&name).map(|d| d.len() as u64),
            Place::Game(name) => {
                self.host.file_size(&name).or_else(|| self.host.loose_size(&name))
            }
        }
    }
    /// Only save files are written, and only after AA82.
    pub fn write_script_file(&mut self, path: &str, data: &[u8]) -> bool {
        if !self.vars.writes {
            return true;
        }
        match self.place(path) {
            Some(Place::Save(name)) => self.host.write_save(&name, data),
            _ => false,
        }
    }
    /// The save folder and the folders in it are always there.
    fn is_save_folder(path: &str) -> bool {
        let folder = DATA_PATH.trim_end_matches('\\');
        let Some(rest) = strip_prefix(path, folder) else { return false };
        let inner = rest.trim_end_matches(['\\', '/']);
        inner.is_empty() || rest.starts_with(['\\', '/']) && !file_name(inner).contains('.')
    }

    pub fn rio_int(&mut self, key: &str, other: i32) -> i32 {
        let Some(data) = self.host.read_loose("RIO.INI") else { return other };
        first_section(&data).and_then(|s| ini_int(&data, &s, key)).unwrap_or(other)
    }

    /// A block with the file, whose size the scripts can ask for.
    pub(crate) fn place_file(&mut self, data: &[u8]) -> R {
        let at = self.alloc_copy(data)?;
        self.files.sizes.insert(at, data.len() as i32);
        self.globals.insert(0x4c_4514, data.len() as i32);
        Ok(at)
    }

    /// Take the file of the background loader into script memory.
    fn finish_loading(&mut self) -> R<bool> {
        if !self.files.loading {
            return Ok(true);
        }
        match self.host.poll_load() {
            Load::Pending => Ok(false),
            Load::Ready(data) => {
                self.files.loading = false;
                self.files.loaded = match data {
                    Some(d) => self.place_file(&d)?,
                    None => 0,
                };
                Ok(true)
            }
        }
    }

    /// Size of a file on the disc that the player stands in for: the number
    /// that the script is about to compare the size with, so its check holds.
    fn disc_size(&mut self, c: usize, i: &Instruction, path: &str) -> R<Option<i32>> {
        let Some(root) = self.files.disc.clone() else { return Ok(None) };
        if strip_prefix(path, &root).is_none() {
            return Ok(None);
        }
        let mut at = i.address.wrapping_add(i.length);
        for _ in 0..8 {
            let Ok(next) = self.decode(c, at) else { break };
            at = at.wrapping_add(next.length);
            if matches!(next.op, 0x01f4 | 0x01fe) {
                let sets = |k: usize| i.args[1..].contains(&next.args[k]);
                let (left, right) = (sets(0), sets(1));
                if left == right {
                    continue;
                }
                let n = self.v(c, &next, usize::from(left))?;
                let cmp = match (left, next.raw[0]) {
                    (false, 2) => 4,
                    (false, 3) => 5,
                    (false, 4) => 2,
                    (false, 5) => 3,
                    (_, cmp) => cmp,
                };
                return Ok(Some(match cmp {
                    3 => n.wrapping_add(1),
                    5 => n.wrapping_sub(1),
                    7 => 1,
                    _ => n,
                }));
            }
            if !next.targets.is_empty() || matches!(next.op, 0 | 0x0258 | 0x0267 | 0x026d) {
                break;
            }
        }
        Ok(Some(1))
    }

    /// GlobalFree of a block that the scripts were given.
    pub(crate) fn free_block(&mut self, block: i32) {
        if block == 0 {
            return;
        }
        self.files.sizes.remove(&block);
        self.disown_picture(block);
        self.mem.release(block);
    }
}

pub fn register(t: &mut Table) {
    t.on(0x010e, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        let found = vm.script_file_size(&path).is_some() || Vm::is_save_folder(&path);
        vm.set(c, i, 1, found.into())
    });
    // Whether a file opens from one archive.
    t.on(0x0113, |vm, c, i| {
        let archive = vm.v(c, i, 0)?;
        let path = vm.text(c, i, 1)?;
        let size = if archive == 0 {
            vm.script_file_size(&path)
        } else {
            let archive = vm.page.decode(&vm.mem.cstr(archive));
            vm.host.member_size(&archive, &path)
        };
        vm.set(c, i, 2, size.is_some().into())
    });
    // Size and packed size from the index.
    t.on(0x0158, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        let size = match vm.disc_size(c, i, &path)? {
            Some(n) => n,
            None => match vm.script_file_size(&path) {
                Some(n) => n as i32,
                None => return Ok(FAIL),
            },
        };
        vm.set(c, i, 1, size)?;
        vm.set(c, i, 2, size)
    });
    t.on(0x0154, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        let write = vm.v(c, i, 1)? & GENERIC_WRITE != 0;
        let Some(data) = vm.read_script_file(&path) else { return Ok(FAIL) };
        let handle = 0x100 + vm.files.next;
        vm.files.next += 1;
        let size = data.len() as i32;
        let path = write.then_some(path);
        vm.files.open.insert(handle, File { data, at: 0, path, changed: false });
        vm.set(c, i, 2, 0)?;
        vm.set(c, i, 3, size)?;
        vm.set(c, i, 4, size)?;
        vm.set(c, i, 5, handle)
    });
    t.on(0x0156, |vm, c, i| {
        let [handle, buffer, n] = vm.vs(c, i)?;
        let Some(file) = vm.files.open.get_mut(&handle) else { return Ok(FAIL) };
        let start = file.at.min(file.data.len());
        let end = start.saturating_add(n.max(0) as usize).min(file.data.len());
        vm.mem.write(buffer, &file.data[start..end]);
        let count = end - start;
        file.at += count;
        vm.set(c, i, 3, count as i32)
    });
    t.on(0x0155, |vm, c, i| {
        let handle = vm.v(c, i, 0)?;
        let Some(file) = vm.files.open.remove(&handle) else { return Ok(FAIL) };
        if let Some(path) = file.path.filter(|_| file.changed)
            && !vm.write_script_file(&path, &file.data)
        {
            return Ok(FAIL);
        }
        Ok(NEXT)
    });
    // WriteFile. The file reaches the save folder when it is closed.
    t.on(0x0157, |vm, c, i| {
        let [handle, buffer, n] = vm.vs(c, i)?;
        let Some(file) = vm.files.open.get_mut(&handle) else { return Ok(FAIL) };
        let n = n.max(0) as usize;
        if file.path.is_none() || n > LIMIT || file.at > LIMIT - n {
            return Ok(FAIL);
        }
        let mut data = file.data.to_vec();
        data.resize(data.len().max(file.at + n), 0);
        vm.mem.read(buffer, &mut data[file.at..file.at + n]);
        file.data = data.into();
        file.at += n;
        file.changed |= n > 0;
        vm.set(c, i, 3, n as i32)
    });
    // SetFilePointer: from the start, from here or from the end.
    t.on(0x0159, |vm, c, i| {
        let [handle, distance, origin] = vm.vs(c, i)?;
        let Some(file) = vm.files.open.get_mut(&handle) else { return Ok(FAIL) };
        let base = match origin {
            0 => 0,
            1 => file.at as i64,
            2 => file.data.len() as i64,
            _ => return Ok(FAIL),
        };
        let at = base + i64::from(distance);
        if !(0..=LIMIT as i64).contains(&at) {
            return Ok(FAIL);
        }
        file.at = at as usize;
        vm.set(c, i, 3, at as i32)
    });
    // The banks of flags S and A, or the bank B that all save files share.
    t.on(0x0138, |vm, c, i| vm.read_flags(c, i, &GAME));
    t.on(0x0139, |vm, c, i| vm.write_flags(c, i, &GAME));
    t.on(0x013a, |vm, c, i| vm.read_flags(c, i, &SYSTEM));
    t.on(0x013b, |vm, c, i| vm.write_flags(c, i, &SYSTEM));
    t.on(0x0123, |vm, c, i| {
        let path = vm.text(c, i, 0)? + &vm.text(c, i, 1)?;
        if let Some(Place::Save(name)) = vm.place(&path)
            && vm.vars.writes
        {
            vm.host.delete_save(&name);
        }
        Ok(NEXT)
    });
    t.on(0x00d2, |vm, c, i| {
        let [buffer, n] = vm.vs(c, i)?;
        let path = vm.text(c, i, 2)?;
        let data = vm.mem.vec(buffer, n.clamp(0, 0x1000_0000) as usize);
        Ok(if vm.write_script_file(&path, &data) { NEXT } else { FAIL })
    });
    t.on(0x0104, |vm, c, i| {
        vm.files.ini = vm.text(c, i, 0)?;
        Ok(NEXT)
    });
    // A number of the settings file, or what the variable already has.
    t.on(0x0107, |vm, c, i| {
        let (section, key) = (vm.text(c, i, 0)?, vm.text(c, i, 1)?);
        let other = vm.v(c, i, 2)?;
        let name = vm.files.ini.clone();
        let data = vm.host.read_loose(&name);
        let v = data.and_then(|d| ini_int(&d, &section, &key)).unwrap_or(other);
        vm.set(c, i, 2, v)
    });
    // Read into memory the scripts have, or into a new block.
    t.on(0x00c8, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        let Some(data) = vm.read_script_file(&path) else { return Ok(FAIL) };
        vm.globals.insert(0x4c_4514, data.len() as i32);
        let at = vm.v(c, i, 1)?;
        vm.mem.write(at, &data);
        Ok(NEXT)
    });
    t.on(0x00c9, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        let Some(data) = vm.read_script_file(&path) else { return Ok(FAIL) };
        let at = vm.place_file(&data)?;
        vm.set(c, i, 1, at)
    });
    // The background loader: start, still busy, take the data, wait.
    t.on(0x00ce, |vm, c, i| {
        if !vm.finish_loading()? {
            return vm.again(c);
        }
        let path = vm.text(c, i, 0)?;
        if let Some(Place::Game(name)) = vm.place(&path)
            && vm.host.begin_load(&name)
        {
            vm.files.loading = true;
            vm.files.loaded = 0;
            return Ok(NEXT);
        }
        let Some(data) = vm.read_script_file(&path) else { return Ok(FAIL) };
        vm.files.loaded = vm.place_file(&data)?;
        Ok(NEXT)
    });
    t.on(0x00cf, |vm, c, i| {
        let busy = !vm.finish_loading()?;
        vm.set(c, i, 0, busy.into())
    });
    t.on(0x00d0, |vm, c, i| {
        if !vm.finish_loading()? {
            return vm.again(c);
        }
        let at = vm.files.loaded;
        vm.set(c, i, 0, at)
    });
    t.on(0x00d1, |vm, c, _| if vm.finish_loading()? { Ok(NEXT) } else { vm.again(c) });
    // Mounting: every archive of the game is open from the start.
    t.on(0x00dd, |vm, c, i| vm.v(c, i, 0).map(|_| NEXT));
    t.on(0x00df, |vm, c, i| vm.v(c, i, 0).map(|_| NEXT));
    // The drive with the disc. Every file is installed, so the scripts only
    // check that it is there.
    t.on(0x0a30, |vm, c, i| {
        vm.v(c, i, 0)?;
        let to = vm.v(c, i, 1)?;
        vm.files.disc = Some(DISC.into());
        vm.mem.write_cstr(to, DISC.as_bytes());
        Ok(NEXT)
    });
    t.on(0x0a31, |vm, c, i| {
        let path = vm.text(c, i, 0)?;
        if path.is_empty() || vm.files.disc.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(&path)) {
            return Ok(NEXT);
        }
        Err(vm.error(c, "Extra data folder outside the game"))
    });
    // The folder of the game, where 2.34 puts its save files.
    t.on(0x0a28, |vm, c, i| {
        let to = vm.v(c, i, 0)?;
        vm.mem.write_cstr(to, DATA_PATH.as_bytes());
        Ok(NEXT)
    });
}
