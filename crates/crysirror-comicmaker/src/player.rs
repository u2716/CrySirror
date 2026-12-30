// SPDX-License-Identifier: MPL-2.0
//! The loop around an interpreter: input, questions, the clock, and what the
//! engine shows.
use crate::{
    Config,
    block::{Text, decode},
    desk::{Desk, Input, Machine},
    files::{Files, Halt, Names},
    fonts::Fonts,
    panel::poll_menu,
    second::Second,
    sheet::Composer,
    sound::Sounds,
    store::Store,
    survey::LIBRARY,
    third::Third,
    vars::Vars,
};
use anyhow::{Context, Result};
use crysirror_core::{
    service::{CivilTimeQuery, CivilTimeState, HostServices, InputFrame, buttons as b},
    state::ClientId,
    vm::VmYield,
};
use crysirror_tasks::{Task, TaskPool};
use serde_json::json;
use std::sync::Arc;

pub(crate) struct Boot {
    store: Store,
    script: Text,
    /// Script of the menus of the third generation.
    library: Option<Text>,
}

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, config: Config, names: Arc<Names>, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    Ended,
}

impl Vm {
    pub fn starting(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("comicmaker", 2, 64)?;
                let names = Arc::new(Names::new(storage.clone(), config.roots.clone()));
                let (source, name, third) = (names.clone(), config.script.clone(), config.third);
                let task = pool.spawn(move |cancel| {
                    let bytes = source.read(&name)?.with_context(|| format!("no script {name}"))?;
                    let store = Store::load(storage, &cancel)?;
                    let library = if third { source.read(LIBRARY)? } else { None };
                    let library = library.map(|bytes| Text::parse(&decode(&bytes)));
                    anyhow::Ok(Boot { store, script: Text::parse(&decode(&bytes)), library })
                })?;
                *self = Self::Starting { client, config, names, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, config, names, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, config, names, pool, task },
                    Some(mut boot) => {
                        let fonts = Fonts::new(h.font_library(client).ok(), h.text_measurement(client).ok());
                        let desk = Desk {
                            now: h.now_ms(),
                            files: Files::new(client, names, pool),
                            sounds: Sounds::new(client),
                            fonts,
                            store: std::mem::take(&mut boot.store),
                            vars: Vars::default(),
                            ui: vec![],
                            title: String::new(),
                            questions: Default::default(),
                            answer: None,
                            chosen: None,
                            cursor: 0,
                            cursors: [false; 5],
                        };
                        Self::Running(Box::new(Player::new(client, desk, boot, &config)))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, input).with_context(|| player.machine.describe().to_string());
                *self = Self::Running(player);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

pub(crate) struct Player {
    client: ClientId,
    desk: Desk,
    machine: Box<dyn Machine>,
    composer: Composer,
    down: u64,
    pointer: [i32; 2],
    /// Input that a step has not seen because it waited for a file.
    kept: Input,
    asking: bool,
    clock: Option<Box<dyn CivilTimeQuery>>,
    clock_at: u64,
    start: u64,
    halted: bool,
}

impl Player {
    fn new(client: ClientId, mut desk: Desk, boot: Boot, config: &Config) -> Self {
        let start = desk.now;
        let machine: Box<dyn Machine> = if config.third {
            desk.vars.around.file = config.file.clone();
            Box::new(Third::new(boot.script, boot.library, &mut desk))
        } else {
            Box::new(Second::new(boot.script, &config.file, &mut desk))
        };
        Self {
            client,
            desk,
            machine,
            composer: Composer::default(),
            down: 0,
            pointer: [-1; 2],
            kept: Input::default(),
            asking: false,
            clock: None,
            clock_at: 0,
            start,
            halted: false,
        }
    }

    fn watch_clock(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let (vars, now) = (&mut self.desk.vars, self.desk.now);
        if let Some(query) = &mut self.clock {
            match query.poll()? {
                CivilTimeState::Pending => {}
                CivilTimeState::Ready(time) => {
                    vars.stir(time.unix_ms as u64);
                    vars.around.civil = Some(time);
                    self.clock_at = now;
                    self.clock = None;
                }
                _ => self.clock = None,
            }
        } else if vars.around.civil.is_none() || now >= self.clock_at + 60_000 {
            self.clock = Some(h.begin_civil_time(self.client)?);
        }
        vars.around.since = now.saturating_sub(self.clock_at);
        vars.around.running = now.saturating_sub(self.start);
        Ok(())
    }

    fn listen(&mut self, input: &InputFrame) -> Input {
        let struck = (input.buttons_down | input.buttons_pressed) & !self.down | input.buttons_pressed;
        let gone = (self.down | input.buttons_pressed) & !input.buttons_down;
        self.down = input.buttons_down;
        let at = [input.pointer_x, input.pointer_y];
        let moved = at != self.pointer;
        self.pointer = at;
        let mouse = b::MOUSE_LEFT | b::MOUSE_RIGHT | b::WHEEL_UP | b::WHEEL_DOWN;
        Input {
            at,
            moved,
            click: struck & b::MOUSE_LEFT != 0,
            back: gone & b::MOUSE_RIGHT != 0,
            key: struck & (b::ENTER | b::SPACE) != 0,
            any: struck & !mouse != 0,
        }
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, frame: InputFrame) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        self.desk.now = h.now_ms();
        self.watch_clock(h)?;
        self.desk.files.poll(h)?;
        self.desk.store.poll()?;
        let canvas = self.machine.canvas();
        let mut input = self.listen(&frame);
        if self.asking {
            let desk = &mut self.desk;
            if let Some(panel) = desk.questions.front_mut() {
                if let Some(button) = panel.poll(h, self.client, &frame, canvas, &mut desk.ui)? {
                    desk.answer = desk.questions.pop_front().map(|panel| (panel, button));
                    self.asking = false;
                }
            }
            input = Input { at: input.at, ..Input::default() };
        }
        if let Some(chosen) = poll_menu(h, self.client)? {
            self.desk.chosen = Some(chosen);
        }
        if !self.asking && self.desk.questions.is_empty() {
            let kept = std::mem::take(&mut self.kept);
            input.click |= kept.click;
            input.back |= kept.back;
            input.key |= kept.key;
            input.any |= kept.any;
            match self.machine.step(&mut self.desk, &input) {
                Err(Halt::Wait) => self.kept = input,
                Err(Halt::Fail(error)) => return Err(error),
                Ok(()) => {}
            }
        }
        if !self.asking && let Some(panel) = self.desk.questions.front() {
            self.desk.ui.extend(panel.open(canvas));
            self.asking = true;
        }
        let Self { machine, desk, .. } = self;
        if let Some(effect) = machine.effect()
            && let Some((size, rgba)) = effect.wanted(&mut |below| desk.vars.random(below))
        {
            effect.set_rule(desk.files.upload(h, size.map(|n| n as u32), rgba)?);
        }
        let scene = self.machine.scene(&mut self.desk);
        let layers = self.composer.change(&scene);
        let ui = std::mem::take(&mut self.desk.ui);
        if !layers.is_empty() || !ui.is_empty() {
            let mut batch = json!({});
            if !layers.is_empty() {
                batch["layers"] = json!(layers);
            }
            if !ui.is_empty() {
                batch["ui"] = json!(ui);
            }
            h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?)?;
        }
        drop(scene);
        self.desk.files.empty_bin(h)?;
        self.desk.sounds.update(h, &self.desk.files.names)?;
        if self.machine.finished() && self.desk.questions.is_empty() {
            self.halted = true;
            self.desk.store.flush()?;
            self.desk.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        let mut own = self.machine.describe();
        own["asking"] = json!(self.desk.questions.front().map(|panel| &panel.title));
        own["halted"] = json!(self.halted);
        own.to_string().into_bytes()
    }
}
