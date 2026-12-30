// SPDX-License-Identifier: MPL-2.0 AND MIT
//! An installed game: its settings file, its program and its archives.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use crysirror_core::path::{Mount, VfsPath};
use crysirror_core::service::{AssetReader, ClientStorage};
use crysirror_resource::read_all;

use crate::archive::{self, Archives, profile, recovery};
use crate::vm::{Page, sjis};

/// Largest loose file or save that is read at once.
pub const FILE_LIMIT: u64 = 1024 * 1024 * 1024;
const PROGRAM_LIMIT: u64 = 256 * 1024 * 1024;
const SETTINGS_LIMIT: u64 = 1024 * 1024;
const SETTINGS: &str = "RIO.INI";
/// Name of the engine, which begins the first section of its settings.
const BANNER: &str = "[椎名里緒";

/// The game folder, whose files are found without regard to case.
pub struct Folder {
    storage: Arc<dyn ClientStorage>,
    root: String,
    listings: Mutex<HashMap<String, Arc<Vec<String>>>>,
}

impl Folder {
    pub fn new(storage: Arc<dyn ClientStorage>, root: &str) -> Self {
        Self { storage, root: root.trim_matches('/').into(), listings: Mutex::default() }
    }
    fn join(folder: &str, name: &str) -> String {
        if folder.is_empty() { name.into() } else { format!("{folder}/{name}") }
    }
    /// Names in a folder. A folder is listed once.
    fn list(&self, folder: &str) -> Arc<Vec<String>> {
        let mut known = self.listings.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(names) = known.get(folder) {
            return names.clone();
        }
        let mut names = self.storage.list(Mount::Asset, folder).unwrap_or_default();
        names.sort_by_key(|n| n.to_lowercase());
        let names = Arc::new(names);
        known.insert(folder.into(), names.clone());
        names
    }
    pub fn names(&self) -> Arc<Vec<String>> {
        self.list(&self.root)
    }
    fn resolve(&self, path: &str) -> Option<VfsPath> {
        let mut at = self.root.clone();
        let mut any = false;
        for part in path.split(['\\', '/']).filter(|p| !p.is_empty()) {
            if matches!(part, "." | "..") || part.contains(':') {
                return None;
            }
            let wanted = part.to_lowercase();
            let names = self.list(&at);
            let name = names
                .iter()
                .find(|n| *n == part)
                .or_else(|| names.iter().find(|n| n.to_lowercase() == wanted))?;
            at = Self::join(&at, name);
            any = true;
        }
        any.then(|| VfsPath::new(Mount::Asset, &at).ok()).flatten()
    }
    pub fn open(&self, path: &str) -> Option<Arc<dyn AssetReader>> {
        self.storage.open_read(&self.resolve(path)?).ok()
    }
    pub fn read(&self, path: &str, limit: u64) -> Option<Vec<u8>> {
        read_all(&*self.open(path)?, limit).ok()
    }
    pub fn size(&self, path: &str) -> Option<u64> {
        self.open(path)?.len().ok()
    }
}

/// What the settings file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// 247 for "v2.47".
    pub version: i32,
    pub script: String,
    pub width: i32,
    pub height: i32,
    pub title: Option<String>,
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(';'))
}

/// Whether a file begins with the engine's section.
pub fn is_settings(data: &[u8]) -> bool {
    lines(&sjis(data)).next().is_some_and(|l| l.starts_with(BANNER))
}

fn version(text: &str) -> Option<i32> {
    text.match_indices('v').find_map(|(at, _)| {
        let rest = &text[at + 1..];
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let (major, minor) = rest[..end].split_once('.')?;
        let minor: String = minor.chars().take_while(char::is_ascii_digit).take(2).collect();
        let major: i32 = major.parse().ok()?;
        let scale = if minor.len() == 1 { 10 } else { 1 };
        major.checked_mul(100)?.checked_add(minor.parse::<i32>().ok()? * scale)
    })
}

impl Settings {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let text = sjis(data);
        let version = version(&text).context("the settings file names no engine version")?;
        let value = |key: &str| {
            lines(&text).find_map(|l| {
                let (name, value) = l.split_once('=')?;
                let value = value.trim();
                (name.trim().eq_ignore_ascii_case(key) && !value.is_empty()).then_some(value)
            })
        };
        let side = |key, other| {
            let n = value(key).map_or(other, |v| crate::vm::core::atoi(v.as_bytes()));
            if (1..=8192).contains(&n) { n } else { other }
        };
        Ok(Self {
            version,
            script: value("Scn").unwrap_or("autoexec.scn").into(),
            width: side("WindowWidth", 800),
            height: side("WindowHeight", 600),
            title: value("Title").map(str::to_owned),
        })
    }
}

fn stem(name: &str) -> String {
    let name = name.to_lowercase();
    name.rsplit_once('.').map_or(name.clone(), |(stem, _)| stem.into())
}
pub fn with_extension<'a>(names: &'a [String], extension: &str) -> impl Iterator<Item = &'a String> {
    names.iter().filter(move |n| {
        n.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case(extension))
    })
}

/// The settings file: RIO.INI, or before it the one that begins with the
/// engine's name, one named like a program first.
pub fn settings_name(names: &[String], read: impl Fn(&str) -> Option<Vec<u8>>) -> Option<String> {
    if let Some(rio) = names.iter().find(|n| n.eq_ignore_ascii_case(SETTINGS)) {
        return Some(rio.clone());
    }
    let programs: Vec<_> = with_extension(names, "exe").map(|n| stem(n)).collect();
    let mut found: Vec<_> = with_extension(names, "ini")
        .filter(|n| read(n).is_some_and(|d| is_settings(&d)))
        .map(|n| (!programs.contains(&stem(n)), n.to_lowercase(), n.clone()))
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, _, name)| name)
}

/// Code page of the program that has the key of the archives, for a launcher
/// that has to choose a font before the game opens.
pub fn code_page(names: &[String], read: impl Fn(&str) -> Option<Vec<u8>>) -> Option<Page> {
    with_extension(names, "exe").find_map(|name| {
        let data = read(name)?;
        recovery::from_executable(&data).ok()?;
        recovery::page(&data).ok()
    })
}

pub struct Game {
    pub settings: Settings,
    pub settings_file: String,
    pub folder: Folder,
    pub archives: Archives,
    /// Where the key came from.
    pub key: String,
    pub program: Option<String>,
    /// What opcode 03C2 answers.
    pub checksum: i32,
    pub page: Page,
    pub notes: Vec<String>,
}

impl Game {
    pub fn open(folder: Folder, check: &dyn Fn() -> Result<()>) -> Result<Self> {
        let names = folder.names();
        let settings_file = settings_name(&names, |n| folder.read(n, SETTINGS_LIMIT))
            .context("the folder has no settings file of ShiinaRio (RIO.INI)")?;
        let data = folder.read(&settings_file, SETTINGS_LIMIT).context("read the settings file")?;
        let settings = Settings::parse(&data)?;
        let mut notes = Vec::new();
        let mut profiles = Vec::new();
        // The program named like the settings file first, then those with a key.
        let mut programs: Vec<&String> = with_extension(&names, "exe").collect();
        programs.sort_by_key(|n| stem(n) != stem(&settings_file));
        let mut program = None;
        let mut checksum = None;
        let mut page = Page::default();
        for name in programs {
            check()?;
            let Some(data) = folder.read(name, PROGRAM_LIMIT) else { continue };
            let key = match recovery::from_executable(&data) {
                Ok(found) => {
                    profiles.push((name.clone(), found));
                    true
                }
                Err(e) => {
                    notes.push(format!("{name}: {e:#}"));
                    false
                }
            };
            if key && checksum.is_none() || program.is_none() && stem(name) == stem(&settings_file) {
                program = Some(name.clone());
                page = recovery::page(&data).unwrap_or_default();
                match recovery::integrity(&data) {
                    Ok(sum) => checksum = Some(sum as i32),
                    Err(e) => notes.push(format!("{name}: checksum: {e:#}")),
                }
            }
        }
        if let Some(data) = folder.read(profile::SCHEME_FILE, 64 * 1024 * 1024) {
            check()?;
            profiles.extend(profile::read_schemes(&data).context(profile::SCHEME_FILE)?);
        }
        let files: Vec<_> = with_extension(&names, "war")
            .filter_map(|n| Some((n.clone(), folder.open(n)?)))
            .collect();
        ensure!(!files.is_empty(), "the folder has no archive (*.war)");
        check()?;
        let (archives, key) = archive::open_all(files, profiles)
            .with_context(|| notes.join("; "))?;
        notes.extend(archives.errors.iter().cloned());
        Ok(Self {
            settings,
            settings_file,
            folder,
            archives,
            key,
            program,
            checksum: checksum.unwrap_or(0),
            page,
            notes,
        })
    }

    pub fn read(&self, name: &str) -> Option<Result<Arc<[u8]>>> {
        let (archive, entry) = self.archives.find(name)?;
        Some(archive.read(entry).map(Into::into))
    }
    /// A loose file. The settings have one name for the scripts.
    pub fn loose_name<'a>(&'a self, name: &'a str) -> &'a str {
        if name.eq_ignore_ascii_case(SETTINGS) { &self.settings_file } else { name }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::to_sjis;

    #[test]
    fn settings_of_both_kinds() {
        let ini = "; first\r\n[椎名里緒 v2.34]\r\nScn = start.scn\r\nWindowWidth=640\r\n";
        let s = Settings::parse(&to_sjis(ini)).unwrap();
        assert_eq!((s.version, s.script.as_str(), s.width, s.height), (234, "start.scn", 640, 600));
        assert!(is_settings(&to_sjis(ini)));
        assert_eq!(Settings::parse(b"[Rio v2.5]").unwrap().version, 250);
        assert!(Settings::parse(b"[Rio]\r\nScn=a").is_err());
        assert!(!is_settings(b"[Setup]\r\n"));
    }

    #[test]
    fn the_settings_file_named_like_the_program_comes_first() {
        let names = ["a.ini", "Game.exe", "game.INI", "z.txt"].map(String::from).to_vec();
        let banner = to_sjis("[椎名里緒 v2.34]");
        assert_eq!(settings_name(&names, |_| Some(banner.clone())).as_deref(), Some("game.INI"));
        assert_eq!(settings_name(&names, |_| Some(b"[x]".to_vec())), None);
        let rio = vec!["rio.ini".to_string()];
        assert_eq!(settings_name(&rio, |_| None).as_deref(), Some("rio.ini"));
    }
}
