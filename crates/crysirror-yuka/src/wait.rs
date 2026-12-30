// SPDX-License-Identifier: MPL-2.0
//! Everything that suspends a script, and how the plain ones go on.
use crate::{
    keys as key,
    assets::Volumes,
    compose, effect,
    entry::{self, InputBox, Then},
    game::GameWait,
    history::HistoryWait,
    keywait::{KeyWait, Timing},
    save::{self, Head, LoadWait, SaveWait},
    script::{Script, Value},
    select::SelectWait,
    settings::{Keys, Profile, Settings},
    vm::{Bank, Player, Step},
};
use anyhow::Result;
use crysirror_core::{
    service::{
        AssetReader, EngineQuery, HostServices, MediaPhase, MediaRequest, MediaSourceOptions,
        SessionSeedQuery, SessionSeedSource, SessionSeedState,
    },
};
use crysirror_tasks::Task;
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

/// Engine layers outside the stage's own numbers.
const PIECES: u32 = 0x4000_0000;
const MOVIE: u32 = 1;
/// The layers that show it.
const SCREEN: u32 = 0x4000_0100;
/// Uploaded pictures.
const RULE: u32 = 1;

pub(crate) struct Booted {
    volumes: Volumes,
    profile: Profile,
    bank: Bank,
    words: BTreeMap<String, Vec<u64>>,
    heads: BTreeMap<i32, Head>,
    script: Script,
}

pub(crate) struct TextWait {
    pub at: usize,
    pub lines: Vec<(i32, Vec<char>)>,
    pub speed: i32,
    pub next: u64,
    /// The page was full and has been turned for this line.
    pub turned: Option<usize>,
}

pub(crate) struct TransitionWait {
    leave: Option<(Json, Vec<effect::Piece>)>,
    began: u64,
    ms: u64,
    abortable: bool,
    /// It has ended, and its last frame is on the way to the screen.
    over: bool,
}

pub(crate) struct MovieWait {
    open: Option<Task<Option<Arc<dyn AssetReader>>>>,
    name: String,
    picture: Option<String>,
    shown: bool,
}

pub(crate) enum Wait {
    Start,
    Boot(Task<Booted>, Option<Box<dyn SessionSeedQuery>>),
    Script {
        name: String,
        label: Option<String>,
        sub: bool,
        jump: bool,
        task: Task<Script>,
    },
    /// Names for the operation that runs again.
    Resolve(Task<()>),
    Until(u64),
    Timer(usize, u64),
    Key(Box<KeyWait>),
    Text(TextWait),
    Select(Box<SelectWait>),
    History(Box<HistoryWait>),
    /// The text windows are hidden until the reader does something.
    Erase(Vec<i32>),
    Scroll(Vec<i32>),
    Fade(Vec<i32>),
    Motion(i32, i32),
    Transition(TransitionWait),
    Shake {
        steps: Vec<[i32; 2]>,
        ms: u64,
        began: u64,
    },
    Movie(MovieWait),
    Dialog(Then),
    Popup(entry::Popup),
    Input(Box<InputBox>),
    Sound(i32),
    Write(Task<Option<Value>>),
    Cursor(Task<Option<Json>>),
    Icon(Task<Option<crysirror_image::ImageSurface>>),
    Save(Box<SaveWait>),
    Load(LoadWait),
    Game(Box<GameWait>),
}

impl Wait {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Start | Self::Boot(..) => "boot",
            Self::Script { .. } => "script",
            Self::Resolve(_) => "resolve",
            Self::Until(_) => "time",
            Self::Timer(..) => "timer",
            Self::Key(_) => "key",
            Self::Text(_) => "text",
            Self::Select(_) => "select",
            Self::History(_) => "history",
            Self::Erase(_) => "erase",
            Self::Scroll(_) => "scroll",
            Self::Fade(_) => "fade",
            Self::Motion(..) => "motion",
            Self::Transition(_) => "transition",
            Self::Shake { .. } => "shake",
            Self::Movie(_) => "movie",
            Self::Dialog(_) => "dialog",
            Self::Popup(_) => "popup",
            Self::Input(_) => "input",
            Self::Sound(_) => "sound",
            Self::Write(_) => "write",
            Self::Cursor(_) => "cursor",
            Self::Icon(_) => "icon",
            Self::Save(_) => "save",
            Self::Load(_) => "load",
            Self::Game(_) => "game",
        }
    }
    /// Clicks belong to the wait instead of hurrying the text.
    pub fn takes_input(&self) -> bool {
        matches!(
            self,
            Self::Key(_)
                | Self::Select(_)
                | Self::History(_)
                | Self::Erase(_)
                | Self::Dialog(_)
                | Self::Popup(_)
                | Self::Input(_)
                | Self::Movie(_)
                | Self::Game(_)
        )
    }
    /// Work of the engine rather than of the story.
    pub fn is_preparation(&self) -> bool {
        if let Self::Movie(movie) = self {
            return movie.open.is_some();
        }
        matches!(
            self,
            Self::Start
                | Self::Boot(..)
                | Self::Script { .. }
                | Self::Resolve(_)
                | Self::Write(_)
                | Self::Cursor(_)
                | Self::Icon(_)
                | Self::Save(_)
                | Self::Load(_)
        )
    }
    /// What it waited for on top of itself has finished.
    pub fn answer(&mut self, _value: Option<Value>) {
        match self {
            Self::Key(wait) => wait.answer(),
            Self::Select(wait) => wait.answer(),
            _ => {}
        }
    }

    pub fn movie(p: &Player, name: &str) -> Result<Self> {
        let volumes = p.volumes()?;
        let wanted = name.to_owned();
        Ok(Self::Movie(MovieWait {
            open: Some(
                p.pool
                    .spawn(move |_| Ok(volumes.open(&wanted)?.map(|(_, reader)| reader)))?,
            ),
            name: name.to_owned(),
            picture: None,
            shown: false,
        }))
    }

    /// Shows the stage in the way of a native transition number.
    pub fn transition(
        p: &mut Player,
        h: &mut dyn HostServices,
        kind: i32,
        ms: Option<i32>,
        area: Option<[i32; 4]>,
    ) -> Result<Self> {
        let ms = step_time(p, kind, ms.unwrap_or(1000));
        let mut random = p.random;
        let plan = effect::plan(kind, p.stage.canvas, area, &mut || {
            crate::vm::next_random(&mut random)
        });
        p.random = random;
        if ms <= 0 || p.settings.transition_mode <= 0 {
            p.publish(h, vec![])?;
            return Ok(Self::Until(h.now_ms() + 1));
        }
        let effect = match plan {
            effect::Plan::Cut => {
                p.publish(h, vec![])?;
                return Ok(Self::Until(h.now_ms() + 1));
            }
            effect::Plan::Fade => json!({"kind": "crossfade"}),
            effect::Plan::Rule { rgba, vague } => {
                let [w, hgt] = p.stage.canvas;
                let path = h.upload_rgba(p.client, RULE, w, hgt, &rgba)?;
                json!({"kind": "mask", "asset": path.relative(), "vague": vague})
            }
            effect::Plan::Leave(pieces) => {
                let old = p.composer.shown();
                if effect::freezable(&old) {
                    let old = json!({"kind": "snapshot", "size": p.stage.canvas, "layers": old});
                    // The new scene and the old one over it appear together.
                    let layers = effect::pieces(PIECES, &old, &pieces, p.stage.canvas, 0.0);
                    p.publish(h, puts(layers))?;
                    return Ok(Self::Transition(TransitionWait {
                        leave: Some((old, pieces)),
                        began: h.now_ms(),
                        ms: ms as u64,
                        abortable: p.skip_mode() != 0 && p.settings.transition_skip,
                        over: false,
                    }));
                }
                json!({"kind": "crossfade"})
            }
        };
        Self::engine_transition(p, h, effect, ms)
    }
    /// A transition that follows the grays of a picture, bright ones first.
    pub fn rule(
        p: &mut Player,
        h: &mut dyn HostServices,
        asset: &str,
        soft: bool,
        ms: i32,
    ) -> Result<Self> {
        let ms = step_time(p, 0, ms);
        if ms <= 0 || p.settings.transition_mode <= 0 {
            p.publish(h, vec![])?;
            return Ok(Self::Until(h.now_ms() + 1));
        }
        let vague = if soft { 64 } else { 1 };
        Self::engine_transition(
            p,
            h,
            json!({"kind": "mask", "asset": asset, "vague": vague}),
            ms,
        )
    }
    fn engine_transition(
        p: &mut Player,
        h: &mut dyn HostServices,
        effect: Json,
        ms: i32,
    ) -> Result<Self> {
        let op = json!({"op": "transition", "transition": {"effect": effect, "duration_ms": ms}});
        p.publish(h, vec![op])?;
        Ok(Self::Transition(TransitionWait {
            leave: None,
            began: h.now_ms(),
            ms: ms as u64,
            abortable: p.skip_mode() != 0 && p.settings.transition_skip,
            over: false,
        }))
    }
}

/// The total time: the oldest wait type gives it for each step.
pub(crate) fn step_time(p: &Player, kind: i32, ms: i32) -> i32 {
    let steps = match kind {
        _ if p.profile.transition_wait >= 2 => 1,
        1 => 16,
        2 => 32,
        _ => 1,
    };
    ms.saturating_mul(steps).min(60_000)
}

fn puts(layers: Vec<Json>) -> Vec<Json> {
    layers
        .into_iter()
        .map(|layer| json!({"op": "put", "layer": layer}))
        .collect()
}

fn boot(volumes: Volumes, entry: &str, cancel: &crysirror_tasks::Cancellation) -> Result<Booted> {
    let ini = volumes.read("default.ini", 1 << 20, cancel)?;
    let profile = Profile::parse(&ini.unwrap_or_default());
    let (bank, words) = save::read_system(volumes.storage.as_ref())?;
    let heads = save::heads(volumes.storage.as_ref(), cancel)?;
    volumes.resolve([crate::keywait::ICONS], cancel)?;
    let script = volumes.script(entry, cancel)?;
    Ok(Booted {
        volumes,
        profile,
        bank,
        words,
        heads,
        script,
    })
}

impl Player {
    fn start(&mut self, h: &mut dyn HostServices) -> Result<Step> {
        let volumes = Volumes {
            storage: h.storage(self.client)?,
            roots: self.roots.clone(),
            catalog: self.catalog.clone(),
        };
        let entry = self.entry.clone();
        let seed = h
            .begin_session_seed(self.client, SessionSeedSource::Os { words: 1 })
            .ok();
        let task = self
            .pool
            .spawn(move |cancel| boot(volumes, &entry, &cancel))?;
        Ok(Step::Become(Wait::Boot(task, seed)))
    }

    /// Ends every script and begins the first one again.
    pub fn restart(&mut self, h: &mut dyn HostServices, script: Option<&str>) -> Result<()> {
        let name = script.unwrap_or(&self.entry).to_owned();
        self.frames.clear();
        self.interrupts.clear();
        self.waits.clear();
        self.modes = Default::default();
        self.stage = crate::stage::Stage::new(self.stage.canvas);
        self.stage.dirty = true;
        self.icons.clear();
        self.swaps.clear();
        self.shake = [0; 2];
        self.drawing_stopped = false;
        self.loaded = false;
        self.autosave = None;
        self.key_show.clear();
        self.key_hide.clear();
        self.sounds.stop_all(h, 500)?;
        self.sounds.stop_music(h)?;
        if let crate::vm::Flow::Wait(wait) = self.push(&name, None, false)? {
            self.waits.push(wait);
        }
        Ok(())
    }

    /// Ends the text's page: into the history, then off the screen.
    pub fn turn_page(&mut self, ids: Option<&[i32]>) {
        let group = self.settings.text_group.clone();
        self.history.record(&mut self.stage, &group, false);
        self.history.voices.clear();
        let all: Vec<i32> = self.stage.layers.keys().copied().collect();
        for id in ids.unwrap_or(&all) {
            if let Some(layer) = self.stage.edit(*id) {
                layer.clear_text();
            }
        }
    }

    fn type_text(&mut self, h: &mut dyn HostServices, w: &mut TextWait) -> Result<Step> {
        let now = h.now_ms();
        let read_colour = self.settings.read_colour.filter(|_| self.reading);
        loop {
            let mut used = std::mem::take(&mut self.frame()?.typed);
            used.resize(w.lines.len(), 0);
            let done = w
                .lines
                .iter()
                .zip(&used)
                .all(|((_, text), used)| *used >= text.len());
            if done {
                return Ok(Step::Done(None));
            }
            let quick = w.speed <= 0
                || self.skipping()
                || self.reading && self.settings.read_instant
                || w.lines
                    .iter()
                    .any(|(id, _)| self.stage.layer(*id).is_some_and(|l| l.instant_text));
            if !quick && now < w.next {
                self.frame()?.typed = used;
                return Ok(Step::Pending);
            }
            let mut full = None;
            for (i, (id, text)) in w.lines.iter().enumerate() {
                if used[i] >= text.len() {
                    continue;
                }
                let own = self.stage.layer(*id).map(|layer| layer.colour);
                if let (Some(colour), Some(layer)) = (read_colour, self.stage.edit(*id)) {
                    layer.colour = colour;
                }
                let turned = w.turned == Some(i);
                let put = self.setter(now, |setter, stage| {
                    setter.put(stage, *id, &text[used[i]..], turned)
                });
                if let (Some(colour), Some(layer)) = (own, self.stage.edit(*id)) {
                    layer.colour = colour;
                }
                match put {
                    crate::text::Put::Used(count) => {
                        used[i] += count.max(1);
                        if turned {
                            w.turned = None;
                        }
                    }
                    crate::text::Put::Full => {
                        full = Some(i);
                        break;
                    }
                }
            }
            self.frame()?.typed = used;
            self.auto_wait = self.auto_wait.saturating_add(self.settings.auto_character);
            if let Some(i) = full {
                w.turned = Some(i);
                w.next = 0;
                return Ok(Step::Nest(Wait::Key(Box::new(KeyWait::page(
                    w.at,
                    w.lines[i].0,
                )))));
            }
            if !quick {
                // Several characters fall into one frame at a high speed.
                w.next = if w.next == 0 { now } else { w.next } + w.speed as u64;
            }
        }
    }

    pub fn poll_simple(&mut self, h: &mut dyn HostServices, wait: &mut Wait) -> Result<Step> {
        let now = h.now_ms();
        Ok(match wait {
            Wait::Start => self.start(h)?,
            Wait::Boot(task, seed) => {
                if let Some(query) = seed {
                    match query.poll()? {
                        SessionSeedState::Pending => return Ok(Step::Pending),
                        SessionSeedState::Ready(material) => {
                            self.random = material.words.first().copied().unwrap_or(1);
                        }
                        SessionSeedState::Failed(error) => log::warn!("Yuka: no seed: {error}"),
                        SessionSeedState::Cancelled => {}
                    }
                    *seed = None;
                }
                let Some(booted) = task.try_take()? else {
                    return Ok(Step::Pending);
                };
                self.volumes = Some(booted.volumes);
                self.settings = Settings::new(&booted.profile);
                self.profile = Arc::new(booted.profile);
                self.shared = booted.bank;
                self.read = booted.words;
                self.slots.heads = booted.heads;
                let entry = self.entry.clone();
                self.enter(&entry, Arc::new(booted.script), None, false, false)?;
                Step::Resumed
            }
            Wait::Script {
                name,
                label,
                sub,
                jump,
                task,
            } => {
                let Some(script) = task.try_take()? else {
                    return Ok(Step::Pending);
                };
                self.enter(name, Arc::new(script), label.as_deref(), *sub, *jump)?;
                Step::Resumed
            }
            Wait::Resolve(task) => match task.try_take()? {
                Some(()) => Step::Resumed,
                None => Step::Pending,
            },
            Wait::Until(end) => {
                if now >= *end || self.skipping() {
                    self.settle_clicks();
                    Step::Done(None)
                } else {
                    Step::Pending
                }
            }
            Wait::Timer(slot, ms) => {
                let since = self.timers[*slot].unwrap_or(0);
                if now >= since + *ms || self.skipping() {
                    self.settle_clicks();
                    Step::Done(None)
                } else {
                    Step::Pending
                }
            }
            Wait::Text(text) => self.type_text(h, text)?,
            Wait::Erase(layers) => {
                let keys = self.settings.mask(Keys::Erase) | self.settings.mask(Keys::Decide);
                let clicks = key::MOUSE_LEFT | key::MOUSE_RIGHT | key::WHEEL_DOWN;
                if self.input.pressed & (keys | clicks) == 0 {
                    return Ok(Step::Pending);
                }
                for id in layers {
                    if let Some(layer) = self.stage.edit(*id) {
                        layer.visible = true;
                    }
                }
                self.input.pressed = 0;
                Step::Done(None)
            }
            Wait::Scroll(list) => {
                let moving = |id: &i32| self.stage.layer(*id).is_some_and(|l| l.scrolling());
                self.settle_motion(list.iter().any(moving))
            }
            Wait::Fade(list) => {
                let moving =
                    |id: &i32| (self.stage.layer(*id)).is_some_and(|l| l.transmittance.moving());
                self.settle_motion(list.iter().any(moving))
            }
            Wait::Motion(layer, sprite) => {
                let running = self
                    .stage
                    .layers
                    .get_mut(layer)
                    .and_then(|layer| layer.named(*sprite))
                    .is_some_and(|sprite| sprite.running());
                self.settle_motion(running)
            }
            Wait::Transition(wait) => self.poll_transition(h, wait)?,
            Wait::Shake { steps, ms, began } => {
                let step = (now.saturating_sub(*began) / (*ms).max(1)) as usize;
                let offset = steps
                    .get(step)
                    .copied()
                    .filter(|_| !self.skipping());
                let done = offset.is_none();
                let offset = offset.unwrap_or_default();
                if self.shake != offset {
                    self.shake = offset;
                    self.stage.dirty = true;
                }
                if done {
                    Step::Done(None)
                } else {
                    Step::Pending
                }
            }
            Wait::Movie(movie) => self.poll_movie(h, movie)?,
            Wait::Dialog(then) => entry::poll_dialog(self, h, then)?,
            Wait::Popup(popup) => entry::poll_popup(self, h, popup)?,
            Wait::Input(input) => entry::poll_input(self, h, input)?,
            Wait::Sound(id) => {
                if self.skipping() || !self.sounds.playing(h, *id)? {
                    self.settle_clicks();
                    Step::Done(None)
                } else {
                    Step::Pending
                }
            }
            Wait::Write(task) => match task.try_take()? {
                Some(value) => Step::Done(value),
                None => Step::Pending,
            },
            Wait::Cursor(task) => {
                let Some(cursor) = task.try_take()? else {
                    return Ok(Step::Pending);
                };
                if let Some(cursor) = cursor {
                    let select = json!({"kind": "custom", "id": 1});
                    entry::ui(
                        h,
                        self.client,
                        json!([
                            {"op": "define_cursor", "id": 1, "cursor": cursor},
                            {"op": "set_cursor", "cursor": select},
                        ]),
                    )?;
                }
                Step::Done(None)
            }
            Wait::Icon(task) => {
                let Some(icon) = task.try_take()? else {
                    return Ok(Step::Pending);
                };
                if let Some(icon) = icon
                    && let Err(error) = h.request_window_icon(
                        self.client,
                        [icon.width, icon.height],
                        icon.rgba.to_vec(),
                    )
                {
                    log::warn!("Yuka: window icon: {error}");
                }
                Step::Done(None)
            }
            Wait::Key(_)
            | Wait::Select(_)
            | Wait::History(_)
            | Wait::Save(_)
            | Wait::Load(_)
            | Wait::Game(_) => unreachable!("polled by their own modules"),
        })
    }

    /// The click that cut a wait short does not hurry the text after it.
    pub fn settle_clicks(&mut self) {
        if self.skip_mode() != 2 {
            self.modes.left = false;
            self.modes.right = false;
        }
    }
    fn settle_motion(&mut self, moving: bool) -> Step {
        if moving && !self.leaving() {
            return Step::Pending;
        }
        self.settle_clicks();
        Step::Done(None)
    }

    fn poll_transition(
        &mut self,
        h: &mut dyn HostServices,
        w: &mut TransitionWait,
    ) -> Result<Step> {
        if w.over {
            self.settle_clicks();
            return Ok(Step::Done(None));
        }
        let elapsed = h.now_ms().saturating_sub(w.began);
        let abort = w.abortable && self.skipping();
        let ended = match &w.leave {
            Some((old, pieces)) if elapsed < w.ms && !abort => {
                let done = elapsed as f64 / w.ms as f64;
                let layers = effect::pieces(PIECES, old, pieces, self.stage.canvas, done);
                compose::submit(h, self.client, &puts(layers))?;
                false
            }
            Some((_, pieces)) => {
                let remove: Vec<Json> = (0..pieces.len() as u32)
                    .map(|i| json!({"op": "remove", "id": PIECES + i}))
                    .collect();
                compose::submit(h, self.client, &remove)?;
                true
            }
            None if abort => {
                compose::submit(h, self.client, &[json!({"op": "end_transition"})])?;
                true
            }
            None => {
                let state = h.query_engine(self.client, EngineQuery::LayerTransition)?;
                state == b"null" || elapsed > w.ms + 2000
            }
        };
        // The renderer keeps the frame before a transition only while none
        // runs. Without a frame in between, one that follows directly would
        // start from the scene before this one.
        w.over = ended;
        Ok(Step::Pending)
    }

    fn poll_movie(&mut self, h: &mut dyn HostServices, w: &mut MovieWait) -> Result<Step> {
        if let Some(task) = &mut w.open {
            let Some(reader) = task.try_take()? else {
                return Ok(Step::Pending);
            };
            w.open = None;
            let Some(reader) = reader else {
                log::warn!("Yuka: no movie {}", w.name);
                return Ok(Step::Done(None));
            };
            let options = MediaSourceOptions {
                looping: false,
                audio: true,
                gain: self
                    .profile
                    .movie_gain(self.settings.movie_volume as f32 / 1000.0),
            };
            let picture = h.media_reader(self.client, MOVIE, reader, options)?;
            w.picture = Some(picture.relative().to_owned());
        }
        let info = h.media_info(self.client, MOVIE)?;
        let clicked = self.input.pressed & (key::MOUSE_LEFT | key::MOUSE_RIGHT | key::ENTER) != 0;
        let skip = self.skip_mode() != 0
            && (clicked || self.input.down & self.settings.mask(Keys::Skip) != 0);
        if matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing) && !skip {
            if let (false, 1.., Some(size), Some(picture)) =
                (w.shown, info.published_frames, info.size, &w.picture)
            {
                w.shown = true;
                let [width, height] = size.map(|n| n.max(1) as f32);
                let [across, down] = self.stage.canvas.map(|n| n as f32);
                let scale = (across / width).min(down / height);
                let [width, height] = [width * scale, height * scale];
                let layers = vec![
                    json!({
                        "id": SCREEN, "rect": [0, 0, across, down], "order": [i32::MAX, 0],
                        "paint": {"kind": "solid", "color": [0, 0, 0, 255]},
                    }),
                    json!({
                        "id": SCREEN + 1,
                        "rect": [(across - width) / 2.0, (down - height) / 2.0, width, height],
                        "order": [i32::MAX, 1], "paint": {"kind": "image", "asset": picture},
                    }),
                ];
                compose::submit(h, self.client, &puts(layers))?;
            }
            return Ok(Step::Pending);
        }
        if info.phase == MediaPhase::Failed {
            log::warn!("Yuka: movie {} failed", w.name);
        }
        if w.shown {
            let remove = [SCREEN, SCREEN + 1].map(|id| json!({"op": "remove", "id": id}));
            compose::submit(h, self.client, &remove)?;
        }
        h.media_request(self.client, MediaRequest::Remove { id: MOVIE })?;
        self.input.pressed = 0;
        Ok(Step::Done(None))
    }
}

/// What a wait for the reader is part of.
pub(crate) fn key(at: usize, timing: Timing) -> Wait {
    let mut wait = KeyWait::new(at);
    wait.timing = timing;
    Wait::Key(Box::new(wait))
}
