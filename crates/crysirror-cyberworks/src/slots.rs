// SPDX-License-Identifier: MPL-2.0
//! In 2018, 46D260 indexes two independent banks of 50 slots. 45CD20 chooses the
//! first free quick slot, then the oldest. Use a monotonic ordinal instead
//! of a filesystem timestamp. These are portable saves, not native DATs.
use super::*;
use crysirror_core::service::{CivilTime, ClientStorage};
use crysirror_resource::io::{read_all_checked, read_exact_at};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const COUNT: usize = 50;
const LIMIT: u64 = 16 << 20;
const HEADER: usize = 16;
const SYSTEM: &str = "cyberworks-v1-system.json";
#[derive(Default)]
pub(super) struct Slots {
    pub caption: Vec<u8>,
    pub substitutions: [i32; 10],
    pub callback: callback::Callback,
    pub pending_tone: Option<i32>,
    entries: Vec<Entry>,
    // 435860 omits unused slots in load mode. The row index and actual
    // save number can therefore differ.
    compact: bool,
    pub(super) pending_result: Option<i32>,
}
#[derive(Clone, Copy)]
pub(super) enum Request {
    QuickLoad,
    QuickSave,
    Select { load: bool, dest: i32 },
}
#[derive(Default)]
pub(super) struct Entry {
    serial: u64,
    caption: String,
}
impl Slots {
    fn latest(&self) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, s)| s.serial != 0)
            .max_by_key(|(_, s)| s.serial)
            .map(|(i, _)| i)
    }
    fn next(&self) -> Result<usize> {
        self.entries
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.serial)
            .map(|(i, _)| i)
            .context("empty slot directory")
    }
    pub(super) fn physical(&self, row: usize) -> Option<usize> {
        if !self.compact {
            return (row < self.entries.len()).then_some(row);
        }
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, s)| s.serial != 0)
            .nth(row)
            .map(|(i, _)| i)
    }
    fn quick_target(&self, legacy: bool, load: bool) -> Option<usize> {
        // 443280 / 443390 select the first path of the ordinary save list.
        // 45CD20 instead uses a separate rotating bank in the later ABI.
        if legacy {
            let i = self.physical(0).or_else(|| (!load).then_some(0))?;
            return (!load || self.entries.get(i)?.serial != 0).then_some(i);
        }
        if load {
            self.latest()
        } else {
            self.next().ok()
        }
    }
    pub(super) fn quick_prompt(&self, legacy: bool) -> (&'static str, bool) {
        if !legacy {
            ("Load the latest quick save?", true)
        } else if self.quick_target(true, true).is_some() {
            ("Load the first save in the list?", true)
        } else {
            ("No save is available in the first slot.", false)
        }
    }
    pub fn label(&self, row: usize, load: bool) -> (String, bool) {
        let Some(index) = self.physical(row) else {
            return (String::new(), false);
        };
        let Some(slot) = self.entries.get(index) else {
            return (String::new(), false);
        };
        let text = if slot.serial == 0 {
            "Empty"
        } else if slot.caption.is_empty() {
            "Saved"
        } else {
            &slot.caption
        };
        (
            format!("{:02}   {text}", index + 1),
            !load || slot.serial != 0,
        )
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct System {
    vars: Vars,
    gains: [f32; 6],
    seen: BTreeSet<(i32, usize)>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Game {
    #[serde(default)]
    legacy: bool,
    canvas: [u32; 2],
    cursor: Cursor,
    stack: Vec<(Cursor, script::Locals)>,
    vars: Vars,
    tables: Vec<[i32; 3]>,
    flags: Flags,
    pub(super) stage: stage::Stage,
    message: message::Message,
    voice: (i32, i32),
    music: [i32; 2],
    color: i32,
    tone: Option<i32>,
    queued: VecDeque<i32>,
    enabled: BTreeMap<i32, BTreeSet<i32>>,
    substitutions: [i32; 10],
    callback: Option<i32>,
    caption: Vec<u8>,
    no_choices: bool,
    elapsed: Option<u64>,
}
// 441D90 (#59) assigns the string at +877C8h. Before serialization,
// 42F630 replaces that same field with a local timestamp. 430140 restores
// the resulting bytes, independently of the current dialogue.
pub(super) fn timestamp(t: CivilTime) -> Vec<u8> {
    format!(
        "{},{:02}/{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
    .into_bytes()
}
fn path(quick: bool, index: usize) -> Result<VfsPath> {
    ensure!(index < COUNT, "invalid Cyberworks slot {index}");
    let bank = if quick { "quick" } else { "slot" };
    Ok(VfsPath::new(
        Mount::Save,
        &format!("cyberworks-v1-{bank}-{index:02}.sav"),
    )?)
}
fn header(raw: &[u8]) -> Result<(u64, usize)> {
    ensure!(
        raw.len() >= HEADER && &raw[..4] == b"CWS1",
        "bad Cyberworks portable save header"
    );
    let n = u64::from_le_bytes(raw[4..12].try_into()?);
    let len = u32::from_le_bytes(raw[12..16].try_into()?) as usize;
    ensure!(n > 0 && len <= 512, "invalid save index");
    Ok((n, len))
}
fn entry(store: &dyn ClientStorage, path: &VfsPath) -> Result<Entry> {
    if !store.exists(path) {
        return Ok(Entry::default());
    }
    let file = store.open_read(path)?;
    let mut data = [0; HEADER];
    read_exact_at(file.as_ref(), 0, &mut data)?;
    let (serial, len) = header(&data)?;
    let mut caption = vec![0; len];
    read_exact_at(file.as_ref(), HEADER as u64, &mut caption)?;
    Ok(Entry {
        serial,
        caption: String::from_utf8(caption)?,
    })
}
impl Player {
    pub(super) fn read_system(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let store = h.storage(self.id)?;
        self.state = State::System(self.pool.spawn(move |cancel| {
            let path = VfsPath::new(Mount::Save, SYSTEM)?;
            cancel.check()?;
            if !store.exists(&path) {
                return Ok(None);
            }
            let bytes =
                read_all_checked(store.open_read(&path)?.as_ref(), LIMIT, &|| cancel.check())?;
            Ok(Some(serde_json::from_slice(&bytes)?))
        })?);
        Ok(())
    }
    pub(super) fn install_system(&mut self, mut sys: System) -> Result<()> {
        ensure!(
            sys.gains.iter().all(|v| (0.0..=1.0).contains(v)),
            "invalid volume in system data"
        );
        sys.vars.validate()?;
        ensure!(sys.seen.len() <= 1 << 20, "invalid saved read history");
        sys.vars.restart();
        sys.vars.restore_game(self.vars.clone())?;
        self.vars = sys.vars;
        self.gains = sys.gains;
        self.skip.seen = sys.seen;
        Ok(())
    }
    pub(super) fn write_system(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let store = h.storage(self.id)?;
        let mut vars = self.vars.clone();
        vars.restart();
        let sys = System {
            vars,
            gains: self.gains,
            seen: self.skip.seen.clone(),
        };
        let task = self.pool.spawn(move |cancel| {
            let data = serde_json::to_vec(&sys)?;
            ensure!(data.len() as u64 <= LIMIT, "system data too large");
            cancel.check()?;
            store.write_atomic(&VfsPath::new(Mount::Save, SYSTEM)?, &data)?;
            Ok(())
        })?;
        self.state = if self.close_requested {
            State::Closing(task)
        } else {
            State::Writing(task)
        };
        Ok(())
    }
    pub(super) fn scan(&mut self, h: &mut dyn HostServices, request: Request) -> Result<()> {
        let store = h.storage(self.id)?;
        let quick = self.config.profile != "2005" && !matches!(request, Request::Select { .. });
        self.state = State::Scan(
            request,
            self.pool.spawn(move |cancel| {
                (0..COUNT)
                    .map(|i| {
                        cancel.check()?;
                        entry(store.as_ref(), &path(quick, i)?)
                    })
                    .collect()
            })?,
        );
        Ok(())
    }
    pub(super) fn scanned(
        &mut self,
        h: &mut dyn HostServices,
        request: Request,
        entries: Vec<Entry>,
    ) -> Result<()> {
        self.slots.entries = entries;
        let legacy = self.config.profile == "2005";
        if let Request::Select { load, .. } = request {
            self.slots.compact = legacy && load;
        }
        match request {
            Request::QuickLoad if legacy || self.slots.quick_target(legacy, true).is_some() => {
                self.prompt(h, 86)
            }
            Request::QuickLoad => {
                self.state = State::Running;
                Ok(())
            }
            Request::QuickSave => self.save_game(
                h,
                !legacy,
                self.slots
                    .quick_target(legacy, false)
                    .context("empty quick-save list")?,
            ),
            Request::Select { dest, load } => self.screen(
                h,
                screens::Screen::Slots {
                    load,
                    dest,
                    first: 0,
                },
            ),
        }
    }
    pub(super) fn quick_load(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let legacy = self.config.profile == "2005";
        self.read_game(
            h,
            !legacy,
            self.slots
                .quick_target(legacy, true)
                .context("no quick save")?,
        )
    }
    pub(super) fn save_game(
        &mut self,
        h: &mut dyn HostServices,
        quick: bool,
        index: usize,
    ) -> Result<()> {
        if self.config.profile == "2005" {
            match h.begin_civil_time(self.id) {
                Ok(clock) => {
                    ensure!(clock.client() == self.id, "incorrect save clock owner");
                    self.state = State::LegacySaveTime(index, clock);
                    return Ok(());
                }
                // A host without a civil clock can retain the caption explicitly
                // assigned by #59. Never use engine uptime as a calendar date.
                Err(Error::Unsupported(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.write_game(h, quick, index)
    }
    pub(super) fn write_game(
        &mut self,
        h: &mut dyn HostServices,
        quick: bool,
        index: usize,
    ) -> Result<()> {
        let file = path(quick, index)?;
        let serial = self
            .slots
            .latest()
            .map_or(0, |i| self.slots.entries[i].serial)
            .checked_add(1)
            .context("save index overflow")?;
        let game = Game {
            legacy: self.config.profile == "2005",
            canvas: self.config.canvas,
            cursor: self.cursor,
            stack: self.stack.clone(),
            vars: self.vars.clone(),
            tables: self.tables.rows(),
            flags: self.flags.clone(),
            stage: self.stage.save_snapshot(h.now_ms()),
            message: self.message.clone(),
            voice: self.voice,
            music: self.music,
            color: self.color,
            tone: self.stage.tone.as_ref().map(|t| t.source),
            queued: self.queued.clone(),
            enabled: self.enabled.clone(),
            substitutions: self.slots.substitutions,
            callback: self.slots.callback.id,
            caption: self.slots.caption.clone(),
            no_choices: self.skip.no_choices,
            elapsed: self.interval.map(|t| h.now_ms().saturating_sub(t)),
        };
        let store = h.storage(self.id)?;
        self.state = State::Writing(self.pool.spawn(move |cancel| {
            cancel.check()?;
            // Preserve all original caption bytes even when the title's
            // encoding is unknown. Only display ordinary printable text.
            let caption = if game.legacy {
                profile2005::text(&game.caption)
            } else {
                message::plain_text(&game.caption)
            }
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect::<String>();
            let mut out = b"CWS1".to_vec();
            out.extend(serial.to_le_bytes());
            out.extend((caption.len() as u32).to_le_bytes());
            out.extend(caption.as_bytes());
            serde_json::to_writer(&mut out, &game)?;
            ensure!(out.len() as u64 <= LIMIT, "portable slot too large");
            cancel.check()?;
            store.write_atomic(&file, &out)?;
            Ok(())
        })?);
        Ok(())
    }
    pub(super) fn read_game(
        &mut self,
        h: &mut dyn HostServices,
        quick: bool,
        index: usize,
    ) -> Result<()> {
        let file = path(quick, index)?;
        let store = h.storage(self.id)?;
        self.state = State::ReadGame(self.pool.spawn(move |cancel| {
            let raw =
                read_all_checked(store.open_read(&file)?.as_ref(), LIMIT, &|| cancel.check())?;
            let (_, len) = header(&raw)?;
            let game: Game = serde_json::from_slice(
                raw.get(HEADER + len..)
                    .context("truncated Cyberworks slot")?,
            )?;
            ensure!(
                game.stack.len() <= 256 && game.caption.len() <= 65536,
                "invalid slot limits"
            );
            game.message.validate()?;
            game.vars.validate()?;
            for (cursor, locals) in &game.stack {
                ensure!(
                    cursor.scene >= 0 && cursor.pc < 262144,
                    "invalid return cursor"
                );
                locals.validate()?;
            }
            ensure!(
                game.cursor.scene >= 0 && game.cursor.pc < 262144,
                "invalid saved script cursor"
            );
            cancel.check()?;
            Ok(Box::new(game))
        })?);
        Ok(())
    }
    pub(super) fn install_game(&mut self, h: &mut dyn HostServices, mut game: Game) -> Result<()> {
        ensure!(
            game.legacy == (self.config.profile == "2005"),
            "save script profile mismatch"
        );
        ensure!(self.config.canvas == game.canvas, "save canvas mismatch");
        game.stage.prepare_restore(&self.config, h.now_ms())?;
        let tables = Tables::from_rows(game.tables)?;
        self.vars.restore_game(game.vars)?;
        self.channels.shutdown(h)?;
        self.channels = PreparedAudioChannels::new(self.id);
        self.message.hide(h, self.id, self.config.canvas)?;
        self.stage.unpark();
        self.stage.clear(h, self.id)?;
        self.stage.replace_tone(h, self.id, None)?;
        self.stage = game.stage;
        self.color = game.color;
        effect::backdrop(h, self.id, self.config.canvas, self.color)?;
        self.stage.republish(h, self.id)?;
        self.stack = game.stack;
        self.tables = tables;
        self.flags = game.flags;
        self.message = game.message;
        self.message.layout = self.config.message_layout;
        self.message.render(h, self.id, self.config.canvas)?;
        self.choice = None;
        self.queued = game.queued;
        self.enabled = game.enabled;
        self.skip.restart();
        self.skip.no_choices = game.no_choices;
        self.slots = Slots {
            caption: game.caption,
            compact: self.slots.compact,
            substitutions: game.substitutions,
            pending_tone: game.tone,
            ..Default::default()
        };
        if let Some(id) = game.callback {
            self.slots
                .callback
                .begin(id, &self.config.callback_args, &self.vars, h.now_ms());
        }
        self.voice = game.voice;
        self.music = game.music;
        self.interval = game.elapsed.map(|ms| h.now_ms().saturating_sub(ms));
        for (channel, cue) in [2, 5].into_iter().zip(self.music) {
            if cue != -1 {
                self.sound(h, channel, cue, 0.)?;
            }
        }
        self.load(h, game.cursor)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_slot_list_and_civil_caption_are_independent_of_quick_ring() -> Result<()> {
        let mut s = Slots {
            entries: (0..COUNT).map(|_| Entry::default()).collect(),
            ..Default::default()
        };
        s.entries[3].serial = 1;
        s.entries[8].serial = 2;
        assert_eq!(s.quick_target(true, false), Some(0));
        assert_eq!(s.quick_target(true, true), None);
        assert!(!s.quick_prompt(true).1);
        assert_eq!(s.quick_target(false, true), Some(8));
        s.compact = true;
        assert_eq!(s.physical(1), Some(8));
        assert_eq!(s.label(0, true), ("04   Saved".into(), true));
        assert!(!s.label(2, true).1);
        assert_eq!(s.quick_target(true, true), Some(3));
        assert!(s.quick_prompt(true).1);
        assert_eq!(
            timestamp(CivilTime::from_unix_ms(ClientId(1), 0, 9 * 3600).unwrap()),
            b"1970,01/01 09:00"
        );
        Ok(())
    }
    #[test]
    fn quick_ring_uses_first_free_then_oldest() -> Result<()> {
        let mut s = Slots {
            entries: (0..COUNT).map(|_| Entry::default()).collect(),
            ..Default::default()
        };
        assert_eq!(s.latest(), None);
        for n in 1..=105 {
            let i = s.next()?;
            assert_eq!(i, (n - 1) % COUNT);
            s.entries[i].serial = n as u64;
            assert_eq!(s.latest(), Some(i));
        }
        assert!(path(false, COUNT).is_err());
        assert!(header(b"CWS1").is_err());
        assert!(header(&[0; HEADER]).is_err());
        Ok(())
    }
}
