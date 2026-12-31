// SPDX-License-Identifier: MPL-2.0
//! Global PJADV state, separate from checkpoints. Only the worker opens
//! pj-v1-system.json on the game's Save mount. No retail paths or blobs.
use super::*;
use crate::pj_mark::Reference;
use std::collections::{BTreeMap, BTreeSet};

const BANK: u32 = 0x20000000;
const MAX_BYTES: usize = 32 << 20;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Flush {
    lines: u8,
    due: bool,
    ended: bool,
    // Dialect is a property of the current script, never of saved input.
    #[serde(skip)]
    bank_len: Option<u32>,
}

impl Flush {
    // 040917 433ef0, 110331 44e1b0, 190314 4693c0. Only zero-to-one
    // bit transitions count. Explicit writes don't restart this counter.
    pub(crate) fn new_line(&mut self) {
        self.lines = self.lines.saturating_add(1);
        if self.lines >= 10 {
            self.due = true;
            self.lines = 0;
        }
    }
}

impl Script {
    pub(crate) fn background_file(&self, s: &mut State, id: u32) -> Result<String> {
        let first = !s.pj.read_files.contains(&id);
        let name = self.used_file(s, id)?;
        // 410b50/410cdd and 415a85/415c5b: a newly encountered BG
        // outside an interrupt also commits the current system data.
        if first && s.pj.at_root() {
            s.pj.system_flush.due = true;
        }
        Ok(name)
    }

    pub(crate) fn system_flush(&self, s: &mut State) -> Result<Option<Request>> {
        let f = &mut s.pj.system_flush;
        if !f.due && (!s.halted || f.ended) {
            return Ok(None);
        }
        f.ended = s.halted;
        self.write_system(s).map(Some)
    }

    // 40954f -> 44df40, 40bd80 -> 469170. No RET assignment.
    pub(super) fn write_system(&self, s: &mut State) -> Result<Request> {
        let count = *s
            .pj
            .system_flush
            .bank_len
            .get_or_insert_with(|| bank_len(self));
        let record = Record {
            version: 1,
            count,
            cells: s
                .ints
                .range(BANK..BANK + count)
                .map(|(&k, &v)| (k, v))
                .collect(),
            choices: s.pj.read_choices.clone(),
            lines: s.pj.read_lines.clone(),
            files: s.pj.read_files.clone(),
            prefs: Preferences::capture(&s.pj),
        };
        s.pj.system_flush.due = false;
        Ok(Request::WriteSystem(Box::new(record)))
    }
}

// Initializers 40265a (040917) vs 402576/4026d7. Like the mixer, use
// decoded dialect markers only; SF0001 has no engine revision field.
fn bank_len(p: &Script) -> u32 {
    if p.extended_duck
        || p.voice_capacity == 64
        || p.starts
            .iter()
            .enumerate()
            .any(|(i, &start)| start && word(&p.code, i * 4).ok() == Some(0x01031001))
    {
        2000
    } else {
        1000
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Record {
    version: u32,
    count: u32,
    cells: BTreeMap<u32, i32>,
    #[serde(default)]
    choices: BTreeSet<u32>,
    lines: BTreeSet<u32>,
    files: BTreeSet<u32>,
    prefs: Preferences,
}

fn key() -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, "pj-v1-system.json")?)
}

pub(super) fn read_system(fs: &dyn ClientStorage) -> Result<Option<Box<Record>>> {
    let Some(data) = read(fs, &key()?)? else {
        return Ok(None);
    };
    ensure!(data.len() <= MAX_BYTES, "oversized PJ system record");
    let r: Box<Record> = serde_json::from_slice(&data)?;
    r.validate()?;
    Ok(Some(r))
}

impl Record {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && matches!(self.count, 1000 | 2000)
                && self
                    .cells
                    .keys()
                    .all(|k| (BANK..BANK + self.count).contains(k))
                && self.choices.len() <= 1_048_576
                && self.lines.len() <= 1_048_576
                && self.files.len() <= 1_048_576
                && !self.files.contains(&0)
                && self.prefs.voice_rules.len() <= 64,
            "invalid PJ system record"
        );
        Ok(())
    }

    pub(super) fn write(&self, fs: &dyn ClientStorage) -> Result<()> {
        self.validate()?;
        let data = serde_json::to_vec(self)?;
        ensure!(data.len() <= MAX_BYTES, "oversized PJ system record");
        fs.write_atomic(&key()?, &data)?;
        Ok(())
    }

    pub(super) fn apply(self, p: &Script, s: &mut State) -> Result<()> {
        // 44f3b0..44f610: allow the current script to have different
        // table sizes. Lines index DWORD bits from 0, files start at 1.
        let count = bank_len(p);
        let lines = word(&p.code, 12)?.saturating_add(31) & !31;
        let files = if p.files.is_empty() {
            0
        } else {
            word(&p.files, 12)?
        };
        let mut ints = s.ints.clone();
        ints.retain(|&k, _| !(BANK..BANK + count).contains(&k));
        ints.extend(self.cells.into_iter().filter(|&(k, _)| k < BANK + count));
        ensure!(ints.len() <= 262144, "PJ system variable budget");
        s.pj.system_flush.bank_len = Some(count);
        s.ints = ints;
        let choice_capacity = p.choice_capacity();
        s.pj.read_choices = self
            .choices
            .into_iter()
            .filter(|&n| n < choice_capacity)
            .collect();
        s.pj.read_lines = self.lines.into_iter().filter(|&n| n < lines).collect();
        s.pj.read_files = self.files.into_iter().filter(|&n| n <= files).collect();
        self.prefs.apply(p, &mut s.pj, count, true);
        Ok(())
    }
}

// Mirror only settings traced to global storage. In particular don't
// serialize a UI, playing sounds, asset paths, skip state, or scene.
#[derive(Serialize, Deserialize)]
struct Preferences {
    flags: u32,
    weather: bool,
    click: Option<i32>,
    auto_click: Option<i32>,
    alpha: Option<i32>,
    routing: u32,
    cancel_skip: bool,
    cancel_auto: bool,
    options: u32,
    text_speed: i32,
    message_flags: u32,
    display_mode: i32,
    levels: [Option<i32>; 3],
    movie_volume: Option<i32>,
    voice_rules: Vec<(String, i32, i32)>,
    voice_default: Option<(i32, i32)>,
    secondary: [Option<i32>; 2],
    default_name: Option<String>,
    current_name: String,
    play_time: PlayTime,
}

fn index(r: &Option<Reference>) -> Option<i32> {
    match r {
        Some(Reference::Index(i)) => Some(*i),
        _ => None,
    }
}

impl Preferences {
    fn capture(s: &Settings) -> Self {
        Self {
            flags: s.flags,
            weather: s.weather.enabled,
            click: index(&s.ui.click),
            auto_click: index(&s.ui.auto_click),
            alpha: s.ui.alpha,
            routing: s.routing,
            cancel_skip: s.cancel_skip,
            cancel_auto: s.cancel_auto,
            options: s.options & 3,
            text_speed: s.text_speed,
            message_flags: s.message_flags,
            display_mode: s.display_mode,
            levels: s.levels,
            movie_volume: s.movie_volume,
            voice_rules: s.voice_rules.clone(),
            voice_default: s.voice_default,
            secondary: s.secondary,
            default_name: s.default_name.clone(),
            current_name: s.current_name.clone(),
            play_time: s.play_time.clone(),
        }
    }

    fn apply(mut self, p: &Script, s: &mut Settings, count: u32, boot: bool) {
        s.flags = self.flags;
        s.weather.enabled = self.weather;
        s.ui.click = self.click.map(Reference::Index);
        if count == 1000 {
            return;
        }
        s.ui.auto_click = self.auto_click.map(Reference::Index);
        s.ui.alpha = self.alpha;
        s.routing = self.routing;
        s.cancel_skip = self.cancel_skip;
        s.cancel_auto = self.cancel_auto;
        s.options = (s.options & !3) | self.options & 3;
        s.text_speed = self.text_speed;
        s.message_flags = self.message_flags;
        s.display_mode = self.display_mode;
        s.levels = self.levels;
        s.movie_volume = self.movie_volume;
        self.voice_rules.truncate(p.voice_capacity);
        s.voice_rules = self.voice_rules;
        s.voice_default = self.voice_default;
        if p.voice_capacity == 64 {
            s.secondary = self.secondary;
            if boot {
                s.default_name = self.default_name;
                s.current_name = self.current_name;
            }
        }
        if p.elapsed_api {
            s.play_time = self.play_time;
        }
    }
}

pub(super) fn keep_preferences(p: &Script, live: &Settings, dst: &mut Settings) {
    let count = live.system_flush.bank_len.unwrap_or_else(|| bank_len(p));
    Preferences::capture(live).apply(p, dst, count, false);
    // A checkpoint's decoded mark frames may predate a changed wait
    // indicator. Preserve legacy live references, reload matching frames.
    dst.ui.click = live.ui.click.clone();
    dst.marks[0] = None;
    if count == 2000 {
        dst.ui.auto_click = live.ui.auto_click.clone();
        dst.marks[1] = None;
    }
    dst.mark_index = None;
    dst.external = live.external.clone();
    dst.system_flush = live.system_flush.clone();
}
