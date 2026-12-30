// SPDX-License-Identifier: MPL-2.0
//! The player's loop: feeds the present screen, runs transitions, and shows
//! what the stage holds.
use crate::{
    Config,
    button::Event,
    data::{Data, at},
    dialog::Question,
    files::{Answer, Files, Halt, Names},
    route,
    script::Table,
    settings::{self, Bar, Command, Settings},
    sound::Sounds,
    stage::Stage,
    store::Store,
    text::Look,
    transition::Transition,
    world::{Ask, Screen, World, key, screen},
};
use anyhow::{Context, Result};
use crysirror_core::{
    image_processing::ImageResource,
    service::{CivilTimeQuery, CivilTimeState, HostServices, InputFrame, buttons as b},
    state::ClientId,
    vm::VmYield,
};
use crysirror_tasks::{Task, TaskPool};
use serde_json::{Value as Json, json};
use std::{collections::VecDeque, sync::Arc};

/// What a worker reads before the first screen.
pub(crate) struct Boot {
    store: Store,
    data: Data,
}

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, config: Config, names: Arc<Names>, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    Ended,
}

impl Vm {
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("azsystem", 2, 64)?;
                let names = Arc::new(Names::new(storage.clone()));
                let source = names.clone();
                let task = pool.spawn(move |cancel| {
                    let table = |name: &str, extension: &str| {
                        let bytes = source.read(name)?.with_context(|| format!("no {name}"))?;
                        Table::parse(&bytes, extension).with_context(|| name.to_owned())
                    };
                    let tracks = match source.read("track.tbl")? {
                        Some(bytes) => Table::parse(&bytes, "ogg")?,
                        None => Table::tracks(),
                    };
                    let mut data = Data::new(table("cg.tbl", "cpb")?, table("scenario.tbl", "asb")?, tracks);
                    let store = Store::load(storage, &cancel)?;
                    if let Some(entry) = store.get("option.sav")
                        && let Err(error) = data.read_options(entry)
                    {
                        log::warn!("AZ System: {error:#}");
                    }
                    anyhow::Ok(Boot { store, data })
                })?;
                *self = Self::Starting { client, config, names, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, config, names, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, config, names, pool, task },
                    Some(boot) => {
                        let files = Files::new(names, pool);
                        let sounds = Sounds::new(client);
                        let mut world = World::new(config, files, boot.store, boot.data, sounds);
                        world.new_game();
                        world.set_title(b"");
                        Self::Running(Box::new(Player::new(client, world)))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, input).with_context(|| player.place());
                *self = Self::Running(player);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

/// Things a screen is told, in the order they came.
#[derive(Clone, Copy, Debug)]
enum Tell {
    Key(i32),
    KeyUp(i32),
    Click,
    Back,
    Moved([i32; 2]),
    Wheel(i32),
    Button(i32, Event),
}

const KEYS: [(u64, i32); 18] = [
    (b::F1, key::F1),
    (b::F1 << 8, key::F9),
    (b::ENTER, key::ENTER),
    (b::CTRL, key::CTRL),
    (b::ESCAPE, key::ESCAPE),
    (b::SPACE, key::SPACE),
    (b::PAGE_UP, key::PAGE_UP),
    (b::PAGE_DOWN, key::PAGE_DOWN),
    (b::LEFT, key::LEFT),
    (b::UP, key::UP),
    (b::RIGHT, key::RIGHT),
    (b::DOWN, key::DOWN),
    (b::F1 << 1, key::F2),
    (b::F1 << 2, key::F3),
    (b::F1 << 3, key::F4),
    (b::F1 << 4, key::F5),
    (b::F1 << 6, key::F7),
    (b::F1 << 7, key::F8),
];

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// The screen after the present one is being made.
    Create,
    /// It shows; the first thing it does comes after the transition.
    Begin,
    Run,
}

#[derive(Debug)]
pub(crate) struct Pixels {
    pub client: ClientId,
    pub size: [u32; 2],
    pub rgba: Arc<[u8]>,
}
impl ImageResource for Pixels {
    fn client(&self) -> ClientId {
        self.client
    }
    fn size(&self) -> [u32; 2] {
        self.size
    }
    fn rgba(&self) -> Arc<[u8]> {
        self.rgba.clone()
    }
    fn opaque(&self) -> bool {
        self.rgba.chunks_exact(4).all(|p| p[3] == 255)
    }
}

pub(crate) struct Player {
    client: ClientId,
    world: World,
    screen: Box<dyn Screen>,
    phase: Phase,
    /// The stage a screen began to fill, for when it has to start over.
    before: Option<Stage>,
    tells: VecDeque<Tell>,
    down: u64,
    repeat: (i32, u64),
    question: Option<Question>,
    bar: Bar,
    settings: Option<Settings>,
    clock: Option<Box<dyn CivilTimeQuery>>,
    /// A picture of the transition at hand, and those to drop.
    wipe: Option<String>,
    gone: Vec<String>,
    frame: Vec<Json>,
    started: bool,
    halted: bool,
}

struct Nothing;
impl Screen for Nothing {
    fn create(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
}

impl Player {
    fn new(client: ClientId, mut world: World) -> Self {
        world.id = screen::LOGO;
        Self {
            client,
            world,
            screen: Box::new(Nothing),
            phase: Phase::Create,
            before: None,
            tells: VecDeque::new(),
            down: 0,
            repeat: (0, 0),
            question: None,
            bar: Bar::default(),
            settings: None,
            clock: None,
            wipe: None,
            gone: vec![],
            frame: vec![],
            started: false,
            halted: false,
        }
    }
    fn place(&self) -> String {
        let data = &self.world.data;
        let scenario = data.half(at::SCENARIO);
        let name = data.scenarios.name(scenario).unwrap_or("no script");
        format!("screen {}, {name}, record {}", self.world.id, data.int(at::RECORD))
    }

    fn watch_clock(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let w = &mut self.world;
        if let Some(query) = &mut self.clock {
            match query.poll()? {
                CivilTimeState::Pending => {}
                CivilTimeState::Ready(time) => {
                    w.stir(time.unix_ms as u32);
                    (w.civil, w.civil_at) = (Some(time), w.now);
                    self.clock = None;
                }
                _ => self.clock = None,
            }
        } else if w.civil.is_none() || w.now >= w.civil_at + 60_000 {
            self.clock = Some(h.begin_civil_time(self.client)?);
        }
        Ok(())
    }

    /// Turns the frame's input into what windows would be told.
    fn listen(&mut self, input: &InputFrame) {
        let at = [input.pointer_x, input.pointer_y];
        let w = &mut self.world;
        let now = input.buttons_down | input.buttons_pressed;
        let struck = now & !self.down | input.buttons_pressed;
        let gone = self.down & !now;
        self.down = input.buttons_down;
        let blocked = w.turning() || self.question.is_some() || self.settings.is_some() || self.phase != Phase::Run;
        if blocked {
            let hurries = (gone | input.buttons_pressed & !input.buttons_down) & b::MOUSE_LEFT != 0;
            if self.question.is_none() && self.settings.is_none() && (hurries || struck & b::ENTER != 0) {
                if let Some(transition) = &mut w.transition {
                    transition.finish();
                }
            }
            if gone & b::CTRL != 0 {
                self.tells.push_back(Tell::KeyUp(key::CTRL));
            }
            w.buttons.pointer = at;
            return;
        }
        // The mouse over the menu bar is not for the screen.
        let covered = self.bar.covers(at);
        if !covered && at != w.buttons.pointer {
            w.buttons.moved(&mut w.stage, at);
            self.tells.push_back(Tell::Moved(at));
        }
        for (bit, code) in KEYS {
            if struck & bit != 0 {
                self.tells.push_back(Tell::Key(code));
                self.repeat = (code, w.now + 500);
            }
            if gone & bit != 0 || struck & bit != 0 && input.buttons_down & bit == 0 {
                self.tells.push_back(Tell::KeyUp(code));
                self.repeat.0 = 0;
            }
        }
        // A key held since before the screen listened still counts.
        if input.buttons_down & !struck & b::CTRL != 0 {
            self.tells.push_back(Tell::Key(key::CTRL));
        }
        let (code, next) = self.repeat;
        if matches!(code, key::PAGE_UP..=key::DOWN) && next <= w.now {
            self.tells.push_back(Tell::Key(code));
            self.repeat.1 = w.now + 33;
        }
        if covered {
            return;
        }
        if struck & b::MOUSE_LEFT != 0 {
            w.buttons.left(&mut w.stage, at, true);
        }
        if gone & b::MOUSE_LEFT != 0 || struck & b::MOUSE_LEFT != 0 && input.buttons_down & b::MOUSE_LEFT == 0 {
            let count = w.buttons.events.len();
            w.buttons.left(&mut w.stage, at, false);
            // Windows tells the screen of the button after the button itself.
            if w.buttons.events.len() == count || !w.buttons.events.iter().any(|(_, event)| *event == Event::Click) {
                self.tells.push_back(Tell::Click);
            }
        }
        if gone & b::MOUSE_RIGHT != 0 || struck & b::MOUSE_RIGHT != 0 && input.buttons_down & b::MOUSE_RIGHT == 0 {
            w.buttons.right(at);
            self.tells.push_back(Tell::Back);
        }
        for (bit, turn) in [(b::WHEEL_UP, 1), (b::WHEEL_DOWN, -1)] {
            if input.buttons_pressed & bit != 0 {
                self.tells.push_back(Tell::Wheel(turn));
            }
        }
    }

    fn tell(&mut self, tell: Tell) -> Answer {
        let (screen, w) = (&mut self.screen, &mut self.world);
        match tell {
            Tell::Key(key::F4) => {
                let full = !w.data.on(at::FULLSCREEN);
                w.data.set_byte(at::FULLSCREEN, i32::from(full));
                w.ui.push(json!({"op": "set_fullscreen", "enabled": full}));
                Ok(())
            }
            Tell::Key(key::F1) => {
                w.ask = Some(Ask::Version);
                Ok(())
            }
            Tell::Key(key::F9) => {
                if !matches!(w.id, screen::OPENING | screen::ENDING) {
                    self.settings = Some(Settings::open(w, 0));
                }
                Ok(())
            }
            Tell::Key(code) => screen.key(w, code),
            Tell::KeyUp(code) => {
                screen.key_up(w, code);
                Ok(())
            }
            Tell::Click => screen.click(w),
            Tell::Back => screen.back(w),
            Tell::Moved(at) => {
                screen.moved(w, at);
                Ok(())
            }
            Tell::Wheel(turn) => screen.wheel(w, turn),
            Tell::Button(id, event) => screen.button(w, id, event),
        }
    }

    /// One step of the present screen.
    fn step(&mut self) -> Answer {
        match self.phase {
            Phase::Create => {
                if self.before.is_none() {
                    self.world.stage.clear();
                    self.world.buttons.clear();
                    self.tells.clear();
                    self.before = Some(self.world.stage.clone());
                }
                let mut screen = route::make(&self.world)?;
                let made = screen.create(&mut self.world);
                if matches!(made, Err(Halt::Wait)) {
                    if let Some(before) = &self.before {
                        self.world.stage = before.clone();
                    }
                    self.world.buttons.clear();
                    self.world.request = None;
                }
                made?;
                log::debug!("AZ System screen {} {:?}", self.world.id, self.world.with);
                (self.before, self.screen, self.phase) = (None, screen, Phase::Begin);
                Ok(())
            }
            Phase::Begin => {
                self.screen.begin(&mut self.world)?;
                self.phase = Phase::Run;
                Ok(())
            }
            Phase::Run => {
                loop {
                    let events = std::mem::take(&mut self.world.buttons.events);
                    self.tells.extend(events.into_iter().map(|(id, event)| Tell::Button(id, event)));
                    let Some(tell) = self.tells.pop_front() else { break };
                    let told = self.tell(tell);
                    if matches!(told, Err(Halt::Wait)) {
                        self.tells.push_front(tell);
                    }
                    told?;
                    if self.world.ask.is_some() || self.world.turning() {
                        return Ok(());
                    }
                }
                self.screen.tick(&mut self.world)
            }
        }
    }

    fn answer(&mut self) -> Result<()> {
        let Some(ask) = self.world.ask.take() else { return Ok(()) };
        let question = match ask {
            Ask::Leave(values) => {
                self.screen.leave(&mut self.world);
                let Some((id, with)) = self.world.follow(values)? else { return Ok(()) };
                self.go(id, with);
                return Ok(());
            }
            Ask::Quit => Question::Quit,
            Ask::Title => Question::Title,
            Ask::Version => Question::Version,
        };
        self.world.ui.push(question.open());
        self.question = Some(question);
        Ok(())
    }
    fn go(&mut self, id: i32, with: [i32; 2]) {
        let w = &mut self.world;
        (w.before, w.id, w.with) = (w.id, id, with);
        self.phase = Phase::Create;
    }
    fn answered(&mut self, question: Question) {
        let w = &mut self.world;
        w.sounds.stop_all();
        if question == Question::Quit {
            self.halted = true;
            return;
        }
        self.screen.leave(w);
        w.set_title(b"");
        w.transition = None;
        if w.data.on(at::CLEARED) {
            self.go(screen::TITLE, [0; 2]);
        } else {
            w.new_game();
            self.go(screen::STORY, [0; 2]);
        }
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        self.world.now = h.now_ms();
        if !self.started {
            self.started = true;
            let measure = h.text_measurement(self.client).ok();
            self.world.look = Look::new("default", measure.as_deref());
            if self.world.data.on(at::FULLSCREEN) && !self.world.data.on(settings::ALWAYS_WINDOW) {
                self.world.ui.push(json!({"op": "set_fullscreen", "enabled": true}));
            }
        }
        self.watch_clock(h)?;
        self.world.sounds.poll(h, self.world.now)?;
        self.world.store.poll()?;
        self.listen(&input);
        if let Some(question) = self.question {
            if let Some(yes) = question.poll(h, self.client)? {
                self.question = None;
                if yes {
                    self.answered(question);
                }
            }
        }
        for command in self.bar.poll(h, self.client)? {
            match command {
                Command::Key(code) => self.tells.push_back(Tell::Key(code)),
                Command::Title => self.world.ask = Some(Ask::Title),
                Command::Quit => self.world.ask = Some(Ask::Quit),
                Command::Version => self.world.ask = Some(Ask::Version),
                Command::Settings(page) => self.settings = Some(Settings::open(&mut self.world, page)),
            }
        }
        if let Some(settings) = &mut self.settings {
            let escape = input.buttons_pressed & b::ESCAPE != 0;
            if settings.poll(&mut self.world, h, self.client, escape)? {
                self.settings = None;
            }
        }
        let free = self.question.is_none() && self.settings.is_none();
        self.bar.update(&mut self.world, [input.pointer_x, input.pointer_y], free);
        let whole = self.advance(h)?;
        self.send(h, whole)?;
        if self.halted {
            self.world.save_options()?;
            self.world.store.flush()?;
            self.world.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    /// Moves everything on. False when the stage is only half set up.
    fn advance(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if self.question.is_some() || self.settings.is_some() || self.halted {
            return Ok(true);
        }
        if self.world.transition.is_none() && self.world.request.is_none() && self.world.sounds.hold <= self.world.now {
            // A screen that shows nothing by itself gives way in the same
            // frame.
            for _ in 0..8 {
                match self.step() {
                    Err(Halt::Wait) => return Ok(false),
                    Err(Halt::Fail(error)) => return Err(error),
                    Ok(()) => {}
                }
                let leaves = self.world.ask.is_some();
                self.answer()?;
                if self.world.turning() || self.phase == Phase::Run && !leaves {
                    break;
                }
            }
        }
        self.turn(h)
    }
    fn upload(&mut self, h: &mut dyn HostServices, size: [i32; 2], rgba: Vec<u8>) -> Result<String> {
        let picture = Pixels { client: self.client, size: size.map(|n| n as u32), rgba: rgba.into() };
        Ok(h.publish_image_resource(self.client, 1, Arc::new(picture))?.path.relative().to_owned())
    }
    fn turn(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        use crate::stage::CANVAS;
        if let Some(mut request) = self.world.request.take() {
            if request.wants_mask() && request.mask.is_none() {
                let name = format!("map_{:02}.map", request.effect);
                request.mask = self.world.files.path(&name)?.map(|path| path.relative().to_owned());
                [request.effect, request.speed, request.rate] = [0, request.speed, request.rate];
            }
            let (old, new) = (self.frame.clone(), self.world.stage.scene(i32::MAX));
            self.world.transition = Transition::new(request, old, new, self.world.now);
            if let Some(rule) = self.world.transition.as_ref().and_then(Transition::rule) {
                let asset = self.upload(h, CANVAS, rule)?;
                self.wipe = Some(asset.clone());
                if let Some(transition) = &mut self.world.transition {
                    transition.asset = asset;
                }
            }
        }
        let World { transition: Some(transition), now, .. } = &mut self.world else { return Ok(true) };
        let now = *now;
        let mut noise = now as i32;
        let mut random = || {
            noise = noise.wrapping_mul(214_013).wrapping_add(2_531_011);
            noise >> 16 & 0x7fff
        };
        if !transition.advance(now, &mut random) {
            self.world.transition = None;
            self.gone.extend(self.wipe.take());
            return Ok(true);
        }
        if let Some(rings) = transition.rings() {
            let asset = self.upload(h, CANVAS, rings)?;
            self.gone.extend(self.wipe.replace(asset.clone()));
            if let Some(transition) = &mut self.world.transition {
                transition.asset = asset;
            }
        }
        Ok(true)
    }

    fn send(&mut self, h: &mut dyn HostServices, whole: bool) -> Result<()> {
        for (_, size, rgba, asset) in self.world.drawings.iter_mut().filter(|(.., asset)| asset.is_none()) {
            let picture = Pixels { client: self.client, size: size.map(|n| n as u32), rgba: std::mem::take(rgba).into() };
            *asset = Some(h.publish_image_resource(self.client, 1, Arc::new(picture))?.path.relative().to_owned());
        }
        if whole {
            self.frame = match &self.world.transition {
                Some(transition) => transition.frame(),
                None => self.world.stage.scene(i32::MAX),
            };
            for (name, _, _, asset) in &self.world.drawings {
                self.frame.iter_mut().for_each(|layer| replace(layer, name, asset));
            }
        }
        let operations = if whole { self.world.composer.change(self.frame.clone()) } else { vec![] };
        let ui = std::mem::take(&mut self.world.ui);
        if !operations.is_empty() || !ui.is_empty() {
            let mut batch = json!({});
            if !operations.is_empty() {
                batch["layers"] = json!(operations);
            }
            if !ui.is_empty() {
                batch["ui"] = json!(ui);
            }
            h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?)?;
        }
        if whole {
            for asset in std::mem::take(&mut self.gone) {
                h.release_image_resource(self.client, &asset)?;
            }
        }
        self.world.sounds.send(h, &self.world.files)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        json!({
            "screen": self.world.id,
            "with": self.world.with,
            "scenario": self.world.data.half(at::SCENARIO),
            "own": self.screen.describe(),
            "turning": self.world.turning(),
            "halted": self.halted,
        })
        .to_string()
        .into_bytes()
    }
}

/// Puts the name an upload got in the place of the one it was made under.
fn replace(value: &mut Json, name: &str, asset: &Option<String>) {
    match value {
        Json::String(text) if text == name => *value = json!(asset),
        Json::Array(list) => list.iter_mut().for_each(|one| replace(one, name, asset)),
        Json::Object(map) => map.values_mut().for_each(|one| replace(one, name, asset)),
        _ => {}
    }
}
