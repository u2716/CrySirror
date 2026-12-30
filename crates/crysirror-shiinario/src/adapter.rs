// SPDX-License-Identifier: MPL-2.0
//! ShiinaRio on CrySirror's host services, in `adopt` mode.
//!
//! The scripts compose their picture in their own memory as the original's
//! did, and that picture is one retained layer. Windows, fonts, sound, movies,
//! message boxes, text input, clocks and saves are the host's.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use crysirror_core::Error;
use crysirror_core::path::{Mount, VfsPath};
use crysirror_core::service::{EngineQuery, HostServices, InputFrame};
use crysirror_core::state::ClientId;
use crysirror_core::vm::{VmAdapter, VmYield};
use crysirror_tasks::{Task, TaskPool};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ENGINE_ID;
use crate::bridge::{Bridge, Question, SharedIo};
use crate::devices::{Clock, Devices, Event, Input};
use crate::fonts::Fonts;
use crate::setup::{Folder, Game};
use crate::vm::{Page, Vm};

const SCREEN: u32 = 1;
const SCREEN_SLOT: u32 = 0x5348_0000;
const DIALOG: u32 = 1;
const LOG_LINES: usize = 64;
/// Rounds of a frame, as many as OpenShiina gives it.
const ROUNDS: u32 = 20_000;
/// Longest sleep of the scripts that a frame honours, in milliseconds.
const LONGEST_SLEEP: i32 = 1000;

fn fonts() -> [String; 2] {
    ["default".into(), "default".into()]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The game folder in the asset mount. Empty for its root.
    #[serde(default)]
    pub root: String,
    /// Font aliases for a gothic and a mincho face that is not installed.
    #[serde(default = "fonts")]
    pub fonts: [String; 2],
    /// sjis, gbk, big5 or korean. Without it the program tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { root: String::new(), fonts: fonts(), encoding: None }
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        if !self.root.is_empty() {
            VfsPath::new(Mount::Asset, &self.root).context("ShiinaRio game folder")?;
        }
        ensure!(
            self.fonts.iter().all(|f| !f.is_empty() && f.len() <= 256),
            "ShiinaRio font alias"
        );
        ensure!(
            self.encoding.as_ref().is_none_or(|e| Page::named(e).is_some()),
            "ShiinaRio encoding"
        );
        Ok(())
    }
}

struct Session {
    vm: Vm,
    io: SharedIo,
    game: Arc<Game>,
    zone: crate::bridge::Zone,
}

enum State {
    Idle,
    Opening(TaskPool, Task<Game>),
    Running(Box<Session>),
    Halted,
}

pub struct Adapter {
    client: ClientId,
    config: Config,
    state: State,
    devices: Devices,
    input: Input,
    clock: Clock,
    size: [u32; 2],
    dialog: bool,
    closing: bool,
    /// Time from which the next frame may run.
    due: f64,
    log: Vec<String>,
    error: Option<String>,
}

impl Adapter {
    /// Nothing is opened before the first step.
    pub fn new(client: ClientId, config: Config) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            client,
            config,
            state: State::Idle,
            devices: Devices::new(client),
            input: Input::default(),
            clock: Clock::default(),
            size: [0; 2],
            dialog: false,
            closing: false,
            due: 0.,
            log: Vec::new(),
            error: None,
        })
    }

    fn note(&mut self, line: String) {
        if self.log.contains(&line) {
            return;
        }
        log::warn!("ShiinaRio: {line}");
        if self.log.len() == LOG_LINES {
            self.log.remove(0);
        }
        self.log.push(line);
    }
    fn submit(&self, host: &mut dyn HostServices, batch: &Value) -> Result<()> {
        Ok(host.submit_engine(self.client, 1, &serde_json::to_vec(batch)?)?)
    }

    fn start(&mut self, host: &mut dyn HostServices, pool: TaskPool, game: Game) -> Result<Session> {
        for line in &game.notes {
            self.note(line.clone());
        }
        log::info!("ShiinaRio {}: key from {}", game.settings.version, game.key);
        let page = self.config.encoding.as_deref().and_then(Page::named).unwrap_or(game.page);
        let game = Arc::new(game);
        let (io, zone) = (SharedIo::default(), Rc::new(RefCell::new(None)));
        io.borrow_mut().title = game.settings.title.clone();
        let bridge = Bridge::new(
            io.clone(),
            game.clone(),
            host.storage(self.client)?,
            self.client,
            zone.clone(),
            pool,
            Fonts::new(host.font_library(self.client)?, page, self.config.fonts.clone()),
        );
        let s = &game.settings;
        let mut vm = Vm::new(s.version, s.width, s.height, Box::new(bridge));
        vm.page = page;
        vm.set_checksum(game.checksum);
        ensure!(vm.load_module(0, &s.script, true), "the first script {} is missing", s.script);
        Ok(Session { vm, io, game, zone })
    }

    /// Show the message box and wait for its answer. True while it is open.
    fn ask(&mut self, host: &mut dyn HostServices, io: &SharedIo) -> Result<bool> {
        let Some(question) = io.borrow().question.clone() else { return Ok(false) };
        if io.borrow().answer.is_some() {
            return Ok(false);
        }
        if !std::mem::replace(&mut self.dialog, true) {
            let (ids, default, cancel) = question.buttons();
            let buttons: Vec<Value> = ids
                .iter()
                .map(|id| json!({"id": id, "label": Question::label(*id)}))
                .collect();
            let cut = |text: &str, limit: usize| -> String {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                let end = (0..=limit.min(text.len())).rev().find(|n| text.is_char_boundary(*n));
                text[..end.unwrap_or(0)].into()
            };
            let mut dialog = json!({
                "id": DIALOG, "title": cut(&question.caption, 1024),
                "message": cut(&question.text, 16384), "buttons": buttons,
                "default": default, "font": self.config.fonts[0], "text_size": 18,
            });
            if let Some(cancel) = cancel {
                dialog["cancel"] = cancel.into();
            }
            self.submit(host, &json!({"ui": [{"op": "open_dialog", "dialog": dialog}]}))?;
            return Ok(true);
        }
        let events: Vec<Value> =
            serde_json::from_slice(&host.query_engine(self.client, EngineQuery::DialogEvents)?)?;
        let answer = events
            .iter()
            .find(|e| e["kind"] == "dialog_result" && e["widget"]["id"] == DIALOG)
            .and_then(|e| e["value"].as_f64());
        let Some(answer) = answer else { return Ok(true) };
        self.dialog = false;
        io.borrow_mut().answer = Some(answer as i32);
        Ok(false)
    }

    fn present(&mut self, host: &mut dyn HostServices, s: &mut Session) -> Result<()> {
        let mut ui = Vec::new();
        let warp = {
            let mut io = s.io.borrow_mut();
            if let Some(title) = io.title.take() {
                ui.push(json!({"op": "set_title", "text": title}));
            }
            if let Some(on) = io.fullscreen.take() {
                ui.push(json!({"op": "set_fullscreen", "enabled": on}));
            }
            io.warp.take()
        };
        if !ui.is_empty() {
            self.submit(host, &json!({ "ui": ui }))?;
        }
        if let Some((x, y)) = warp {
            match host.warp_pointer(self.client, x, y) {
                Ok(()) | Err(Error::Unsupported(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let Some(picture) = s.vm.take_picture() else { return Ok(()) };
        let size = [s.vm.width as u32, s.vm.height as u32];
        if size != self.size {
            match host.request_canvas_size(self.client, size) {
                Ok(()) | Err(Error::Unsupported(_)) => self.size = size,
                Err(e) => return Err(e.into()),
            }
        }
        let rgba: Vec<u8> = picture.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let path = host.present_surface(self.client, SCREEN_SLOT, size[0], size[1], &rgba)?;
        let layer = json!({
            "id": SCREEN, "rect": [0, 0, size[0], size[1]], "order": [0, 0],
            "paint": {"kind": "image", "asset": path.relative()},
        });
        self.submit(host, &json!({"layers": [{"op": "put", "layer": layer}]}))
    }

    /// One frame of the game. False when it ends.
    fn frame(
        &mut self,
        host: &mut dyn HostServices,
        s: &mut Session,
        input: InputFrame,
    ) -> Result<bool> {
        let time = self.clock.poll(host, self.client, &s.zone);
        {
            let mut io = s.io.borrow_mut();
            io.now = host.now_ms() as u32;
            if let Some(time) = time {
                io.time = time;
            }
        }
        self.devices.observe(host, &s.io)?;
        if self.ask(host, &s.io)? {
            return Ok(true);
        }
        let events = self.input.read(&mut s.io.borrow_mut(), host, self.client, input);
        self.devices.text_field(host, &s.io)?;
        let front = host.window_focused(self.client)?.unwrap_or(true);
        if std::mem::replace(&mut s.io.borrow_mut().active, front) != front {
            s.vm.activate(front)?;
        }
        for event in events {
            match event {
                Event::Message(id, w, l) => s.vm.window_event(id, w, l)?,
                Event::Fullscreen => s.vm.toggle_fullscreen()?,
            }
        }
        let mut running = true;
        if std::mem::take(&mut self.closing) {
            running = !s.vm.close()?;
        }
        if running && !s.vm.paused() {
            running = s.vm.run_frame(ROUNDS)?;
        }
        self.devices.run(host, &s.io)?;
        self.present(host, s)?;
        let sleep = f64::from(s.vm.sleep.clamp(0, LONGEST_SLEEP));
        let now = host.now_ms() as f64;
        const FRAME: f64 = 1000. / 60.;
        self.due = if sleep > FRAME {
            now + sleep
        } else {
            // On the frame after the one that was due, without catching up.
            if now - self.due > FRAME { now + FRAME } else { self.due + FRAME }
        };
        Ok(running)
    }

    fn run(&mut self, host: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        let now = host.now_ms();
        let soon = VmYield::WaitUntil(now + 1);
        match std::mem::replace(&mut self.state, State::Halted) {
            State::Halted => Ok(VmYield::Halted),
            State::Idle => {
                let pool = TaskPool::new(ENGINE_ID, 1, 4)?;
                let storage = host.storage(self.client)?;
                let root = self.config.root.clone();
                let task = pool.spawn(move |cancel| {
                    Game::open(Folder::new(storage, &root), &|| cancel.check())
                })?;
                self.state = State::Opening(pool, task);
                Ok(soon)
            }
            State::Opening(pool, mut task) => {
                self.state = match task.poll_owner()? {
                    None => State::Opening(pool, task),
                    Some(game) => State::Running(Box::new(self.start(host, pool, game)?)),
                };
                Ok(soon)
            }
            State::Running(mut s) => {
                // Clicks and keys of a step in between count as well.
                if (now as f64) < self.due && !self.closing && input.buttons_pressed == 0 {
                    let due = self.due.ceil() as u64;
                    self.state = State::Running(s);
                    return Ok(VmYield::WaitUntil(due.max(now + 1)));
                }
                let running = self.frame(host, &mut s, input);
                let notes = std::mem::take(&mut s.io.borrow_mut().notes);
                notes.into_iter().for_each(|n| self.note(n));
                self.state = State::Running(s);
                if running? {
                    return Ok(VmYield::WaitUntil((self.due.ceil() as u64).max(now + 1)));
                }
                self.finish(host)?;
                Ok(VmYield::Halted)
            }
        }
    }

    fn finish(&mut self, host: &mut dyn HostServices) -> Result<()> {
        self.state = State::Halted;
        self.devices.close(host)
    }
}

impl VmAdapter for Adapter {
    fn engine_id(&self) -> &'static str {
        ENGINE_ID
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        matches!(self.state, State::Idle | State::Opening(..))
    }
    fn step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        _budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.run(host, input).map_err(|e| {
            let text = format!("{e:#}");
            if let Err(cleanup) = self.finish(host) {
                self.note(format!("shutdown: {cleanup:#}"));
            }
            self.error = Some(text.clone());
            Error::Io(text)
        })
    }
    /// The scripts save what they keep and may refuse.
    fn request_close(&mut self) -> bool {
        self.closing = matches!(self.state, State::Running(_)) && !self.dialog;
        self.closing || self.dialog
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("the engine keeps the game's own save files"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("the engine keeps the game's own save files"))
    }
    /// Counts and names of scripts only. No text of the game leaves here.
    fn diagnostics(&self) -> Vec<u8> {
        let script = match &self.state {
            State::Running(s) => json!({
                "version": s.game.settings.version,
                "code_page": s.vm.page.number(),
                "frames": s.vm.frame,
                "instructions": s.vm.steps,
                "opcodes": s.vm.counts.iter().filter(|n| **n != 0).count(),
                "modules": s.vm.modules.iter().map(|m| &m.2).collect::<Vec<_>>(),
                "tasks": s.vm.running(),
            }),
            _ => Value::Null,
        };
        let value = json!({
            "adapter": ENGINE_ID, "mode": "adopt", "script": script,
            "log": self.log, "error": self.error,
        });
        serde_json::to_vec(&value).unwrap_or_default()
    }
}

struct Factory;

impl crysirror_runtime::runtime::VmFactory for Factory {
    fn create(
        &self,
        client: ClientId,
        spec: &crysirror_runtime::model::ClientSpec,
    ) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "ShiinaRio runs the game's own scripts");
        let config = serde_json::from_value(spec.config.clone()).context("ShiinaRio config")?;
        Ok(Box::new(Adapter::new(client, config)?))
    }
}

pub fn register(registry: &mut crysirror_runtime::AdapterRegistry) -> Result<()> {
    registry.register(ENGINE_ID, Arc::new(Factory))
}
