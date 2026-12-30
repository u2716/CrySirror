// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
mod adv;
mod animation;
mod dialogue;
mod inventory;
mod messages;
mod modern;
mod program;
mod saves;
mod script;
mod stage;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{HostServices, InputFrame, PreparedAudioChannels, TextInputSessionHandle, buttons},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use script::{Script, Tables, Vars, long, word};
use serde_json::json;
use stage::Stage;
use std::{collections::BTreeMap, sync::Arc};

/// A mounted SCR project. The detector supplies one matching set of companion tables.
#[derive(Clone, serde::Deserialize)]
pub struct Config {
    /// Startup script inside the mounted SCR volume.
    pub entry: String,
    /// Adv05 filename table path.
    pub names: Option<String>,
    /// Adv05 message table path.
    pub text: Option<String>,
    /// Initial family and given names for the Adv05 name editor.
    #[serde(default)]
    pub defaults: [String; 2],
    /// SCR 5.1 parameter file path.
    pub params: Option<String>,
    /// SCR 5.1 message database path.
    pub messages: Option<String>,
    /// SCR 5.1 logical width and height. Adv05 uses 640 by 480.
    pub canvas: Option<[i32; 2]>,
}

pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("kaguya", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "KaGuYa requires native SCR");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        let mut stage = Stage::default();
        stage.hud_visible = true;
        if let Some([w, h]) = config.canvas {
            ensure!(
                config.params.is_some() && config.messages.is_some(),
                "missing SCR 5.1 tables"
            );
            for id in [0, -2] {
                stage.create(id, w, h)?;
                stage.visible(id, true)?;
            }
        } else {
            ensure!(
                config.names.is_some() && config.text.is_some(),
                "missing Adv05 tables"
            );
            for id in [-1, -2] {
                stage.create(id, 640, 480)?;
                stage.visible(id, true)?
            }
        }
        let mut system = [0; 14];
        system[0] = 1;
        system[1..=6].fill(1);
        system[12] = 1;
        Ok(Box::new(Player {
            id,
            config: config.clone(),
            pool: TaskPool::new("kaguya", 1, 4)?,
            wait: Wait::Boot,
            stage,
            frames: vec![],
            scripts: BTreeMap::new(),
            tables: None,
            vars: Vars::default(),
            profile: Default::default(),
            bank: saves::Bank {
                words: [0; 400],
                names: Default::default(),
            },
            system,
            steps: 0,
            previous: InputFrame::default(),
            audio: PreparedAudioChannels::new(id),
            message: String::new(),
            offset: 0,
            printed: 0,
            position: [0; 2],
            highlight: false,
            names: config.defaults,
            field: 0,
            seed: 1,
            modern: modern::State::new(serde_json::from_value(
                spec.config.get("routes").cloned().unwrap_or(json!([])),
            )?),
            inventory: Default::default(),
            inventory_path: spec.config["inventory"].as_str().map(str::to_owned),
            fault_pc: 0,
            ui: Default::default(),
        }))
    }
}
struct Frame {
    script: Arc<Script>,
    pc: usize,
    returns: Vec<usize>,
    saved: Option<Box<[i32; 200]>>,
}
struct Loaded {
    inventory: Option<inventory::Catalog>,
    profile: Option<saves::Profile>,
    files: Option<(modern::Directory, messages::Messages, dialogue::Skin)>,
    script: Arc<Script>,
    tables: Option<Tables>,
}
enum Wait {
    Boot,
    Filter(stage::planes::EffectJob),
    Objects(inventory::Sprites),
    Script(Task<Loaded>, bool),
    Image(Task<(String, String, [i32; 2], [u32; 2])>),
    Run,
    Input(Option<TextInputSessionHandle>),
    Scene(Task<animation::Scene>),
    Dialogue,
    Message,
    SceneChoice,
    Choice(Vec<String>, usize),
    Delay(u32),
    Audio(u32),
    Tracks,
    Animation(u64),
    Movie,
    Program(program::Selection),
    Storage(Task<saves::Completion>),
    Confirm(i32),
    Halt,
}
struct Player {
    id: ClientId,
    config: Config,
    pool: TaskPool,
    wait: Wait,
    stage: Stage,
    frames: Vec<Frame>,
    scripts: BTreeMap<String, Arc<Script>>,
    tables: Option<Tables>,
    vars: Vars,
    bank: saves::Bank,
    profile: saves::Profile,
    system: [i32; 14],
    steps: u64,
    previous: InputFrame,
    audio: PreparedAudioChannels,
    message: String,
    offset: i32,
    printed: usize,
    position: [i32; 2],
    highlight: bool,
    names: [String; 2],
    field: usize,
    seed: u32,
    modern: modern::State,
    inventory: inventory::Inventory,
    inventory_path: Option<String>,
    fault_pc: usize,
    ui: dialogue::Bar,
}
impl Player {
    fn enter(&mut self, script: Arc<Script>, call: bool) -> Result<()> {
        ensure!(self.frames.len() < 64, "SCR call depth");
        let saved = if call {
            Some(Box::new(std::mem::replace(&mut self.vars.local, [0; 200])))
        } else {
            self.frames.pop().and_then(|f| f.saved)
        };
        let pc = if script.modern {
            self.modern.pending.take().unwrap_or_default()
        } else {
            0
        };
        script.fetch(pc)?;
        self.frames.push(Frame {
            script,
            pc,
            returns: vec![],
            saved,
        });
        Ok(())
    }
    fn load(&mut self, h: &mut dyn HostServices, name: String, call: bool) -> Result<()> {
        if let Some(script) = self.scripts.get(&name) {
            return self.enter(script.clone(), call);
        }
        let store = h.storage(self.id)?;
        let config = self.config.clone();
        let boot = self.frames.is_empty();
        let inventory_path = self.inventory_path.clone().filter(|_| boot);
        self.wait = Wait::Script(
            self.pool.spawn(move |cancel| {
                let read = |p: &str, size| {
                    let file = store.open_asset(&VfsPath::new(Mount::Asset, p)?)?;
                    crysirror_resource::io::read_all_checked(file.as_ref(), size, &|| {
                        cancel.check()
                    })
                };
                let bytes =
                    read(&format!("__kaguya/scr/{name}"), 8 << 20).with_context(|| name.clone())?;
                let tables = if boot && bytes.starts_with(b"[SCR-FILE]") {
                    let names = read(config.names.as_deref().context("name table")?, 16 << 20)?;
                    let text = read(config.text.as_deref().context("text table")?, 64 << 20)?;
                    Some(Tables::parse(
                        &names,
                        text,
                        bytes.get(10..12) == Some(b"DB"),
                    )?)
                } else {
                    None
                };
                let script = Arc::new(Script::parse(name, bytes)?);
                ensure!(
                    script.modern == config.canvas.is_some(),
                    "mismatched SCR version"
                );
                let files = if boot && script.modern {
                    Some((
                        modern::directory(&read(
                            config.params.as_deref().context("params")?,
                            32 << 20,
                        )?)?,
                        messages::Messages::parse(read(
                            config.messages.as_deref().context("message.dat")?,
                            64 << 20,
                        )?)?,
                        dialogue::Skin::read(store.as_ref(), config.canvas.context("SCR canvas")?)?,
                    ))
                } else {
                    None
                };
                let inventory = inventory_path
                    .map(|p| -> Result<_> { inventory::Catalog::parse(&read(&p, 253952)?) })
                    .transpose()?;
                Ok(Loaded {
                    inventory,
                    profile: if boot {
                        Some(saves::Profile::read(store.as_ref())?)
                    } else {
                        None
                    },
                    files,
                    script,
                    tables,
                })
            })?,
            call,
        );
        Ok(())
    }
    fn jump(&mut self, p: i32) -> Result<()> {
        let f = self.frames.last_mut().context("no script")?;
        f.script.fetch(p as usize)?;
        f.pc = p as usize;
        Ok(())
    }
    fn ret(&mut self) -> Result<()> {
        let frame = self.frames.pop().context("empty SCR stack")?;
        self.vars.local = *frame.saved.context("SCR return outside call")?;
        Ok(())
    }
    fn edit(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<()> {
        let Wait::Input(handle) = self.wait else {
            return Ok(());
        };
        if let Some(handle) = handle {
            let new = h.take_text_input_committed(self.id, handle)?;
            for c in new.chars().filter(|c| !c.is_control()) {
                let mut text = self.names[self.field].clone();
                text.push(c);
                let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(&text);
                if !bad && bytes.len() <= 6 {
                    self.names[self.field] = text
                }
            }
        }
        let key = input.buttons_pressed;
        if key & buttons::BACKSPACE != 0 {
            self.names[self.field].pop();
        }
        if key & (buttons::UP | buttons::DOWN | buttons::LEFT | buttons::RIGHT) != 0 {
            self.field ^= 1
        }
        self.stage.dirty = true;
        if key & (buttons::ENTER | buttons::MOUSE_LEFT) != 0
            && self.names.iter().all(|s| !s.is_empty())
        {
            if let Some(handle) = handle {
                h.release_text_input_session(self.id, handle)?
            }
            self.stage.edit = None;
            self.wait = Wait::Run;
        } else {
            self.stage.edit = Some(format!(
                "名前  {}{}  {}{}\nEnter  決定",
                self.names[0],
                if self.field == 0 { "_" } else { "" },
                self.names[1],
                if self.field == 1 { "_" } else { "" }
            ));
        }
        Ok(())
    }
    fn mount_animations(
        &mut self,
        h: &mut dyn HostServices,
        mounts: Vec<(String, crysirror_resource::ArchiveMount)>,
    ) -> Result<()> {
        for (point, mount) in mounts {
            if !self.modern.mounted.contains(&point) {
                h.mount_asset_provider(self.id, &point, Arc::new(mount))?;
                self.modern.mounted.insert(point);
            }
        }
        Ok(())
    }
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        for failure in self.audio.poll(h)? {
            bail!("audio: {failure:?}")
        }
        let next = VmYield::WaitUntil(h.now_ms().saturating_add(1));
        if self.stage.animate(h.now_ms()) {
            self.stage.publish(h, self.id)?;
        }
        match &mut self.wait {
            Wait::Halt => return Ok(VmYield::Halted),
            Wait::Scene(task) => {
                let Some(items) = task.try_take()? else {
                    return Ok(next);
                };
                self.mount_animations(h, items.mounts)?;
                self.stage
                    .scene(items.items, items.animations, h.now_ms(), items.shake)?;
                self.stage.publish(h, self.id)?;
                self.wait = Wait::Run;
            }
            Wait::SceneChoice => {
                let key = input.buttons_pressed;
                let hit = self.stage.scene_hit(input.pointer_x, input.pointer_y);
                if key
                    & (buttons::SPACE
                        | buttons::ENTER
                        | buttons::MOUSE_LEFT
                        | buttons::ESCAPE
                        | buttons::MOUSE_RIGHT)
                    == 0
                {
                    return Ok(if self.stage.animating() {
                        next
                    } else {
                        VmYield::WaitForInput
                    });
                }
                let result = if key & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
                    -1
                } else {
                    hit.unwrap_or(0)
                };
                self.modern.choose(result);
                self.wait = Wait::Run;
            }
            Wait::Message => {
                if let Some(y) = self.message_tick(h, input, next)? {
                    return Ok(y);
                }
            }
            Wait::Dialogue => {
                let key = input.buttons_pressed;
                if key & buttons::KEY_A != 0 {
                    self.modern.auto_mode = !self.modern.auto_mode;
                    self.modern.auto_at = h.now_ms().saturating_add(1000);
                }
                let advance = key & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0
                    || input.buttons_down & buttons::CTRL != 0;
                if advance {
                    self.modern.voices.clear();
                    self.audio.stop(h, modern::VOICE, 0.)?;
                } else {
                    let speaking = self.voice_tick(h)?;
                    if !self.modern.auto_mode || h.now_ms() < self.modern.auto_at || speaking {
                        return Ok(
                            if speaking || self.stage.animating() || self.modern.auto_mode {
                                next
                            } else {
                                VmYield::WaitForInput
                            },
                        );
                    }
                }
                self.wait = Wait::Run;
            }
            Wait::Choice(options, focus) => {
                let n = options.len();
                if input.buttons_pressed & buttons::UP != 0 {
                    *focus = (*focus + n - 1) % n
                }
                if input.buttons_pressed & buttons::DOWN != 0 {
                    *focus = (*focus + 1) % n
                }
                let hit = self.stage.choice_at(n, input.pointer_x, input.pointer_y)?;
                let click = input.buttons_pressed & buttons::MOUSE_LEFT != 0;
                if let Some(i) = hit
                    && (click
                        || input.pointer_y != self.previous.pointer_y
                        || input.pointer_x != self.previous.pointer_x)
                {
                    *focus = i
                }
                self.previous = input;
                if input.buttons_pressed & (buttons::ENTER | buttons::SPACE) != 0
                    || click && hit.is_some()
                {
                    self.modern.choose(*focus as i32);
                    self.stage.clear(-2)?;
                    self.wait = Wait::Run;
                } else {
                    self.stage.menu(options, *focus)?;
                    self.stage.publish(h, self.id)?;
                    return Ok(if self.stage.animating() {
                        next
                    } else {
                        VmYield::WaitForInput
                    });
                }
            }
            Wait::Boot => self.load(h, self.config.entry.clone(), false)?,
            Wait::Script(task, call) => {
                let Some(Loaded {
                    inventory,
                    profile,
                    files,
                    script,
                    tables,
                }) = task.try_take()?
                else {
                    return Ok(next);
                };
                if let Some(c) = inventory {
                    self.inventory.catalog = Some(c)
                }
                if let Some(p) = profile {
                    self.profile = p;
                }
                if let Some((files, messages, skin)) = files {
                    self.ui.skin = skin;
                    self.modern.set_profile(self.profile.persistent[0]);
                    self.modern.messages = messages;
                    self.modern.files = files.names;
                    self.modern.members = files.members;
                    self.modern.groups = files.groups
                }
                if tables.is_some() {
                    self.tables = tables
                }
                if self.scripts.len() >= 32 {
                    self.scripts.clear()
                }
                self.scripts.insert(script.name.clone(), script.clone());
                let call = *call;
                self.enter(script, call)?;
                self.wait = Wait::Run;
            }
            Wait::Image(task) => {
                let Some((name, path, pos, size)) = task.try_take()? else {
                    return Ok(next);
                };
                self.stage.load(name, path, pos, size)?;
                self.wait = Wait::Run;
            }
            Wait::Input(_) => {
                self.edit(h, input)?;
                self.stage.publish(h, self.id)?;
                return Ok(next);
            }
            Wait::Storage(job) => {
                let Some(item) = job.try_take()? else {
                    return Ok(next);
                };
                self.apply_storage(item)?;
                if matches!(self.wait, Wait::Confirm(_)) {
                    self.stage.publish(h, self.id)?;
                    return Ok(next);
                }
            }
            Wait::Confirm(dst) => {
                let ok = input.buttons_pressed & (buttons::ENTER | buttons::MOUSE_LEFT) != 0;
                if !ok && input.buttons_pressed & (buttons::ESCAPE | buttons::MOUSE_RIGHT) == 0 {
                    return Ok(VmYield::WaitForInput);
                }
                self.vars.set(*dst, ok.into());
                self.stage.edit = None;
                self.stage.dirty = true;
                self.stage.publish(h, self.id)?;
                self.wait = Wait::Run;
            }
            Wait::Animation(deadline) => {
                let skip = input.buttons_pressed
                    & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT)
                    != 0;
                if !skip && h.now_ms() < *deadline {
                    return Ok(next);
                }
                self.modern.wait_result(skip);
                self.wait = Wait::Run;
            }
            Wait::Tracks => {
                let skip = input.buttons_pressed
                    & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT)
                    != 0;
                let mut pending = false;
                for i in 0..self.modern.tracks {
                    let ch = 160 + i as u32;
                    if skip {
                        self.audio.stop(h, ch, 0.)?;
                    } else {
                        pending |= self.audio.is_pending(ch) || h.audio_playing(self.id, ch)?;
                    }
                }
                if pending {
                    return Ok(next);
                }
                self.modern.wait_result(skip);
                self.wait = Wait::Run;
            }
            Wait::Program(_) | Wait::Movie => {
                if self.program_input(h, input)? {
                    return Ok(next);
                }
            }
            Wait::Audio(channel) => {
                if input.buttons_pressed & (buttons::ENTER | buttons::MOUSE_LEFT | buttons::SPACE)
                    != 0
                {
                    self.audio.stop(h, *channel, 0.)?;
                    self.modern.wait_result(true);
                } else if self.audio.is_pending(*channel) || h.audio_playing(self.id, *channel)? {
                    return Ok(next);
                }
                self.wait = Wait::Run;
            }
            Wait::Delay(t) => {
                if *t > 0 {
                    if self.config.canvas.is_none() {
                        // Adv05 40D8A0 advances the same CRT random stream
                        // used by command 58 on every delay tick.
                        self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
                    }
                    *t -= 1;
                    return Ok(next);
                }
                self.wait = Wait::Run
            }
            Wait::Objects(task) => {
                if !task.poll(h, self.id, &mut self.stage)? {
                    return Ok(next);
                }
                self.wait = Wait::Run
            }
            Wait::Filter(job) => {
                if !job.ready(h, self.id, &self.pool, &mut self.stage)? {
                    return Ok(next);
                }
                let present = job.present();
                self.wait = Wait::Run;
                if present {
                    self.stage.publish(h, self.id)?;
                    self.previous = input;
                    return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
                }
            }
            Wait::Run => {}
        }
        for _ in 0..budget {
            if !matches!(self.wait, Wait::Run) {
                return Ok(next);
            }
            let f = self.frames.last_mut().context("empty script stack")?;
            let script = f.script.clone();
            self.fault_pc = f.pc;
            let (b, q) = script.fetch(f.pc)?;
            f.pc = q;
            self.steps += 1;
            let op = word(b, 0)?;
            let end = if script.modern {
                self.modern_step(h, input, op, b)
            } else {
                self.adv(h, input, op, b)
            }
            .with_context(|| format!("{} +{} opcode {op}", script.name, self.fault_pc))?;
            if end {
                self.stage.publish(h, self.id)?;
                self.previous = input;
                return Ok(if matches!(self.wait, Wait::Halt) {
                    VmYield::Halted
                } else {
                    VmYield::WaitUntil(h.now_ms().saturating_add(16))
                });
            }
        }
        Ok(VmYield::BudgetExhausted)
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "kaguya"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        // Detached captures need the presenter, which does not run in the boot poll.
        if matches!(self.wait, Wait::Filter(_)) {
            return false;
        }
        matches!(
            self.wait,
            Wait::Objects(_)
                | Wait::Storage(_)
                | Wait::Scene(_)
                | Wait::Image(_)
                | Wait::Script(..)
                | Wait::Boot
        ) || self.ui.busy()
            || (0..8).any(|i| self.audio.is_pending(i))
            || self.modern.pending_effects(&self.audio)
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .map_err(|e| Error::Io(format!("KaGuYa: {e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("KaGuYa snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("KaGuYa restore"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let f = self.frames.last();
        json!({"dialogue":self.ui.diagnostics(&self.modern),"script":f.map(|f|&f.script.name),"pc":f.map(|f|f.pc),"steps":self.steps,"depth":self.frames.len(),"input":matches!(self.wait,Wait::Input(_)),"text_offset":self.offset,"choices":match &self.wait{Wait::Choice(v,_)=>v.len(),_=>0},"focus":self.vars.get(401),"choice":self.vars.get(64)}).to_string().into_bytes()
    }
}
