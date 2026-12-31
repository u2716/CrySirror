// SPDX-License-Identifier: MPL-2.0
//! Saves of the player: everything that a script can have changed, with
//! pictures by their names. The files of the original programs hold the
//! memory of their objects and are not read.
use crate::{
    areas::Pick,
    files::{Answer, Halt},
    kn,
    machine::{Call, Machine, Move, Settings, Wait},
    model::{Command, Object},
    shape::Shape,
    sound::FULL,
    stage::{Hook, Job, Origin, Period},
    talk::Talk,
    vars::{Held, Vars},
};
use anyhow::{Context, Result};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::sheet::{Art, Picture, Rect};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) const SLOTS: i32 = 10;
const GLOBAL: &str = "global.json";
const SETTINGS: &str = "settings.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedArt {
    rect: Rect,
    paint: Json,
    source: Option<(Rect, [i32; 2])>,
    opaque: bool,
    clip: Option<Rect>,
    more: Vec<(String, Json)>,
    /// Names of uploads in it.
    held: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedHook {
    origin: Origin,
    time: i32,
    clock: u64,
    frames: u64,
    base: Vec<SavedArt>,
    step: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedBoard {
    key: String,
    style: u32,
    own: u32,
    enabled: bool,
    place: Rect,
    body: Rect,
    size: [i32; 2],
    arts: Vec<SavedArt>,
    level: i32,
    light: i32,
    hook: Option<SavedHook>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedJob {
    id: u64,
    origin: Origin,
    boxes: [usize; 3],
    since: u64,
    period: Period,
    sprites: [bool; 2],
    base: Option<Vec<SavedArt>>,
    lasting: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct State {
    /// The clock when it was saved.
    now: u64,
    calls: Vec<Call>,
    wait: Option<Wait>,
    vars: Vars,
    talk: Talk,
    boards: Vec<SavedBoard>,
    jobs: Vec<SavedJob>,
    moves: Vec<(u64, Move)>,
    serial: u64,
    picks: BTreeMap<usize, Pick>,
    flags: BTreeMap<String, Vec<u8>>,
    quick: i32,
    caption: String,
    edges: Option<String>,
    dial: (Option<[i32; 3]>, Vec<SavedArt>),
    sounds: Vec<(String, i32)>,
    rain: kn::Rain,
    #[serde(default)]
    eye: kn::Eye,
    #[serde(default)]
    extra: crate::extra::Extra,
    /// Uploads by what they show.
    pictures: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
struct File {
    /// When it was made, and what of the story it holds.
    time: String,
    caption: String,
    state: State,
}
#[derive(Default, Serialize, Deserialize)]
struct Global {
    tables: BTreeMap<String, Held>,
    seen: BTreeMap<String, BTreeSet<u32>>,
    /// Saves that are not to be written over.
    #[serde(default)]
    locked: BTreeSet<i32>,
}

/// Properties of layers that drawings of this player have.
const PROPERTIES: [&str; 4] = ["opacity", "filter", "blend", "transform"];

/// Only the last part of a path counts.
fn named(path: &str) -> String {
    let own = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = own.chars().map(|c| if c.is_alphanumeric() || "-_".contains(c) { c } else { '_' }).collect();
    format!("files/{safe}.json")
}
fn slot_name(slot: i32) -> String {
    format!("save{slot:02}.json")
}
fn keep(art: &Art) -> SavedArt {
    SavedArt {
        rect: art.rect,
        paint: art.paint.clone(),
        source: art.source,
        opaque: art.opaque,
        clip: art.clip,
        more: art.more.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect(),
        held: art.held.iter().map(|picture| picture.asset.clone()).collect(),
    }
}
/// Puts new uploads where the old ones were.
fn rename(json: &mut Json, new: &BTreeMap<String, Arc<Picture>>) {
    match json {
        Json::Object(all) => {
            for (name, value) in all {
                match value {
                    Json::String(asset) if name == "asset" => {
                        if let Some(picture) = new.get(asset) {
                            *asset = picture.asset.clone();
                        }
                    }
                    value => rename(value, new),
                }
            }
        }
        Json::Array(all) => all.iter_mut().for_each(|value| rename(value, new)),
        _ => {}
    }
}
fn back(mut own: SavedArt, new: &BTreeMap<String, Arc<Picture>>) -> Art {
    rename(&mut own.paint, new);
    let more = own.more.into_iter().filter_map(|(name, mut value)| {
        rename(&mut value, new);
        Some((*PROPERTIES.iter().find(|own| **own == name)?, value))
    });
    Art {
        rect: own.rect,
        paint: own.paint,
        source: own.source,
        opaque: own.opaque,
        clip: own.clip,
        more: more.collect(),
        held: own.held.iter().filter_map(|asset| new.get(asset).cloned()).collect(),
    }
}
fn all_back(all: Vec<SavedArt>, new: &BTreeMap<String, Arc<Picture>>) -> Vec<Art> {
    all.into_iter().map(|own| back(own, new)).collect()
}

impl Machine {
    /// Reads what holds for all games.
    pub fn recall(&mut self) {
        let global = self.store.get(GLOBAL).and_then(|bytes| serde_json::from_slice::<Global>(bytes).ok());
        if let Some(Global { tables, seen, locked }) = global {
            self.locked = locked;
            self.vars.0.extend(tables);
            self.seen = seen;
        }
        let settings = self.store.get(SETTINGS).and_then(|bytes| serde_json::from_slice::<Settings>(bytes).ok());
        if let Some(settings) = settings {
            self.settings = settings;
        }
        self.sounds.levels = [self.settings.music, self.settings.effects, self.settings.voices].map(|on| f32::from(u8::from(on)));
    }
    pub fn learn(&mut self) -> Result<()> {
        if std::mem::take(&mut self.learned) {
            let tables = self.vars.0.iter().filter(|(_, held)| matches!(held, Held::Table(_)));
            let global = Global {
                tables: tables.map(|(key, held)| (key.clone(), held.clone())).collect(),
                seen: self.seen.clone(),
                locked: self.locked.clone(),
            };
            self.store.put(GLOBAL, serde_json::to_vec(&global)?);
        }
        Ok(())
    }
    pub fn set_settings(&mut self, settings: Settings) -> Result<()> {
        self.sounds.levels = [settings.music, settings.effects, settings.voices].map(|on| f32::from(u8::from(on)));
        self.store.put(SETTINGS, serde_json::to_vec(&settings)?);
        self.settings = settings;
        Ok(())
    }

    /// What a save is called where it can be chosen.
    pub fn face(&self, slot: i32) -> String {
        #[derive(Deserialize)]
        struct Head {
            time: String,
            caption: String,
        }
        let own = self.store.get(&slot_name(slot)).and_then(|bytes| serde_json::from_slice::<Head>(bytes).ok());
        match own {
            Some(Head { time, caption }) => format!("ファイル{slot:2} 【{time}】{caption}"),
            None => format!("ファイル{slot:2} 【記録されていません】"),
        }
    }
    pub fn has_slot(&self, slot: i32) -> bool {
        self.store.get(&slot_name(slot)).is_some_and(|own| !own.is_empty())
    }
    pub fn save_slot(&mut self, slot: i32, time: String) -> Result<()> {
        if self.locked.contains(&slot) {
            log::warn!("rUGP: save {slot} is not to be written over");
            return Ok(());
        }
        let file = File { time, caption: self.caption.clone(), state: self.state() };
        self.store.put(&slot_name(slot), serde_json::to_vec(&file)?);
        Ok(())
    }
    /// A place without anything in it is an empty file.
    pub fn delete_slot(&mut self, slot: i32) {
        if self.has_slot(slot) && !self.locked.contains(&slot) {
            self.store.put(&slot_name(slot), vec![]);
        }
    }
    pub fn load_slot(&mut self, slot: i32) {
        let bytes = self.store.get(&slot_name(slot)).filter(|own| !own.is_empty());
        match bytes.map(|bytes| serde_json::from_slice::<File>(bytes)) {
            Some(Ok(file)) => self.wait = Some(Wait::Load(Box::new(file.state))),
            Some(Err(error)) => log::warn!("rUGP: save {slot} cannot be read: {error}"),
            None => {}
        }
    }

    /// Saves into a file that a script names.
    pub fn save_as(&mut self, name: &str, time: String) -> Result<()> {
        if !name.is_empty() {
            let file = File { time, caption: self.caption.clone(), state: self.state() };
            self.store.put(&named(name), serde_json::to_vec(&file)?);
        }
        Ok(())
    }
    /// Loads such a file and tells an object of the loaded game that it did:
    /// 1. There is 2 without a file, and 3 for one that cannot be read.
    pub fn load_as(&mut self, name: &str, goal: Option<String>) {
        let found = self.store.get(&named(name)).map(|bytes| serde_json::from_slice::<File>(bytes));
        match found {
            Some(Ok(mut file)) => {
                file.state.vars.0.extend(goal.map(|key| (key, Held::Number(1))));
                self.wait = Some(Wait::Load(Box::new(file.state)));
            }
            other => self.set(goal.as_ref(), Held::Number(if other.is_some() { 3 } else { 2 })),
        }
    }

    fn state(&self) -> State {
        let arts = |all: &[Art]| all.iter().map(keep).collect::<Vec<_>>();
        let boards = self.stage.boards.iter().map(|own| SavedBoard {
            key: own.key.clone(),
            style: own.style,
            own: own.own,
            enabled: own.enabled,
            place: own.place,
            body: own.body,
            size: own.sheet.size,
            arts: arts(&own.sheet.arts),
            level: own.level,
            light: own.light,
            hook: own.hook.as_ref().map(|hook| SavedHook {
                origin: hook.origin.clone(),
                time: hook.time,
                clock: hook.clock,
                frames: hook.frames,
                base: arts(&hook.base),
                step: hook.step,
            }),
        });
        let jobs = self.jobs.iter().map(|(id, own)| SavedJob {
            id: *id,
            origin: own.origin.clone(),
            boxes: own.boxes,
            since: own.since,
            period: own.period,
            sprites: own.sprites,
            base: own.base.as_deref().map(arts),
            lasting: own.lasting,
        });
        let mut out = State {
            now: self.now,
            calls: self.calls.clone(),
            wait: self.wait.clone(),
            vars: Vars(self.vars.0.iter().filter(|(_, held)| !matches!(held, Held::Table(_))).map(|(k, v)| (k.clone(), v.clone())).collect()),
            talk: self.talk.clone(),
            boards: boards.collect(),
            jobs: jobs.collect(),
            moves: self.moves.clone(),
            serial: self.serial,
            picks: self.picks.clone(),
            flags: self.flags.clone(),
            quick: self.quick,
            caption: self.caption.clone(),
            edges: self.edges.clone(),
            dial: (self.dial.0, arts(&self.dial.1)),
            sounds: self.sounds.lasting(),
            rain: self.rain.clone(),
            eye: self.eye.clone(),
            extra: self.extra.clone(),
            pictures: BTreeMap::new(),
        };
        let mut pictures = BTreeMap::new();
        let mut note = |all: &[SavedArt]| {
            for asset in all.iter().flat_map(|art| &art.held) {
                if let Some(name) = self.files.name(asset) {
                    pictures.insert(asset.clone(), name.clone());
                }
            }
        };
        for own in &out.boards {
            note(&own.arts);
            own.hook.iter().for_each(|hook| note(&hook.base));
        }
        out.jobs.iter().filter_map(|own| own.base.as_deref()).for_each(&mut note);
        note(&out.dial.1);
        out.pictures = pictures;
        out
    }
    fn shape_at(&self, origin: &Origin) -> Result<Arc<Shape>> {
        let Some(Object::Script(script)) = self.world.object(&origin.0) else { anyhow::bail!("no script {}", origin.0) };
        let line = script.lines.get(origin.1).with_context(|| format!("no line {} in {}", origin.1, origin.0))?;
        match &line.command {
            Command::Fade { fade, .. } => match self.world.at(fade) {
                Some(Object::Fade(fade)) => Ok(Arc::new(Shape::new(fade))),
                _ => anyhow::bail!("no change of the picture"),
            },
            _ => anyhow::bail!("no change of the picture in {} line {}", origin.0, origin.1),
        }
    }
    /// Goes on from a save. Its pictures are read before anything changes.
    pub fn restore(&mut self, h: &mut dyn HostServices, state: &State) -> Answer {
        let mut new = BTreeMap::new();
        let mut wait = false;
        for (asset, name) in &state.pictures {
            let picture = if name.starts_with('@') {
                self.make(h, name).map(Some)
            } else {
                self.files.image(name).map(|image| image.map(|image| image.picture))
            };
            match picture {
                Ok(Some(picture)) => {
                    new.insert(asset.clone(), picture);
                }
                Ok(None) => {}
                Err(Halt::Wait) => wait = true,
                Err(halt) => return Err(halt),
            }
        }
        if wait {
            return Err(Halt::Wait);
        }
        let state = state.clone();
        for (own, saved) in self.stage.boards.iter_mut().zip(&state.boards) {
            if own.key != saved.key {
                return Err(anyhow::anyhow!("the save is of another game").into());
            }
            own.over.clear();
        }
        let mut hooks = vec![];
        for saved in &state.boards {
            hooks.push(match &saved.hook {
                Some(hook) => Some(Hook {
                    origin: hook.origin.clone(),
                    shape: self.shape_at(&hook.origin)?,
                    time: hook.time,
                    clock: hook.clock,
                    frames: hook.frames,
                    base: all_back(hook.base.clone(), &new),
                    step: hook.step,
                }),
                None => None,
            });
        }
        let mut jobs = vec![];
        for own in state.jobs {
            let job = Job {
                shape: self.shape_at(&own.origin)?,
                origin: own.origin,
                boxes: own.boxes,
                since: own.since,
                period: own.period,
                sprites: own.sprites,
                base: own.base.map(|base| all_back(base, &new)),
                lasting: own.lasting,
            };
            jobs.push((own.id, job));
        }
        for ((own, saved), hook) in self.stage.boards.iter_mut().zip(state.boards).zip(hooks) {
            (own.style, own.own, own.enabled) = (saved.style, saved.own, saved.enabled);
            (own.place, own.body) = (saved.place, saved.body);
            own.sheet.size = saved.size;
            own.sheet.arts = all_back(saved.arts, &new);
            (own.level, own.light, own.hook) = (saved.level, saved.light, hook);
        }
        self.jobs = jobs;
        // The clock goes on from where it was.
        self.skew = self.skew.wrapping_add(state.now.wrapping_sub(self.now));
        self.now = state.now;
        self.stage.now = state.now;
        let tables: BTreeMap<String, Held> =
            std::mem::take(&mut self.vars.0).into_iter().filter(|(_, held)| matches!(held, Held::Table(_))).collect();
        self.vars = state.vars;
        self.vars.0.extend(tables);
        (self.calls, self.wait, self.talk) = (state.calls, state.wait, state.talk);
        (self.moves, self.serial) = (state.moves, state.serial);
        (self.picks, self.flags) = (state.picks, state.flags);
        (self.quick, self.caption, self.edges) = (state.quick, state.caption, state.edges);
        self.dial = (state.dial.0, all_back(state.dial.1, &new));
        self.rain = state.rain;
        self.eye = state.eye;
        self.extra = state.extra;
        self.overlays.clear();
        self.keys.clear();
        self.close_keyboard();
        self.hidden = false;
        self.sounds.stop_all();
        let world = self.world.clone();
        for (key, level) in state.sounds {
            if let Some(Object::Media(media)) = world.object(&key) {
                let file = media.file.as_ref().map(|refer| world.key(refer));
                self.sounds.play(&key, media, file, [level.clamp(0, FULL), level.clamp(0, FULL), 0], self.now);
            }
        }
        for board in self.picks.keys().copied().collect::<Vec<_>>() {
            // They are laid over it again when it is asked.
            self.stage.boards[board].over.clear();
        }
        Ok(())
    }
}
