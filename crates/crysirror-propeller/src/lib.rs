// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
mod commands;
mod message;
mod msc;
mod options;
mod save;
mod stage;
mod transition;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{HostServices, InputFrame, PreparedAudioChannels, buttons},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use msc::Script;
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
type Map<T> = BTreeMap<String, T>;
type Scripts = Map<Arc<Script>>;
type Args = [i32; 8];

/// Validate the first command and the two MSC label tables.
pub fn startup_locale(bytes: &[u8]) -> Result<&'static str> {
    Ok(startup_profile(bytes)?.0)
}
/// Detect a compact or standard startup stream by the native title instruction.
pub fn startup_profile(bytes: &[u8]) -> Result<(&'static str, bool)> {
    let read = |short| -> Result<_> {
        let script = Script::read("system.msc".into(), bytes.to_vec(), short)?;
        let op = script.op(0)?;
        ensure!(
            (op.group, op.id) == (1, 0) && !op.strings[0].is_empty(),
            "bad startup"
        );
        Ok(script)
    };
    let script = read(false)
        .or_else(|_| read(true))
        .context("expected Stuff MSC startup stream")?;
    let op = script.op(0)?;
    ensure!((op.group, op.id) == (1, 0), "expected Stuff window title");
    let title = &op.strings[0];
    let sj = encoding_rs::SHIFT_JIS.decode(title).0;
    let chinese = encoding_rs::GBK
        .decode_without_bom_handling_and_without_replacement(title)
        .is_some()
        && (sj.contains('\u{fffd}')
            || sj
                .chars()
                .filter(|ch| matches!(ch, '\u{ff61}'..='\u{ff9f}'))
                .count()
                >= 5);
    Ok((if chinese { "zh-CN" } else { "ja-JP" }, script.short))
}

/// The widescreen interpreter adds eight mixer instructions to the opening.
pub fn wide_opening(data: &[u8]) -> bool {
    Script::parse("opening".into(), data.to_vec())
        .and_then(|s| s.op(0))
        .is_ok_and(|o| o.group == 6 && o.id >= 15)
}

/// Paths are relative to the client's mounted asset root.
#[derive(serde::Deserialize)]
pub struct Config {
    /// Case-folded Stuff paths mapped to actual MPK entry names.
    pub assets: BTreeMap<String, String>,
    /// Text locale for the MSC string pool and host font selection.
    pub locale: String,
    #[serde(default)]
    pub wide: bool,
    #[serde(default)]
    pub compact: bool,
}
pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("propeller", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Stuff expects native MSC");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        let gbk = config.locale == "zh-CN";
        let (wide, compact) = (config.wide, config.compact);
        Ok(Box::new(Player {
            id,
            config,
            pool: TaskPool::new("stuff", 2, 8)?,
            boot: None,
            saving: None,
            vm: Vm {
                gbk,
                stage: {
                    let mut stage = stage::Stage::default();
                    stage.wide = wide;
                    stage.compact = compact;
                    stage.gbk = gbk;
                    stage
                },
                ..Default::default()
            },
            audio: PreparedAudioChannels::new(id),
            last: None,
            queued: None,
            images: None,
        }))
    }
}
struct Player {
    id: ClientId,
    config: Config,
    pool: TaskPool,
    boot: Option<Task<(Scripts, Vec<u8>)>>,
    saving: Option<Task<save::Answer>>,
    vm: Vm,
    audio: PreparedAudioChannels,
    last: Option<u64>,
    queued: Option<InputFrame>,
    images: Option<Task<Vec<stage::Decoded>>>,
}
#[derive(Clone)]
struct Frame {
    script: Arc<Script>,
    pc: usize,
    stack: Vec<usize>,
    inline: bool,
}
impl Frame {
    fn label(&self, label: i32) -> Result<Self> {
        Ok(Self {
            script: self.script.clone(),
            pc: *self
                .script
                .local
                .get(&label)
                .with_context(|| format!("missing label {label}"))?,
            stack: vec![],
            inline: false,
        })
    }
    fn branch(&mut self, mode: i32, label: i32) -> Result<()> {
        match mode {
            0 | 1 => {
                if mode == 1 {
                    ensure!(self.stack.len() < 8, "MSC return stack overflow");
                    self.stack.push(self.pc)
                }
                self.pc = self.label(label)?.pc;
            }
            2 => self.pc = self.stack.pop().context("MSC return stack underflow")?,
            _ => bail!("invalid branch mode {mode}"),
        }
        Ok(())
    }
}
#[derive(Default, Clone, Copy, Debug)]
enum Wait {
    #[default]
    Run,
    Time(u64, bool),
    Animation(i32),
    Message,
    Input,
    Audio(u32),
    Movie,
    Panel,
    Quit,
}
#[derive(Default)]
struct Vm {
    save: save::Saves,
    dialog: bool,
    options: Option<options::Options>,
    controls: [Option<bool>; 2],
    active_track: Option<std::collections::BTreeSet<i32>>,
    scripts: Scripts,
    frames: Vec<Frame>,
    routes: BTreeMap<i32, String>,
    exports: BTreeMap<i32, Frame>,
    handlers: BTreeMap<(i32, i32), Frame>,
    vars: BTreeMap<(u8, i32), i32>,
    settings: BTreeMap<(i32, i32), i32>,
    state: i32,
    layer: i32,
    seed: u32,
    wait: Wait,
    stage: stage::Stage,
    clock: u64,
    steps: u64,
    scenario: String,
    flags: bool,
    volumes: Map<String>,
    preview_color: i32,
    force_present: bool,
    last_present: Option<u64>,
    read_ahead: bool,
    gbk: bool,
    hover: Option<i32>,
    focus: Option<i32>,
    auto: bool,
    skip: bool,
    hidden: bool,
    held_skip: bool,
    cut_voice: bool,
    lines: u64,
    history: Vec<(String, String, Option<String>)>,
    parts: std::collections::VecDeque<message::Part>,
    history_scroll: usize,
    previous_screen: Option<Screen>,
    pending_voices: std::collections::VecDeque<String>,
    story_voice: Option<String>,
    slot_layout: BTreeMap<(i32, i32), Args>,
    page: i32,
    voices: Map<String>,
    audio_paths: BTreeMap<u32, String>,
    gains: BTreeMap<u32, f32>,
    loops: BTreeMap<u32, bool>,
    bands: BTreeMap<u8, Args>,
    strings: BTreeMap<(u8, i32), Vec<String>>,
    buttons: BTreeMap<(u8, i32), i32>,
    callbacks: BTreeMap<(u8, i32), Frame>,
    tracks: BTreeMap<i32, Track>,
    suspended: Vec<(usize, Wait)>,
    cues: Vec<(i32, Frame)>,
}
struct Track {
    frame: Frame,
    wait: Wait,
    label: i32,
    flags: [i32; 2],
    blocked: std::collections::BTreeSet<i32>,
}
struct Screen {
    mode: i32,
    wait: Wait,
    frames: Vec<Frame>,
    sprites: BTreeMap<i32, stage::Sprite>,
    handlers: BTreeMap<(i32, i32), Frame>,
    text: String,
    ruby: Vec<message::Ruby>,
    speaker: String,
    tracks: BTreeMap<i32, Track>,
}
fn key(s: &str) -> String {
    s.replace('\\', "/").to_ascii_lowercase()
}
impl Vm {
    // 458030 registers a logical directory against an installed MPK. Resolve
    // once, never chain names or turn a script argument into a host path.
    fn mount_volume(&mut self, assets: &Map<String>, alias: &str, file: &str) {
        let alias = key(alias).trim_end_matches('/').to_owned();
        let file = key(file);
        let file = file.strip_prefix("./").unwrap_or(&file);
        let Some(stem) = file.strip_suffix(".mpk") else {
            self.flags = true;
            return;
        };
        if self.volumes.contains_key(&alias) && !self.save.compact {
            return;
        }
        let prefix = format!("{stem}/");
        if [alias.as_str(), stem]
            .iter()
            .any(|s| matches!(*s, "" | "." | "..") || s.contains(['/', ':']))
            || !assets
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(name, _)| name.starts_with(&prefix))
        {
            self.flags = true;
            return;
        }
        self.volumes.entry(alias).or_insert_with(|| stem.to_owned());
    }
    fn asset_key(&self, path: &str) -> String {
        let path = key(path);
        if let Some((volume, rest)) = path.split_once('/')
            && let Some(stem) = self.volumes.get(volume)
        {
            return format!("{stem}/{rest}");
        }
        path
    }
    // 413F50 + 414080: a late 60 Hz frame may skip presentation, never
    // script execution. Rebase after one dropped frame to avoid starvation.
    fn present_frame(&mut self, elapsed: u64) -> bool {
        if !self.force_present
            && elapsed > 2 * 1000 / 60
            && self
                .last_present
                .is_some_and(|last| self.clock.saturating_sub(last) == elapsed)
            && matches!(self.wait, Wait::Time(..) | Wait::Animation(_))
            && self.stage.transition.is_none()
        {
            return false;
        }
        self.last_present = Some(self.clock);
        true
    }
    fn dispatch(
        &mut self,
        input: InputFrame,
        config: &Config,
        audio: &mut PreparedAudioChannels,
        h: &mut dyn HostServices,
        id: ClientId,
    ) -> Result<()> {
        let main_scenario = self.state == 2
            && self.frames.len() == 1
            && self.active_track.is_none()
            && self.suspended.is_empty();
        let frame = self.frames.last_mut().context("MSC frame")?;
        let pc = frame.pc;
        let op = frame
            .script
            .op(pc)
            .with_context(|| format!("{} PC {pc}", frame.script.name))?;
        self.steps += 1;
        // 40E620 case 6 leaves the main scenario PC on the stop instruction.
        // Keep the frame for saves and button callbacks at a choice. Only the
        // nested script and background track variants return to their caller.
        if main_scenario && (op.group, op.id) == (0, 6) {
            self.wait = Wait::Input;
            return Ok(());
        }
        let script = frame.script.clone();
        frame.pc = op.next;
        if (op.group, op.id) == (0, 4) && frame.inline && frame.stack.is_empty() {
            self.frames.pop();
            return Ok(());
        }
        self.execute(op, input, config, audio, h, id)
            .with_context(|| format!("{} PC {pc}", script.name))
    }
    fn enter(&mut self, name: &str) -> Result<()> {
        let script = self
            .scripts
            .get(&self.asset_key(name))
            .with_context(|| format!("missing MSC {name}"))?
            .clone();
        ensure!(self.frames.len() < 24, "recursive MSC script load");
        for (&label, &pc) in &script.exported {
            self.exports.insert(
                label,
                Frame {
                    script: script.clone(),
                    pc,
                    stack: vec![],
                    inline: false,
                },
            );
        }
        self.frames.push(Frame {
            script,
            pc: 0,
            stack: vec![],
            inline: false,
        });
        Ok(())
    }
    fn arg(&mut self, (t, v): (u8, i32), input: InputFrame) -> Result<i32> {
        // 412A40 has only the immediate, two variable banks, random and layer selectors.
        ensure!(
            !self.save.compact || t <= 4,
            "unknown compact MSC operand {t}"
        );
        Ok(match t {
            0 => v,
            1 | 2 => {
                ensure!(
                    (1..=if self.save.compact { 1024 } else { 1101 }).contains(&v),
                    "MSC variable {v}"
                );
                self.vars.get(&(t, v)).copied().unwrap_or(0)
            }
            3 => {
                ensure!(v > 0, "invalid random range");
                self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
                ((self.seed >> 16) & 32767) as i32 % v
            }
            4 => self.layer,
            7 | 8 => self.stage.cursor()[(t - 7) as usize],
            128 => i32::from(self.stage.wide),
            9 => input.pointer_x,
            10 => input.pointer_y,
            100..=102 | 104..=127 => self
                .settings
                .get(&(t as i32 - 100, if matches!(t, 116 | 117) { v } else { 0 }))
                .copied()
                .unwrap_or(0),
            _ => bail!("unknown MSC operand {t}"),
        })
    }
    fn input(&mut self, input: InputFrame) -> Result<()> {
        let b = input.buttons_pressed;
        let compact = self.save.compact;
        let enabled = |id| self.settings.get(&(id, 0)) == Some(&1);
        if self.held_skip && input.buttons_down & buttons::MOUSE_LEFT == 0 {
            self.held_skip = false;
            self.skip = false;
            self.save.seen_only = false;
        }
        if self.dialog && b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            self.close_dialog();
            return Ok(());
        }
        if self.save.seen_only && b != 0 {
            self.read_ahead = false;
            self.save.seen_only = false;
            self.skip = false;
        }
        let forced = self.bands.get(&155).is_some_and(|args| args[0] != 0);
        if self.previous_screen.is_some() && b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            self.resume_screen()?;
            return Ok(());
        }
        if b & buttons::MOUSE_LEFT != 0
            && let Some([x, y]) = self.stage.font_position
            && (0..200).contains(&input.pointer_x.saturating_sub(x))
            && (0..26).contains(&input.pointer_y.saturating_sub(y))
        {
            self.stage.select_next_font();
            return Ok(());
        }
        if self.state == 8
            && b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0
            && let Some(f) = self.callbacks.remove(&(52, 0))
        {
            self.frames.push(f);
            return Ok(());
        }
        if self.hidden
            && b & (buttons::MOUSE_LEFT
                | buttons::ENTER
                | buttons::MOUSE_RIGHT
                | buttons::MOUSE_MIDDLE)
                != 0
        {
            self.hidden = false;
            self.show_dialogue(true);
            return Ok(());
        }
        let confirm = b & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT) != 0;
        if matches!(self.wait, Wait::Message | Wait::Input) {
            let caller_depth = self.frames.len();
            let candidates: Vec<_> = self
                .handlers
                .keys()
                .filter_map(|&(id, kind)| {
                    (kind == 2
                        && self.stage.visible(id)
                        && !self.stage.sprites[&id].disabled
                        && (!self.dialog || self.dialog_sprite(id)))
                    .then_some(id)
                })
                .collect();
            if b & (buttons::DOWN | buttons::UP | buttons::LEFT | buttons::RIGHT) != 0
                && !candidates.is_empty()
            {
                let n = candidates.len();
                let backwards = b & (buttons::UP | buttons::LEFT) != 0;
                let pos = candidates
                    .iter()
                    .position(|id| Some(*id) == self.focus)
                    .map_or(if backwards { n - 1 } else { 0 }, |i| {
                        (i + if backwards { n - 1 } else { 1 }) % n
                    });
                self.focus = Some(candidates[pos]);
            }
            let mouse = candidates
                .iter()
                .rev()
                .copied()
                .find(|&id| self.stage.hit(id, input.pointer_x, input.pointer_y));
            if b & buttons::MOUSE_LEFT != 0 {
                self.focus = None
            }
            let target = self.focus.or(mouse);
            if self.hover != target {
                if let Some(f) = target.and_then(|id| {
                    self.handlers
                        .get(&(id, 4))
                        .or_else(|| self.handlers.get(&(id, 1)))
                }) {
                    self.frames.push(f.clone())
                }
                if let Some(f) = self.hover.and_then(|id| self.handlers.get(&(id, 0))) {
                    self.frames.push(f.clone())
                }
                self.hover = target;
            }
            if confirm && let Some(f) = target.and_then(|id| self.handlers.get(&(id, 2))) {
                if compact && self.state == 2 && matches!(self.wait, Wait::Input) && !enabled(5) {
                    self.skip = false;
                    self.save.seen_only = false;
                }
                // 450090 stores the registering context for click callbacks.
                // 45D2D0 jumps in that context, unlike hover handlers which
                // run a copy. A choice therefore replaces the stopped story PC.
                if self.state == 2
                    && matches!(self.wait, Wait::Input)
                    && caller_depth == 1
                    && Arc::ptr_eq(&self.frames[0].script, &f.script)
                {
                    self.frames.truncate(caller_depth);
                    self.frames[0].pc = f.pc;
                    self.wait = Wait::Run;
                    self.focus = None;
                    self.hover = None;
                } else {
                    self.frames.push(f.clone());
                }
                return Ok(());
            }
            if self.dialog {
                return Ok(());
            }
            let mouse = b & (buttons::MOUSE_RIGHT | buttons::MOUSE_MIDDLE);
            if compact && self.state == 2 && !forced {
                if mouse != 0 {
                    let id = if mouse & buttons::MOUSE_RIGHT != 0 {
                        22
                    } else {
                        23
                    };
                    match self.settings.get(&(id, 0)) {
                        Some(1) => {
                            self.hidden = true;
                            self.show_dialogue(false);
                            return Ok(());
                        }
                        Some(2) => {
                            self.read_ahead = false;
                            self.skip = !self.skip;
                            self.auto = false;
                            self.save.seen_only = self.skip && enabled(4);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                if matches!(self.wait, Wait::Message)
                    && enabled(6)
                    && input.buttons_down & buttons::MOUSE_LEFT != 0
                    && b & buttons::MOUSE_LEFT == 0
                    && target.is_none()
                {
                    self.read_ahead = false;
                    self.held_skip = true;
                    self.skip = true;
                    self.auto = false;
                    self.save.seen_only = enabled(4);
                }
            }
            if self.state == 2
                && (b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 || compact && mouse != 0)
                && !forced
                && self.controls[0] != Some(false)
                && let Some(f) = self.callbacks.get(&(12, 0))
            {
                self.dialog = true;
                self.auto = false;
                self.skip = false;
                self.frames.push(f.clone());
                return Ok(());
            }
        }
        match self.wait {
            Wait::Animation(id) if confirm || !self.stage.animating(id, self.clock) => {
                self.stage.finish(id);
                self.wait = Wait::Run
            }
            Wait::Time(t, can_skip) if t <= self.clock || (can_skip && confirm) || self.skip => {
                self.wait = Wait::Run
            }
            Wait::Message
                if (confirm && !forced)
                    || self.skip
                    || ((forced || self.auto) && self.clock >= self.stage.auto_at) =>
            {
                if confirm
                    && !self.skip
                    && self.stage.visible_message().len() < self.stage.text.len()
                {
                    self.stage.reveal = None;
                    return Ok(());
                }
                self.cut_voice = compact && confirm && enabled(25);
                if !self.parts.is_empty() {
                    return self.reveal_part();
                }
                if self.bands.get(&55).is_none_or(|a| a[0] == 0) {
                    self.stage.clear_message();
                    self.stage.speaker.clear();
                } else {
                    self.stage.text.push('\n');
                }
                self.wait = Wait::Run;
                if let Some(f) = self.callbacks.get(&(54, 0)) {
                    self.frames.push(f.clone())
                }
            }
            _ => {}
        }
        Ok(())
    }
}
impl Player {
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        let now = h.now_ms();
        let next = VmYield::WaitUntil(now.saturating_add(1));
        if self.vm.scripts.is_empty() {
            if let Some(task) = &mut self.boot {
                let Some(scripts) = task.try_take()? else {
                    return Ok(next);
                };
                self.boot = None;
                self.vm.scripts = scripts.0;
                self.vm.save.compact = self.config.compact;
                self.vm.system_in(scripts.1);
                if self.config.compact {
                    let name = self.vm.saved_font();
                    if !name.is_empty() && h.font_library(self.id)?.aliases()?.contains(&name) {
                        self.vm.stage.fonts = vec![name];
                    }
                    self.vm.refresh_options();
                    if self.vm.settings.get(&(18, 0)) == Some(&1) {
                        h.submit_engine(
                            self.id,
                            1,
                            &serde_json::to_vec(
                                &json!({"ui":[{"op":"set_fullscreen","enabled":true}]}),
                            )?,
                        )?;
                    }
                }
                self.vm.enter("scenario/system.msc")?;
            } else {
                let store = h.storage(self.id)?;
                let compact = self.config.compact;
                let layout = save::Layout::new(compact, self.config.wide);
                let files: Vec<_> = self
                    .config
                    .assets
                    .iter()
                    .filter(|(k, _)| k.ends_with(".msc"))
                    .map(|(k, p)| (k.clone(), p.clone()))
                    .collect();
                self.boot = Some(self.pool.spawn(move |cancel| {
                    let mut scripts = Map::new();
                    let mut left = 128 << 20;
                    for (name, path) in files {
                        let source = store.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                        let data = crysirror_resource::io::read_all_checked(
                            &*source,
                            left.min(16 << 20),
                            &|| cancel.check(),
                        )?;
                        left -= data.len() as u64;
                        let script =
                            Script::read(name.clone(), data, compact).with_context(|| path)?;
                        scripts.insert(name, script);
                    }
                    Ok((scripts, save::Saves::boot(&*store, layout)?))
                })?);
                return Ok(next);
            }
        }
        if let Some(job) = &mut self.saving {
            if input.buttons_pressed != 0 {
                self.queued = Some(input);
            }
            self.last = Some(now);
            let Some(answer) = job.try_take()? else {
                return Ok(next);
            };
            self.saving = None;
            self.complete_save(h, answer)?;
        }
        if let Some(failure) = self.audio.poll(h)?.first() {
            bail!("audio {failure:?}")
        }
        if self.vm.options.is_some() {
            self.last = Some(now);
            if self
                .vm
                .poll_options(h, self.id, &self.config, &mut self.audio)?
            {
                self.vm.refresh_options();
                for &ch in self.vm.audio_paths.keys().filter(|&&ch| ch < 10) {
                    self.audio.gain(h, ch, self.vm.level(ch), 0.)?;
                }
                self.start_save(h, save::Request::Flush)?;
            }
            return Ok(next);
        }
        if self.config.compact
            && self.vm.settings.get(&(21, 0)) == Some(&0)
            && h.window_focused(self.id)? == Some(false)
        {
            self.last = Some(now);
            return Ok(next);
        }
        if self.images.is_some() && input.buttons_pressed != 0 {
            self.queued = Some(input)
        }
        if let Some(job) = &mut self.images {
            self.last = Some(now);
            let Some(batch) = job.try_take()? else {
                return Ok(next);
            };
            self.images = None;
            self.vm.stage.install(h, self.id, batch)?;
            self.vm.stage.publish(h, self.id)?;
        }
        let mut input = self.queued.take().unwrap_or(input);
        let v = &mut self.vm;
        let elapsed = now.saturating_sub(self.last.replace(now).unwrap_or(now));
        v.clock += elapsed;
        v.stage.update(v.clock);
        if v.skip && matches!(v.wait, Wait::Time(..)) {
            v.stage.transition = None;
        }
        if matches!(v.wait, Wait::Movie)
            || v.tracks
                .values()
                .any(|track| matches!(track.wait, Wait::Movie))
        {
            use crysirror_core::service::{MediaPhase, MediaRequest};
            let phase = h.media_info(self.id, 1)?.phase;
            if matches!(phase, MediaPhase::Loading | MediaPhase::Playing)
                && !v.stage.can_interrupt_movie(input.buttons_pressed)
            {
                return Ok(next);
            }
            h.media_request(self.id, MediaRequest::Remove { id: 1 })?;
            v.stage.movie = None;
            // A movie dismissal belongs to the player, not the next dialogue.
            input = InputFrame {
                buttons_pressed: 0,
                ..input
            };
            ensure!(phase != MediaPhase::Failed, "Stuff movie failed");
            if matches!(v.wait, Wait::Movie) {
                v.wait = Wait::Run;
            }
            for track in v.tracks.values_mut() {
                if matches!(track.wait, Wait::Movie) {
                    track.wait = Wait::Run;
                }
            }
        }
        if !v.cues.is_empty()
            && !self.audio.is_pending(0)
            && let Some(info) = h.audio_info(self.id, 0)?
        {
            let time = info.position_frames.saturating_mul(10) / u64::from(info.source_rate.max(1));
            if let Some(i) = v
                .cues
                .iter()
                .position(|(at, _)| time >= (*at).max(0) as u64)
            {
                let (_, cue) = v.cues.remove(i);
                v.frames.truncate(1);
                if !v.frames.is_empty() {
                    v.frames.pop();
                }
                v.frames.push(cue);
                v.wait = Wait::Run;
                v.stage.clear_message();
            }
        }
        if !v.pending_voices.is_empty()
            && !self.audio.is_pending(1)
            && !h.audio_playing(self.id, 1)?
        {
            let src = v.pending_voices.pop_front().unwrap();
            v.sound(2, [0; 8], src, &self.config, &mut self.audio, h)?;
        }
        let depth = v.frames.len();
        let state = v.state;
        v.input(input)?;
        if std::mem::take(&mut v.cut_voice) {
            v.sound(3, [0; 8], String::new(), &self.config, &mut self.audio, h)?;
        }
        if state == v.state && v.frames.len() > depth && !matches!(v.wait, Wait::Run) {
            ensure!(v.suspended.len() < 16, "event nesting limit");
            v.suspended.push((depth, v.wait));
            v.wait = Wait::Run;
        }
        if let Wait::Audio(ch) = v.wait
            && !self.audio.is_pending(ch)
            && !h.audio_playing(self.id, ch)?
        {
            v.wait = Wait::Run
        }
        let mut remaining = budget.max(1);
        while matches!(v.wait, Wait::Run) && remaining > 0 {
            if let Some(&(depth, wait)) = v.suspended.last()
                && depth == v.frames.len()
            {
                v.suspended.pop();
                v.wait = wait;
                continue;
            }
            if v.frames.is_empty() {
                v.wait = Wait::Input;
                break;
            }
            remaining -= 1;
            v.dispatch(input, &self.config, &mut self.audio, h, self.id)?;
            if let Some(op) = v.save.pending.take() {
                self.start_save(h, op)?;
                return Ok(next);
            }
        }
        if matches!(v.wait, Wait::Panel) {
            return Ok(next);
        }
        // 4506D0/32 starts up to eight independent macro PCs. Sleeping tracks must
        // never block or consume the foreground dialogue wait.
        let due: Vec<_> = v.tracks.keys().copied().collect();
        for id in due {
            if remaining == 0 || matches!(v.wait, Wait::Quit) {
                break;
            }
            let Some(track) = v.tracks.get(&id) else {
                continue;
            };
            // 453F60. Flag 0 loops the track. Flag 1 keeps its waits
            // active while skipping the foreground script.
            let skip = v.skip || v.settings.get(&(19, 0)) == Some(&2);
            let fast_forward = skip && track.flags[1] == 0;
            let ready = fast_forward
                || match track.wait {
                    Wait::Run => true,
                    Wait::Time(t, can_skip) => {
                        v.clock >= t
                            || (can_skip
                                && input.buttons_pressed
                                    & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE)
                                    != 0)
                    }
                    Wait::Animation(sprite) => !v.stage.animating(sprite, v.clock),
                    Wait::Audio(ch) => {
                        !self.audio.is_pending(ch) && !h.audio_playing(self.id, ch)?
                    }
                    Wait::Movie => false,
                    _ => bail!("invalid pending macro wait {:?}", track.wait),
                };
            if !ready {
                continue;
            }
            let mut track = v.tracks.remove(&id).unwrap();
            let depth = v.frames.len();
            let saved = v.wait;
            v.active_track = Some(std::mem::take(&mut track.blocked));
            v.frames.push(track.frame.clone());
            v.wait = Wait::Run;
            while remaining > 0
                && matches!(v.wait, Wait::Run)
                && v.frames.len() > depth
                && v.save.pending.is_none()
            {
                remaining -= 1;
                v.dispatch(input, &self.config, &mut self.audio, h, self.id)?;
                if fast_forward
                    && matches!(v.wait, Wait::Time(..) | Wait::Animation(_) | Wait::Audio(_))
                {
                    if let Wait::Animation(sprite) = v.wait {
                        v.stage.finish(sprite);
                    }
                    v.wait = Wait::Run;
                }
            }
            track.blocked = v.active_track.take().unwrap_or_default();
            if v.frames.len() > depth {
                ensure!(v.frames.len() == depth + 1, "nested asynchronous MSC track");
                track.frame = v.frames.pop().unwrap();
                match v.wait {
                    Wait::Quit => break,
                    // DialogBox also blocks when opened by a macro. Resume that
                    // PC after the dialog without replacing the story wait.
                    Wait::Panel => track.wait = Wait::Run,
                    Wait::Time(..)
                    | Wait::Animation(_)
                    | Wait::Run
                    | Wait::Audio(_)
                    | Wait::Movie => track.wait = v.wait,
                    _ => bail!("invalid foreground operation in macro {:?}", v.wait),
                }
                v.tracks.entry(id).or_insert(track);
            } else if track.flags[0] != 0
                && !skip
                && let Some(start) = v.exports.get(&track.label)
            {
                track.frame = start.clone();
                track.wait = Wait::Run;
                v.tracks.entry(id).or_insert(track);
            }
            v.wait = saved;
            if v.options.is_some() {
                return Ok(next);
            }
            if let Some(op) = v.save.pending.take() {
                self.start_save(h, op)?;
                return Ok(next);
            }
        }
        if v.save.dirty
            && (matches!(v.wait, Wait::Quit)
                || (v.lines > 0 && v.lines % 32 == 0)
                || matches!(v.state, 1 | 5 | 6 | 10))
        {
            self.start_save(h, save::Request::Flush)?;
            return Ok(next);
        }
        if v.state == 2
            && !v.dialog
            && matches!(v.wait, Wait::Message)
            && v.stage.backdrop.is_none()
        {
            v.stage.remember_backdrop(h, self.id)?
        }
        if !v.present_frame(elapsed) {
            return Ok(next);
        }
        self.images = v.stage.prepare(h, self.id, &self.config, &self.pool)?;
        if self.images.is_none() {
            v.stage.publish(h, self.id)?
        }
        Ok(if matches!(v.wait, Wait::Quit) {
            VmYield::Halted
        } else {
            next
        })
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "propeller"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.vm.scripts.is_empty()
            || self.saving.is_some()
            || self.images.is_some()
            || (0..=10).any(|ch| self.audio.is_pending(ch))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .map_err(|e| Error::Io(format!("Stuff: {e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Stuff snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Stuff restore"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let v = &self.vm;
        json!({"mode":v.state,"dialog":v.dialog || v.options.is_some(),"page":v.page,"slots":v.stage.overlay.len(),"script":v.frames.last().map(|f|&f.script.name),"pc":v.frames.last().map(|f|f.pc),"steps":v.steps,"wait":format!("{:?}",v.wait),"lines":v.lines,"buttons":v.handlers.keys().filter(|(_,k)|*k==2).count(),"layers":v.stage.shown.len(),"clock":v.clock,"hover":v.hover}).to_string().into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_registration_checks_the_filename_and_binds_the_logical_directory() {
        let assets = Map::from([
            ("system/menu.mgr".into(), "mounted/Menu.mgr".into()),
            ("system2/intro.mgr".into(), "other".into()),
        ]);
        let mut v = Vm::default();
        v.mount_volume(&assets, "System", "missing.mpk");
        assert!(std::mem::take(&mut v.flags));
        v.mount_volume(&assets, "Menu", "System.MPK");
        assert!(!v.flags);
        assert_eq!(v.asset_key(r"MENU\Menu.MGR"), "system/menu.mgr");
        v.mount_volume(&assets, "Menu", "system2.mpk");
        assert_eq!(v.asset_key("menu/Menu.mgr"), "system/menu.mgr");
        v.mount_volume(&assets, "Other", "../system.mpk");
        assert!(v.flags);
        assert_eq!(v.asset_key("other/menu.mgr"), "other/menu.mgr");
    }
    #[test]
    fn late_frame_policy_never_skips_two_presents_or_an_input_wait() {
        let mut v = Vm {
            wait: Wait::Animation(1),
            ..Vm::default()
        };
        assert!(v.present_frame(0));
        v.clock = 50;
        assert!(!v.present_frame(50));
        v.clock = 100;
        assert!(v.present_frame(50));
        v.force_present = true;
        v.clock = 150;
        assert!(v.present_frame(50));
        v.force_present = false;
        v.clock = 200;
        v.wait = Wait::Message;
        assert!(v.present_frame(50));
    }
    #[test]
    fn eight_returns_are_independent() {
        let mut data = vec![
            0, 0, 23, 0, 0, 0, 9, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        data.extend([0, 6]);
        let mut f = Frame {
            script: Script::parse("test".into(), data).unwrap(),
            pc: 1,
            stack: vec![],
            inline: false,
        };
        for pc in 1..=8 {
            f.pc = pc;
            f.branch(1, 1).unwrap();
            assert_eq!(f.pc, 0)
        }
        assert!(f.branch(1, 1).is_err());
        for pc in (1..=8).rev() {
            f.branch(2, 0).unwrap();
            assert_eq!(f.pc, pc)
        }
        assert!(f.branch(2, 0).is_err());
    }
    #[test]
    fn operand_banks_and_random_range() {
        let mut vm = Vm::default();
        vm.vars.insert((1, 5), 33);
        vm.vars.insert((2, 5), 42);
        let mut get = |t, v| vm.arg((t, v), InputFrame::default());
        assert_eq!(get(1, 5).unwrap(), 33);
        assert_eq!(get(2, 5).unwrap(), 42);
        assert!(get(1, 0).is_err());
        assert!(get(3, 0).is_err());
        assert!((0..3).contains(&get(3, 3).unwrap()));
    }
}
