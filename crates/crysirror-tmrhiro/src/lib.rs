// SPDX-License-Identifier: MPL-2.0
//! Native Tmr-Hiro line SRP interpreter. See README.md for the dispatch map.
#![forbid(unsafe_code)]
mod dialog;
mod effects;
mod global;
mod playlist;
mod script;
mod slots;
mod stage;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, PcmBus,
        PreparedAudioChannels, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use script::{Script, Vars, key, number, text};
use serde_json::json;
use stage::{
    Menu, Stage,
    gallery::{Action, Gallery},
    media::{Region, Sequence},
};
use std::sync::Arc;

#[derive(serde::Deserialize)]
pub struct Config {
    /// Directory holding the srp, grd, mus, vic, se and sse mounts.
    pub root: String,
    /// Initial entry inside the srp volume.
    pub entry: String,
    /// Profile name substitutions in alpha, beta and gamma order.
    #[serde(default)]
    pub default_names: [String; 3],
}
pub fn validate_start(b: &[u8]) -> Result<()> {
    let start = Script::parse("start".into(), b)?;
    ensure!(
        matches!(start.lines.first().map(Vec::as_slice),Some([0xa0, n @ ..]) if number(n,10).is_ok()),
        "expected line SRP with script identity"
    );
    Ok(())
}
pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("tmrhiro", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Tmr-Hiro expects native SRP");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        VfsPath::new(Mount::Asset, &config.root)?;
        VfsPath::new(Mount::Asset, &config.entry)?;
        Ok(Box::new(Player {
            id,
            stage: Stage::new(config.root),
            entry: config.entry,
            pool: TaskPool::new("tmrhiro", 1, 2)?,
            vars: Vars::default(),
            frames: vec![],
            wait: Wait::Boot,
            global: Default::default(),
            section: String::new(),
            script_id: 0,
            audio: PreparedAudioChannels::new(id),
            music: None,
            sequence: None,
            steps: 0,
            replays: Default::default(),
            played: Default::default(),
            window: Default::default(),
            messages: 0,
            unvoiced: 0,
            voice_error: None,
            voiced: 0,
            lock: false,
            skip: false,
            end_mode: false,
            end_allowed: false,
            levels: [10; 4],
            gains: [1.; 4],
            names: config.default_names.clone(),
            defaults: config.default_names,
        }))
    }
}
struct Frame {
    program: Arc<Script>,
    script_id: i32,
    pc: usize,
}
enum Wait {
    Boot,
    Global(Task<global::Global>),
    Closing(Task<()>),
    Loading(Task<Frame>),
    Run,
    NextTick,
    Key,
    History(usize),
    Audio(u32),
    Music(u64, Option<u64>),
    Movie(String),
    Capture(Region, crysirror_core::image_processing::ImageJob),
    Region(Region, u64),
    PrepareSequence(usize, Arc<dyn crysirror_core::service::ImageMetadata>),
    Sequence(u64, u64),
    Dialog(dialog::Dialog),
    Slots(slots::Picker),
    SlotIo(Task<slots::WaitResult>),
    Effect(effects::Effect, u64),
    Motion(effects::Motion, u64),
    Menu(Menu),
    Gallery(Box<Gallery>),
    Until(u64, bool, bool),
    Halt,
}
struct Player {
    id: ClientId,
    stage: Stage,
    entry: String,
    pool: TaskPool,
    vars: Vars,
    frames: Vec<Frame>,
    wait: Wait,
    global: global::Global,
    section: String,
    script_id: i32,
    audio: PreparedAudioChannels,
    music: Option<String>,
    sequence: Option<Sequence>,
    steps: u64,
    replays: std::collections::BTreeMap<usize, std::collections::VecDeque<String>>,
    played: std::collections::BTreeSet<String>,
    window: stage::message::Window,
    messages: u64,
    unvoiced: u64,
    voice_error: Option<String>,
    voiced: u64,
    lock: bool,
    skip: bool,
    end_mode: bool,
    end_allowed: bool,
    levels: [u8; 4],
    gains: [f32; 4],
    names: [String; 3],
    defaults: [String; 3],
}
impl Player {
    fn load(
        &mut self,
        h: &mut dyn HostServices,
        name: String,
        label: Option<Vec<u8>>,
        call: bool,
    ) -> Result<()> {
        let store = h.storage(self.id)?;
        let path = VfsPath::new(Mount::Asset, &format!("{}/srp/{name}", self.stage.root))?;
        ensure!(!call || self.frames.len() < 20, "SRP stack limit");
        if let Some(f) = self.frames.last_mut() {
            f.script_id = self.script_id;
        }
        self.wait = Wait::Loading(self.pool.spawn(move |cancel| {
            let reader = store.open_asset(&path)?;
            let bytes =
                crysirror_resource::io::read_all_checked(reader.as_ref(), 8 << 20, &|| {
                    cancel.check()
                })?;
            let program =
                Script::parse(name, &bytes).with_context(|| path.relative().to_owned())?;
            let pc = label.map_or(Ok(0), |l| program.target(&l))?;
            cancel.check()?;
            Ok(Frame {
                program: Arc::new(program),
                pc,
                script_id: 0,
            })
        })?);
        if !call {
            self.frames.pop();
        }
        self.vars.reset(false);
        Ok(())
    }
    fn jump(
        &mut self,
        h: &mut dyn HostServices,
        kind: u8,
        name: &[u8],
        call: bool,
        label: Option<&[u8]>,
    ) -> Result<()> {
        match kind {
            1 => {
                let f = self.frames.last().context("no frame")?;
                let pc = f.program.target(name)?;
                if call {
                    ensure!(self.frames.len() < 20, "SRP stack limit");
                    let program = f.program.clone();
                    self.frames.last_mut().unwrap().script_id = self.script_id;
                    self.frames.push(Frame {
                        program,
                        pc,
                        script_id: self.script_id,
                    });
                } else {
                    self.frames.last_mut().unwrap().pc = pc
                }
            }
            2 => self.load(h, key(name)?, label.map(|b| b.to_vec()), call)?,
            _ => bail!("unknown SRP destination {kind}"),
        }
        Ok(())
    }
    fn sound(
        &mut self,
        h: &mut dyn HostServices,
        volume: &str,
        name: &[u8],
        level: u8,
        fade: u8,
    ) -> Result<()> {
        let name = key(name)?;
        let (channel, bus) = match volume {
            "mus" => (0, PcmBus::Music),
            "vic" => (1, PcmBus::Voice),
            "se" => (2, PcmBus::Sfx),
            _ => (3, PcmBus::Sfx),
        };
        let volume = if volume == "me" { "se" } else { volume };
        if channel == 0 && self.music.as_ref() == Some(&name) {
            return Ok(());
        }
        let db = *[-0., -30., -20., -15., -10., -8., -6., -4., -2., 0.]
            .get(level as usize)
            .context("audio volume")?;
        let path = VfsPath::new(
            Mount::Asset,
            &format!("{}/{volume}/{name}", self.stage.root),
        )?;
        // 413280 / 41C1F0: a voice cue may name an unvoiced speaker.
        // A missing cue does not suppress the dialogue or skip its input wait.
        if channel == 1 && !h.storage(self.id)?.exists(&path) {
            self.audio.stop(h, 1, 0.)?;
            self.unvoiced += 1;
            return Ok(());
        }
        let index = channel as usize;
        self.gains[index] = 10f32.powf(db / 20.);
        let prepared = self.audio.begin(
            h,
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    looping: channel == 0,
                    gain: self.gains[index] * f32::from(self.levels[index]) / 10.,
                    fade_ms: fade as f32 * 100.,
                    bus,
                    ..Default::default()
                },
            },
        );
        if let Err(error) = prepared {
            if channel != 1 {
                return Err(error.into());
            }
            self.audio.stop(h, 1, 0.)?;
            self.voice_error = Some(format!("{name}: {error}"));
            return Ok(());
        }
        if channel == 1 {
            self.voiced += 1;
        }
        if channel == 0 {
            self.music = Some(name)
        }
        Ok(())
    }
    fn dispatch(&mut self, h: &mut dyn HostServices, op: u8, b: &[u8]) -> Result<()> {
        let arg = |i: usize| b.get(i).copied().context("short operand");
        let bias = |i| arg(i)?.checked_sub(20).context("invalid audio parameter");
        match op {
            0x14..=0x1b => {
                let mut fields = b.split(|&v| v == b',');
                let mut cue = vec![];
                if op & 1 != 0 {
                    let voice = fields.next().context("voice")?;
                    if !voice.is_empty() {
                        self.sound(h, "vic", voice, 0, 0)?;
                        cue.extend_from_slice(voice);
                    }
                }
                let speaker = if op >= 0x16 {
                    text(fields.next().context("speaker")?)?
                } else {
                    String::new()
                };
                let msg = text(fields.next().context("text")?)?;
                self.show_message(
                    h,
                    stage::message::Message::new(
                        op,
                        dialog::substitute(&speaker, &self.names),
                        &dialog::substitute(&msg, &self.names),
                        cue,
                        if self.window.page.is_some() { 16 } else { 4 },
                    ),
                )?;
                self.messages += 1;
            }
            0x1e | 0x1f => {
                let (kind, n) = (arg(0)?, arg(1)?);
                ensure!(matches!(n, 1 | 2), "jump arity");
                let mut args = b[2..].split(|&x| x == b',');
                self.jump(
                    h,
                    kind,
                    args.next().unwrap(),
                    op == 0x1f,
                    if n == 2 {
                        Some(args.next().context("jump label")?)
                    } else {
                        None
                    },
                )?;
            }
            0x20 => {
                self.frames.pop();
                if let Some(f) = self.frames.last() {
                    self.script_id = f.script_id;
                    let depth = self.frames.len();
                    if let Some(queue) = self.replays.get_mut(&depth)
                        && let Some(name) = queue.pop_front()
                    {
                        if queue.is_empty() {
                            self.replays.remove(&depth);
                        }
                        self.load(h, name, None, true)?;
                    }
                } else {
                    self.wait = Wait::Halt;
                }
            }
            0x21 => {} // Label metadata indexed when parsing.
            0x22 => {
                if let Some((kind, dest)) = self.vars.branch(b)? {
                    self.jump(h, kind, dest, false, None)?
                }
            }
            0x23..=0x26 => {
                let mut menu = Menu::parse(op, b)?;
                if op != 0x23 {
                    menu.apply_flags(&self.vars)?;
                }
                if op == 0x26 {
                    menu.measure_atlas(h, self.id, &self.stage.root)?;
                }
                self.skip = false;
                self.stage.menu(&menu)?;
                self.wait = Wait::Menu(menu)
            }
            0x2a => {
                let mut menu = Menu::buttons(b, &self.vars)?;
                menu.measure_atlas(h, self.id, &self.stage.root)?;
                self.skip = false;
                self.stage.menu(&menu)?;
                self.wait = Wait::Menu(menu);
            }
            0x29 | 0x2b | 0xd4 => {
                script::reserved(op, b)?;
                self.wait = Wait::NextTick;
            }
            0x27 | 0x28 => self.vars.enable_map(),
            // 410EF0 returns false when the parent table count has expired.
            // Active rows are decoded by Menu::panel or Gallery::scenes.
            0x31 | 0xca => self.wait = Wait::NextTick,
            0x2d | 0x2e => {
                let f = self.frames.last_mut().context("missing panel frame")?;
                let (menu, consumed) = Menu::panel(op, b, &f.program.lines[f.pc..], &self.vars)?;
                f.pc += consumed;
                self.steps += consumed as u64;
                self.stage.menu(&menu)?;
                self.wait = Wait::Menu(menu);
            }
            0x3a..=0x3f | 0x48..=0x4c => {
                let motion = effects::Motion::parse(op, b)?;
                self.stage.move_plane(&motion, 0);
                if motion.duration > 0 {
                    self.wait = Wait::Motion(motion, h.now_ms());
                }
            }
            0x32..=0x39 | 0x46 | 0x47 | 0x50 | 0x51 | 0x55 => {
                let transition = if op == 0x55 && b.starts_with(b"002") {
                    self.stage.variant(b, &self.vars)?
                } else {
                    self.stage.picture(op, b)?
                };
                if let Some(ms) = transition {
                    self.wait = Wait::Until(h.now_ms().saturating_add(ms), true, true);
                }
            }
            0x59 => self.wait = Wait::Capture(Region::parse(b)?, self.stage.capture(h, self.id)?),
            0x5a => self.movie(h, b)?,
            0x61 => {
                self.sequence = Some(Sequence::parse(b)?);
                self.wait = Wait::PrepareSequence(0, h.image_metadata(self.id)?);
            }
            0x62 => {
                ensure!(b.len() == 3, "animation interval");
                let interval = u64::try_from(number(b, 16)?)?.max(1);
                if let Some(seq) = &self.sequence {
                    seq.show(&mut self.stage, 0, interval);
                    self.wait = Wait::Sequence(h.now_ms(), interval);
                } else {
                    self.wait = Wait::NextTick;
                }
            }
            0x63 => {
                self.sequence = None;
                self.wait = Wait::NextTick;
            }
            0x5b | 0x5c => {
                let now = h.now_ms();
                let effect = effects::Effect::parse(op, b, now)?;
                self.stage.set_effect(effect.sample(0));
                self.wait = Wait::Effect(effect, now);
            }
            0x64 => self.sound(
                h,
                "mus",
                b.get(2..).context("music name")?,
                bias(0)?,
                bias(1)?,
            )?,
            0x65 | 0x66 => {
                let ms = if op == 0x65 {
                    bias(0)? as f32 * 100.
                } else {
                    0.
                };
                self.audio.stop(h, 0, ms)?;
                self.music = None;
            }
            0x69 | 0x6a | 0x6e | 0x73 | 0x74 => {
                let fade = matches!(op, 0x6a | 0x74);
                let vol = match op {
                    0x6e => "vic",
                    0x73 | 0x74 => "me",
                    _ => "se",
                };
                let level = bias(0)?;
                let ms = if fade { bias(1)? } else { 0 };
                self.sound(h, vol, &b[1 + usize::from(fade)..], level, ms)?;
            }
            0x6b | 0x6f | 0x76 => self.audio.stop(
                h,
                match op {
                    0x6b => 2,
                    0x6f => 1,
                    _ => 3,
                },
                0.,
            )?,
            0x78 => {
                for i in 0..4 {
                    self.audio.stop(h, i, 0.)?;
                }
                self.music = None;
            }
            0x98 => self.wait = Wait::Music(u64::try_from(number(b, 16)?)?, None),
            0x99..=0x9b => self.wait = Wait::Audio([2, 3, 1][(op - 0x99) as usize]),
            0x9c => self.wait = Wait::Key,
            0x82 => self.vars.assign(b)?,
            0x83 => self.vars.reset(true),
            0x8c | 0x8f => {
                ensure!(matches!(b, [1] | [2]), "skip selector");
                if op == 0x8c {
                    self.end_mode = b[0] == 2;
                    if !self.end_mode {
                        self.end_allowed = false;
                    }
                } else {
                    self.skip = b[0] == 2;
                }
            }
            0x91 => {
                self.end_mode = true;
                self.end_allowed = self.vars.read(b)? != 0;
            }
            0x8d => {
                ensure!(matches!(b, [1] | [2]), "message window selector");
                self.stage.remove_ui();
                self.window.page = (b[0] == 2).then(stage::message::Page::default);
                if b[0] == 1 {
                    self.stage.image(64, "sys_textwindow", [0, 390, 800, 210]);
                }
            }
            0x90 => {
                if let Some(page) = &mut self.window.page {
                    *page = Default::default();
                }
                self.stage.remove_ui();
                self.wait = Wait::NextTick;
            }
            0x8e => {
                ensure!(matches!(b, [1] | [2]), "input mode");
                self.lock = b[0] == 2;
            }
            0x96 | 0x97 => {
                let ms = u64::try_from(number(b, 16)?)?;
                self.wait = Wait::Until(h.now_ms().saturating_add(ms), op == 0x96, false);
            }
            0x9d => self.vars.conditional_assign(b)?,
            0xc8 | 0xc9 => {
                let mut page = if op == 0xc8 {
                    Gallery::pictures(b, &self.stage.seen, &self.played)?
                } else {
                    let f = self.frames.last_mut().context("missing gallery frame")?;
                    let (page, n) = Gallery::scenes(b, &f.program.lines[f.pc..], &self.played)?;
                    f.pc += n;
                    self.steps += n as u64;
                    page
                };
                page.tracks(&self.global.lists);
                self.stage.gallery(&page)?;
                self.wait = Wait::Gallery(Box::new(page));
            }
            0xd3 | 0xd5 => {
                self.vars
                    .choose_global(op, b, h.now_ms().wrapping_add(self.steps))?;
                if op == 0xd5 {
                    self.wait = Wait::NextTick;
                }
            }
            0xd2 => {
                let max = u64::try_from(number(b, 10)?)?;
                ensure!(max > 0, "random bound zero");
                let entropy = h
                    .now_ms()
                    .wrapping_add(self.steps)
                    .wrapping_mul(0x9e3779b97f4a7c15);
                self.vars
                    .assign(format!("\x01\x02$glo000 {}", (entropy >> 32) % max).as_bytes())?;
            }
            0xa0 => self.script_id = number(b, 10)?,
            0xa1 => self.section = dialog::substitute(&text(b)?, &self.names),
            0xa3 | 0xa6 | 0xaa => self.open_dialog(h, op, b)?,
            0xa4 | 0xa5 => self.open_picker(op == 0xa4, false),
            _ => bail!("unsupported Tmr-Hiro opcode {op:#04x}"),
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
            ensure!(
                failure.channel == 1,
                "audio preparation failed: {failure:?}"
            );
            self.audio.stop(h, 1, 0.)?;
            self.voice_error = Some(format!("{failure:?}"));
        }
        let toolbar = matches!(self.wait, Wait::Key)
            && self.stage.message_visible()
            && !self.window.history.is_empty()
            && self.message_input(h, input)?;
        let confirm = !toolbar
            && input.buttons_pressed & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT) != 0;
        if self.skip && confirm {
            self.skip = false;
        }
        if self.end_mode
            && self.end_allowed
            && confirm
            && matches!(
                self.wait,
                Wait::Until(..) | Wait::Key | Wait::Effect(..) | Wait::Motion(..)
            )
        {
            // 419050: END is preferred over its lowercase fallback.
            let f = self.frames.last_mut().context("no ending frame")?;
            f.pc = f
                .program
                .target(b"END")
                .or_else(|_| f.program.target(b"end"))?;
            self.end_mode = false;
            self.end_allowed = false;
            if let Wait::Until(_, _, true) = self.wait {
                self.stage.finish();
            }
            self.stage.set_effect(None);
            self.stage.remove_ui();
            self.wait = Wait::Run;
        }
        if !toolbar {
            match &mut self.wait {
                Wait::NextTick => self.wait = Wait::Run,
                Wait::Boot => self.start_global(h)?,
                Wait::Global(task) => {
                    if let Some(global) = task.try_take()? {
                        self.apply_global(global)?;
                        self.load(h, self.entry.clone(), None, false)?;
                    }
                }
                Wait::Closing(task) => {
                    if task.try_take()?.is_some() {
                        self.wait = Wait::Halt;
                    }
                }
                Wait::Loading(task) => {
                    if let Some(frame) = task.try_take()? {
                        if self.played.len() < 2048 {
                            self.played.insert(frame.program.name.clone());
                        }
                        self.frames.push(frame);
                        self.wait = Wait::Run
                    }
                }
                Wait::Until(end, skip, transition)
                    if h.now_ms() >= *end || self.skip || *skip && confirm && !self.lock =>
                {
                    if *transition {
                        self.stage.finish();
                    }
                    self.wait = Wait::Run;
                }
                Wait::Capture(region, job) => {
                    if self.stage.poll_capture(h, self.id, job)? {
                        let path = self.stage.captured.clone().context("capture missing")?;
                        region.show(&mut self.stage, &path, 0);
                        self.wait = Wait::Region(region.clone(), h.now_ms());
                    }
                }
                Wait::Region(region, start) => {
                    let ms = if self.skip || confirm && !self.lock {
                        region.duration
                    } else {
                        h.now_ms().saturating_sub(*start)
                    };
                    let path = self
                        .stage
                        .captured
                        .clone()
                        .context("lost captured region")?;
                    region.show(&mut self.stage, &path, ms);
                    if ms >= region.duration {
                        self.wait = Wait::Run;
                    }
                }
                Wait::PrepareSequence(index, metadata) => {
                    let seq = self.sequence.as_mut().context("animation preparation")?;
                    let store = h.storage(self.id)?;
                    // Keep preparation bounded per tick and let the shared image worker
                    // finish each decode before starting the animation clock.
                    for _ in 0..16 {
                        let Some(name) = seq.frames.get_mut(*index) else {
                            break;
                        };
                        let path =
                            VfsPath::new(Mount::Asset, &format!("{}/grd/{name}", self.stage.root))?;
                        if !store.exists(&path) {
                            // 425920 advances both plane offsets even for an absent frame.
                            name.clear();
                        } else {
                            if !metadata.prepare_metadata(path.relative())? {
                                break;
                            }
                            ensure!(
                                metadata.size(path.relative())? == seq.size.map(|n| n as u32),
                                "animation frame size mismatch: {name}"
                            );
                        }
                        *index += 1;
                    }
                    if *index == seq.frames.len() {
                        ensure!(seq.frames.iter().any(|s| !s.is_empty()), "empty animation");
                        self.wait = Wait::Run;
                    }
                }
                Wait::Sequence(start, interval) => {
                    let ms = if self.skip || confirm && !self.lock {
                        u64::MAX
                    } else {
                        h.now_ms().saturating_sub(*start)
                    };
                    if self.sequence.as_ref().context("lost sequence")?.show(
                        &mut self.stage,
                        ms,
                        *interval,
                    ) {
                        self.wait = Wait::Run;
                    }
                }
                Wait::Movie(_) => self.poll_movie(
                    h,
                    !self.lock
                        && (confirm
                            || input.buttons_pressed & (buttons::MOUSE_RIGHT | buttons::ESCAPE)
                                != 0),
                )?,
                Wait::Music(target, previous) if !self.audio.is_pending(0) => {
                    // 428539 increments the music clock in 100 ms blocks. 40F240
                    // resets the counter on loop, even after the initial pass.
                    if self.skip
                        || self.music.is_none()
                        || h.audio_info(self.id, 0)?.is_none_or(|a| {
                            let wrapped = previous
                                .replace(a.position_frames)
                                .is_some_and(|p| p > a.position_frames);
                            !a.source_playing
                                || wrapped
                                || a.position_frames.saturating_mul(10)
                                    >= target
                                        .div_ceil(100)
                                        .saturating_mul(u64::from(a.source_rate))
                        })
                    {
                        self.wait = Wait::Run;
                    }
                }
                Wait::Motion(m, start) => {
                    let ms = if self.skip || confirm && !self.lock {
                        m.duration
                    } else {
                        h.now_ms().saturating_sub(*start)
                    };
                    self.stage.move_plane(m, ms);
                    if ms >= m.duration {
                        self.wait = Wait::Run;
                    }
                }
                Wait::Effect(effect, start) => {
                    let sample = if confirm || self.skip {
                        None
                    } else {
                        effect.sample(h.now_ms().saturating_sub(*start))
                    };
                    self.stage.set_effect(sample);
                    if sample.is_none() {
                        self.wait = Wait::Run
                    }
                }
                Wait::Audio(ch)
                    if !self.audio.is_pending(*ch) && !h.audio_playing(self.id, *ch)? =>
                {
                    self.audio.finished(*ch);
                    self.wait = Wait::Run;
                }
                Wait::Dialog(_) => self.dialog_input(h, input)?,
                Wait::Slots(_) => self.pick(h, input)?,
                Wait::SlotIo(task) => {
                    if let Some(result) = task.try_take()? {
                        self.slot_ready(h, result)?;
                    }
                }
                Wait::History(index) => {
                    let i = *index;
                    self.history_input(h, input, i)?;
                }
                Wait::Key
                    if !self.lock && input.buttons_pressed & (buttons::F5 | buttons::F9) != 0 =>
                {
                    self.open_picker(input.buttons_pressed & buttons::F5 != 0, true);
                }
                Wait::Key if confirm || self.skip => {
                    self.stage.remove_ui();
                    self.wait = Wait::Run
                }
                Wait::Gallery(page) => {
                    if let Some(action) = page.input(input, &mut self.global.lists, h.now_ms()) {
                        if matches!(action, Action::Music(_)) {
                            self.stage.gallery(page)?;
                        } else {
                            self.stage.remove_ui();
                            self.wait = Wait::Run;
                        }
                        match action {
                            Action::Music(name) => self.sound(h, "mus", &name, 0, 0)?,
                            Action::Scene(name) => {
                                // 419CF0 / 40DDE0: return to C8, not the row after it.
                                let caller =
                                    self.frames.last_mut().context("missing gallery caller")?;
                                caller.pc =
                                    caller.pc.checked_sub(1).context("invalid gallery pc")?;
                                self.load(h, name, None, true)?;
                            }
                            Action::Label(dest) => self.jump(h, 1, &dest, false, None)?,
                            Action::Replay(name) => self.load(h, name, None, true)?,
                            Action::PlayList => {
                                let mut queue: std::collections::VecDeque<_> = self
                                    .global
                                    .lists
                                    .current()
                                    .iter()
                                    .filter(|(_, name)| self.played.contains(name))
                                    .map(|(_, name)| name.clone())
                                    .collect();
                                let first =
                                    queue.pop_front().context("no visited scenes in playlist")?;
                                if !queue.is_empty() {
                                    self.replays.insert(self.frames.len(), queue);
                                }
                                self.load(h, first, None, true)?;
                            }
                        }
                    } else {
                        self.stage.gallery(page)?;
                    }
                }
                Wait::Menu(m) => {
                    if let Some(dest) = m.input(input) {
                        m.consume_flag(&mut self.vars);
                        self.stage.remove_ui();
                        self.wait = Wait::Run;
                        self.jump(h, 1, &dest, false, None)?;
                    } else {
                        self.stage.menu(m)?;
                    }
                }
                _ => (),
            }
        }
        for _ in 0..budget {
            if !matches!(self.wait, Wait::Run) {
                break;
            }
            let f = self.frames.last_mut().context("missing SRP frame")?;
            let pc = f.pc;
            let row = f
                .program
                .lines
                .get(pc)
                .context("SRP exhausted without return")?
                .clone();
            f.pc += 1;
            if self.global.tick_line(self.script_id, pc) {
                self.skip = false;
            }
            self.steps += 1;
            if let Some((&op, b)) = row.split_first() {
                self.dispatch(h, op, b)
                    .with_context(|| format!("line {pc} opcode {op:#04x}"))?;
            }
        }
        self.stage.publish(h, self.id)?;
        if !matches!(self.wait, Wait::Region(..) | Wait::Capture(..)) {
            self.stage
                .retire_capture(h, self.id, matches!(self.wait, Wait::Halt))?;
        }
        Ok(match &self.wait {
            Wait::Key if self.skip => VmYield::BudgetExhausted,
            Wait::Key
                if self.stage.message_visible() && (self.window.indicator || self.window.auto) =>
            {
                VmYield::WaitUntil(h.now_ms().saturating_add(80))
            }
            Wait::History(_) => VmYield::WaitForInput,
            Wait::Gallery(_) | Wait::Dialog(_) | Wait::Slots(_) | Wait::Key | Wait::Menu(_) => {
                VmYield::WaitForInput
            }
            Wait::Until(end, ..) if !self.skip => VmYield::WaitUntil(*end),
            Wait::Halt => {
                self.audio.shutdown(h)?;
                VmYield::Halted
            }
            _ => VmYield::BudgetExhausted,
        })
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "tmrhiro"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        matches!(
            self.wait,
            Wait::Capture(..)
                | Wait::PrepareSequence(..)
                | Wait::Boot
                | Wait::Global(_)
                | Wait::Closing(_)
                | Wait::Loading(_)
                | Wait::SlotIo(_)
        ) || (0..4).any(|i| self.audio.is_pending(i))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget).map_err(|e| {
            let _ = self.audio.shutdown(h);
            let _ = self.stage.retire_capture(h, self.id, true);
            if matches!(self.wait, Wait::Movie(_)) {
                let _ = h.media_request(
                    self.id,
                    crysirror_core::service::MediaRequest::Remove { id: 1 },
                );
            }
            Error::Io(format!(
                "Tmr-Hiro {}: {e:#}",
                self.frames
                    .last()
                    .map_or(self.entry.as_str(), |f| f.program.name.as_str())
            ))
        })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Tmr-Hiro snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Tmr-Hiro restore"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let f = self.frames.last();
        json!({
            "script": f.map(|f|&f.program.name),
            "script_id": self.script_id,
            "pc": f.map(|f|f.pc),
            "depth": self.frames.len(),
            "steps": self.steps,
            "messages": self.messages,
            "choices": match &self.wait{Wait::Menu(m)=>m.len(),Wait::Gallery(g)=>g.len(),_=>0},
            "key": matches!(self.wait,Wait::Key),
            "history":matches!(self.wait,Wait::History(_)),
            "auto":self.window.auto,
            "dialog": matches!(self.wait,Wait::Dialog(_)),
            "slot_menu": matches!(self.wait,Wait::Slots(_)),
            "playlist":self.global.lists.selected+1,
            "playlist_entries":self.global.lists.current().len(),
            "movie":matches!(self.wait,Wait::Movie(_)),
            "sequence":matches!(self.wait,Wait::Sequence(..)),
            "music_wait":matches!(self.wait,Wait::Music(..)),
            "region":self.stage.captured.is_some(),
            "voice_error": self.voice_error,
            "voice_requests": self.voiced,
            "absent_voices": self.unvoiced,
            "music": self.music.is_some(),
            "halted": matches!(self.wait,Wait::Halt)
        })
        .to_string()
        .into_bytes()
    }
}

#[cfg(test)]
mod tests;
