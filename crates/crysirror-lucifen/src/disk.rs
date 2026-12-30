// SPDX-License-Identifier: MPL-2.0
//! Files, folders, archives and the dialogs that choose them.
//!
//! Scripts see one folder, [`HOME`]. Reading looks at the save store first and
//! at the installed game then; writing always goes to the save store. A path
//! outside the folder has no file. Every read is done by a worker: a call that
//! needs one waits and is asked again.
use crate::{
    memory::{decode, encode},
    player::{Answer, Args, Halt, Player, given, unhandled},
    surface::Surface,
};
use anyhow::{Result, ensure};
use crysirror_core::{
    Error,
    path::Mount,
    service::{
        CivilTime, DesktopDialogFilter, DesktopDialogKind, DesktopPath, DesktopRequest, DesktopRequestJob,
        DesktopRequestState, DesktopResponse, HostServices, WallpaperPlacement, civil_weekday,
    },
};
use crysirror_image::{ImageSurface, bmp_encode};
use crysirror_tasks::Task;
use std::{collections::BTreeMap, sync::Arc};

/// Where the scripts believe the game is installed.
pub(crate) const HOME: &str = "C:\\GAME\\";
const LONGEST: usize = 64 << 20;

fn lead(byte: u8) -> bool {
    matches!(byte, 0x81..=0x9F | 0xE0..=0xFC)
}

/// The positions of single bytes that satisfy a test, and the letters passed.
fn marks(text: &[u8], test: impl Fn(u8) -> bool) -> Vec<usize> {
    let (mut at, mut found) = (0, vec![]);
    while at < text.len() {
        if lead(text[at]) {
            at += 2;
            continue;
        }
        if test(text[at]) {
            found.push(at);
        }
        at += 1;
    }
    found
}

fn separators(text: &[u8]) -> Vec<usize> {
    marks(text, |b| matches!(b, b'\\' | b'/'))
}

/// Cuts the last part of a path; the separator before it stays.
pub(crate) fn parent(path: &[u8]) -> Option<&[u8]> {
    let mut marks = separators(path);
    if path.len() < 3 {
        return None;
    }
    let share = path.starts_with(b"\\\\");
    let last = marks.pop()?;
    let before = marks.pop();
    if share && before == Some(0) {
        return Some(path);
    }
    let before = before.filter(|at| !share || *at != 1);
    if last + 1 == path.len() { Some(before.map_or(path, |at| &path[..=at])) } else { Some(&path[..=last]) }
}

/// The last part of a path, of a folder as well.
pub(crate) fn last_part(path: &[u8]) -> Vec<u8> {
    let mut marks = separators(path);
    let share = path.starts_with(b"\\\\");
    let last = marks.pop();
    let before = marks.pop();
    if share && before == Some(0) {
        return path.into();
    }
    let before = before.filter(|at| !share || *at != 1);
    match (last, before) {
        (Some(last), Some(before)) if last + 1 == path.len() => path[before + 1..last].into(),
        (Some(last), _) if last + 1 < path.len() => path[last + 1..].into(),
        _ => path.into(),
    }
}

fn like(name: &str, mask: &str) -> bool {
    if mask == "*.*" {
        return true;
    }
    let (name, mask): (Vec<char>, Vec<char>) =
        (name.to_uppercase().chars().collect(), mask.to_uppercase().chars().collect());
    let (mut n, mut m, mut star) = (0, 0, None);
    while n < name.len() {
        if m < mask.len() && mask[m] == '*' {
            star = Some((m, n));
            m += 1;
        } else if m < mask.len() && (mask[m] == '?' || mask[m] == name[n]) {
            (n, m) = (n + 1, m + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (n, m) = (from + 1, at + 1);
        } else {
            return false;
        }
    }
    mask[m..].iter().all(|c| *c == '*')
}

/// A complete path from one that may be relative to a folder.
fn complete(name: &str, base: &str) -> Option<String> {
    let name = name.replace('/', "\\");
    if name.starts_with("\\\\") || name.contains(':') {
        return Some(name);
    }
    let (mut base, mut rest) = (base.to_owned(), name.as_str());
    loop {
        if let Some(after) = rest.strip_prefix("..\\") {
            let up = base.trim_end_matches('\\').rfind('\\')?;
            base.truncate(up + 1);
            rest = after;
        } else if let Some(after) = rest.strip_prefix(".\\") {
            rest = after;
        } else {
            break;
        }
    }
    Some(base + rest.trim_start_matches('\\'))
}

/// The part of a complete path below [`HOME`].
fn inside(path: &str) -> Option<&str> {
    let head = path.get(..HOME.len())?;
    head.eq_ignore_ascii_case(HOME).then(|| &path[HOME.len()..])
}

#[derive(Clone, Copy)]
struct Facts {
    size: u64,
    modified_ms: Option<i64>,
    folder: bool,
}

#[derive(Clone)]
struct Found {
    name: String,
    facts: Facts,
    /// Where the script finds the name, once it asked.
    text: i32,
}

/// A file object of a script.
#[derive(Default)]
struct Open {
    path: String,
    bytes: Vec<u8>,
    at: usize,
    readable: bool,
    writable: bool,
    changed: bool,
    /// The whole file in the memory of the scripts.
    copy: u32,
    name: u32,
}

struct Mounted {
    /// Path of the archive without its extension, as a folder.
    folder: String,
    id: i32,
    entries: Vec<Found>,
}

struct Slot {
    name: String,
    address: u32,
    length: i32,
    done: bool,
}

struct Ask {
    title: Vec<u8>,
    label: Vec<u8>,
    wide_only: bool,
    longest: usize,
    width: i32,
    at: [i32; 2],
}
impl Default for Ask {
    fn default() -> Self {
        Self { title: vec![], label: vec![], wide_only: false, longest: 0, width: 0, at: [-1; 2] }
    }
}

pub(crate) struct Disk {
    /// The folder of relative names.
    base: String,
    base_text: u32,
    /// More folders to look in.
    folders: Vec<(String, i32)>,
    archives: Vec<Mounted>,
    open: BTreeMap<i32, Open>,
    listed: Vec<Found>,
    slots: Vec<Option<Slot>>,
    ask: Ask,
    prompt: Option<crate::dialog::Prompt>,
    looking: BTreeMap<String, Task<Option<Facts>>>,
    searching: Option<Task<Vec<Found>>>,
    desktop: Option<Box<dyn DesktopRequestJob>>,
}
impl Default for Disk {
    fn default() -> Self {
        Self {
            base: HOME.into(),
            base_text: 0,
            folders: vec![],
            archives: vec![],
            open: BTreeMap::new(),
            listed: vec![],
            slots: vec![],
            ask: Ask::default(),
            prompt: None,
            looking: BTreeMap::new(),
            searching: None,
            desktop: None,
        }
    }
}

/// Waits for a task that is kept until it is done.
fn done<T: Send + 'static>(slot: &mut Option<Task<T>>) -> Answer<Option<T>> {
    let Some(task) = slot else { return Ok(None) };
    let answer = task.poll_owner();
    if !matches!(answer, Ok(None)) {
        *slot = None;
    }
    answer?.map(Some).ok_or(Halt::Wait)
}

impl Player {
    /// Complete paths a name may stand for, in the order they are tried.
    fn places(&self, name: &str) -> Vec<String> {
        let mut out: Vec<_> = complete(name, &self.disk.base).into_iter().collect();
        if !name.contains(':') && !name.starts_with("\\\\") {
            out.extend(self.disk.folders.iter().filter_map(|(folder, _)| complete(name, folder)));
        }
        out
    }

    fn facts(&mut self, path: &str) -> Answer<Option<Facts>> {
        let Some(own) = inside(path) else { return Ok(None) };
        if let Some(entry) = self.store.get(own) {
            return Ok(Some(Facts { size: entry.bytes.len() as u64, modified_ms: Some(entry.modified_ms), folder: false }));
        }
        if !self.disk.looking.contains_key(own) {
            let (names, name) = (self.files.names.clone(), own.to_owned());
            let task = self.files.spawn(move |_| names.facts(&name).map(|found| {
                found.map(|(size, modified_ms, folder)| Facts { size, modified_ms, folder })
            }))?;
            self.disk.looking.insert(own.to_owned(), task);
        }
        let mut task = self.disk.looking.remove(own);
        let answer = done(&mut task);
        if let Some(task) = task {
            self.disk.looking.insert(own.to_owned(), task);
        }
        Ok(answer?.flatten())
    }

    /// The first file of a name, with its complete path.
    fn look_up(&mut self, name: &str) -> Answer<Option<(String, Facts)>> {
        for path in self.places(name) {
            if let Some(facts) = self.facts(&path)? {
                return Ok(Some((path, facts)));
            }
        }
        Ok(None)
    }

    /// The bytes of a file, with its complete path.
    fn read_whole(&mut self, name: &str) -> Answer<Option<(String, Arc<[u8]>)>> {
        let Some((path, facts)) = self.look_up(name)? else { return Ok(None) };
        let Some(own) = inside(&path).filter(|_| !facts.folder) else { return Ok(None) };
        let bytes = match self.store.get(own) {
            Some(entry) => Some(entry.bytes.clone()),
            None => self.files.bytes(own)?,
        };
        Ok(bytes.map(|bytes| (path, bytes)))
    }

    /// Writes a file below the game's folder. False when it is elsewhere.
    pub fn write_whole(&mut self, name: &str, bytes: Vec<u8>) -> bool {
        let path = complete(name, &self.disk.base);
        let Some(own) = path.as_deref().and_then(inside).filter(|own| !own.is_empty() && !own.ends_with('\\')) else {
            return false;
        };
        let now = self.unix_ms();
        self.store.put(own, bytes, now);
        true
    }

    /// Puts what was written to an open file into the save store.
    fn settle(&mut self, id: i32) {
        let Some(file) = self.disk.open.get_mut(&id).filter(|file| file.changed) else { return };
        file.changed = false;
        let (path, bytes) = (file.path.clone(), file.bytes.clone());
        self.write_whole(&path, bytes);
    }

    pub fn settle_files(&mut self) {
        for id in self.disk.open.keys().copied().collect::<Vec<_>>() {
            self.settle(id);
        }
    }

    /// Closes the file but keeps the object.
    fn close(&mut self, id: i32) -> Result<()> {
        self.settle(id);
        if let Some(file) = self.disk.open.get_mut(&id) {
            for block in [file.copy, file.name] {
                if block != 0 {
                    self.machine.memory.free(block)?;
                }
            }
            *file = Open::default();
        }
        Ok(())
    }

    /// Every file of a folder, for a list or for an archive.
    fn search(&mut self, folder: &str, mask: &str, kinds: u8, deep: bool) -> Answer<Vec<Found>> {
        if self.disk.searching.is_none() {
            let own = inside(folder).map(str::to_owned);
            let stored: Vec<_> = match &own {
                Some(own) => self.store.below(own),
                None => vec![],
            };
            let (names, mask) = (self.files.names.clone(), mask.to_owned());
            self.disk.searching = Some(self.files.spawn(move |cancel| {
                let Some(own) = own else { return Ok(vec![]) };
                let mut all: BTreeMap<String, Found> = BTreeMap::new();
                let mut wait = vec![String::new()];
                while let Some(at) = wait.pop() {
                    cancel.check()?;
                    for name in names.members(&format!("{own}{at}"))? {
                        let name = format!("{at}{name}");
                        let Some((size, modified_ms, folder)) = names.facts(&format!("{own}{name}"))? else { continue };
                        ensure!(all.len() < 65_536, "Lucifen folder is too large");
                        let facts = Facts { size, modified_ms, folder };
                        let name = if folder { name + "\\" } else { name };
                        if folder && deep {
                            wait.push(name.clone());
                        }
                        all.insert(name.to_uppercase(), Found { name, facts, text: 0 });
                    }
                }
                for (name, size, modified_ms) in stored {
                    let folder = name.contains('\\');
                    if !folder || deep {
                        let facts = Facts { size, modified_ms: Some(modified_ms), folder: false };
                        all.insert(name.to_uppercase(), Found { name: name.clone(), facts, text: 0 });
                    }
                    if folder {
                        let name = name[..=name.find('\\').unwrap_or(0)].to_owned();
                        let facts = Facts { size: 0, modified_ms: Some(modified_ms), folder: true };
                        all.entry(name.to_uppercase()).or_insert(Found { name, facts, text: 0 });
                    }
                }
                let (folders, files): (Vec<_>, Vec<_>) = all.into_values().partition(|found| found.facts.folder);
                let mut out = if kinds == 0 { vec![] } else { folders };
                if kinds != 2 {
                    let last = |name: &str| name.rfind('\\').map_or(0, |at| at + 1);
                    out.extend(files.into_iter().filter(|found| like(&found.name[last(&found.name)..], &mask)));
                }
                Ok(out)
            })?);
        }
        Ok(done(&mut self.disk.searching)?.unwrap_or_default())
    }

    fn forget(&mut self, list: Vec<Found>) -> Result<()> {
        list.iter().filter(|found| found.text != 0).try_for_each(|found| self.machine.memory.free(found.text as u32))
    }

    fn keep_text(&mut self, text: &str) -> Result<i32> {
        Ok(self.machine.memory.store(&[&encode(text)[..], &[0]].concat())? as i32)
    }

    fn time_of(&self, modified_ms: Option<i64>) -> Answer<Option<CivilTime>> {
        let offset = self.civil()?.utc_offset_seconds;
        Ok(modified_ms.and_then(|ms| CivilTime::from_unix_ms(self.client, ms, offset)))
    }

    /// Asks the desktop of the player. `None` where there is no such service.
    fn desktop(&mut self, h: &mut dyn HostServices, request: impl FnOnce() -> DesktopRequest) -> Answer<Option<DesktopResponse>> {
        if self.disk.desktop.is_none() {
            let request = request();
            let begun = request.validate().and_then(|()| h.begin_desktop_request(self.client, request));
            match begun {
                Ok(job) => self.disk.desktop = Some(job),
                Err(error @ (Error::Unsupported(_) | Error::Invalid(_))) => {
                    log::warn!("Lucifen: {error}");
                    return Ok(None);
                }
                Err(error) => return Err(anyhow::Error::from(error).into()),
            }
        }
        let state = self.disk.desktop.as_mut().map(|job| job.poll());
        if matches!(state, Some(Ok(DesktopRequestState::Pending))) {
            return Err(Halt::Wait);
        }
        self.disk.desktop = None;
        match state {
            Some(Ok(DesktopRequestState::Ready(response))) => Ok(Some(response)),
            Some(Err(error)) => {
                log::warn!("Lucifen: {error}");
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Lets the player choose a file or a folder.
    fn pick_path(&mut self, h: &mut dyn HostServices, kind: DesktopDialogKind, texts: [i32; 3]) -> Answer<Option<String>> {
        let read = |at: i32| if at == 0 { Ok(String::new()) } else { self.text(at) };
        let [title, initial, filter] = [read(texts[0])?, read(texts[1])?, read(texts[2])?];
        let initial = complete(&initial, &self.disk.base)
            .and_then(|path| inside(&path).map(|own| own.trim_end_matches('\\').replace('\\', "/")))
            .map(|relative| DesktopPath { mount: Mount::Save, relative });
        let parts: Vec<_> = filter.split('\t').filter(|part| !part.is_empty()).collect();
        let mut filters = vec![];
        for pair in parts.chunks_exact(2) {
            for mask in pair[1].split(';') {
                let extension = mask.trim_start_matches("*.");
                if extension != "*" {
                    filters.push(DesktopDialogFilter { label: pair[0].into(), extension: extension.into() });
                }
            }
        }
        let answer = self.desktop(h, || DesktopRequest::FileDialog {
            kind,
            title,
            initial,
            initial_special: None,
            default_name: String::new(),
            filters,
        })?;
        Ok(match answer {
            Some(DesktopResponse::Selection(Some(path))) => {
                Some(format!("{HOME}{}", path.relative.replace('/', "\\")))
            }
            _ => None,
        })
    }

    fn archive(&self, id: i32) -> Option<&Mounted> {
        self.disk.archives.iter().find(|archive| archive.id == id)
    }

    /// Encodes a bitmap by the kind its name asks for.
    pub fn save_bitmap(&mut self, id: i32, name: i32, quality: i32) -> Answer {
        let Some(surface) = self.source(id) else { return Ok(-1) };
        let name = self.text(name)?;
        let (width, height) = (surface.width as u32, surface.height as u32);
        let opaque = surface.depth() < 32;
        let picture = ImageSurface { width, height, rgba: surface.upload(opaque).to_vec() };
        let bytes = match name.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
            Some("bmp" | "dib") => {
                let depth = if opaque { bmp_encode::BmpDepth::Bgr24 } else { bmp_encode::BmpDepth::Bgra32 };
                bmp_encode::encode_bmp(width, height, &picture.rgba, depth)?
            }
            Some("png") => crysirror_image::encode_png(&picture)?,
            Some("jpg" | "jpeg") => crysirror_image::encode_jpeg(&picture, quality.clamp(1, 100) as u8)?,
            Some("tga") => crysirror_image::encode_tga(&picture)?,
            _ => return Ok(1),
        };
        Ok(if self.write_whole(&name, bytes) { 0 } else { -3 })
    }

    pub fn disk_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args, at: u32) -> Answer {
        let truth = |v: bool| Ok(i32::from(v));
        let [one, two, three, four, ..] = a;
        let kept = |list: &[Found], n: i32| usize::try_from(n).ok().and_then(|n| list.get(n).cloned());
        match id {
            // A line of text the player types.
            0x47 => {
                if one == 0 {
                    return Ok(2);
                }
                if self.disk.prompt.is_none() {
                    let ask = &self.disk.ask;
                    self.disk.prompt = Some(crate::dialog::Prompt::open(
                        h,
                        self.client,
                        [&decode(&ask.title), &decode(&ask.label), &self.text(one)?],
                        ask.width,
                        ask.at,
                        self.config.canvas,
                    )?);
                }
                let prompt = self.disk.prompt.as_mut().ok_or(Halt::Wait)?;
                let typed = prompt.poll(h)?.ok_or(Halt::Wait)?;
                self.disk.prompt = None;
                let ask = &self.disk.ask;
                let mut typed = encode(&typed.unwrap_or_default()).into_owned();
                if ask.wide_only && !marks(&typed, |_| true).is_empty() {
                    typed.clear();
                }
                if ask.longest > 0 {
                    typed.truncate(ask.longest);
                }
                if typed.is_empty() {
                    return Ok(1);
                }
                self.machine.memory.set_raw(one, &typed)?;
                Ok(0)
            }
            0x48 => {
                if one != 0 {
                    self.disk.ask.title = self.machine.memory.raw(one)?.to_vec();
                }
                if two != 0 {
                    self.disk.ask.label = self.machine.memory.raw(two)?.to_vec();
                }
                let ask = &mut self.disk.ask;
                // The fifth byte turns the input method on; the host does it.
                (ask.wide_only, ask.longest) = (three & 255 != 0, (four & 255) as usize);
                (ask.width, ask.at) = (a[5], [a[6], a[7]]);
                Ok(0)
            }
            0x5A => {
                if let Some(mut path) = complete(&self.text(one)?, HOME) {
                    if !path.ends_with('\\') {
                        path.push('\\');
                    }
                    self.disk.base = path;
                }
                Ok(0)
            }
            0x5B => {
                if self.disk.base_text != 0 {
                    self.machine.memory.free(self.disk.base_text)?;
                }
                let text = self.disk.base.clone();
                self.disk.base_text = self.keep_text(&text)? as u32;
                Ok(self.disk.base_text as i32)
            }
            0x5C => {
                let Some(mut path) = complete(&self.text(one)?, &self.disk.base) else { return Ok(1) };
                if !path.ends_with('\\') {
                    path.push('\\');
                }
                let at = if two & 255 != 0 { self.disk.folders.len() } else { 0 };
                self.disk.folders.insert(at, (path.to_lowercase(), 0));
                Ok(0)
            }
            0x5D => {
                let folders = &self.disk.folders;
                let at = if one != 0 {
                    let Some(mut path) = complete(&self.text(one)?, &self.disk.base) else { return Ok(1) };
                    if !path.ends_with('\\') {
                        path.push('\\');
                    }
                    folders.iter().position(|(folder, _)| *folder == path.to_lowercase())
                } else if two < 0 {
                    folders.len().checked_sub(1)
                } else {
                    Some(two as usize).filter(|n| *n < folders.len())
                };
                let Some(at) = at else { return Ok(-1) };
                let (_, text) = self.disk.folders.remove(at);
                if text != 0 {
                    self.machine.memory.free(text as u32)?;
                }
                Ok(0)
            }
            0x5E => {
                if one < -1 {
                    return Ok(self.disk.folders.len() as i32);
                }
                let at = if one < 0 { self.disk.folders.len().wrapping_sub(1) } else { one as usize };
                let Some((folder, text)) = self.disk.folders.get(at).cloned() else { return Ok(0) };
                if text != 0 {
                    return Ok(text);
                }
                let text = self.keep_text(&folder)?;
                self.disk.folders[at].1 = text;
                Ok(text)
            }
            0x5F => {
                for (_, text) in std::mem::take(&mut self.disk.folders) {
                    if text != 0 {
                        self.machine.memory.free(text as u32)?;
                    }
                }
                Ok(0)
            }
            // The complete path of a file: buffer, name, facts.
            0x60 => {
                let name = self.text(two)?;
                match self.look_up(&name)? {
                    Some((path, _)) => {
                        self.machine.memory.set_text(one, &path)?;
                        Ok(0)
                    }
                    None => Ok(if name.contains(':') { 2 } else { 3 }),
                }
            }
            // The disc is the installed game.
            0x61 => {
                if two != 0 {
                    self.machine.memory.set_text(two, HOME)?;
                }
                Ok(0)
            }
            0x62 => {
                let name = self.text(one)?;
                let Some((_, facts)) = self.look_up(&name)? else { return Ok(0) };
                self.set(two, facts.size as i32)?;
                Ok(1)
            }
            // Readers of archives and pictures are built in.
            0x63 | 0x70 => {
                let name = self.text(one)?;
                Ok(if self.look_up(&name)?.is_some() { 0 } else { 2 })
            }
            0x64 | 0x65 | 0x71 => Ok(0),
            // The keys of the archives were read before the first script ran.
            0x66 => Ok(1),
            0x67 => {
                let name = self.text(one)?;
                let Some((path, _)) = self.look_up(&name)? else { return Ok(3) };
                let folder = path[..path.rfind('.').unwrap_or(path.len())].to_lowercase() + "\\";
                let entries = self.search(&folder, "*", 0, true)?;
                let mounted = Mounted { folder, id: two, entries };
                let at = if four & 255 != 0 { self.disk.archives.len() } else { 0 };
                self.disk.archives.insert(at, mounted);
                Ok(0)
            }
            0x68 => {
                let archives = &self.disk.archives;
                let at = match one {
                    -2 if two < 0 => archives.len().checked_sub(1),
                    -2 => Some(two as usize).filter(|n| *n < archives.len()),
                    id => archives.iter().position(|archive| archive.id == id),
                };
                if let Some(at) = at {
                    let gone = self.disk.archives.remove(at);
                    self.forget(gone.entries)?;
                }
                Ok(0)
            }
            0x69 => Ok(self.disk.archives.len() as i32),
            0x6A => {
                for gone in std::mem::take(&mut self.disk.archives) {
                    self.forget(gone.entries)?;
                }
                Ok(0)
            }
            0x6B => Ok(self.archive(one).map_or(0, |archive| archive.entries.len() as i32)),
            0x6C => {
                let Some(found) = self.archive(one).and_then(|archive| kept(&archive.entries, two)) else { return Ok(0) };
                if found.text != 0 {
                    return Ok(found.text);
                }
                let text = self.keep_text(&found.name)?;
                if let Some(archive) = self.disk.archives.iter_mut().find(|archive| archive.id == one) {
                    archive.entries[two as usize].text = text;
                }
                Ok(text)
            }
            0x6D => {
                let name = self.text(two)?;
                let Some(archive) = self.archive(one) else { return Ok(1) };
                let Some(found) = archive.entries.iter().find(|found| found.name.eq_ignore_ascii_case(&name)) else {
                    return Ok(2);
                };
                let size = found.facts.size as i32;
                // The archives hold no times and no attributes.
                for (at, value) in [(three, size), (four, size), (a[4], 0), (a[5], 0), (a[6], 0)] {
                    self.set(at, value)?;
                }
                Ok(0)
            }
            // The reader of these archives has no calls of its own.
            0x6E => Ok(if self.archive(one).is_some() { -2 } else { -3 }),
            // Where a file is: 0 in a folder, -1 in an archive.
            0x6F => {
                let name = self.text(two)?;
                let Some((path, _)) = self.look_up(&name)? else { return Ok(2) };
                self.machine.memory.set_text(one, &path)?;
                let packed = self.disk.archives.iter().any(|archive| path.to_lowercase().starts_with(&archive.folder));
                Ok(if packed { -1 } else { 0 })
            }
            0x72 => {
                let path = self.machine.memory.raw(one)?.to_vec();
                let Some(kept) = parent(&path) else { return Ok(0) };
                self.machine.memory.set_raw(one, kept)?;
                Ok(1)
            }
            0x73 => {
                let path = self.machine.memory.raw(one)?.to_vec();
                if two != 0 && !path.is_empty() {
                    self.machine.memory.set_raw(two, &last_part(&path))?;
                }
                Ok(0)
            }
            // Cuts the name of a file from its folder.
            0x74 => {
                let path = self.machine.memory.raw(one)?.to_vec();
                if path.is_empty() {
                    return Ok(0);
                }
                let cut = separators(&path).pop().filter(|at| at + 1 < path.len());
                if two != 0 {
                    self.machine.memory.set_raw(two, cut.map_or(&[][..], |at| &path[at + 1..]))?;
                }
                if let Some(at) = cut {
                    self.machine.memory.set_raw(one, &path[..=at])?;
                }
                Ok(0)
            }
            // The extension; the second one also cuts it.
            0x75 | 0x76 => {
                let path = self.machine.memory.raw(one)?.to_vec();
                let dot = marks(&path, |b| b == b'.').pop();
                if two != 0 {
                    self.machine.memory.set_raw(two, dot.map_or(&[][..], |at| &path[at + 1..]))?;
                }
                if let Some(at) = dot.filter(|_| id == 0x76) {
                    self.machine.memory.set_raw(one, &path[..at])?;
                }
                Ok(0)
            }
            // The process folder; names never depend on it.
            0x77 => {
                let name = self.text(one)?;
                let path = complete(&name, &self.disk.base).unwrap_or_default();
                truth(path.eq_ignore_ascii_case(HOME) || self.facts(path.trim_end_matches('\\'))?.is_some_and(|f| f.folder))
            }
            0x78 => {
                let handle = self.handle();
                self.disk.open.insert(handle, Open::default());
                Ok(handle)
            }
            0x79 => {
                if one == 0 {
                    return Ok(1);
                }
                let handle = self.machine.memory.get(one as u32)?;
                if handle == 0 {
                    return Ok(1);
                }
                self.close(handle)?;
                if self.disk.open.remove(&handle).is_none() {
                    return Ok(2);
                }
                self.machine.memory.set(one as u32, 0)?;
                Ok(0)
            }
            0x7A => {
                for handle in self.disk.open.keys().copied().collect::<Vec<_>>() {
                    self.close(handle)?;
                }
                self.disk.open.clear();
                Ok(0)
            }
            0x7B..=0x8A => self.file_call(id, a, at),
            0x8B => {
                self.clear_slots()?;
                self.disk.slots.resize_with((one & 0xFFFF) as usize, || None);
                Ok(0)
            }
            // Starts to read files into slots.
            0x8C => {
                let (first, count) = ((one & 0xFFFF) as usize, (two & 0xFFFF) as usize);
                if count == 0 || first + count > self.disk.slots.len() {
                    return Ok(1);
                }
                if self.disk.slots.iter().flatten().any(|slot| !slot.done) {
                    return Ok(2);
                }
                for n in 0..count {
                    let name = self.machine.memory.get(at + 8 + 4 * n as u32)?;
                    let name = self.text(name)?;
                    if let Some(old) = self.disk.slots[first + n].take()
                        && old.address != 0
                    {
                        self.machine.memory.free(old.address)?;
                    }
                    self.disk.slots[first + n] = Some(Slot { name, address: 0, length: 0, done: false });
                }
                Ok(0)
            }
            0x8D => {
                let busy = self.disk.slots.iter().flatten().any(|slot| !slot.done);
                for n in 0..self.disk.slots.len() {
                    self.fill_slot(n)?;
                }
                truth(busy)
            }
            0x8E => {
                let (first, count) = ((one & 0xFFFF) as usize, (two & 0xFFFF) as usize);
                if count == 0 {
                    self.clear_slots()?;
                    return Ok(0);
                }
                if self.disk.slots.is_empty() {
                    return Ok(-1);
                }
                let mut busy = 0;
                for n in first..(first + count).min(self.disk.slots.len()) {
                    match &self.disk.slots[n] {
                        Some(slot) if !slot.done => busy += 1,
                        _ => {
                            if let Some(slot) = self.disk.slots[n].take()
                                && slot.address != 0
                            {
                                self.machine.memory.free(slot.address)?;
                            }
                        }
                    }
                }
                Ok(busy)
            }
            0x8F | 0x90 => {
                let n = (one & 0xFFFF) as usize;
                match self.fill_slot(n) {
                    Err(Halt::Wait) => return Ok(0),
                    other => other?,
                }
                Ok(self.disk.slots.get(n).and_then(Option::as_ref).map_or(0, |slot| {
                    if id == 0x8F { slot.address as i32 } else { slot.length }
                }))
            }
            0x91 => {
                let folder = if one == 0 { self.disk.base.clone() } else { self.text(one)? };
                let Some(mut folder) = complete(&folder, &self.disk.base) else { return Ok(0) };
                if !folder.ends_with('\\') {
                    folder.push('\\');
                }
                let mask = if two == 0 { "*.*".into() } else { self.text(two)? };
                let list = self.search(&folder, &mask, (three & 255) as u8, four & 255 != 0)?;
                let old = std::mem::replace(&mut self.disk.listed, list);
                self.forget(old)?;
                Ok(self.disk.listed.len() as i32)
            }
            0x92 => {
                let Some(found) = kept(&self.disk.listed, one) else { return Ok(0) };
                if found.text != 0 {
                    return Ok(found.text);
                }
                let text = self.keep_text(&found.name)?;
                self.disk.listed[one as usize].text = text;
                Ok(text)
            }
            0x93 => Ok(kept(&self.disk.listed, one).map_or(0, |found| if found.facts.folder { 0 } else { found.facts.size as i32 })),
            0x94 => Ok(kept(&self.disk.listed, one).map_or(0, |found| if found.facts.folder { 16 } else { 8 })),
            0x95 => {
                let Some(found) = kept(&self.disk.listed, one) else { return Ok(0) };
                self.put_time(found.facts.modified_ms, &a[1..8], false)?;
                Ok(1)
            }
            0x96 => {
                let old = std::mem::take(&mut self.disk.listed);
                self.forget(old)?;
                Ok(0)
            }
            // Files dropped on the window: the host passes none on.
            0x97..=0x99 => Ok(0),
            0x9A | 0x9B => {
                if two == 0 || three == 0 {
                    return Ok(0);
                }
                let kind = if id == 0x9A { DesktopDialogKind::OpenFile } else { DesktopDialogKind::SaveFile };
                let path = self.pick_path(h, kind, [one, four, a[4]])?;
                let mut path = path.unwrap_or_default();
                if !path.is_empty() && id == 0x9B && a[5] != 0 && !path[path.rfind('\\').unwrap_or(0)..].contains('.') {
                    path = format!("{path}.{}", self.text(a[5])?);
                }
                self.machine.memory.set_text(two, &path)?;
                self.machine.memory.set_text(three, &path[path.rfind('\\').map_or(0, |at| at + 1)..])?;
                // The save dialog also tells the filter, counted from one.
                Ok(if path.is_empty() { 0 } else { 1 + i32::from(id == 0x9B) })
            }
            0x9C => {
                if three == 0 {
                    return Ok(0);
                }
                let mut path = self.pick_path(h, DesktopDialogKind::Folder, [one, two, 0])?.unwrap_or_default();
                if !path.is_empty() && !path.ends_with('\\') {
                    path.push('\\');
                }
                self.machine.memory.set_text(three, &path)?;
                truth(!path.is_empty())
            }
            // Other programs are not started from a player.
            0x9D => {
                log::warn!("Lucifen: the game asks for the program {}", self.text(one)?);
                Ok(1)
            }
            0x9E => {
                let name = self.text(one)?;
                let Some(path) = complete(&name, &self.disk.base) else { return Ok(1) };
                let path = path.trim_end_matches('\\');
                // Folders of the save store begin to exist with their files.
                Ok(if inside(path).is_none() || self.facts(path)?.is_some() { 2 } else { 0 })
            }
            0x9F => {
                let (Some(from), Some(to)) =
                    (complete(&self.text(one)?, &self.disk.base), complete(&self.text(two)?, &self.disk.base))
                else {
                    return Ok(1);
                };
                // Only files the scripts wrote can go away.
                let Some(entry) = inside(&from).and_then(|own| self.store.get(own)).cloned() else { return Ok(3) };
                if self.facts(&to)?.is_some() || !self.write_whole(&to, entry.bytes.to_vec()) {
                    return Ok(3);
                }
                self.store.remove(inside(&from).unwrap_or_default());
                Ok(0)
            }
            0xA0 => {
                let (Some(to), Some(from)) =
                    (complete(&self.text(one)?, &self.disk.base), complete(&self.text(two)?, &self.disk.base))
                else {
                    return Ok(2);
                };
                if three & 255 != 1
                    && let Some(there) = self.facts(&to)?
                {
                    if three & 255 == 2 {
                        return Ok(2);
                    }
                    if self.facts(&from)?.is_none_or(|new| new.modified_ms <= there.modified_ms) {
                        return Ok(1);
                    }
                }
                let Some((_, bytes)) = self.read_whole(&from)? else { return Ok(-1) };
                Ok(if self.write_whole(&to, bytes.to_vec()) { 0 } else { -1 })
            }
            0xA1 => {
                let name = self.text(one)?;
                let Some((_, facts)) = self.look_up(&name)? else {
                    return Ok(if name.contains(':') { 2 } else { 3 });
                };
                self.put_time(facts.modified_ms, &a[1..8], true)?;
                Ok(0)
            }
            // What the shell opens: only pages can be.
            0x317 => {
                let url = self.text(one)?;
                if self.desktop(h, || DesktopRequest::OpenUrl { url: url.clone() })?.is_none() {
                    log::warn!("Lucifen: {url} was not opened");
                }
                Ok(0)
            }
            // Folders of the system are folders beside the saves.
            0x318 => {
                let name = match two {
                    0 => "WINDOWS",
                    1 => "DOCUMENTS",
                    2 => "PICTURES",
                    3 => "APPDATA",
                    4 => "DESKTOP",
                    _ => return Ok(0),
                };
                self.machine.memory.set_text(one, &format!("{HOME}{name}\\"))?;
                Ok(1)
            }
            0x319 => {
                log::warn!("Lucifen: the game shows the folder {}", self.text(one)?);
                Ok(0)
            }
            0x31A => {
                let (from, to) = (self.text(one)?, self.text(two)?);
                let Some((_, bytes)) = self.read_whole(&from)? else { return Ok(1) };
                Ok(if self.write_whole(&to, bytes.to_vec()) { 0 } else { 2 })
            }
            0x31B => {
                let name = self.text(one)?;
                let Some((_, bytes)) = self.read_whole(&name)? else { return Ok(0) };
                let picture = Surface::load(&bytes, 24)?;
                let screen = self.config.canvas;
                let placement = match two & 255 {
                    0 => WallpaperPlacement::Center,
                    2 => WallpaperPlacement::Stretch,
                    _ => WallpaperPlacement::Tile,
                };
                let answer = self.desktop(h, || DesktopRequest::WallpaperImage {
                    size: [picture.width as u32, picture.height as u32],
                    rgba: picture.upload(true),
                    screen,
                    placement,
                })?;
                truth(answer.is_some())
            }
            // The screen saver belongs to the system.
            0x31C | 0x31D => {
                log::warn!("Lucifen: the game asks for a screen saver");
                Ok(0)
            }
            _ => Err(unhandled(id)),
        }
    }

    /// Year, month, day, hour, minute, second and day of the week.
    fn put_time(&mut self, modified_ms: Option<i64>, to: &[i32], week_last: bool) -> Answer<()> {
        let time = self.time_of(modified_ms)?;
        let parts = time.map_or([0; 7], |t| {
            let week = civil_weekday(t.year, t.month, t.day).unwrap_or(0);
            let day = [t.year, t.month.into(), t.day.into()];
            let hours = [t.hour, t.minute, t.second].map(i32::from);
            let week = i32::from(week);
            if week_last {
                [day[0], day[1], day[2], hours[0], hours[1], hours[2], week]
            } else {
                [day[0], day[1], day[2], week, hours[0], hours[1], hours[2]]
            }
        });
        for (at, value) in to.iter().zip(parts) {
            self.set(*at, value)?;
        }
        Ok(())
    }

    fn clear_slots(&mut self) -> Result<()> {
        for slot in std::mem::take(&mut self.disk.slots).into_iter().flatten() {
            if slot.address != 0 {
                self.machine.memory.free(slot.address)?;
            }
        }
        Ok(())
    }

    fn fill_slot(&mut self, n: usize) -> Answer<()> {
        let Some(Some(slot)) = self.disk.slots.get(n) else { return Ok(()) };
        if slot.done {
            return Ok(());
        }
        let name = slot.name.clone();
        let bytes = self.read_whole(&name)?;
        let (address, length) = match &bytes {
            Some((_, bytes)) => (self.machine.memory.store(bytes)?, bytes.len() as i32),
            None => (0, 0),
        };
        self.disk.slots[n] = Some(Slot { name, address, length, done: true });
        Ok(())
    }

    /// Calls on one file object.
    fn file_call(&mut self, id: u32, a: Args, at: u32) -> Answer {
        let [one, two, three, four, ..] = a;
        let failed = match id {
            0x80 | 0x81 | 0x82 | 0x83 | 0x87..=0x8A => 0,
            0x84 => -1,
            _ => 4,
        };
        if !self.disk.open.contains_key(&one) {
            return Ok(failed);
        }
        match id {
            // Opens a file, or one of an archive by number or name.
            0x7B | 0x7C | 0x7D => {
                let name = if id == 0x7C {
                    let Some(archive) = self.archive(two) else { return Ok(3) };
                    let name = if three == -1 {
                        self.text(four)?
                    } else {
                        let entry = usize::try_from(three).ok().and_then(|n| archive.entries.get(n));
                        let Some(entry) = entry else { return Ok(3) };
                        entry.name.clone()
                    };
                    format!("{}{name}", archive.folder)
                } else {
                    self.text(two)?
                };
                let Some((path, bytes)) = self.read_whole(&name)? else { return Ok(3) };
                self.close(one)?;
                let file = Open { path, bytes: bytes.to_vec(), readable: true, ..Open::default() };
                self.disk.open.insert(one, file);
                Ok(0)
            }
            0x7E => {
                let Some(path) = complete(&self.text(two)?, &self.disk.base) else { return Ok(5) };
                let exists = self.facts(&path)?.is_some();
                if inside(&path).is_none() || exists && three & 255 == 0 {
                    return Ok(3);
                }
                self.close(one)?;
                let file = Open { path, writable: true, changed: true, ..Open::default() };
                self.disk.open.insert(one, file);
                Ok(0)
            }
            0x7F => {
                let Some(path) = complete(&self.text(two)?, &self.disk.base) else { return Ok(5) };
                let Some((path, bytes)) = self.read_whole(&path)? else { return Ok(3) };
                self.close(one)?;
                let file = Open { path, bytes: bytes.to_vec(), readable: true, writable: true, ..Open::default() };
                self.disk.open.insert(one, file);
                Ok(0)
            }
            0x80 => {
                self.close(one)?;
                Ok(0)
            }
            _ => {
                let Some(file) = self.disk.open.get_mut(&one) else { return Ok(failed) };
                let live = file.readable || file.writable;
                match id {
                    0x81 => {
                        if file.copy == 0 && file.readable && !file.writable {
                            file.copy = self.machine.memory.store(&file.bytes)?;
                        }
                        Ok(file.copy as i32)
                    }
                    0x82 => Ok(if file.readable { file.bytes.len() as i32 } else { 0 }),
                    0x83 => {
                        if file.name != 0 {
                            self.machine.memory.free(file.name)?;
                        }
                        file.name = self.machine.memory.store(&[&encode(&file.path)[..], &[0]].concat())?;
                        Ok(file.name as i32)
                    }
                    0x84 => Ok(if live { file.at as i32 } else { -1 }),
                    // From the start, from here.
                    0x85 | 0x86 => {
                        if !live {
                            return Ok(3);
                        }
                        let from = if id == 0x85 { 0 } else { file.at as i64 };
                        let to = from + i64::from(two);
                        if to < 0 || to as usize > LONGEST || !file.writable && to as usize > file.bytes.len() {
                            return Ok(6);
                        }
                        file.at = to as usize;
                        Ok(0)
                    }
                    0x87 => {
                        if !file.readable || three <= 0 {
                            return Ok(0);
                        }
                        let from = file.at.min(file.bytes.len());
                        let to = (from + three as usize).min(file.bytes.len());
                        self.machine.memory.write(two as u32, &file.bytes[from..to])?;
                        file.at = to;
                        Ok((to - from) as i32)
                    }
                    // A line; without a buffer its length with the end.
                    0x88 => {
                        if !file.readable || file.writable {
                            return Ok(0);
                        }
                        let rest = &file.bytes[file.at.min(file.bytes.len())..];
                        let end = rest.windows(2).position(|w| w == b"\r\n");
                        let mut line = &rest[..end.unwrap_or(rest.len())];
                        let room = given(three).filter(|n| *n != 0).unwrap_or(256);
                        if line.last() == Some(&26) {
                            line = &line[..line.len() - 1];
                        }
                        if two == 0 {
                            return Ok(line.len() as i32 + 1);
                        }
                        if room < 1 || line.len() >= room as usize {
                            return Ok(0);
                        }
                        self.machine.memory.set_raw(two, line)?;
                        let passed = end.map_or(rest.len(), |at| at + 2);
                        file.at += passed;
                        Ok(passed as i32)
                    }
                    0x89 | 0x8A => {
                        if !file.writable {
                            return Ok(0);
                        }
                        let bytes = if id == 0x89 {
                            self.machine.memory.read(two as u32, three.max(0) as usize)?.to_vec()
                        } else {
                            let memory = &self.machine.memory;
                            let form = memory.raw(two)?.to_vec();
                            let mut next = at + 8;
                            let mut lost = None;
                            let text = crate::system::format(
                                &form,
                                || {
                                    next += 4;
                                    memory.get(next - 4).unwrap_or_else(|error| {
                                        lost = Some(error);
                                        0
                                    })
                                },
                                |at| Ok(memory.raw(at)?.to_vec()),
                            )?;
                            if let Some(error) = lost {
                                return Err(error.into());
                            }
                            text
                        };
                        let end = file.at + bytes.len();
                        if end > LONGEST {
                            return Ok(0);
                        }
                        if file.bytes.len() < end {
                            file.bytes.resize(end, 0);
                        }
                        file.bytes[file.at..end].copy_from_slice(&bytes);
                        file.at = end;
                        file.changed = true;
                        Ok(bytes.len() as i32)
                    }
                    _ => Err(unhandled(id)),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_cut_as_the_native_calls_do() {
        assert_eq!(parent(b"C:\\a\\b.txt"), Some(&b"C:\\a\\"[..]));
        assert_eq!(parent(b"C:\\a\\"), Some(&b"C:\\"[..]));
        assert_eq!(parent(b"name"), None);
        // The second byte of a letter may look like a separator.
        assert_eq!(parent(b"C:\\\x83\x5C"), Some(&b"C:\\"[..]));
        assert_eq!(last_part(b"C:\\a\\b.txt"), b"b.txt");
        assert_eq!(last_part(b"C:\\a\\"), b"a");
        assert_eq!(last_part(b"name"), b"name");
    }

    #[test]
    fn names_are_completed_and_kept_inside() {
        let full = |name: &str| complete(name, "C:\\GAME\\SUB\\");
        assert_eq!(full("a/b.txt").as_deref(), Some("C:\\GAME\\SUB\\a\\b.txt"));
        assert_eq!(full("..\\x").as_deref(), Some("C:\\GAME\\x"));
        assert_eq!(full("..\\..\\..\\x"), None);
        assert_eq!(inside("c:\\game\\x"), Some("x"));
        assert_eq!(inside("D:\\x"), None);
    }

    #[test]
    fn masks_match_like_the_system() {
        assert!(like("DATA01.SAV", "data*.sav"));
        assert!(like("readme", "*.*"));
        assert!(like("a.txt", "?.t*"));
        assert!(!like("ab.txt", "?.txt"));
    }
}
