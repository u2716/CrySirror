// SPDX-License-Identifier: MPL-2.0
use crate::{
    Script,
    config::{self, Cell},
    spm,
    vm::Bank,
};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn decode(bytes: &[u8]) -> Result<String> {
    let (text, errors) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
    ensure!(!errors, "invalid NeXAS CP932 filename");
    Ok(text.into_owned())
}

/// Archives whose names are indexed, in the order of a lookup.
const FOLDERS: [&str; 9] = [
    "script", "config", "system", "visual", "bgm", "se", "face", "stand", "effect",
];

fn find_file(names: &BTreeMap<String, String>, pack: &str, file: &str) -> Option<String> {
    let file = file.to_ascii_lowercase();
    let get = |pack: &str| names.get(&format!("{pack}/{file}"));
    get(pack)
        .or_else(|| FOLDERS.iter().find_map(|pack| get(pack)))
        .cloned()
}

pub(super) struct Assets {
    pub saved_flags: [BTreeMap<i32, i32>; 6],
    pub script: Arc<Script>,
    pub globals: Bank,
    pub canvas: [u32; 2],
    pub visuals: Vec<String>,
    pub event_words: Vec<Vec<i32>>,
    pub colors: Vec<Vec<i32>>,
    pub scenes: Vec<Vec<i32>>,
    pub galleries: [Vec<Vec<i32>>; 5],
    pub titles: Vec<String>,
    pub music_titles: Vec<String>,
    pub events: Vec<(String, u32)>,
    pub stands: Vec<String>,
    /// Motion of the sheet that shows each stand: the poses of a figure share one.
    pub poses: Vec<i32>,
    /// Face pictures of the stands, for tables that name them.
    pub faces: Vec<String>,
    positions: Vec<super::stage::Slot>,
    pub bgm: Vec<(String, i32)>,
    names: BTreeMap<String, String>,
    /// Paths of the voices, ordered by `voice_name`. A lookup in the archive for
    /// each question takes too long: scripts ask for dozens of them in a row.
    voices: Vec<String>,
}

/// The part of a voice path that a script gives, without its extension.
fn voice_name(path: &str) -> impl Iterator<Item = u8> + '_ {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = match file.rsplit_once('.') {
        Some((stem, "ogg" | "wav" | "OGG" | "WAV")) => stem,
        _ => file,
    };
    stem.bytes().map(|b| b.to_ascii_lowercase())
}

/// Sorts the voices. Of equal names the first archive wins, and "ogg" before
/// "wav".
fn index_voices(packs: Vec<Vec<String>>) -> Vec<String> {
    let mut voices = Vec::new();
    for mut pack in packs {
        pack.sort();
        voices.append(&mut pack);
    }
    voices.sort_by(|a, b| voice_name(a).cmp(voice_name(b)));
    voices.dedup_by(|b, a| voice_name(a).eq(voice_name(b)));
    voices
}

fn names(data: &[u8], index: usize) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let rows = config::visit(data, |_, col, value| {
        if index == col {
            let Cell::Text(name) = value else {
                anyhow::bail!("expected NeXAS filename")
            };
            names.push(decode(name)?);
        }
        Ok(())
    })?;
    ensure!(names.len() == rows, "missing NeXAS filename column");
    Ok(names)
}

/// The number behind a text column, if there is one.
fn words_behind(data: &[u8], column: usize) -> Result<Vec<i32>> {
    let mut words = Vec::new();
    config::visit(data, |_, col, value| {
        if col == column + 1
            && let Cell::Word(word) = value
        {
            words.push(word as i32);
        }
        Ok(())
    })?;
    Ok(words)
}

pub(super) fn read(
    storage: &dyn ClientStorage,
    path: &str,
    check: &dyn Fn() -> Result<()>,
) -> Result<Vec<u8>> {
    check()?;
    let handle = storage
        .open_asset(&VfsPath::new(Mount::Asset, path)?)
        .with_context(|| path.to_owned())?;
    let bytes = crysirror_resource::io::read_all_checked(handle.as_ref(), 64 * 1024 * 1024, check)?;
    Ok(crate::normalize(path, bytes))
}

pub(super) fn script(
    storage: &dyn ClientStorage,
    path: &str,
    check: &dyn Fn() -> Result<()>,
) -> Result<Arc<Script>> {
    let script = Script::parse(&read(storage, path, check)?).with_context(|| path.to_owned())?;
    Ok(Arc::new(script))
}

impl Assets {
    pub fn load(
        storage: &dyn ClientStorage,
        root: &str,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let mut table = BTreeMap::new();
        for folder in FOLDERS {
            check()?;
            let prefix = format!("{root}/{folder}");
            let entries = match storage.list(Mount::Asset, &prefix) {
                Ok(files) => files,
                Err(crysirror_core::Error::NotFound) if !matches!(folder, "script" | "config") => {
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            for file in entries {
                let path = VfsPath::new(Mount::Asset, &format!("{prefix}/{file}"))?;
                let key = format!("{folder}/{}", file.to_ascii_lowercase());
                ensure!(
                    table.insert(key, path.relative().to_owned()).is_none(),
                    "ambiguous NeXAS asset {file}"
                );
            }
        }
        let mut voices = Vec::new();
        for pack in ["voice", "voice2", "voice3", "voice4"] {
            check()?;
            let prefix = format!("{root}/{pack}");
            match storage.list(Mount::Asset, &prefix) {
                Ok(files) => voices.push(
                    files
                        .into_iter()
                        .map(|file| format!("{prefix}/{file}"))
                        .collect(),
                ),
                Err(crysirror_core::Error::NotFound) => {}
                Err(err) => return Err(err.into()),
            }
        }
        let get = |key: &str| {
            read(
                storage,
                table.get(key).with_context(|| format!("missing {key}"))?,
                check,
            )
        };
        let main = table
            .get("script/system.bin")
            .context("missing script/system.bin")?;
        let script = script(storage, main, check)?;
        let globals = if table.contains_key("script/__global.bin") {
            Script::globals(&get("script/__global.bin")?)?
        } else {
            Bank::default()
        };
        let canvas = config::canvas(&get("config/system.dat")?)?;
        let visuals = names(&get("config/visual.dat")?, 8)?;
        let mut bgm = Vec::new();
        config::visit(&get("config/bgm.dat")?, |_, col, cell| {
            match (col, cell) {
                (0, Cell::Text(file)) => bgm.push((decode(file)?, 0)),
                (2, Cell::Word(start)) => {
                    bgm.last_mut().context("missing BGM row")?.1 = start as i32
                }
                (0 | 2, _) => anyhow::bail!("invalid NeXAS BGM row"),
                _ => {}
            }
            Ok(())
        })?;
        let mut faces = Vec::new();
        let mut poses = Vec::new();
        let stands = if table.contains_key("config/stand.dat") {
            // The .spm name is the last text column: 3 in the older tables, 5 in the 2020s.
            let data = get("config/stand.dat")?;
            let mut column = 0;
            let mut face = None;
            config::visit(&data, |_, col, cell| {
                if let Cell::Text(text) = cell {
                    column = column.max(col);
                    if text.starts_with(b"F_") {
                        face = Some(col);
                    }
                }
                Ok(())
            })?;
            if let Some(column) = face {
                faces = names(&data, column)?;
            }
            poses = words_behind(&data, column)?;
            names(&data, column)?
        } else {
            Vec::new()
        };
        let mut positions = Vec::new();
        if table.contains_key("config/standpos.dat") {
            let mut xy = [0; 2];
            let n = config::visit(&get("config/standpos.dat")?, |_, col, cell| {
                let Cell::Word(v) = cell else {
                    anyhow::bail!("invalid StandPos field")
                };
                match col {
                    0 | 1 => xy[col] = v as i32,
                    2 => positions.push(super::stage::Slot {
                        anchor: xy,
                        exit: v != 0,
                    }),
                    _ => {}
                }
                Ok(())
            })?;
            ensure!(positions.len() == n, "invalid NeXAS StandPos layout");
        }
        // Event.dat +0x58/+0x74 in the expanded 0x9c-byte record (0x44a400).
        let mut events = Vec::new();
        if table.contains_key("config/event.dat") {
            let mut name = None;
            let rows = config::visit(&get("config/event.dat")?, |_, col, cell| {
                match (col, cell) {
                    (4, Cell::Text(file)) => name = Some(decode(file)?),
                    (5, Cell::Word(label)) => {
                        events.push((name.take().context("missing event script")?, label))
                    }
                    (4 | 5, _) => anyhow::bail!("invalid NeXAS event field"),
                    _ => {}
                }
                Ok(())
            })?;
            ensure!(events.len() == rows, "missing NeXAS event columns");
        }
        let rows = |file: &str, skip: usize| -> Result<Vec<Vec<i32>>> {
            let key = format!("config/{file}.dat");
            if !table.contains_key(&key) {
                return Ok(Vec::new());
            }
            let mut result = Vec::new();
            config::visit(&get(&key)?, |_, col, cell| {
                if col == 0 {
                    result.push(Vec::new());
                }
                if col >= skip
                    && let Cell::Word(v) = cell
                {
                    result
                        .last_mut()
                        .context("invalid table row")?
                        .push(v as i32);
                }
                Ok(())
            })?;
            Ok(result)
        };
        let titles = if table.contains_key("config/event.dat") {
            names(&get("config/event.dat")?, 1)?
        } else {
            Vec::new()
        };
        let mut music_titles = Vec::new();
        config::visit(&get("config/bgm.dat")?, |_, col, cell| {
            if col == 1
                && let Cell::Text(t) = cell
            {
                music_titles.push(decode(t)?);
            }
            Ok(())
        })?;
        let flags = VfsPath::new(Mount::Save, "nexas-flags.json")?;
        let saved_flags = if storage.exists(&flags) {
            serde_json::from_slice(&storage.read(&flags)?)?
        } else {
            Default::default()
        };
        Ok(Self {
            saved_flags,
            titles,
            music_titles,
            event_words: rows("event", 6)?,
            colors: rows("fontcolor", 1)?,
            scenes: rows("scene", 0)?,
            galleries: [
                rows("cgmode", 0)?,
                rows("musicmode", 0)?,
                rows("replaymode", 0)?,
                rows("eventmode", 0)?,
                rows("scene", 0)?,
            ],
            events,
            stands,
            poses,
            faces,
            voices: index_voices(voices),
            positions,
            script,
            globals,
            canvas,
            visuals,
            bgm,
            names: table,
        })
    }

    pub fn slot(&self, id: i32) -> Result<super::stage::Slot> {
        self.positions
            .get(id as usize)
            .copied()
            .context("bad NeXAS StandPos index")
    }
    /// Whether one of the archives has this file.
    pub fn known(&self, file: &str) -> bool {
        let file = file.to_ascii_lowercase();
        ["system", "visual", "bgm", "se", "face", "stand", "script"]
            .iter()
            .any(|pack| self.names.contains_key(&format!("{pack}/{file}")))
    }
    pub fn voice(&self, name: &str) -> Option<&str> {
        let at = self
            .voices
            .binary_search_by(|path| voice_name(path).cmp(voice_name(name)));
        at.ok().map(|i| self.voices[i].as_str())
    }
    /// The trial of 2009 keeps the system voices with the other voices.
    pub fn system_voice(&self, name: &str) -> Option<String> {
        ["ogg", "wav"]
            .iter()
            .find_map(|kind| find_file(&self.names, "system", &format!("{name}.{kind}")))
            .or_else(|| self.voice(name).map(str::to_owned))
    }

    /// The program keeps the names of all archives in one table. `pack` is where
    /// the file normally is; the others follow.
    pub fn path(&self, pack: &str, file: &str) -> Result<String> {
        find_file(&self.names, pack, file).with_context(|| format!("missing NeXAS {pack}/{file}"))
    }

    pub fn sheet(
        &self,
        storage: &dyn ClientStorage,
        pack: &str,
        name: &str,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<spm::Sheet> {
        let bytes = read(storage, &self.path(pack, name)?, check)?;
        spm::parse(&bytes)
    }
}

// 0x496e3b indexes Rule%02d.fil from one. The two little-endian
// dimensions are followed by one unsigned rule level per pixel.
pub(super) fn rule(
    bytes: &[u8],
    canvas: [u32; 2],
    flags: u32,
    check: &dyn Fn() -> Result<()>,
) -> Result<Arc<[u8]>> {
    let [w, h] = canvas;
    let size = u64::from(w) * u64::from(h);
    ensure!(
        size > 0
            && size <= 16 * 1024 * 1024
            && bytes.len() == size as usize + 8
            && bytes[..4] == w.to_le_bytes()
            && bytes[4..8] == h.to_le_bytes(),
        "invalid NeXAS FIL rule"
    );
    // 0x496ea1 splits bits 16..18. The loader at 0x514360 walks
    // columns and rows in either direction and optionally complements alpha.
    ensure!(flags <= 7, "invalid NeXAS FIL flags");
    let mut rgba = Vec::with_capacity(size as usize * 4);
    let (width, height) = (w as usize, h as usize);
    for y in 0..height {
        let sy = if flags & 2 != 0 { height - 1 - y } else { y };
        let row = &bytes[8 + sy * width..][..width];
        for x in 0..width {
            if (y * width + x) % 65536 == 0 {
                check()?;
            }
            let sx = if flags & 1 != 0 { width - 1 - x } else { x };
            let g = if flags & 4 != 0 {
                255 - row[sx]
            } else {
                row[sx]
            };
            rgba.extend_from_slice(&[g, g, g, 255]);
        }
    }
    Ok(rgba.into())
}

#[test]
fn fil_is_an_exact_canvas_sized_byte_plane() -> Result<()> {
    let bytes = [2, 0, 0, 0, 1, 0, 0, 0, 0, 203];
    let check = || Ok(());
    assert_eq!(
        &*rule(&bytes, [2, 1], 0, &check)?,
        &[0, 0, 0, 255, 203, 203, 203, 255]
    );
    assert!(rule(&bytes, [1, 2], 0, &check).is_err());
    assert!(rule(&bytes[..9], [2, 1], 0, &check).is_err());
    Ok(())
}

#[test]
fn fil_mode_bits_are_independent() -> Result<()> {
    let d = [2, 0, 0, 0, 2, 0, 0, 0, 11, 22, 33, 44];
    for (flags, expected) in [
        (0, [11, 22, 33, 44]),
        (1, [22, 11, 44, 33]),
        (2, [33, 44, 11, 22]),
        (3, [44, 33, 22, 11]),
    ] {
        for inverted in [0, 4] {
            let rgba = rule(&d, [2, 2], flags | inverted, &|| Ok(()))?;
            for (pixel, g) in rgba.chunks_exact(4).zip(expected) {
                let v = if inverted == 0 { g } else { 255 - g };
                assert_eq!(pixel, [v, v, v, 255]);
            }
        }
    }
    assert!(rule(&d, [2, 2], 8, &|| Ok(())).is_err());
    Ok(())
}

#[test]
fn voices_are_found_without_case_and_extension() {
    let pack = |name: &str, files: &[&str]| -> Vec<String> {
        files.iter().map(|file| format!("{name}/{file}")).collect()
    };
    let voices = index_voices(vec![
        pack("voice", &["s02_a.wav", "S01_B.ogg", "s02_a.ogg"]),
        pack("voice2", &["s01_b.ogg", "s03.ogg"]),
    ]);
    assert_eq!(
        voices,
        ["voice/S01_B.ogg", "voice/s02_a.ogg", "voice2/s03.ogg"]
    );
    assert!(voice_name("S03.wav").eq(voice_name(&voices[2])));
}

#[test]
fn files_are_found_in_the_other_archives_after_their_own() {
    let names = ["system/a.png", "visual/a.png", "visual/white.png"]
        .map(|key| (key.to_owned(), format!("game/{key}")))
        .into();
    let find = |pack, file| find_file(&names, pack, file);
    assert_eq!(find("visual", "A.png").unwrap(), "game/visual/a.png");
    assert_eq!(find("effect", "a.png").unwrap(), "game/system/a.png");
    assert_eq!(
        find("system", "WHITE.png").unwrap(),
        "game/visual/white.png"
    );
    assert!(find("system", "white").is_none());
}

#[test]
fn the_pose_is_the_number_behind_the_sheet() -> Result<()> {
    let mut table = 3u32.to_le_bytes().to_vec();
    for kind in [2u32, 1, 2] {
        table.extend(kind.to_le_bytes());
    }
    for (name, pose) in [(b"A.spm\0", 0u32), (b"A.spm\0", 5)] {
        table.extend(7u32.to_le_bytes());
        table.extend(name);
        table.extend(pose.to_le_bytes());
    }
    assert_eq!(words_behind(&table, 1)?, [0, 5]);
    assert!(words_behind(&table, 2)?.is_empty());
    Ok(())
}
