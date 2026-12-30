// SPDX-License-Identifier: MPL-2.0
//! The game folder: one archive for each kind of file, either a CPK, read with the
//! shared reader, or a `.cls` file that lists the loose files of the folder beside it.

pub(crate) mod usm;
use crate::files::{Files, Mount};
use anyhow::{Context, Result, ensure};
use crysirror_core::path::{Mount as VfsMount, VfsPath};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_formats_arc::legacy_archive;
use crysirror_resource::{Archive, DecodeContext, read_all};
use std::{collections::HashMap, sync::Arc};

pub type Reader = Arc<dyn AssetReader>;

/// The archives by the start of their file names. Only movies and voices may be missing.
pub const ARCHIVES: [(Mount, &str); 9] = [
    (Mount::Script, "SCRIPT"),
    (Mount::Background, "BG"),
    (Mount::Character, "CHARA"),
    (Mount::Mask, "MASK"),
    (Mount::System, "SYSTEM"),
    (Mount::Music, "BGM"),
    (Mount::Sound, "SE"),
    (Mount::Voice, "VOICE"),
    (Mount::Movie, "MOVIE"),
];
const OPTIONAL: [Mount; 2] = [Mount::Voice, Mount::Movie];
/// Most bytes of a file that is read as a whole.
const LARGEST: u64 = 64 << 20;

/// The game folder, by paths in it.
pub trait Folder: Send + Sync {
    /// Names of the files directly in the folder itself.
    fn names(&self) -> Result<Vec<String>>;
    fn open(&self, path: &str) -> Result<Reader>;
}

enum Entries {
    /// With the archive's entry for each file number.
    Pack(Box<dyn Archive>, HashMap<u32, u32>),
    /// Paths; the line is the file number.
    List(Vec<Option<String>>),
}

fn loose_entry(stem: &str, line: &str) -> Result<Option<String>> {
    // Empty lines are unused file numbers. Removing them would renumber the
    // rest of the archive and could redirect script calls or voice cues.
    let name = line.trim_end().replace('\\', "/");
    if name.is_empty() {
        return Ok(None);
    }
    let relative = VfsPath::new(VfsMount::Asset, &name)?;
    let full = VfsPath::new(VfsMount::Asset, &format!("{stem}/{}", relative.relative()))?;
    Ok(Some(full.relative().to_owned()))
}

// Unlike T-Wave, Sousou indexes extensionless WebM stems. Blank
// lines still occupy a movie number.
fn sousou_movies(index: &str, limit: usize) -> Result<Vec<Option<String>>> {
    let mut paths = Vec::new();
    for line in index.trim_start_matches('\u{feff}').lines() {
        ensure!(paths.len() < limit, "movie index limit");
        let stem = line.trim_end();
        paths.push(if stem.is_empty() {
            None
        } else {
            ensure!(
                !stem.contains(['/', '\\', ':']) && !matches!(stem, "." | ".."),
                "invalid movie stem"
            );
            loose_entry("movie/webm", &format!("{stem}.webm"))?
        });
    }
    Ok(paths)
}

#[test]
fn sousou_movie_paths_keep_script_ids() {
    assert_eq!(
        sousou_movies("none\r\n\r\nintro\r\n", 3).unwrap(),
        [
            Some("movie/webm/none.webm".into()),
            None,
            Some("movie/webm/intro.webm".into())
        ]
    );
    assert!(sousou_movies("../bad", 3).is_err());
    assert!(sousou_movies("intro", 0).is_err());
}

pub struct Archives {
    folder: Box<dyn Folder>,
    mounts: HashMap<Mount, Entries>,
    context: DecodeContext,
    pub(crate) message_bank: Option<String>,
}

fn find<'a>(names: &'a [String], stem: &str, extension: &str) -> Option<&'a String> {
    names.iter().find(|name| {
        name.rsplit_once('.').is_some_and(|(start, end)| {
            start.eq_ignore_ascii_case(stem) && end.eq_ignore_ascii_case(extension)
        })
    })
}

/// The file of an archive, by its name in the game folder.
fn file<'a>(names: &'a [String], stem: &str) -> Option<&'a String> {
    find(names, stem, "cpk").or_else(|| find(names, stem, "cls"))
}

/// The scripts archive of a folder that has all the archives the game needs, by name.
pub fn scripts(names: &[String]) -> Option<&String> {
    if let Some(script) = find(names, "script", "mpk")
        && message_bank(names).is_some()
    {
        return Some(script);
    }
    ARCHIVES
        .iter()
        .all(|(mount, stem)| OPTIONAL.contains(mount) || file(names, stem).is_some())
        .then(|| file(names, "SCRIPT"))?
}

fn message_bank(names: &[String]) -> Option<&String> {
    ["mes02", "mes03", "mes00"]
        .iter()
        .find_map(|stem| find(names, stem, "mpk"))
}

impl Archives {
    /// Identify this edition by matching file IDs and script names, not MPK alone.
    pub fn is_sousou(&self) -> bool {
        let Some(Entries::Pack(pack, ids)) = self.mounts.get(&Mount::Script) else {
            return false;
        };
        self.message_bank.is_some()
            && ids.len() == 403
            && [
                (0, "_anime.scx"),
                (4, "_startup.scx"),
                (5, "_system.scx"),
                (7, "aa00_01.scx"),
                (244, "kmmacro.scx"),
                (245, "macrosys.scx"),
                (246, "macrosys2.scx"),
                (402, "zzzz.scx"),
            ]
            .iter()
            .all(|(id, name)| {
                ids.get(id).is_some_and(|entry| {
                    pack.entries()
                        .iter()
                        .any(|e| e.id == *entry && e.path.eq_ignore_ascii_case(name))
                })
            })
            && self
                .start(Mount::Script, 4, 16)
                .is_ok_and(|v| v.starts_with(b"SC3\0"))
            && self
                .start(Mount::Messages, 4, 16)
                .is_ok_and(|v| v.starts_with(b"MES\0"))
    }

    pub fn open(folder: Box<dyn Folder>, client: ClientId) -> Result<Self> {
        Self::open_some(folder, client, &ARCHIVES)
    }

    /// Opens the scripts and nothing else, to see which game they are of.
    pub fn open_scripts(folder: Box<dyn Folder>, client: ClientId) -> Result<Self> {
        Self::open_some(folder, client, &ARCHIVES[..1])
    }

    fn open_some(
        folder: Box<dyn Folder>,
        client: ClientId,
        archives: &[(Mount, &str)],
    ) -> Result<Self> {
        let context = DecodeContext::new(client);
        let names = folder.names().context("game folder")?;
        let mut mounts = HashMap::new();
        if let (Some(script), Some(bank)) = (find(&names, "script", "mpk"), message_bank(&names)) {
            for (mount, name) in [(Mount::Script, script), (Mount::Messages, bank)] {
                mounts.insert(
                    mount,
                    Self::entries(&*folder, name, &context).with_context(|| name.clone())?,
                );
            }
            if archives.len() > 1 {
                if let Some(name) = find(&names, "movie", "cls") {
                    let data = read_all(
                        &*folder.open(name)?,
                        context.limits.max_index_size.min(LARGEST),
                    )?;
                    mounts.insert(
                        Mount::Movie,
                        Entries::List(sousou_movies(
                            std::str::from_utf8(&data)?,
                            context.limits.max_entries,
                        )?),
                    );
                }
                for (mount, stem) in [
                    (Mount::Background, "bg_webp"),
                    (Mount::Character, "chara_webp"),
                    (Mount::Face, "face_webp"),
                    (Mount::Music, "bgm_ogg"),
                    (Mount::Sound, "se_ogg"),
                    (Mount::SystemSound, "sysse_ogg"),
                    (Mount::System, "system_win"),
                    (Mount::Mask, "mask"),
                    (Mount::Voice, "voice_ogg"),
                ] {
                    let lang = if bank.eq_ignore_ascii_case("mes02.mpk") {
                        "chs"
                    } else if bank.eq_ignore_ascii_case("mes03.mpk") {
                        "cht"
                    } else {
                        ""
                    };
                    let localized = if mount == Mount::System && !lang.is_empty() {
                        find(&names, &format!("system_{lang}_win"), "mpk")
                    } else {
                        None
                    };
                    if let Some(name) = localized.or_else(|| find(&names, stem, "mpk")) {
                        mounts.insert(
                            mount,
                            Self::entries(&*folder, name, &context)
                                .with_context(|| name.clone())?,
                        );
                    }
                }
            }
            let result = Self {
                folder,
                mounts,
                context,
                message_bank: Some(bank.clone()),
            };
            ensure!(result.is_sousou(), "unrecognized MAGES MPK script set");
            return Ok(result);
        }
        for (mount, stem) in archives {
            let entries = match file(&names, stem) {
                Some(name) => {
                    Self::entries(&*folder, name, &context).with_context(|| name.clone())?
                }
                None if OPTIONAL.contains(mount) => continue,
                None => anyhow::bail!("{stem}.CPK or {stem}.cls is missing"),
            };
            mounts.insert(*mount, entries);
        }
        // The multilingual T-wave reissue has its own CPK order and an
        // external bank for each SC3. Never mix it with inline-script editions.
        let bank = if Self::wave_scripts(&mounts) {
            let bank = ["mes00", "mes01", "mes02"]
                .iter()
                .find_map(|name| find(&names, name, "cpk"))
                .context("T-wave message bank")?;
            mounts.insert(Mount::Messages, Self::entries(&*folder, bank, &context)?);
            if archives.len() > 1
                && let Some(name) = find(&names, "sysse", "cpk")
            {
                mounts.insert(Mount::SystemSound, Self::entries(&*folder, name, &context)?);
            }
            Some(bank.clone())
        } else {
            None
        };
        Ok(Self {
            folder,
            mounts,
            context,
            message_bank: bank,
        })
    }

    fn wave_scripts(mounts: &HashMap<Mount, Entries>) -> bool {
        let Some(Entries::Pack(pack, ids)) = mounts.get(&Mount::Script) else {
            return false;
        };
        ids.len() == 196
            && [
                (0, "_startup.scx"),
                (1, "_system.scx"),
                (3, "anime.scx"),
                (5, "macrosys.scx"),
                (9, "mstart.scx"),
                (10, "sa01a.scx"),
                (195, "zzz.scx"),
            ]
            .iter()
            .all(|(id, name)| {
                ids.get(id).is_some_and(|entry| {
                    pack.entries()
                        .iter()
                        .any(|e| e.id == *entry && e.path.eq_ignore_ascii_case(name))
                })
            })
    }

    pub(crate) fn external_wave(&self) -> bool {
        Self::wave_scripts(&self.mounts)
            && [0, 10, 195].into_iter().all(|id| {
                self.start(Mount::Script, id, 16)
                    .is_ok_and(|b| b.starts_with(b"SC3\0"))
                    && self
                        .start(Mount::Messages, id, 16)
                        .is_ok_and(|b| b.starts_with(b"MES\0"))
            })
    }

    fn entries(folder: &dyn Folder, name: &str, context: &DecodeContext) -> Result<Entries> {
        let reader = folder.open(name)?;
        let (stem, extension) = name.rsplit_once('.').context("archive name")?;
        if extension.eq_ignore_ascii_case("cls") {
            let limit = context.limits.max_index_size.min(LARGEST);
            let list = String::from_utf8(read_all(&*reader, limit)?)?;
            let list = list.trim_start_matches('\u{feff}');
            let mut paths = Vec::new();
            for line in list.lines() {
                ensure!(paths.len() < context.limits.max_entries, "CLS entry limit");
                paths.push(
                    loose_entry(stem, line).with_context(|| format!("CLS file {}", paths.len()))?,
                );
            }
            return Ok(Entries::List(paths));
        }
        let (format_id, id_key) = if extension.eq_ignore_ascii_case("mpk") {
            let mut magic = [0; 4];
            crysirror_resource::read_exact_at(&*reader, 0, &mut magic)?;
            ensure!(&magic == b"MPK\0", "bad MAGES MPK header");
            ("mages/mpk", "mpk_id")
        } else {
            ("cri/cpk", "cpk_id")
        };
        let format = legacy_archive(format_id).context("shared archive reader")?;
        let archive = format.open(reader, context)?;
        let ids = archive
            .entries()
            .iter()
            .map(|entry| {
                let facts = archive.entry_metadata(entry.id);
                let id = facts[id_key].as_u64().context("missing file number")?;
                Ok((u32::try_from(id)?, entry.id))
            })
            .collect::<Result<_>>()?;
        let ids: HashMap<u32, u32> = ids;
        ensure!(ids.len() == archive.entries().len(), "duplicate archive ID");
        Ok(Entries::Pack(archive, ids))
    }

    pub fn reader(&self, mount: Mount, id: u32) -> Result<Reader> {
        let find = || match self.mounts.get(&mount)? {
            Entries::Pack(archive, ids) => Some(archive.open(*ids.get(&id)?, &self.context)),
            Entries::List(paths) => Some(self.folder.open(paths.get(id as usize)?.as_deref()?)),
        };
        find()
            .context("not in the archive")
            .flatten()
            .with_context(|| format!("{mount:?} file {id}"))
    }

    pub fn read(&self, mount: Mount, id: u32) -> Result<Vec<u8>> {
        let reader = self.reader(mount, id)?;
        read_all(&*reader, LARGEST).with_context(|| format!("{mount:?} file {id}"))
    }

    /// The first bytes of a file.
    pub fn start(&self, mount: Mount, id: u32, length: usize) -> Result<Vec<u8>> {
        let reader = self.reader(mount, id)?;
        let mut data = vec![0; length.min(usize::try_from(reader.len()?)?)];
        crysirror_resource::read_exact_at(&*reader, 0, &mut data)?;
        Ok(data)
    }

    /// The numbers of the files in an archive.
    pub fn ids(&self, mount: Mount) -> Vec<u32> {
        let mut ids: Vec<_> = match self.mounts.get(&mount) {
            Some(Entries::Pack(_, ids)) => ids.keys().copied().collect(),
            Some(Entries::List(paths)) => paths
                .iter()
                .enumerate()
                .filter_map(|(id, path)| path.as_ref().map(|_| id as u32))
                .collect(),
            None => Vec::new(),
        };
        ids.sort_unstable();
        ids
    }
}

impl Files for Arc<Archives> {
    fn read(&self, mount: Mount, id: u32) -> Result<Vec<u8>> {
        if matches!(
            mount,
            Mount::Voice | Mount::Music | Mount::Sound | Mount::SystemSound
        ) && self.start(mount, id, 4)? == b"HCA\0"
        {
            let mut formats = crysirror_resource::FileRegistry::default();
            crysirror_formats_arc::register_audio(&mut formats)?;
            let reader = self.reader(mount, id)?;
            let (_, audio) = formats.decode("track.hca", reader, Some("cri/hca"), &self.context)?;
            return read_all(audio.reader.as_ref(), self.context.limits.max_entry_size);
        }
        Archives::read(self, mount, id)
    }

    fn exists(&self, mount: Mount, id: u32) -> bool {
        match self.mounts.get(&mount) {
            Some(Entries::Pack(_, ids)) => ids.contains_key(&id),
            Some(Entries::List(paths)) => paths.get(id as usize).is_some_and(Option::is_some),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loose_paths_stay_in_their_archive() -> Result<()> {
        assert_eq!(loose_entry("SCRIPT", "  ")?, None);
        assert_eq!(
            loose_entry("SCRIPT", r"chapter\a.scx")?.as_deref(),
            Some("SCRIPT/chapter/a.scx")
        );
        for path in ["../other", r"..\other", r"C:\other", "/other", r"\other"] {
            assert!(loose_entry("SCRIPT", path).is_err());
        }
        Ok(())
    }
}
