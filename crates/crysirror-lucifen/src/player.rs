// SPDX-License-Identifier: MPL-2.0
//! The player's loop: runs scripts, answers their native calls, and shows
//! what the main screen holds.
use crate::{
    Config,
    compose::Composer,
    input::Input,
    layers::Stage,
    machine::{Machine, Stop},
    motion::Motions,
    save::{Flags, Saves},
    settings::{self, Settings},
    sob::{Module, Variables},
    store::Store,
    surface::Surface,
    text::Text,
    transition::Transition,
};
use anyhow::{Context, Result};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{CivilTime, CivilTimeQuery, CivilTimeState, ClientStorage, FontLibrary, HostServices, InputFrame},
    state::ClientId,
    vm::VmYield,
};
use crysirror_resource::io::read_all_checked;
use crysirror_tasks::{Cancellation, Task, TaskPool};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Why a native call cannot answer now.
pub(crate) enum Halt {
    /// Something it needs is being prepared; the call starts over then.
    Wait,
    Fail(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Halt {
    fn from(error: E) -> Self {
        Self::Fail(error.into())
    }
}
pub(crate) type Answer<T = i32> = std::result::Result<T, Halt>;

/// Arguments of a native call. 0xFFFF marks an optional one as left out.
pub(crate) type Args = [i32; 24];

#[derive(Clone)]
pub(crate) enum File {
    Bytes(Arc<[u8]>),
    Picture(Arc<Surface>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Want {
    Bytes,
    /// A picture as a bitmap of a depth.
    Picture(u8),
}

type Key = (String, Want);

/// Finds files as Windows does, whatever the case of their names.
pub(crate) struct Names {
    storage: Arc<dyn ClientStorage>,
    /// Folders seen so far: names in lower case and as they are.
    folders: Mutex<BTreeMap<String, Arc<BTreeMap<String, String>>>>,
}
impl Names {
    pub fn new(storage: Arc<dyn ClientStorage>) -> Self {
        Self { storage, folders: Mutex::default() }
    }
    fn folder(&self, folder: &str) -> Result<Arc<BTreeMap<String, String>>> {
        if let Some(names) = self.folders.lock().ok().and_then(|all| all.get(folder).cloned()) {
            return Ok(names);
        }
        let names = match self.storage.list(Mount::Asset, folder) {
            Ok(names) => names,
            Err(Error::NotFound) => vec![],
            // A file has no members; the storage reports that as a failure.
            Err(_) if matches!(self.storage.metadata(Mount::Asset, folder), Ok(Some(facts)) if !facts.is_directory) => vec![],
            Err(error) => return Err(error).with_context(|| format!("folder {folder}")),
        };
        let names: BTreeMap<_, _> = names.into_iter().map(|name| (name.to_ascii_lowercase(), name)).collect();
        let names = Arc::new(names);
        if let Ok(mut all) = self.folders.lock() {
            all.insert(folder.to_owned(), names.clone());
        }
        Ok(names)
    }
    /// Names of files and folders in a folder.
    pub fn members(&self, folder: &str) -> Result<Vec<String>> {
        let own = match folder.trim_matches('\\') {
            "" => String::new(),
            name => match self.find(name)? {
                Some(path) => path.relative().to_owned(),
                None => return Ok(vec![]),
            },
        };
        Ok(self.folder(&own)?.values().cloned().collect())
    }
    /// Size, time of the last change, and whether it is a folder.
    pub fn facts(&self, name: &str) -> Result<Option<(u64, Option<i64>, bool)>> {
        let Some(path) = self.find(name)? else { return Ok(None) };
        let facts = match self.storage.metadata(Mount::Asset, path.relative()) {
            Ok(facts) => facts,
            Err(Error::Unsupported(_) | Error::NotFound) => None,
            Err(error) => return Err(error).with_context(|| name.to_owned()),
        };
        let folder = match &facts {
            Some(facts) => facts.is_directory,
            None => !self.folder(path.relative())?.is_empty(),
        };
        if folder {
            return Ok(Some((0, facts.and_then(|facts| facts.modified_ms), true)));
        }
        let size = match facts.as_ref().and_then(|facts| facts.size) {
            Some(size) => size,
            None => self.storage.open_asset(&path)?.len()?,
        };
        Ok(Some((size, facts.and_then(|facts| facts.modified_ms), false)))
    }
    pub fn find(&self, name: &str) -> Result<Option<VfsPath>> {
        let mut at = String::new();
        for part in name.split(['\\', '/']).filter(|part| !matches!(*part, "" | ".")) {
            let folder = self.folder(&at)?;
            let Some(own) = folder.get(&part.to_ascii_lowercase()) else { return Ok(None) };
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(own);
        }
        Ok(VfsPath::new(Mount::Asset, &at).ok())
    }
}

/// Files of the game, read and decoded by a worker.
pub(crate) struct Files {
    pub names: Arc<Names>,
    pool: TaskPool,
    ready: BTreeMap<Key, (Option<File>, u64)>,
    reading: BTreeMap<Key, Task<Option<File>>>,
    clock: u64,
    held: usize,
}

/// Decoded pictures kept for the next use.
const HOLD: usize = 96 << 20;

fn read(names: &Names, name: &str, cancel: &Cancellation) -> Result<Option<Vec<u8>>> {
    let Some(path) = names.find(name)? else { return Ok(None) };
    let reader = names.storage.open_asset(&path).with_context(|| name.to_owned())?;
    let bytes = read_all_checked(reader.as_ref(), 64 << 20, &|| cancel.check());
    Ok(Some(bytes.with_context(|| name.to_owned())?))
}

impl File {
    fn size(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::Picture(surface) => (surface.width * surface.height * surface.depth() / 8) as usize,
        }
    }
}

impl Files {
    pub(crate) fn new(names: Arc<Names>, pool: TaskPool) -> Self {
        Self { names, pool, ready: BTreeMap::new(), reading: BTreeMap::new(), clock: 0, held: 0 }
    }
    /// A file, or `None` when the game has none of the name.
    pub fn get(&mut self, name: &str, want: Want) -> Answer<Option<File>> {
        let key = (name.replace('/', "\\").to_ascii_uppercase(), want);
        self.clock += 1;
        if let Some((file, used)) = self.ready.get_mut(&key) {
            *used = self.clock;
            return Ok(file.clone());
        }
        if !self.reading.contains_key(&key) {
            let (names, name) = (self.names.clone(), name.to_owned());
            let task = self.pool.spawn(move |cancel| {
                let Some(bytes) = read(&names, &name, &cancel)? else { return Ok(None) };
                Ok(Some(match want {
                    Want::Bytes => File::Bytes(bytes.into()),
                    Want::Picture(depth) => {
                        let surface = Surface::load(&bytes, i32::from(depth));
                        File::Picture(Arc::new(surface.with_context(|| name.clone())?))
                    }
                }))
            })?;
            self.reading.insert(key.clone(), task);
        }
        let Some(done) = self.reading.get_mut(&key).and_then(|task| task.poll_owner().transpose()) else {
            return Err(Halt::Wait);
        };
        self.reading.remove(&key);
        let file = done?;
        if file.is_none() {
            log::warn!("Lucifen: no file {name}");
        }
        self.held += file.as_ref().map_or(0, File::size);
        self.ready.insert(key, (file.clone(), self.clock));
        while self.held > HOLD
            && let Some(old) = self.ready.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| k.clone())
            && let Some((Some(gone), _)) = self.ready.remove(&old)
        {
            self.held -= gone.size();
        }
        Ok(file)
    }
    /// Opens a file to be read bit by bit.
    pub fn open(&self, name: &str) -> Result<Task<Option<Arc<dyn crysirror_core::service::AssetReader>>>> {
        let (names, name) = (self.names.clone(), name.to_owned());
        Ok(self.pool.spawn(move |_| {
            let Some(path) = names.find(&name)? else { return Ok(None) };
            Ok(Some(names.storage.open_asset(&path).with_context(|| name.clone())?))
        })?)
    }
    /// Work for a worker of the files.
    pub fn spawn<T: Send + 'static>(&self, work: impl FnOnce(&Cancellation) -> Result<T> + Send + 'static) -> Result<Task<T>> {
        Ok(self.pool.spawn(move |cancel| work(&cancel))?)
    }
    /// Whether the game has a file, without keeping it.
    pub fn exists(&mut self, name: &str) -> Answer<bool> {
        Ok(self.names.find(name)?.is_some())
    }
    pub fn bytes(&mut self, name: &str) -> Answer<Option<Arc<[u8]>>> {
        Ok(match self.get(name, Want::Bytes)? {
            Some(File::Bytes(bytes)) => Some(bytes),
            _ => None,
        })
    }
    pub fn picture(&mut self, name: &str, depth: u8) -> Answer<Option<Arc<Surface>>> {
        Ok(match self.get(name, Want::Picture(depth))? {
            Some(File::Picture(surface)) => Some(surface),
            _ => None,
        })
    }
}

/// A change of a screen's picture that is on its way.
pub(crate) struct Running {
    pub screen: i32,
    pub transition: Transition,
    pub old: Option<Surface>,
    pub new: Option<Surface>,
}

/// A script the running one asked for.
enum Next {
    Call(String),
    Replace(String),
}

pub(crate) struct Player {
    pub client: ClientId,
    pub config: Config,
    pub machine: Machine,
    pub files: Files,
    pub store: Store,
    pub settings: Settings,
    pub input: Input,
    pub stage: Stage,
    pub motions: Motions,
    pub composer: Composer,
    pub system: crate::system::System,
    pub fonts: crate::font::Fonts,
    pub sounds: crate::sound::Sounds,
    pub voices: Option<crate::sound::Voices>,
    pub running: Option<Running>,
    pub animations: crate::anime::Animations,
    pub widgets: crate::widgets::Widgets,
    pub text: Text,
    pub pen: Option<crate::pen::Pen>,
    pub flags: Flags,
    pub saves: Saves,
    /// For text drawn while nothing is asked of the host.
    pub library: Option<Arc<dyn FontLibrary>>,
    /// The choice window that shows the present question.
    pub question: i32,
    pub paint: crate::panels::Paint,
    /// Something went wrong where no call could tell.
    pub problem: Option<anyhow::Error>,
    /// Usual values of effects, by name.
    pub effects: BTreeMap<String, Vec<i32>>,
    /// Numbers for bitmaps that have no handle.
    pub versions: u64,
    pub shows: crate::effects::Effects,
    /// Bitmaps that change by the clock.
    pub wipes: BTreeMap<i32, crate::wipes::Timed>,
    pub movie: crate::movie::Movie,
    pub disk: crate::disk::Disk,
    handles: i32,
    pub now: u64,
    next: Option<Next>,
    /// The running script has come to where `next` takes over.
    turn: bool,
    call: Option<(u32, u32, u32)>,
    clock: Option<CivilTime>,
    clock_query: Option<Box<dyn CivilTimeQuery>>,
    clock_at: u64,
    further: u64,
    steps: u64,
    pub halted: bool,
}

/// What a worker reads before the first script runs.
pub(crate) struct Boot {
    pub(crate) machine: Machine,
    pub(crate) store: Store,
    pub(crate) flags: Flags,
}

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, config: Config, names: Arc<Names>, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    Ended,
}

impl Vm {
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame, budget: u32) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("lucifen", 2, 64)?;
                let names = Arc::new(Names::new(storage.clone()));
                let source = names.clone();
                let task = pool.spawn(move |cancel| {
                    let script = |name: &str| {
                        read(&source, &format!("script/{name}"), &cancel)?
                            .with_context(|| format!("no Lucifen script {name}"))
                    };
                    let variables = Variables::parse(&script("USER_VAR.SOB")?)?;
                    let library = Module::parse(&script("FUNC_LIB.SOB")?, true)?;
                    Ok(Boot {
                        machine: Machine::new(&variables, &library)?,
                        store: Store::load(storage, &cancel)?,
                        flags: Flags::parse(&script("SOB_INIT.DAT")?)?,
                    })
                })?;
                *self = Self::Starting { client, config, names, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, config, names, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, config, names, pool, task },
                    Some(boot) => {
                        Self::Running(Box::new(Player::new(client, config, Files::new(names, pool), boot)?))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, input, budget);
                let done = done.with_context(|| player.machine.place());
                *self = Self::Running(player);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

impl Player {
    pub(crate) fn new(client: ClientId, config: Config, files: Files, boot: Boot) -> Result<Self> {
        let mut settings = Settings::default();
        if let Some(entry) = boot.store.get(settings::FILE)
            && let Err(error) = settings.read(&entry.bytes)
        {
            log::warn!("Lucifen: {error:#}");
        }
        let mut input = Input::default();
        input.bind(&settings);
        Ok(Self {
            client,
            next: Some(Next::Replace(config.entry.clone())),
            turn: true,
            config,
            machine: boot.machine,
            sounds: crate::sound::Sounds::new(client, files.names.clone()),
            files,
            store: boot.store,
            settings,
            input,
            stage: Stage::default(),
            motions: Motions::default(),
            composer: Composer::default(),
            system: crate::system::System::default(),
            fonts: Default::default(),
            voices: None,
            running: None,
            animations: Default::default(),
            widgets: crate::widgets::Widgets::new(),
            text: Text::default(),
            pen: None,
            flags: boot.flags,
            saves: Saves::default(),
            library: None,
            question: 0,
            paint: Default::default(),
            problem: None,
            effects: BTreeMap::new(),
            versions: 0,
            wipes: BTreeMap::new(),
            shows: Default::default(),
            movie: Default::default(),
            disk: Default::default(),
            handles: 0x5000_0000,
            now: 0,
            call: None,
            clock: None,
            clock_query: None,
            clock_at: 0,
            further: 0,
            steps: 0,
            halted: false,
        })
    }

    /// A number no object had before.
    pub fn handle(&mut self) -> i32 {
        self.handles += 4;
        self.handles
    }
    pub fn text(&self, at: i32) -> Result<String> {
        self.machine.memory.text(at)
    }
    pub fn set(&mut self, at: i32, value: i32) -> Result<()> {
        if at == 0 { Ok(()) } else { self.machine.memory.set(at as u32, value) }
    }
    /// The civil time now, from the last sample and the time since.
    pub fn civil(&self) -> Answer<CivilTime> {
        let sample = self.clock.ok_or(Halt::Wait)?;
        let ms = sample.unix_ms + self.now.saturating_sub(self.clock_at) as i64;
        CivilTime::from_unix_ms(self.client, ms, sample.utc_offset_seconds).ok_or(Halt::Wait)
    }
    pub fn unix_ms(&self) -> i64 {
        self.civil().map_or(0, |time| time.unix_ms)
    }

    fn watch_clock(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some(query) = &mut self.clock_query {
            match query.poll()? {
                CivilTimeState::Pending => {}
                CivilTimeState::Ready(time) => {
                    self.clock = Some(time);
                    self.clock_at = self.now;
                    self.clock_query = None;
                }
                _ => self.clock_query = None,
            }
        } else if self.clock.is_none() || self.now >= self.clock_at + 1000 {
            self.clock_query = Some(h.begin_civil_time(self.client)?);
        }
        Ok(())
    }

    fn module(&mut self, name: &str) -> Answer<Module> {
        let bytes = self.files.bytes(&format!("script\\{name}.SOB"))?;
        let bytes = bytes.with_context(|| format!("no Lucifen script {name}"))?;
        Ok(Module::parse(&bytes, false).with_context(|| name.to_owned())?)
    }
    /// Enters the script that was asked for. False while it is read.
    fn enter(&mut self) -> Result<bool> {
        let name = match &self.next {
            Some(Next::Call(name) | Next::Replace(name)) if self.turn => name.clone(),
            _ => return Ok(true),
        };
        let module = match self.module(&name) {
            Err(Halt::Wait) => return Ok(false),
            Err(Halt::Fail(error)) => return Err(error),
            Ok(module) => module,
        };
        log::debug!("Lucifen script {name}");
        match self.next.take() {
            Some(Next::Call(_)) => self.machine.call(&name, &module)?,
            _ => self.machine.replace(&name, &module)?,
        }
        self.turn = false;
        Ok(true)
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame, budget: u32) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        self.now = h.now_ms();
        let further = match h.input_sources(self.client) {
            Ok(sources) => sources.sources.extended_keys,
            Err(Error::Unsupported(_)) => 0,
            Err(error) => return Err(error.into()),
        };
        if self.call.is_none() {
            let at = [input.pointer_x, input.pointer_y];
            self.input.update(input.buttons_down, input.buttons_pressed, further, at);
        } else {
            // The frame goes on that began before; its presses still count.
            let at = [input.pointer_x, input.pointer_y];
            self.input.join(input.buttons_down, input.buttons_pressed, further & !self.further, at);
        }
        self.further = further;
        self.watch_clock(h)?;
        self.sounds.poll(h, self.now)?;
        self.store.poll()?;
        if self.call.is_none() && !self.turn {
            self.advance(h)?;
        }
        let mut left = budget.max(1);
        // Natively every call answers at once, so the screen never shows what
        // a script has only half set up. A frame cut short stays unseen.
        let mut whole = false;
        loop {
            if !self.enter()? {
                break;
            }
            if let Some((id, arguments, result)) = self.call.take() {
                match self.syscall(h, id, arguments) {
                    Ok(value) => self.machine.memory.answer(result as i32, value)?,
                    Err(Halt::Wait) => {
                        self.call = Some((id, arguments, result));
                        break;
                    }
                    Err(Halt::Fail(error)) => return Err(error.context(format!("SYS{id:X}"))),
                }
                self.steps += 1;
                continue;
            }
            if self.halted {
                break;
            }
            match self.machine.run(&mut left)? {
                Stop::Call(id, arguments, result) => self.call = Some((id, arguments, result)),
                Stop::Budget => break,
                // A script is called at the end of a frame and replaced when
                // it returns; the other one begins at once.
                Stop::Frame => match self.next {
                    Some(Next::Call(_)) => self.turn = true,
                    Some(Next::Replace(_)) => anyhow::bail!("a replaced script goes on in {}", self.machine.place()),
                    None => {
                        whole = true;
                        break;
                    }
                },
                Stop::Finished => match self.next {
                    Some(Next::Replace(_)) => self.turn = true,
                    Some(Next::Call(_)) => anyhow::bail!("a calling script ended in {}", self.machine.place()),
                    None if self.machine.resume()? => {}
                    None => {
                        self.halted = true;
                        break;
                    }
                },
            }
        }
        if whole || self.halted || self.system.modal() {
            self.show(h)?;
        }
        if self.halted {
            self.settle_files();
            self.store.flush()?;
            self.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    /// Moves everything that runs by itself to the present.
    fn advance(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.library = Some(h.font_library(self.client)?);
        self.motions.tick(self.now, &mut self.stage);
        self.tick_tasks();
        self.tick_tip()?;
        self.tick_pointer();
        self.tick_wipes();
        self.tick_effects()?;
        self.watch_transition();
        match self.tick_panels(h) {
            Err(Halt::Fail(error)) => Err(error),
            _ => Ok(()),
        }
    }

    pub(crate) fn syscall(&mut self, h: &mut dyn HostServices, id: u32, arguments: u32) -> Answer {
        let Some(id) = self.config.generation.function(id) else {
            return Err(anyhow::anyhow!("unknown native function {id:#x}").into());
        };
        let a: Args = std::array::from_fn(|i| {
            self.machine.memory.get(arguments + i as u32 * 4).unwrap_or(0)
        });
        match id {
            0 => {
                self.next = Some(Next::Call(self.text(a[0])?));
                Ok(0)
            }
            1 => {
                self.next = Some(Next::Replace(self.text(a[0])?));
                Ok(0)
            }
            2 => {
                self.halted = true;
                Ok(0)
            }
            0x47 | 0x48 | 0x5A..=0xA1 | 0x317..=0x31D => self.disk_call(h, id, a, arguments),
            0xA2..=0xC4 | 0xE8 => self.font_call(h, id, a),
            0x22 | 0x26 | 0x35 => self.system_call(h, id, a, arguments),
            0x1E..=0x36 => self.save_call(id, a),
            3..=0x59 | 0x216..=0x24D | 0x311..=0x316 => self.system_call(h, id, a, arguments),
            0x24E..=0x270 | 0x285..=0x2A4 => self.sound_call(h, id, a),
            0x1FE..=0x202 => self.script_call(id, &a),
            0x271..=0x284 => self.movie_call(h, id, a),
            0x2A5 => self.sound_call(h, id, a),
            0x105A | 0x105B => self.system_call(h, id, a, arguments),
            0x11B5 => self.draw_call(h, id, a),
            0x12BA | 0x12F6 => self.widget_call(id, a),
            0x11FF..=0x1201 => self.anime_call(id, a),
            0x1F8..=0x207 | 0x20D..=0x215 => self.anime_call(id, a),
            0x208..=0x20C | 0x2A6..=0x310 => self.widget_call(id, a),
            0x1CC | 0x1D0 | 0x1D2..=0x1D6 | 0x1F2 | 0x1F3 => self.pen_call(h, id, a),
            0x1CD..=0x1F7 => self.text_call(id, a),
            0x138 | 0x139 => self.draw_call(h, id, a),
            0xFF..=0x137 => self.pane_call(id, a),
            0xD6 => self.start_effect(&a),
            0xD7 => self.change_effect(&a),
            0xD8 => self.ask_effect(&a),
            0xD9 => self.effect_now(&a),
            0xC5..=0x1CB => self.draw_call(h, id, a),
            _ => Err(unhandled(id)),
        }
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        serde_json::json!({
            "place": self.machine.place(),
            "steps": self.steps,
            "halted": self.halted,
            "surfaces": self.stage.surfaces.len(),
            "layers": self.stage.layers.len(),
            "motions": self.motions.list.len(),
        })
        .to_string()
        .into_bytes()
    }
}

pub(crate) fn unhandled(id: u32) -> Halt {
    Halt::Fail(anyhow::anyhow!("native function {id:#x} is not implemented"))
}

/// Whether an optional argument was given.
pub(crate) fn given(value: i32) -> Option<i32> {
    (value != 0xFFFF).then_some(value)
}
