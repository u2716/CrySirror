//! Host for profiles which enter via START, not a precomputed opening.
mod backlog;
mod bonus;
#[cfg(test)]
mod bonus_tests;
mod checkpoint;
mod collection_view;
mod credits;
mod display;
mod flow;
mod options;
mod photo;
mod presentation;
mod preview;
mod progress;
#[cfg(test)]
mod routes;
mod slots;
mod snow;
mod stage;
use super::{
    buttons, fuyukuru as spec, profile, room, settings::MessageClock, sound::Sound, ui::View,
};
use anyhow::{Context, Result, bail, ensure};
use checkpoint::{Data, Receipt};
use crysirror_core::{
    Error,
    service::{
        AssetReader, ClientStorage, HostServices, InputFrame, MediaPhase, MediaRequest,
        MediaSourceOptions, SessionSeedQuery, SessionSeedSource, SessionSeedState,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_tasks::{Task, TaskPool};
use flow::{Command, Flow, Scripts};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

struct Assets {
    scripts: Arc<Scripts>,
    buttons: Vec<profile::Button>,
    slot_areas: Vec<profile::Area>,
    log_areas: Vec<profile::Area>,
    controls: options::Controls,
    gallery: bonus::Gallery,
    rules: BTreeMap<u16, Arc<crysirror_core::image_processing::RgbaImage>>,
    loops: BTreeMap<String, crysirror_resource::WaveLoop>,
    data: Data,
}
impl Assets {
    fn load(s: &dyn ClientStorage, client: ClientId, exe: &str) -> Result<Self> {
        let (buttons, catalogue) = spec::title(s, exe)?;
        ensure!(
            profile::dimensions(s, "silky/layer/NAMEPLATE.AKB")? == [376, 1850],
            "name atlas"
        );
        let mut scripts =
            Scripts::load(|name| profile::read(s, &format!("silky/script/{name}"), 2 << 20))?;
        scripts.catalogue = catalogue;
        scripts
            .bind_tracks(|path| profile::read(s, path, crate::voice_events::BYTE_LIMIT as u64))?;
        let mut rules = BTreeMap::new();
        for id in [0, 1, 12, 17, 18, 19, 43, 44, 61] {
            let rule = room::read_rule(
                s,
                client,
                room::RuleMask::full(id),
                "silky/layer/BLACK.AKB",
                false,
            )?;
            rules.insert(id, rule);
        }
        ensure!(
            profile::dimensions(s, "silky/layer/MESSAGE_P.AKB")? == [1480, 920],
            "message atlas"
        );
        ensure!(
            profile::dimensions(s, "silky/layer/SAVELOAD_P.AKB")? == [2300, 920],
            "save atlas"
        );
        Ok(Self {
            gallery: bonus::Gallery::load(s, &scripts.catalogue)?,
            controls: options::Controls::load(s)?,
            log_areas: spec::log_areas(s)?,
            slot_areas: profile::areas(
                s,
                "SAVELOAD",
                "5e93e1e7190b283a32c8822ee1db9decb291a2e201a0ddcd055168eb321a1f3a",
            )?,
            scripts: Arc::new(scripts),
            buttons,
            rules,
            loops: crate::sound::member_loops(s, "")?,
            data: Data::load(s)?,
        })
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Screen {
    Running,
    Title,
    Collection,
    Message,
    Choice,
    Movie,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Menu {
    Log,
    Save,
    Load,
    Settings,
    Exit,
    Return,
    Bonus,
}
enum Wait {
    Time(u64),
    Staff(u64),
    Cover {
        reveal: bool,
        tween: room::SurfaceTween,
    },
    Blend(room::SurfaceTween),
    Surface(room::SurfaceTween),
    Stage(room::SurfaceTween),
    Transition(Transition),
}
struct Transition {
    effect: EffectKind,
    step: u32,
    steps: u32,
}
enum EffectKind {
    Spin(bool),
    ReverseSpin,
    Pulse,
    Impact,
    Flash(u16),
    Slash(String),
}
impl Transition {
    fn wait(effect: EffectKind, steps: u32) -> Option<Wait> {
        Some(Wait::Transition(Self {
            effect,
            step: 0,
            steps,
        }))
    }
}
struct Restore {
    flow: Box<Flow>,
    reader: Option<Arc<dyn AssetReader>>,
}
#[derive(Clone, Copy)]
enum Write {
    Settings,
    Slot(usize),
    // Persist without leaving the active selector (rolling archive or music volume).
    Silent,
    Exit,
}
enum Job {
    Open(Arc<dyn AssetReader>),
    Stored(Box<Data>, Write),
    Persisted(Box<Data>),
    Loaded(Restore),
}
pub(super) struct Controller {
    client: ClientId,
    exe: String,
    pool: TaskPool,
    initial: Option<Task<Assets>>,
    seed: Option<Box<dyn SessionSeedQuery>>,
    active: Option<Session>,
}
struct Session {
    client: ClientId,
    scripts: Arc<Scripts>,
    buttons: Vec<profile::Button>,
    slot_areas: Vec<profile::Area>,
    log_areas: Vec<profile::Area>,
    controls: options::Controls,
    gallery: bonus::Gallery,
    rules: BTreeMap<u16, String>,
    data: Data,
    sound: Sound,
    flow: Flow,
    photos: photo::Photos,
    restoring: Option<Restore>,
    wait: Option<Wait>,
    job: Option<Task<Job>>,
    screen: Screen,
    menu: Option<Menu>,
    preferences: options::Panel,
    confirm: options::Dialog,
    close: Option<options::Dialog>,
    window_offset: i32,
    window_drag: Option<(i32, i32)>,
    hint_since: u64,
    pressed: Option<usize>,
    hover: Option<usize>,
    clock: MessageClock,
    start: u64,
    shown: usize,
    auto: bool,
    skip: bool,
    read_only: bool,
    hidden: bool,
    surface: Option<String>,
    movie_frames: u64,
    track_clock: Option<u64>,
    snow: Option<snow::Snow>,
    pointed: Option<usize>,
    focus: Option<usize>,
    new_game: bool,
    exiting: bool,
    log: backlog::Log,
    bank: slots::Bank,
    capture: Option<Box<preview::Capture>>,
    thumbnails: [Option<String>; 8],
    pending_slot: Option<usize>,
    last: BTreeMap<u32, Value>,
    notice: String,
    notice_time: u64,
    restored: bool,
}
impl Controller {
    pub fn new(client: ClientId, exe: String) -> Result<Self> {
        Ok(Self {
            client,
            exe,
            pool: TaskPool::new("silky-scenario", 1, 2)?,
            initial: None,
            seed: None,
            active: None,
        })
    }
    fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        let c = self.client;
        let now = h.now_ms();
        if self.active.is_none() {
            if self.initial.is_none() {
                let storage = h.storage(c)?;
                let exe = self.exe.clone();
                self.initial = Some(self.pool.spawn(move |cancel| {
                    cancel.check()?;
                    Assets::load(storage.as_ref(), c, &exe)
                })?);
            }
            if self.seed.is_none() {
                self.seed = Some(h.begin_session_seed(c, SessionSeedSource::Os { words: 1 })?);
            }
            if let Some(assets) = self.initial.as_mut().unwrap().try_take()? {
                self.active = Some(Session::new(h, c, assets)?);
                self.initial = None;
            }
            return Ok(VmYield::WaitUntil(now.saturating_add(1)));
        }
        let session = self.active.as_mut().unwrap();
        if let Some(query) = &mut self.seed {
            match query.poll()? {
                SessionSeedState::Pending => return Ok(VmYield::WaitUntil(now.saturating_add(1))),
                SessionSeedState::Ready(m) => {
                    ensure!(m.client == c && m.words.len() == 1, "invalid MES seed");
                    session.flow.vm.random_seed = Some(m.words[0]);
                    self.seed = None;
                }
                SessionSeedState::Failed(msg) => bail!("MES seed: {msg}"),
                SessionSeedState::Cancelled => bail!("MES seed cancelled"),
            }
        }
        // Keep the previous presentation until both surfaces of a transition
        // are ready. Do not advance the script, wait or tween during preparation.
        if !session.photos.pending() && session.tick(h, &self.pool, input)? {
            return Ok(VmYield::Halted);
        }
        if session.prepare_photos(h)? {
            let slots = matches!(session.menu, Some(Menu::Load | Menu::Save));
            if slots {
                session.sync_previews(h)?;
            }
            session.draw(h)?;
            if !slots {
                session.sync_previews(h)?;
            }
            session.photos.retire(h, c, &session.flow)?;
        }
        Ok(VmYield::WaitUntil(now.saturating_add(16)))
    }
}

impl Session {
    fn new(h: &mut dyn HostServices, client: ClientId, a: Assets) -> Result<Self> {
        let mut rules = BTreeMap::new();
        for (id, image) in a.rules {
            rules.insert(
                id,
                h.publish_image_resource(client, 0x534b0001 + u32::from(id), image)?
                    .path
                    .relative()
                    .to_owned(),
            );
        }
        let mut sound = Sound::default();
        sound.music_loops = a.loops;
        Ok(Self {
            client,
            scripts: a.scripts,
            buttons: a.buttons,
            slot_areas: a.slot_areas,
            log_areas: a.log_areas,
            controls: a.controls,
            gallery: a.gallery,
            log: Default::default(),
            rules,
            photos: photo::Photos::default(),
            restoring: None,
            flow: Flow::new(0, a.data.settings.movies),
            data: a.data,
            sound,
            wait: None,
            job: None,
            screen: Screen::Running,
            menu: None,
            preferences: Default::default(),
            confirm: Default::default(),
            close: None,
            window_offset: 0,
            window_drag: None,
            hint_since: 0,
            pressed: None,
            hover: None,
            clock: MessageClock::default(),
            start: 0,
            shown: 0,
            auto: false,
            skip: false,
            read_only: false,
            hidden: false,
            surface: None,
            movie_frames: 0,
            track_clock: None,
            pointed: None,
            focus: None,
            new_game: false,
            exiting: false,
            bank: Default::default(),
            capture: None,
            thumbnails: Default::default(),
            pending_slot: None,
            snow: None,
            last: BTreeMap::new(),
            notice: String::new(),
            notice_time: 0,
            restored: false,
        })
    }
    fn publish_progress(&mut self) {
        if self.gallery.recall.is_some() {
            return;
        }
        self.flow.collect_flags();
        self.data.progress.merge(&self.flow.earned);
        self.flow.earned = Default::default();
    }
    fn record_voice(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some(cur) = &mut self.flow.track
            && let Some(info) = h.audio_info(self.client, 1)?
        {
            cur.voice_frame = info.source_playing.then_some(info.position_frames);
        }
        Ok(())
    }
    fn store(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        slot: Option<usize>,
    ) -> Result<()> {
        let mut candidate = self.data.clone();
        if let Some(i) = slot {
            ensure!(
                matches!(self.screen, Screen::Message | Screen::Choice)
                    && self.gallery.recall.is_none()
                    && i < candidate.slots.len(),
                "invalid save request"
            );
            if self.menu.is_none() {
                self.record_voice(h)?;
            }
            candidate.slots[i] = Some(Receipt::capture(&self.flow)?);
            candidate.last = Some(i);
            self.capture = Some(Box::new(preview::Capture::begin(h, self, candidate, i)));
            return Ok(());
        }
        self.write(h, pool, candidate, Write::Settings)
    }
    fn archive(&mut self, h: &mut dyn HostServices, pool: &TaskPool) -> Result<()> {
        let mut candidate = self.data.clone();
        candidate.rotate(&self.flow)?;
        self.write(h, pool, candidate, Write::Silent)
    }
    fn write(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        candidate: Data,
        write: Write,
    ) -> Result<()> {
        let storage = h.storage(self.client)?;
        self.job = Some(pool.spawn(move |cancel| {
            cancel.check()?;
            candidate.store(storage.as_ref())?;
            let data = Box::new(candidate);
            Ok(if matches!(write, Write::Silent) {
                Job::Persisted(data)
            } else {
                Job::Stored(data, write)
            })
        })?);
        Ok(())
    }
    fn load(&mut self, h: &mut dyn HostServices, pool: &TaskPool, slot: usize) -> Result<()> {
        let rec = if slot >= 101 {
            self.data.automatic.get(slot - 101).cloned()
        } else {
            self.data.slots.get(slot).cloned().flatten()
        };
        let Some(rec) = rec else {
            self.notice_time = h.now_ms();
            self.notice = if slot == 7 {
                "No quick save yet. Use F5 to save."
            } else {
                "Empty slot"
            }
            .into();
            return Ok(());
        };
        self.restore_wait(h, pool, rec)
    }
    fn restore_wait(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        rec: Receipt,
    ) -> Result<()> {
        let scripts = self.scripts.clone();
        let scene = self.gallery.recall.as_ref().map(|r| r.id);
        let storage = h.storage(self.client)?;
        self.job = Some(pool.spawn(move |cancel| {
            cancel.check()?;
            let flow = if scene.is_some() {
                rec.restore_in(&scripts, scene)?
            } else {
                rec.restore(&scripts)?
            };
            flow.check_assets(storage.as_ref())?;
            let reader = flow
                .looping
                .as_deref()
                .map(|p| crate::play::room_movie::open(storage.as_ref(), p))
                .transpose()?;
            Ok(Job::Loaded(Restore {
                flow: Box::new(flow),
                reader,
            }))
        })?);
        Ok(())
    }
    fn release_surface(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.surface.is_some() {
            h.media_request(self.client, MediaRequest::Remove { id: 0 })?;
            self.surface = None;
        }
        Ok(())
    }
    fn silence(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.stop_log_voice(h)?;
        self.release_surface(h)?;
        for lane in 0..7 {
            self.sound.fade_channel(h, self.client, lane, 0)?;
        }
        Ok(())
    }
    fn message(&mut self, h: &mut dyn HostServices, restored: bool) -> Result<()> {
        self.log.publish(&self.flow)?;
        self.screen = if self.flow.choices.is_empty() {
            Screen::Message
        } else {
            Screen::Choice
        };
        self.pointed = None;
        self.focus = None;
        self.pressed = None;
        self.hover = None;
        self.track_clock = Some(h.now_ms());
        self.start = h.now_ms();
        self.clock = MessageClock::default();
        self.shown = if restored || self.screen == Screen::Choice {
            self.flow.text.chars().count()
        } else {
            0
        };
        self.restored = restored;
        let frame = self
            .flow
            .track
            .as_ref()
            .filter(|_| restored)
            .map(|c| c.voice_frame);
        self.sound.present_voice(
            h,
            self.client,
            if frame == Some(None) {
                None
            } else {
                self.flow.voice.as_deref()
            },
            &self.data,
            frame.flatten(),
            restored || self.data.settings.stop_voice,
        )
    }
    fn prepare_photos(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let target = self.restoring.as_ref().map_or(&self.flow, |r| &*r.flow);
        match self.photos.prepare(h, self.client, target) {
            Ok(false) => return Ok(false),
            Err(e) if self.restoring.is_some() => {
                self.restoring = None;
                self.notice = format!("Save/load failed: {e}");
                self.notice_time = h.now_ms();
                return Ok(true);
            }
            Err(e) => return Err(e),
            Ok(true) => {}
        }
        if let Some(Restore { flow, reader }) = self.restoring.take() {
            self.bank = slots::Bank::Manual;
            self.pending_slot = None;
            self.menu = None;
            self.auto = false;
            self.skip = false;
            self.hidden = false;
            self.silence(h)?;
            if let Some(reader) = reader {
                let path = h.media_reader(
                    self.client,
                    0,
                    reader,
                    MediaSourceOptions {
                        looping: true,
                        audio: false,
                        gain: 1.,
                    },
                )?;
                self.surface = Some(path.relative().to_owned());
            }
            if let Some(track) = &flow.music {
                self.sound.play_music_member(h, self.client, track)?;
            }
            self.flow = *flow;
            self.gallery.returned = false;
            self.publish_progress();
            self.snow = None;
            if self.flow.archiving {
                self.flow.reply(None)?;
                self.screen = Screen::Running;
                self.pressed = None;
                self.hover = None;
            } else {
                self.message(h, true)?;
            }
            self.notice_time = h.now_ms();
            self.notice = "Loaded".into();
        }
        Ok(true)
    }
    fn poll_task(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let Some(task) = &mut self.job else {
            return Ok(());
        };
        let done = match task.try_take() {
            Ok(Some(done)) => done,
            Ok(None) => return Ok(()),
            Err(e) if self.screen != Screen::Running || self.flow.archiving => {
                if self.flow.archiving {
                    self.flow.reply(None)?;
                }
                self.notice_time = h.now_ms();
                self.notice = format!("Save/load failed: {e}");
                self.job = None;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.job = None;
        if let Job::Persisted(data) = done {
            self.data = *data;
            if self.flow.archiving {
                self.flow.reply(None)?;
            }
            return Ok(());
        }
        if let Job::Loaded(restore) = done {
            self.restoring = Some(restore);
            return Ok(());
        }
        self.bank = slots::Bank::Manual;
        self.pending_slot = None;
        self.menu = None;
        if !matches!(done, Job::Open(_)) {
            self.auto = false;
            self.skip = false;
            self.hidden = false;
        }
        self.notice_time = h.now_ms();
        match done {
            Job::Open(reader) => {
                let surface = h.media_reader(
                    self.client,
                    0,
                    reader,
                    MediaSourceOptions {
                        looping: self.flow.looping.is_some(),
                        audio: self.flow.looping.is_none(),
                        gain: self.data.settings.gain(0, 0),
                    },
                )?;
                self.movie_frames = 0;
                self.surface = Some(surface.relative().to_string());
                self.flow.reply(None)?;
            }
            Job::Persisted(_) => unreachable!(),
            Job::Stored(data, write) => {
                self.data = *data;
                self.notice = match write {
                    Write::Slot(7) => "Quick saved".into(),
                    Write::Slot(i) => format!("Saved {:03}", i + 1),
                    Write::Settings => {
                        self.auto = self.data.settings.auto && self.screen == Screen::Message;
                        self.start = h.now_ms();
                        String::new()
                    }
                    Write::Exit => {
                        self.exiting = true;
                        String::new()
                    }
                    Write::Silent => unreachable!(),
                };
            }
            Job::Loaded(_) => unreachable!(),
        }
        Ok(())
    }
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
    ) -> Result<bool> {
        let c = self.client;
        let now = h.now_ms();
        self.sound.poll(h, c)?;
        self.sound.update_gains(h, c, &self.data)?;
        if self.capture.is_some() {
            self.poll_capture(h, pool)?;
            return Ok(false);
        }
        if self.job.is_some() {
            self.poll_task(h)?;
            return Ok(false);
        }
        if self.exiting {
            return Ok(true);
        }
        let pressed = input.buttons_pressed;
        let advance = pressed & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::WHEEL_DOWN) != 0;
        let cancel = pressed & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0;
        if self.close.is_some() {
            self.track_clock = None;
            self.window_drag = None;
            self.pressed = None;
            self.close_input(h, pool, input, cancel)?;
            return Ok(false);
        }
        if self.read_only && self.gallery.recall.is_none() && !self.data.has_read(&self.flow) {
            self.skip = false;
        }
        let fast = self.skip
            || (input.buttons_down & buttons::CTRL != 0
                && (!self.data.settings.read_only_skip
                    || self.gallery.recall.is_some()
                    || self.data.has_read(&self.flow)));
        if self.menu.is_some() {
            self.track_clock = None;
            return self.menu_input(h, pool, input, cancel);
        }
        if let Some(t) = &mut self.flow.snow {
            *t = (*t + 1) % snow::PERIOD;
        }
        match self.screen {
            Screen::Collection => {
                self.collection_input(h, pool, input)?;
                return Ok(false);
            }
            Screen::Title => {
                self.hover = self
                    .buttons
                    .iter()
                    .take(profile::BUTTONS)
                    .position(|b| b.contains(input.pointer_x, input.pointer_y));
                let choice = super::released(input, &mut self.pressed, self.hover)
                    .or_else(|| (pressed & buttons::ENTER != 0).then_some(0));
                match choice {
                    Some(0) => {
                        if self.flow.pages > 0 || self.gallery.returned {
                            self.restart(h)?;
                            self.new_game = true;
                            return Ok(false);
                        }
                        self.flow.movies = self.data.settings.movies;
                        self.auto = self.data.settings.auto;
                        self.flow.reply(Some(1))?;
                        self.screen = Screen::Running;
                        self.notice.clear();
                    }
                    Some(1) => {
                        if let Some(slot) = self
                            .data
                            .last
                            .or_else(|| (!self.data.automatic.is_empty()).then_some(101))
                        {
                            self.load(h, pool, slot)?;
                        } else {
                            self.notice = "No previous save".into();
                        }
                    }
                    Some(2) => self.open_slots(h, Menu::Load)?,
                    Some(3) => self.menu = Some(Menu::Settings),
                    Some(4) => {
                        self.menu = Some(Menu::Bonus);
                        self.gallery.title_pointer = None;
                        self.hover = None;
                    }
                    Some(5) => self.menu = Some(Menu::Exit),
                    _ if cancel => self.menu = Some(Menu::Exit),
                    _ if pressed & buttons::F9 != 0 => self.load(h, pool, 7)?,
                    _ => {}
                }
                return Ok(false);
            }
            Screen::Movie => {
                let info = h.media_info(c, 0)?;
                self.movie_frames = self.movie_frames.max(info.published_frames as u64);
                let answer = match info.phase {
                    MediaPhase::Failed => bail!("VSD decoder failed"),
                    MediaPhase::Ended => 0,
                    MediaPhase::Stopped => 1,
                    _ if fast || advance || cancel => {
                        h.media_request(c, MediaRequest::Stop { id: 0 })?;
                        1
                    }
                    _ => return Ok(false),
                };
                self.flow.movie_result(answer)?;
                self.screen = Screen::Running;
            }
            Screen::Choice => {
                if self.choice_input(h, pool, input, cancel)? {
                    return Ok(false);
                }
            }
            Screen::Message => {
                let dt = now.saturating_sub(self.track_clock.replace(now).unwrap_or(now));
                if let Some(track) = &self.flow.track {
                    self.flow.tick_track(
                        &self.scripts.tracks,
                        track.elapsed.saturating_add(dt).min(86_400_000),
                        false,
                    )?;
                }
                if self.message_input(h, pool, input, advance, cancel, fast)? {
                    return Ok(false);
                }
            }
            Screen::Running => {}
        }
        if let Some(wait) = &mut self.wait {
            let double = self.data.settings.effects == 1;
            let skip = fast || advance || cancel || self.data.settings.effects == 2;
            let advance_surface = |t: &mut room::SurfaceTween| {
                t.advance(skip);
                if double && !t.done() {
                    t.advance(false);
                }
                t.done()
            };
            match wait {
                Wait::Time(until) if now < *until && !fast && !advance && !cancel => {
                    return Ok(false);
                }
                Wait::Time(_) => {}
                Wait::Staff(start) => {
                    let complete = now.saturating_sub(*start) >= credits::END;
                    // 498b4d tests the same cancel bit as Kimaten.
                    if !complete
                        && !((advance || cancel || fast)
                            && self.flow.vm.vars.global_int(55)? & 0x800 != 0)
                    {
                        return Ok(false);
                    }
                    self.wait = None;
                    self.flow.reply(Some(i32::from(!complete)))?;
                    return Ok(false);
                }
                Wait::Cover { reveal, tween } => {
                    if !advance_surface(tween) {
                        return Ok(false);
                    }
                    self.flow.covered = !*reveal;
                }
                Wait::Surface(tween) => {
                    if !advance_surface(tween) {
                        return Ok(false);
                    }
                    self.flow.finish_surface()?;
                }
                Wait::Stage(tween) => {
                    if !advance_surface(tween) {
                        return Ok(false);
                    }
                    self.flow.finish_join()?;
                }
                Wait::Transition(t) => {
                    t.step += 1 + u32::from(double);
                    if !skip && t.step < t.steps {
                        return Ok(false);
                    }
                    if let EffectKind::Spin(reveal) = t.effect {
                        self.flow.white = !reveal;
                    } else if matches!(t.effect, EffectKind::ReverseSpin) {
                        self.flow.white = false;
                    }
                }
                Wait::Blend(tween) => {
                    if !advance_surface(tween) {
                        return Ok(false);
                    }
                    self.flow.previous = None;
                }
            }
            self.wait = None;
            self.flow.reply(None)?;
        }
        for _ in 0..256 {
            use Command::*;
            let mut answer = None;
            let cmd = self.flow.drive(&self.scripts)?;
            if matches!(cmd, Title | Choice | Archive | Message) {
                self.publish_progress();
            }
            match cmd {
                Frame => {
                    self.flow.reply(None)?;
                    return Ok(false);
                }
                Gallery(tab) => {
                    if self.gallery.recall.is_some() {
                        ensure!(tab == 1, "unexpected recall destination");
                        self.finish_recall(h, true)?;
                    } else {
                        self.open_collection(h, tab)?;
                    }
                    return Ok(false);
                }
                Title => {
                    if self.gallery.leaving {
                        self.gallery.leaving = false;
                        self.gallery.returned = true;
                        self.gallery.title_pointer = None;
                        self.hover = None;
                        self.menu = Some(Menu::Bonus);
                    } else if self.flow.pages != 0 {
                        // MAIN returned through the script, including all teardown.
                        // The Log survives title changes in this process.
                        self.skip = false;
                        self.auto = false;
                        self.store(h, pool, None)?;
                    }
                    if self.new_game {
                        self.new_game = false;
                        self.auto = self.data.settings.auto;
                        self.flow.reply(Some(1))?;
                        continue;
                    }
                    self.screen = Screen::Title;
                    self.start = now;
                    return Ok(false);
                }
                Archive => {
                    ensure!(self.gallery.recall.is_none(), "archive in recall");
                    self.archive(h, pool)?;
                    return Ok(false);
                }
                Choice => {
                    self.skip &= self.data.settings.continue_skip;
                    self.auto &= self.data.settings.continue_auto;
                    self.message(h, false)?;
                    if self.data.settings.choice_save {
                        self.archive(h, pool)?;
                    }
                    return Ok(false);
                }
                Join(steps) => self.wait = Some(Wait::Stage(room::SurfaceTween::new(None, steps))),
                Surface(rule, n) => {
                    self.wait = Some(Wait::Surface(room::SurfaceTween::new(rule, n)))
                }
                Spin(n, reveal) => self.wait = Transition::wait(EffectKind::Spin(reveal), n),
                Flash(n, id) => self.wait = Transition::wait(EffectKind::Flash(id as u16), n),
                Staff => {
                    self.sound.play_member_once(
                        h,
                        c,
                        self.flow.music.as_deref().context("missing staff track")?,
                    )?;
                    self.wait = Some(Wait::Staff(now));
                }
                Pulse => self.wait = Transition::wait(EffectKind::Pulse, 17),
                ReverseSpin(n) => self.wait = Transition::wait(EffectKind::ReverseSpin, n),
                Impact => self.wait = Transition::wait(EffectKind::Impact, 8),
                Slash(asset) => self.wait = Transition::wait(EffectKind::Slash(asset), 10),
                Message => {
                    self.message(h, false)?;
                    return Ok(false);
                }
                Delay(ms) => self.wait = Some(Wait::Time(now.saturating_add(ms.into()))),
                Blend(n) => self.wait = Some(Wait::Blend(room::SurfaceTween::new(None, n))),
                Cover {
                    steps,
                    reveal,
                    rule,
                } => {
                    self.wait = Some(Wait::Cover {
                        reveal,
                        tween: room::SurfaceTween::new(rule, steps),
                    })
                }
                Music(path) => self.sound.play_music_member(h, c, &path)?,
                Fade(channel, steps) => self.sound.fade_channel(h, c, channel, steps)?,
                StopAux(lane, steps) => self.sound.stop_room_voice(h, c, lane, steps)?,
                Effect(lane, path) => self.sound.room_effect(h, c, lane, &path)?,
                Poll(key) => {
                    let down = crate::play::room_input::polled_button_down(
                        key,
                        input.buttons_down | input.buttons_pressed,
                    )?;
                    answer = Some(i32::from(down));
                }
                EffectBusy(lane) => {
                    let busy = !fast && self.sound.room_effect_busy(h, c, lane)?;
                    answer = Some(i32::from(busy));
                    self.flow.reply(answer)?;
                    return Ok(false);
                }
                VoiceBusy => {
                    self.flow
                        .reply(Some(i32::from(!fast && self.sound.channel_busy(h, c, 1)?)))?;
                    return Ok(false);
                }
                FadeIn(path, steps) => self.sound.fade_in_member(h, c, &path, steps)?,
                MusicBusy => {
                    self.flow
                        .reply(Some(i32::from(!fast && self.sound.music_busy(h, c)?)))?;
                    return Ok(false);
                }
                Open(path) | Loop(path) => {
                    ensure!(self.surface.is_none(), "movie already active");
                    let storage = h.storage(c)?;
                    self.job = Some(pool.spawn(move |cancel| {
                        cancel.check()?;
                        Ok(Job::Open(crate::play::room_movie::open(
                            storage.as_ref(),
                            &path,
                        )?))
                    })?);
                    return Ok(false);
                }
                Movie => {
                    ensure!(self.surface.is_some(), "movie not open");
                    self.screen = Screen::Movie;
                    return Ok(false);
                }
                Close => self.release_surface(h)?,
            }
            if self.wait.is_some() {
                return Ok(false);
            }
            self.flow.reply(answer)?;
        }
        bail!("scenario service dispatch budget")
    }

    fn restart(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.gallery.returned = false;
        self.window_drag = None;
        self.window_offset = 0;
        self.wait = None;
        self.bank = slots::Bank::Manual;
        self.pending_slot = None;
        self.pointed = None;
        self.focus = None;
        self.silence(h)?;
        self.flow = Flow::new(
            self.flow.vm.random_seed.context("no session seed")?,
            self.data.settings.movies,
        );
        self.menu = None;
        self.pressed = None;
        self.hover = None;
        self.skip = false;
        self.hidden = false;
        self.auto = false;
        self.restored = false;
        self.screen = Screen::Running;
        self.notice.clear();
        Ok(())
    }
}

impl VmAdapter for Controller {
    fn engine_id(&self) -> &'static str {
        "silky"
    }
    fn request_close(&mut self) -> bool {
        let Some(s) = &mut self.active else {
            return false;
        };
        // The host may ask again while waiting for a write or a modal answer.
        if s.menu != Some(Menu::Exit) && !s.exiting {
            s.close.get_or_insert_with(Default::default);
        }
        true
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.active.is_none()
            || self.seed.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|s| s.job.is_some() || s.capture.is_some() || s.photos.pending())
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        _budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input)
            .map_err(|e| Error::Io(format!("Silky: {e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Silky live snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Silky live snapshot"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let mut data =
            json!({"profile":spec::PROFILE,"phase":"preparing","script_sha256":spec::PATCH});
        if let Some(s) = &self.active {
            let f = &s.flow;
            data["phase"] = json!(format!("{:?}", s.screen).to_lowercase());
            data["settings"] = json!(s.data.settings);
            data["speakers"] = json!(s.data.speakers);
            data["hidden"] = json!(s.hidden);
            data["log"] = s.log.summary();
            data["collection"] = s.gallery.summary();
            data["progress"] = json!(s.data.progress.summary());
            data["scenario"] = json!({"module":f.module,"pc":f.vm.pc,"label":f.vm.label,"pages":f.pages,
                "background":f.bg.path,"portrait":f.portrait,"music":f.music,"voice":f.voice,"movies":f.results,"frames":s.movie_frames,
                "hover":s.hover,"menu":if s.close.is_some(){Some("Exit".to_string())}else{s.menu.map(|m|format!("{m:?}"))},"shown":s.shown,"auto":s.auto,"skip":s.skip,
                "archives":s.data.automatic.len(),"options":f.choices.len(),"history":f.history,"var18":f.vm.vars.global_int(18).ok(),
                "stage":f.planes,"track":f.track,"loop":f.looping,"overlay":f.bg.overlay,"snow":f.snow,"prepared":s.sound.prepared,
                "last":s.data.last,"restored":s.restored,"notice":s.notice});
        }
        serde_json::to_vec(&data).unwrap_or_default()
    }
}
