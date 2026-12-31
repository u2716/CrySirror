// SPDX-License-Identifier: MPL-2.0
//! Ordinary Windows selector dispatch at 0x43d620, table at 0x440cf0.
//! Host-side dependencies retain the issuing instruction until completion.
mod assets;
mod fields;
mod motion;
mod music;
mod picture;
mod quake;
mod receivers;
mod save;
mod screen;
mod split;
mod stage;
use self::{
    assets::Assets,
    screen::{Atlas, Screen, Sprite},
};
use crate::{
    Layout, Script,
    vm::{Argument, Machine, Memory, Stop},
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioPreparePhase, AudioRequest, CivilTimeQuery,
        CivilTimeState, HostServices, InputFrame, MediaPhase, MediaRequest, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

/// Asset namespaces for the Windows counted BIN profile.
#[derive(serde::Deserialize)]
pub struct Config {
    /// Asset-relative root with separately mounted script, config and media PACs.
    pub root: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Return {
    Local(usize),
    External {
        #[serde(skip)]
        script: Arc<Script>,
        name: String,
        #[serde(with = "crate::vm::MachineState")]
        machine: Machine,
        vars: Memory,
    },
}

const MOVIE: u32 = 1;
enum Wait {
    Desktop(Box<dyn crysirror_core::service::DesktopRequestJob>),
    Wallpaper(crysirror_core::image_processing::ImageJob),
    ConfirmDesktop(u16, String),
    Field(i32, [i32; 3], Task<Atlas>),
    FieldAlpha(i32),
    Preload(i32, String, Task<Arc<[u8]>>),
    Receiver(i32, String, [i32; 3], [i32; 8], Task<Arc<Script>>),
    Saving(Task<()>),
    Loading(Task<Box<Session>>),
    Slots(bool),
    Gallery(u16, usize),
    Settings,
    Notice,
    Movie(String),
    Script {
        task: Task<Arc<Script>>,
        name: String,
        label: u32,
        args: [i32; 8],
        save: bool,
    },
    Transition,
    Rule {
        task: Task<Arc<[u8]>>,
        selector: u16,
        id: u32,
        ms: u64,
        wait: bool,
    },
    Visual(u16),
    Camera(u16),
    Picture(i32, String, [i32; 2], i32, screen::Paint, Task<[u32; 2]>),

    Time(u64),
    SkippableTime(u64),
    Key,
    Menu {
        exit: bool,
        cancel: bool,
    },
    Audio(u64, Option<(u32, f32, f32)>),
    Playing(Vec<u32>),
    Cue(u32, u64),
    Clock(Box<dyn CivilTimeQuery>, [i32; 6]),
    Atlas(String, Task<Atlas>, [i32; 6]),
    Motion(i32, u16),
    Stand(stage::Show, Task<Atlas>),
    StandMotion(i32, u16),
}
#[derive(serde::Serialize, serde::Deserialize)]
struct SpriteSource {
    name: String,
    origin: [i32; 2],
    action: i32,
    frame: i32,
    start: u64,
    period: u64,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Session {
    #[serde(skip)]
    preloads: BTreeMap<i32, String>,
    #[serde(skip)]
    children: BTreeMap<i32, receivers::Receiver>,
    #[serde(skip)]
    active_child: Option<i32>,
    time: u64,
    #[serde(skip)]
    epoch: Option<(u64, u64)>,
    checkpoint: bool,
    restored: bool,
    #[serde(skip)]
    restore_channel: Option<usize>,
    #[serde(skip)]
    resume_point: Option<Arc<[u8]>>,
    suppress_voice: bool,
    gallery_mask: i32,
    subtitle: String,
    #[serde(skip)]
    auto_at: Option<u64>,
    calendar: Option<[i32; 2]>,
    show_calendar: bool,
    event: i32,
    skip_disabled: bool,
    skip: bool,
    auto: bool,
    message_flags: [i32; 3],
    #[serde(skip)]
    menu_deadline: Option<u64>,

    #[serde(with = "crate::vm::MachineState")]
    machine: Machine,
    vars: Memory,
    banks: [BTreeMap<i32, i32>; 6],
    returns: Vec<Return>,
    #[serde(skip)]
    script: Arc<Script>,
    name: String,
    window_flag: bool,
    sprite_sources: BTreeMap<i32, SpriteSource>,
    sound_slots: BTreeMap<u32, music::Track>,
    cue_time: [u64; 2],
    voice_character: i32,
    seed: u32,
    music: [music::Track; 2],
    config: Option<String>,
    screen: Screen,
    #[serde(skip)]
    sheets: BTreeMap<String, Atlas>,
    #[serde(skip)]
    wait: Option<Wait>,
    halted: bool,
    last_selector: Option<u16>,
    /// The number that the script itself used for the last call.
    #[serde(skip)]
    issued: Option<u16>,
    /// The input of this frame, for scripts that ask for the pointer.
    #[serde(skip)]
    input: InputFrame,
    history_enabled: bool,
    pending_choices: BTreeMap<i32, String>,
    chapter: String,
    replay: Option<i32>,
    input_override: Option<(i32, bool)>,
    message_mode: Option<i32>,
    calls: u64,
}

struct Adapter {
    client: ClientId,
    root: String,
    pool: TaskPool,
    loading: Option<Task<Assets>>,
    assets: Option<Arc<Assets>>,
    state: Session,
}

// The native wait converter takes the low word in centiseconds, except for
// the one-tick special case. Keep the integer 60 Hz quantization.
fn ticks(value: i32) -> u64 {
    if value == 1 {
        1
    } else {
        u64::from(value as u16) * 3 / 5
    }
}
fn random(seed: &mut u32) -> i32 {
    *seed = seed.wrapping_mul(0x343fd).wrapping_add(0x269ec3);
    ((*seed >> 16) & 0x7fff) as i32
}
fn duration(value: i32) -> u64 {
    (ticks(value) * 1000).div_ceil(60)
}
/// Splits the voice cue from a line. The older program takes eight digits, the
/// newer one every following letter, digit and underscore.
fn message(line: &str, layout: Layout) -> Result<(Option<String>, String)> {
    let (voice, body) = if let Some(rest) = line.strip_prefix("@v") {
        let (cue, body) = match layout {
            Layout::Single => {
                let (cue, body) = rest.split_at_checked(8).context("short NeXAS voice cue")?;
                ensure!(
                    cue.bytes().all(|n| n.is_ascii_digit()),
                    "bad NeXAS voice cue"
                );
                (cue, body)
            }
            Layout::Split => {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                ensure!(end > 0, "empty NeXAS voice cue");
                rest.split_at(end)
            }
        };
        (Some(cue.to_owned()), body)
    } else {
        (None, line)
    };
    Ok((voice, body.replace("@n", "\n")))
}
/// The strings that the arguments of one call name by index.
#[derive(Clone, Copy)]
struct Names<'a> {
    script: &'a Script,
    texts: &'a [Vec<u8>],
}
impl<'a> Names<'a> {
    fn raw(self, arg: Argument) -> Result<&'a [u8]> {
        ensure!(arg.tag == 1, "expected string argument");
        let index = arg.value as usize;
        match self.script.layout {
            Layout::Single => self.script.main.strings.get(index),
            Layout::Split => self.texts.get(index).map(Vec::as_slice),
        }
        .context("bad NeXAS string index")
    }
}
fn filename(names: Names<'_>, arg: Argument) -> Result<String> {
    assets::decode(names.raw(arg)?)
}
/// The variables of a script that no other script has set yet.
fn blank(script: &Script) -> Memory {
    match script.layout {
        Layout::Single => vec![0; 65536].into(),
        Layout::Split => Memory::default(),
    }
}
fn integer<const N: usize>(args: &[Argument]) -> Result<[i32; N]> {
    ensure!(
        args.len() == N && args.iter().all(|a| a.tag == 0),
        "expected {N} integer arguments"
    );
    Ok(std::array::from_fn(|i| args[i].value))
}
// Native sprite wait field +0xc8 selects all tracks, XY, or opacity.
fn moving(sp: &Sprite, kind: u16) -> bool {
    match kind {
        111 => sp.pos.moving(),
        126 => sp.motion.is_some() || sp.tracks.active(16),
        112..=125 | 127 => sp.tracks.active(kind - 110),
        _ => sp.pos.moving() || sp.motion.is_some() || sp.tracks.busy(),
    }
}
fn load_atlas(
    pool: &TaskPool,
    host: &mut dyn HostServices,
    client: ClientId,
    assets: Arc<Assets>,
    pack: &'static str,
    name: String,
) -> Result<Task<Atlas>> {
    let storage = host.storage(client)?;
    let meta = host.image_metadata(client)?;
    Ok(pool.spawn(move |cancel| {
        Atlas::load(
            storage.as_ref(),
            meta.as_ref(),
            &assets,
            pack,
            &name,
            &|| cancel.check(),
        )
    })?)
}
fn play(
    host: &mut dyn HostServices,
    client: ClientId,
    path: &str,
    channel: u32,
    looping: bool,
    gain: i32,
) -> Result<Wait> {
    let source = AudioAsset {
        path: VfsPath::new(Mount::Asset, path)?,
        frame_limit: None,
    };
    let parameters = AudioParameters {
        looping,
        bus: match channel {
            80 | 82 => crysirror_core::service::PcmBus::Voice,
            1 => crysirror_core::service::PcmBus::Ui,
            _ => crysirror_core::service::PcmBus::Sfx,
        },
        gain: gain as f32 / 100.,
        ..Default::default()
    };
    Ok(Wait::Audio(
        host.begin_audio(
            client,
            AudioRequest::PlayAsset {
                channel,
                source,
                intro: None,
                parameters,
            },
        )?,
        None,
    ))
}

impl Session {
    fn bind(
        &mut self,
        name: String,
        [id, action, phase, x, y, flags]: [i32; 6],
        now: u64,
    ) -> Result<()> {
        let atlas = &self.sheets[&name];
        let (frame, period) = atlas.sheet.sample(action, phase.max(0) as u64)?;
        self.screen
            .sprites
            .insert(id, Sprite::new(atlas, frame, x, y)?);
        self.screen.sprites.get_mut(&id).unwrap().tracks.flags = flags;
        self.sprite_sources.insert(
            id,
            SpriteSource {
                name,
                origin: [x, y],
                action,
                frame,
                start: now.saturating_sub((phase.max(0) as u64 * 1000).div_ceil(60)),
                period,
            },
        );
        Ok(())
    }
    fn animate_sheets(&mut self, now: u64) -> Result<bool> {
        self.sprite_sources
            .retain(|id, _| self.screen.sprites.contains_key(id));
        let mut active = false;
        for (id, src) in &mut self.sprite_sources {
            if src.period <= 1 {
                continue;
            }
            active = true;
            let atlas = &self.sheets[&src.name];
            let elapsed = self.screen.sprites[id]
                .tracks
                .clock(now)
                .saturating_sub(src.start)
                .saturating_mul(60)
                / 1000;
            let (frame, _) = atlas.sheet.sample(src.action, elapsed)?;
            if frame != src.frame {
                let [x, y] = src.origin;
                self.screen.sprites.get_mut(id).unwrap().parts =
                    Sprite::new(atlas, frame, x, y)?.parts;
                src.frame = frame;
            }
        }
        Ok(active)
    }
}

impl Adapter {
    fn poll(&mut self, host: &mut dyn HostServices, input: InputFrame) -> Result<bool> {
        let s = &mut self.state;
        let Some(wait) = s.wait.as_mut() else {
            return Ok(true);
        };
        let mut value = 0;
        match wait {
            Wait::ConfirmDesktop(op, file) => {
                let Some(choice) = s.screen.choose(input, true) else {
                    return Ok(false);
                };
                s.screen.choices.clear();
                s.screen.focus = None;
                if choice == 1 {
                    use crysirror_core::{image_processing::ImageInput, service::DesktopRequest};
                    if *op == 62 {
                        let meta = host.image_metadata(self.client)?;
                        let size = meta.size(file)?;
                        let image = ImageInput::Asset {
                            path: file.clone(),
                            size,
                            fingerprint: None,
                        };
                        s.wait = Some(Wait::Wallpaper(
                            meta.begin_process(image, b"[]".as_slice().into())?,
                        ));
                        return Ok(false);
                    }
                    if file.starts_with("https://") || file.starts_with("http://") {
                        let request = DesktopRequest::OpenUrl { url: file.clone() };
                        request.validate()?;
                        s.wait = Some(Wait::Desktop(
                            host.begin_desktop_request(self.client, request)?,
                        ));
                        return Ok(false);
                    }
                    host.open_document(self.client, &VfsPath::new(Mount::Asset, file)?)?;
                }
            }
            Wait::Wallpaper(job) => {
                use crysirror_core::{
                    image_processing::ImageProcessState,
                    service::{DesktopRequest, WallpaperPlacement},
                };
                match job.poll()? {
                    ImageProcessState::Pending => return Ok(false),
                    ImageProcessState::Failed(e) => bail!("NeXAS wallpaper decode: {e:?}"),
                    ImageProcessState::Ready(image) => {
                        let request = DesktopRequest::WallpaperImage {
                            size: image.size(),
                            rgba: image.rgba(),
                            screen: self.assets.as_ref().unwrap().canvas,
                            placement: WallpaperPlacement::Stretch,
                        };
                        request.validate()?;
                        s.wait = Some(Wait::Desktop(
                            host.begin_desktop_request(self.client, request)?,
                        ));
                        return Ok(false);
                    }
                }
            }
            Wait::Desktop(job) => {
                use crysirror_core::service::{DesktopRequestState, DesktopResponse};
                match job.poll()? {
                    DesktopRequestState::Pending => return Ok(false),
                    DesktopRequestState::Ready(
                        DesktopResponse::Opened | DesktopResponse::WallpaperChanged,
                    ) => {}
                    _ => bail!("unexpected desktop response"),
                }
            }
            Wait::Field(id, [count, spacing, flags], task) => {
                let Some(atlas) = task.try_take()? else {
                    return Ok(false);
                };
                let mut emitter = fields::Emitter::new(&atlas, s.time, *count, *spacing)?;
                emitter.pause(s.time, *flags < 0);
                s.screen.effects.fields.insert(*id, emitter);
            }
            Wait::FieldAlpha(id) => {
                if s.screen
                    .effects
                    .fields
                    .get(id)
                    .is_some_and(|f| f.alpha.busy())
                {
                    return Ok(false);
                }
            }
            Wait::Receiver(id, name, labels, args, task) => {
                let Some(script) = task.try_take()? else {
                    return Ok(false);
                };
                let child = receivers::Receiver::new(name.clone(), script, *labels, *args)?;
                s.children.insert(*id, child);
            }
            Wait::Preload(id, path, task) => {
                let Some(bytes) = task.try_take()? else {
                    return Ok(false);
                };
                let storage = host.storage(self.client)?;
                storage.retain_asset_bytes(
                    &VfsPath::new(Mount::Asset, path)?,
                    bytes,
                    64 * 1024 * 1024,
                )?;
                if let Some(old) = s.preloads.insert(*id, path.clone()) {
                    receivers::release(storage.as_ref(), &s.preloads, &old)?;
                }
            }
            Wait::Notice => {
                if input.buttons_pressed
                    & (buttons::ENTER
                        | buttons::SPACE
                        | buttons::ESCAPE
                        | buttons::MOUSE_LEFT
                        | buttons::MOUSE_RIGHT)
                    == 0
                {
                    return Ok(false);
                }
                s.screen.notice = None;
            }
            Wait::Settings => {
                let Some(item) = s.screen.choose(input, true) else {
                    return Ok(false);
                };
                match item {
                    0 => s.auto = !s.auto,
                    1 => s.skip = !s.skip,
                    2 => s.suppress_voice = !s.suppress_voice,
                    _ => {}
                }
                s.screen.choices.clear();
                s.screen.focus = None;
            }
            Wait::Gallery(op, page) => {
                let Some(item) = s.screen.choose(input, true) else {
                    return Ok(false);
                };
                let assets = self.assets.as_ref().unwrap();
                s.screen.choices.clear();
                s.screen.focus = None;
                if item == 10000 || item == 10001 {
                    *page = if item == 10000 {
                        page.saturating_sub(1)
                    } else {
                        *page + 1
                    };
                    s.screen.gallery(*op, *page, assets)?;
                    return Ok(false);
                }
                if (0..10000).contains(&item) {
                    let row = &assets.galleries[usize::from(*op - 5)][item as usize];
                    let id = *row.first().context("empty gallery entry")?;
                    match *op {
                        5 => {
                            let file = assets
                                .visuals
                                .get(id as usize)
                                .context("invalid CG entry")?;
                            s.screen.preview = Some(assets.path("visual", file)?);
                            s.screen.gallery(*op, *page, assets)?;
                            return Ok(false);
                        }
                        6 => {
                            let args = [id, 100, 0, 100, 0].map(|value| Argument { tag: 0, value });
                            s.wait = None;
                            music::dispatch(s, assets, host, self.client, 382, &args)?;
                            if s.wait.is_none() {
                                s.machine.complete(0)?;
                                return Ok(true);
                            }
                            return Ok(false);
                        }
                        _ => {
                            let event = if *op == 7 || *op == 9 {
                                assets
                                    .scenes
                                    .get(id as usize)
                                    .and_then(|r| r.first())
                                    .copied()
                                    .unwrap_or(id)
                            } else {
                                id
                            };
                            let (name, label) = assets
                                .events
                                .get(event as usize)
                                .context("invalid event entry")?;
                            let path = assets.path("script", name)?;
                            let storage = host.storage(self.client)?;
                            s.replay = Some(event);
                            s.wait = Some(Wait::Script {
                                task: self.pool.spawn(move |cancel| {
                                    assets::script(storage.as_ref(), &path, &|| cancel.check())
                                })?,
                                name: name.clone(),
                                label: *label,
                                args: [99999; 8],
                                save: true,
                            });
                            return Ok(false);
                        }
                    }
                }
                s.screen.preview = None;
            }
            Wait::Slots(saving) => {
                let Some(slot) = s.screen.choose(input, true) else {
                    return Ok(false);
                };
                s.screen.choices.clear();
                s.screen.focus = None;
                if (0..1000).contains(&slot) {
                    s.wait = Some(if *saving {
                        save::write(&self.pool, host, self.client, s, slot, true)?
                    } else {
                        save::read(
                            &self.pool,
                            host,
                            self.client,
                            self.assets.as_ref().unwrap().clone(),
                            slot,
                        )?
                    });
                    return Ok(false);
                }
            }
            Wait::Saving(task) => {
                if task.try_take()?.is_none() {
                    return Ok(false);
                }
            }
            Wait::Loading(task) => {
                let Some(mut loaded) = task.try_take()? else {
                    return Ok(false);
                };
                loaded.restored = true;
                loaded.epoch = Some((host.now_ms(), loaded.time));
                loaded.screen.previous = std::mem::take(&mut s.screen.previous);
                for channel in s.sound_slots.keys().copied().chain([0, 80, 81, 82]) {
                    host.submit_audio(
                        self.client,
                        AudioRequest::Stop {
                            channel,
                            fade_ms: 0.,
                        },
                    )?;
                }
                for (_, path) in std::mem::take(&mut s.preloads) {
                    receivers::release(host.storage(self.client)?.as_ref(), &s.preloads, &path)?;
                }
                *s = *loaded;
                s.restore_channel = Some(0);
                return Ok(false);
            }
            Wait::Script {
                task,
                name,
                label,
                args,
                save,
            } => {
                let Some(script) = task.try_take()? else {
                    return Ok(false);
                };
                // The newer program keeps the values and loads only the start
                // values of the file over them.
                let mut vars = match script.layout {
                    Layout::Single => blank(&script),
                    Layout::Split if *save => s.vars.clone(),
                    Layout::Split => std::mem::take(&mut s.vars),
                };
                let mut machine = Machine::at_entry(&script, &mut vars, *label, *args)?;
                machine.suspend_marks = s.machine.suspend_marks;
                let previous = Return::External {
                    script: std::mem::replace(&mut s.script, script),
                    name: std::mem::take(&mut s.name),
                    machine: std::mem::replace(&mut s.machine, machine),
                    vars: std::mem::replace(&mut s.vars, vars),
                };
                if *save {
                    s.returns.push(previous);
                }
                s.name = std::mem::take(name);
                s.wait = None;
                return Ok(true);
            }
            Wait::Movie(asset) => {
                let info = host.media_info(self.client, MOVIE)?;
                let skip = input.buttons_pressed & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
                if !skip && matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing) {
                    if info.published_frames > 0
                        && let Some(size) = info.size
                    {
                        s.screen.movie = Some((asset.clone(), size));
                    }
                    return Ok(false);
                }
                s.screen.movie = None;
                host.media_request(self.client, MediaRequest::Remove { id: MOVIE })?;
                ensure!(
                    skip || (info.phase == MediaPhase::Ended && info.published_frames > 0),
                    "NeXAS movie ended without playback: {:?}",
                    info.phase
                );
            }
            Wait::Picture(id, path, [x, y], flags, paint, task) => {
                let Some([w, h]) = task.try_take()? else {
                    return Ok(false);
                };
                let rect = [*x, *y, i32::try_from(w)?, i32::try_from(h)?];
                let mut layer =
                    json!({"rect":rect,"opacity":255,"paint":{"kind":"image","asset":path}});
                paint.apply(&mut layer, [rect[2] / 2, rect[3] / 2]);
                s.screen
                    .sprites
                    .insert(*id, Sprite::plain(rect, layer, *flags));
                s.sprite_sources.remove(id);
            }
            Wait::Rule {
                task,
                selector,
                id,
                ms,
                wait,
            } => {
                let Some(rgba) = task.try_take()? else {
                    return Ok(false);
                };
                let [w, h] = self.assets.as_ref().context("missing NeXAS canvas")?.canvas;
                let path = host.upload_rgba_lease(self.client, *id, w, h, rgba)?;
                s.screen.cover = if matches!(*selector, 227 | 229) {
                    255
                } else {
                    0
                };
                s.screen.white = *selector == 229;
                // Native mode zero at 0x496fa6 uses a 16-level feather.
                s.screen.dissolve = Some((
                    *ms,
                    json!({"kind":"mask","asset":path.relative(),"vague":16}),
                ));
                s.screen.transition_end = Some(s.time.saturating_add(*ms));
                if *wait && *ms > 0 {
                    s.wait = Some(Wait::Transition);
                    return Ok(false);
                }
            }
            Wait::Camera(which) => {
                if s.screen.scene_busy(*which) {
                    return Ok(false);
                }
            }
            Wait::Visual(which) => {
                if s.screen.visual_busy(*which) {
                    return Ok(false);
                }
            }
            Wait::Transition => {
                if s.screen.fade.is_some() || s.screen.transition_end.is_some() {
                    return Ok(false);
                }
            }
            Wait::SkippableTime(end) => {
                if s.time < *end
                    && input.buttons_pressed
                        & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT)
                        == 0
                    && (s.skip_disabled || (!s.skip && input.buttons_down & buttons::CTRL == 0))
                {
                    return Ok(false);
                }
            }
            Wait::Time(end) => {
                if s.time < *end {
                    return Ok(false);
                }
            }
            Wait::Key => {
                if s.checkpoint && s.active_child.is_none() {
                    s.checkpoint = false;
                    s.resume_point = Some(save::encode(s)?.into());
                }
                let auto =
                    s.auto && s.time >= *s.auto_at.get_or_insert(s.time.saturating_add(1500));
                if !auto
                    && (s.skip_disabled || (!s.skip && input.buttons_down & buttons::CTRL == 0))
                    && input.buttons_pressed
                        & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT)
                        == 0
                {
                    return Ok(false);
                }
            }
            Wait::Menu { cancel, exit } => {
                let timeout = s.menu_deadline.is_some_and(|end| s.time >= end);
                let Some(id) = s
                    .screen
                    .choose(input, *cancel)
                    .or_else(|| timeout.then_some(-1))
                else {
                    return Ok(false);
                };
                s.menu_deadline = None;
                if *exit && id == 1 {
                    s.halted = true;
                }
                value = if *exit { 0 } else { id };
                s.screen.choices.clear();
                s.screen.focus = None;
            }
            Wait::Audio(ticket, envelope) => {
                let result = host.audio_preparation(self.client, *ticket)?;
                if result.phase == AudioPreparePhase::Pending {
                    return Ok(false);
                }
                host.release_audio(self.client, *ticket)?;
                if let Some(error) = result.error {
                    bail!("NeXAS audio: {error}")
                }
                if let Some((channel, gain, fade_ms)) = *envelope {
                    host.submit_audio(
                        self.client,
                        AudioRequest::SetGain {
                            channel,
                            gain,
                            fade_ms,
                        },
                    )?;
                }
                if matches!(s.last_selector, Some(345 | 346)) {
                    s.wait = Some(Wait::Key);
                    return Ok(false);
                }
            }
            Wait::Cue(channel, target) => {
                if music::position(host, self.client, *channel)?.is_some_and(|pos| pos < *target) {
                    return Ok(false);
                }
            }
            Wait::Playing(channels) => {
                for channel in channels {
                    if host.audio_playing(self.client, *channel)? {
                        return Ok(false);
                    }
                }
            }
            Wait::Clock(query, slots) => match query.poll()? {
                CivilTimeState::Pending => return Ok(false),
                CivilTimeState::Failed(e) => bail!("NeXAS local time: {e}"),
                CivilTimeState::Ready(t) => {
                    for (&key, v) in slots.iter().zip([
                        t.year,
                        t.month.into(),
                        t.day.into(),
                        t.hour.into(),
                        t.minute.into(),
                        t.second.into(),
                    ]) {
                        if key >= 0 {
                            s.banks[0].insert(key, v);
                        }
                    }
                }
            },
            Wait::Atlas(name, task, args) => {
                let Some(atlas) = task.try_take()? else {
                    return Ok(false);
                };
                s.sheets.insert(name.clone(), atlas);
                let (name, args) = (name.clone(), *args);
                s.bind(name, args, s.time)?;
            }
            Wait::Stand(show, task) => {
                let Some(atlas) = task.try_take()? else {
                    return Ok(false);
                };
                s.screen.stage.install(show, &atlas, s.time)?;
                if show.wait && s.screen.stage.busy(show.id, 0) {
                    s.wait = Some(Wait::StandMotion(show.id, 0));
                    return Ok(false);
                }
            }
            Wait::StandMotion(id, track) => {
                if s.screen.stage.busy(*id, *track) {
                    return Ok(false);
                }
            }
            Wait::Motion(id, kind) => {
                if s.screen
                    .sprites
                    .iter()
                    .any(|(key, sp)| (*id < 0 || id == key) && moving(sp, *kind))
                {
                    return Ok(false);
                }
            }
        }
        s.auto_at = None;
        s.machine.complete(value)?;
        s.wait = None;
        Ok(true)
    }
}
impl Adapter {
    fn advance(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        let client = self.client;
        if self.assets.is_none() {
            if let Some(task) = self.loading.as_mut() {
                if let Some(assets) = task.try_take()? {
                    let s = &mut self.state;
                    s.name = "System.bin".to_owned();
                    s.script = assets.script.clone();
                    s.vars = blank(&s.script);
                    s.vars.global = assets.globals.clone();
                    s.machine = Machine::load(&s.script, &mut s.vars)?;
                    self.state.banks = assets.saved_flags.clone();
                    self.assets = Some(Arc::new(assets));
                    self.loading = None;
                }
            } else {
                let root = self.root.clone();
                let storage = host.storage(client)?;
                self.loading = Some(self.pool.spawn(move |cancel| {
                    Assets::load(storage.as_ref(), &root, &|| cancel.check())
                })?);
            }
            return Ok(VmYield::BudgetExhausted);
        }
        let host_now = host.now_ms();
        let (base, origin) = *self.state.epoch.get_or_insert((0, 0));
        let now = origin.saturating_add(host_now.saturating_sub(base));
        self.state.time = now;
        self.state.input = input;
        if self.state.restore_channel.is_some() {
            let s = &mut self.state;
            if let Some(Wait::Audio(ticket, _)) = &s.wait {
                let status = host.audio_preparation(client, *ticket)?;
                if status.phase == AudioPreparePhase::Pending {
                    return Ok(VmYield::BudgetExhausted);
                }
                host.release_audio(client, *ticket)?;
                if let Some(e) = status.error {
                    bail!("restoring BGM: {e}")
                }
                s.wait = None;
            }
            while let Some(side) = s.restore_channel {
                if side >= s.music.len() {
                    s.restore_channel = None;
                    break;
                }
                s.restore_channel = Some(side + 1);
                if let Some(request) = s.music[side].resume_request() {
                    music::dispatch(
                        s,
                        self.assets.as_ref().unwrap(),
                        host,
                        client,
                        382 + side as u16,
                        &request,
                    )?;
                    if s.wait.is_some() {
                        return Ok(VmYield::BudgetExhausted);
                    }
                }
            }
        }
        for (track, channel) in self.state.music.iter_mut().zip(music::CHANNELS) {
            track.observe(host, client, channel)?;
            track.sample(host, client, channel, now)?;
        }
        for (&channel, track) in &mut self.state.sound_slots {
            track.sample(host, client, channel, now)?;
        }
        if self
            .state
            .screen
            .sprites
            .values()
            .any(|sp| sp.tracks.sync.is_some())
        {
            self.state.screen.sync_time =
                music::position(host, client, 0)?.map(|v| v.min(i32::MAX as u64) as i32);
        }
        self.state.screen.animate(now, &mut self.state.seed)?;
        let animating_sheet = self.state.animate_sheets(now)?;
        let ids: Vec<_> = self.state.children.keys().copied().collect();
        let mut remaining = budget;
        for id in ids {
            let Some(mut child) = self.state.children.remove(&id) else {
                continue;
            };
            if child.ready()? {
                child.swap(&mut self.state);
                self.state.active_child = Some(id);
                let slice = match self.state.script.layout {
                    Layout::Single => 256,
                    // Its child routines run to their end in every frame.
                    Layout::Split => 8192,
                };
                let budget = remaining.min(slice);
                let before = self.state.machine.steps();
                let run = self.execute(host, InputFrame::default(), budget, false);
                remaining = remaining.saturating_sub(
                    self.state
                        .machine
                        .steps()
                        .saturating_sub(before)
                        .min(u64::from(budget)) as u32,
                );
                self.state.active_child = None;
                child.swap(&mut self.state);
                run.with_context(|| format!("child {id} in {}", child.name))?;
                if !child.done() {
                    self.state.children.insert(id, child);
                }
            }
            if remaining == 0 {
                break;
            }
        }
        self.execute(host, input, remaining, animating_sheet)
    }
    fn execute(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
        animating_sheet: bool,
    ) -> Result<VmYield> {
        let client = self.client;
        let now = self.state.time;
        let host_now = host.now_ms();
        if !self.poll(host, input)? {
            // A pending input or timer must not suspend frame-driven motion.
            if !self.state.children.is_empty()
                || self.state.auto
                || self.state.menu_deadline.is_some()
                || animating_sheet
                || self.state.screen.animating()
                || self.state.music.iter().any(music::Track::moving)
                || self.state.sound_slots.values().any(music::Track::moving)
            {
                return Ok(VmYield::BudgetExhausted);
            }
            return Ok(match self.state.wait {
                Some(Wait::Key | Wait::Menu { .. }) => VmYield::WaitForInput,
                Some(Wait::Time(end)) => {
                    VmYield::WaitUntil(host_now.saturating_add(end.saturating_sub(now)))
                }
                _ => VmYield::BudgetExhausted,
            });
        }
        if self.state.halted {
            return Ok(VmYield::Halted);
        }
        let assets = self.assets.as_ref().unwrap();
        let s = &mut self.state;
        let script = s.script.clone();
        let end = s.machine.steps().saturating_add(u64::from(budget));
        while s.machine.steps() < end {
            let (issued, args, texts) = match s.machine.run(
                &script,
                &mut s.vars,
                true,
                (end - s.machine.steps()) as usize,
            )? {
                Stop::End => {
                    s.halted = true;
                    return Ok(VmYield::Halted);
                }
                Stop::Budget => break,
                Stop::Call {
                    selector,
                    args,
                    texts,
                } => (selector, args, texts),
            };
            s.calls += 1;
            s.issued = Some(issued);
            let names = Names {
                script: &script,
                texts: &texts,
            };
            let (op, args) = match script.layout {
                Layout::Single => (issued, args),
                Layout::Split => {
                    s.last_selector = None;
                    match split::call(s, assets, host, client, issued, args, names)? {
                        split::Call::Known(op, args) => (op, args),
                        split::Call::Value(value) => {
                            s.machine.complete(value)?;
                            continue;
                        }
                        split::Call::Text(text) => {
                            s.machine.complete_text(text)?;
                            continue;
                        }
                        split::Call::Wait(wait) => {
                            s.wait = Some(wait);
                            break;
                        }
                    }
                }
            };
            s.last_selector = Some(op);
            let a = &args[..];
            let mut value = 0;
            match op {
                0 => {
                    let [arg] = a else {
                        bail!("expected configuration name")
                    };
                    let file = filename(names, *arg)?;
                    ensure!(
                        file.eq_ignore_ascii_case("System.dat"),
                        "unsupported NeXAS configuration {file}"
                    );
                    if s.config.is_none() {
                        s.config = Some(file);
                        value = 1;
                    }
                }
                4 => {
                    integer::<0>(a)?;
                    s.screen.options(
                        BTreeMap::from([
                            (
                                0,
                                format!("Auto advance · {}", if s.auto { "On" } else { "Off" }),
                            ),
                            (1, format!("Skip · {}", if s.skip { "On" } else { "Off" })),
                            (
                                2,
                                format!("Voice · {}", if s.suppress_voice { "Off" } else { "On" }),
                            ),
                            (3, "Back".into()),
                        ]),
                        0,
                        assets.canvas,
                    )?;
                    s.wait = Some(Wait::Settings);
                }
                5..=9 => {
                    [s.gallery_mask] = integer(a)?;
                    s.screen.gallery(op, 0, assets)?;
                    s.wait = Some(Wait::Gallery(op, 0));
                }
                2 | 3 => {
                    let initial = if op == 2 {
                        integer::<1>(a)?[0]
                    } else {
                        integer::<0>(a)?;
                        99
                    };
                    let storage = host.storage(client)?;
                    let mut options = BTreeMap::new();
                    for slot in (0..10).chain([99]) {
                        let used = storage.exists(&save::path(slot)?);
                        if op == 2 || used {
                            options.insert(
                                slot,
                                format!(
                                    "{} {slot:03}{}",
                                    if op == 2 { "Save" } else { "Load" },
                                    if used { " •" } else { "" }
                                ),
                            );
                        }
                    }
                    options.insert(1000, "Back".into());
                    s.screen.options(options, initial, assets.canvas)?;
                    s.wait = Some(Wait::Slots(op == 2));
                }
                44 | 56 => {
                    ensure!(s.active_child.is_none(), "cannot save inside a child");
                    let slot = if op == 44 {
                        integer::<0>(a)?;
                        99
                    } else {
                        integer::<1>(a)?[0]
                    };
                    if op == 56 || s.replay.is_none() {
                        s.wait = Some(save::write(&self.pool, host, client, s, slot, false)?);
                    }
                }
                45 => {
                    integer::<0>(a)?;
                    s.checkpoint = s.replay.is_none();
                }
                57 => {
                    let [slot] = integer(a)?;
                    s.wait = Some(save::read(&self.pool, host, client, assets.clone(), slot)?);
                }
                10 => {
                    let [confirm] = integer(a)?;
                    if confirm == 0 {
                        s.halted = true;
                        return Ok(VmYield::Halted);
                    }
                    s.screen.options(
                        BTreeMap::from([(0, "Continue".into()), (1, "Quit".into())]),
                        0,
                        assets.canvas,
                    )?;
                    s.wait = Some(Wait::Menu {
                        cancel: true,
                        exit: true,
                    });
                }
                // These four entries point straight to the zero epilogue.
                11 | 55 | 185 | 281 => {}
                12 => {
                    let [limit] = integer(a)?;
                    ensure!(limit != 0, "NeXAS random modulo zero");
                    value = random(&mut s.seed) % limit;
                }
                13 => {
                    let [string, index] = a else {
                        bail!("invalid byte lookup")
                    };
                    ensure!(string.tag == 1 && index.tag == 0, "invalid byte lookup");
                    let raw = names.raw(*string)?;
                    value = i32::from(raw.get(index.value as usize).copied().unwrap_or(0));
                }
                14 => {
                    // 0x44f440 raises wait bit 0x8000 until the movie owner finishes.
                    ensure!(a.len() == 3, "bad movie request");
                    let name = filename(names, a[0])?;
                    ensure!(
                        !name.contains(['/', '\\', ':'])
                            && name.to_ascii_lowercase().ends_with(".mpg"),
                        "invalid NeXAS movie name"
                    );
                    let [volume, mode] = integer(&a[1..])?;
                    ensure!(
                        (0..=100).contains(&volume) && mode == 0,
                        "unsupported NeXAS movie parameters"
                    );
                    // Short movies of the story lie in the effect archive.
                    let asset = assets
                        .path("effect", &name)
                        .unwrap_or_else(|_| format!("Movie/{name}"));
                    let asset = VfsPath::new(Mount::Asset, &asset)?;
                    let surface = host.media_request(
                        client,
                        MediaRequest::Play {
                            id: MOVIE,
                            asset: asset.relative().to_owned(),
                            looping: false,
                            audio: true,
                            gain: volume as f32 / 100.,
                        },
                    )?;
                    s.wait = Some(Wait::Movie(surface.relative().to_owned()));
                }
                16 => {
                    // 0x409490 presents one frame synchronously. Yield through the host.
                    integer::<0>(a)?;
                    s.machine.complete(0)?;
                    return Ok(VmYield::BudgetExhausted);
                }
                15 => {
                    let [time, policy] = integer(a)?;
                    // 0x43d09c decrements +0xb4 in both modes. Only a zero
                    // +0xb8 lets confirmation or skip interrupt the timer.
                    let ms = duration(time);
                    s.wait = Some(if ms == 0 {
                        Wait::Key
                    } else if policy == 0 {
                        Wait::SkippableTime(now.saturating_add(ms))
                    } else {
                        Wait::Time(now.saturating_add(ms))
                    });
                }
                1 => {
                    integer::<0>(a)?;
                    s.screen.reset();
                    s.vars.clear();
                    s.banks[0].clear();
                    s.returns.clear();
                    s.sprite_sources.clear();
                    s.pending_choices.clear();
                    s.chapter.clear();
                    s.checkpoint = false;
                    s.resume_point = None;
                    s.restored = false;
                    s.replay = None;
                }
                17 | 18 => {
                    integer::<0>(a)?;
                    s.window_flag = op == 17;
                }
                19 | 20 => {
                    integer::<0>(a)?;
                    s.history_enabled = op == 19;
                }
                21 | 32 => {
                    let [label, flag] = a else {
                        bail!("invalid notice")
                    };
                    let text = filename(names, *label)?;
                    let [modal] = integer(&[*flag])?;
                    s.screen.notice = Some(text);
                    if modal != 0 {
                        s.wait = Some(Wait::Notice);
                    }
                }
                22 => {
                    [s.event] = integer(a)?;
                }
                23 | 24 | 25 | 65..=67 => {
                    let (table, row, col) = match op {
                        23 => {
                            let [row, col] = integer(a)?;
                            (&assets.scenes, row, col)
                        }
                        24 => (&assets.event_words, integer::<1>(a)?[0], 0),
                        25 => {
                            let [row, col] = integer(a)?;
                            (
                                &assets.event_words,
                                row,
                                col.checked_add(1).context("event field overflow")?,
                            )
                        }
                        _ => (&assets.colors, integer::<1>(a)?[0], i32::from(op - 65)),
                    };
                    value = *table
                        .get(row as usize)
                        .and_then(|r| r.get(col as usize))
                        .context("invalid NeXAS table index")?;
                    if op >= 65 {
                        value = value.wrapping_shl(4);
                    }
                }
                26 => {
                    let [m, d] = integer(a)?;
                    ensure!(
                        (1..=12).contains(&m) && (1..=31).contains(&d),
                        "invalid scenario date"
                    );
                    s.calendar = Some([m, d]);
                    if s.show_calendar {
                        s.screen.date = s.calendar;
                    }
                }
                27 | 28 => {
                    integer::<0>(a)?;
                    s.show_calendar = op == 27;
                    s.screen.date = if s.show_calendar { s.calendar } else { None };
                }
                31 => {
                    integer::<0>(a)?;
                    value = s.voice_character;
                }
                34 => {
                    let [arg] = a else {
                        bail!("missing section label")
                    };
                    s.subtitle = filename(names, *arg)?;
                }
                40..=43 | 47..=49 | 51 | 53 | 54 | 58 | 59 => {
                    integer::<0>(a)?;
                    match op {
                        40 | 41 => {
                            s.skip_disabled = op == 40;
                            if s.skip_disabled {
                                s.skip = false;
                            }
                        }
                        42 | 43 => s.machine.suspend_marks = op == 42,
                        47 => value = i32::from(s.auto),
                        48 => value = input.pointer_x,
                        49 => value = input.pointer_y,
                        51 => value = i32::from(s.replay.is_some() && s.event >= 0),
                        53 | 54 => s.suppress_voice = op == 54,
                        58 => {
                            value = i32::from(
                                !s.skip_disabled
                                    && (s.skip || input.buttons_down & buttons::CTRL != 0),
                            )
                        }
                        59 => value = i32::from(s.restored),
                        _ => unreachable!(),
                    }
                }
                60..=64 => {
                    let file = filename(names, *a.first().context("missing document name")?)?
                        .replace('\\', "/");
                    if op == 60 {
                        ensure!(
                            a.len() == 3
                                && filename(names, a[1])?.is_empty()
                                && filename(names, a[2])?.is_empty(),
                            "external command arguments unavailable"
                        );
                    } else {
                        ensure!(a.len() == 1, "bad desktop request");
                    }
                    if op == 61 {
                        s.screen.notice = Some(file);
                        s.wait = Some(Wait::Notice);
                    } else if op == 60 || op == 62 {
                        let url = op == 60
                            && (file.starts_with("https://") || file.starts_with("http://"));
                        let path = if url {
                            file.clone()
                        } else {
                            assets
                                .path("system", &file)
                                .or_else(|_| assets.path("visual", &file))
                                .unwrap_or(
                                    VfsPath::new(Mount::Asset, &format!("{}/{}", self.root, file))?
                                        .relative()
                                        .to_owned(),
                                )
                        };
                        let action = if op == 62 {
                            "Set desktop wallpaper"
                        } else {
                            "Open"
                        };
                        s.screen.options(
                            BTreeMap::from([
                                (0, "Cancel".into()),
                                (1, format!("{action} · {file}")),
                            ]),
                            0,
                            assets.canvas,
                        )?;
                        s.wait = Some(Wait::ConfirmDesktop(op, path));
                    } else {
                        let path = VfsPath::new(Mount::Asset, &format!("{}/{}", self.root, file))?;
                        let storage = host.storage(client)?;
                        if let Some(metadata) = storage.metadata(Mount::Asset, path.relative())? {
                            value = if op == 63 {
                                i32::from(!metadata.is_directory)
                            } else {
                                i32::try_from(metadata.size.unwrap_or(0))
                                    .context("file size overflow")?
                            };
                        }
                    }
                }
                29 => {
                    let [id] = integer(a)?;
                    let key = [
                        "Cursor", "Select", "Cancel", "Fail", "Menu", "Save", "Start", "Mascot",
                    ]
                    .get(id as usize)
                    .context("bad system sound")?;
                    let file = format!("SystemSE_{key}.ogg");
                    s.wait = Some(play(
                        host,
                        client,
                        &assets.path("system", &file)?,
                        1,
                        false,
                        100,
                    )?);
                }
                35 | 36 => {
                    integer::<0>(a)?;
                    let mask = if op == 35 { 0x400 } else { 0x800 };
                    if s.message_mode.is_some_and(|m| m & mask != 0) {
                        s.message_mode = Some(1);
                    }
                }
                50 => {
                    // 0x44f790 formats into a stack buffer discarded by the epilogue.
                    ensure!(a.len() == 9, "bad diagnostic arguments");
                    filename(names, a[0])?;
                    integer::<8>(&a[1..])?;
                }
                30 => {
                    let [cue, character] = integer(a)?;
                    // A negative number means the character of the title. A voice
                    // that no archive has stays silent.
                    let character = if character < 0 {
                        s.voice_character
                    } else {
                        character
                    };
                    let cue = cue.checked_add(1).context("voice cue")?;
                    if character >= 0
                        && let Some(path) =
                            assets.system_voice(&format!("SystemVoice{character:02}{cue:02}"))
                    {
                        s.wait = Some(play(host, client, &path, 1, false, 100)?);
                    }
                }
                33 => {
                    let [name] = a else {
                        bail!("bad NeXAS chapter name")
                    };
                    s.chapter = filename(names, *name)?;
                }
                37 => {
                    s.restored = false;
                    integer::<0>(a)?;
                }
                52 => {
                    integer::<0>(a)?;
                    value = i32::from(s.replay.is_some());
                }
                38 => {
                    integer::<0>(a)?;
                    s.input_override = None;
                }
                39 => {
                    let [arg, enabled] = integer(a)?;
                    s.input_override = Some((arg, enabled != 0));
                }
                46 => s.wait = Some(Wait::Clock(host.begin_civil_time(client)?, integer(a)?)),
                68 | 77 => {
                    let (id, path, [x, y, flags, mode, r, g, b]) = if op == 68 {
                        ensure!(a.len() == 9, "bad picture arguments");
                        (
                            integer::<1>(&a[..1])?[0],
                            assets.path("system", &filename(names, a[1])?)?,
                            integer(&a[2..])?,
                        )
                    } else {
                        ensure!(a.len() == 10, "bad visual picture arguments");
                        let [id, index] = integer(&a[..2])?;
                        let base = assets
                            .visuals
                            .get(index as usize)
                            .context("invalid visual")?;
                        let prefix = filename(names, a[2])?;
                        (
                            id,
                            assets.path("visual", &format!("{prefix}{base}"))?,
                            integer(&a[3..])?,
                        )
                    };
                    ensure!((0..512).contains(&id), "bad sprite slot");
                    let paint = screen::Paint::parse(mode, r, g, b)?;
                    let meta = host.image_metadata(client)?;
                    let key = path.clone();
                    let task = self.pool.spawn(move |cancel| {
                        cancel.check()?;
                        Ok(meta.size(&key)?)
                    })?;
                    s.wait = Some(Wait::Picture(id, path, [x, y], flags, paint, task));
                }
                69 | 70 => {
                    ensure!(a.len() == if op == 69 { 6 } else { 7 }, "bad SPM arguments");
                    let [id] = integer(&a[..1])?;
                    ensure!((0..512).contains(&id), "bad sprite slot");
                    let name = filename(names, a[1])?;
                    let [frame, phase, x, y, flags] = if op == 70 {
                        integer(&a[2..])?
                    } else {
                        let [f, x, y, flags] = integer(&a[2..])?;
                        [f, 0, x, y, flags]
                    };
                    let args = [id, frame, phase, x, y, flags];
                    if s.sheets.contains_key(&name) {
                        s.bind(name, args, now)?;
                    } else {
                        let task = load_atlas(
                            &self.pool,
                            host,
                            client,
                            assets.clone(),
                            "system",
                            name.clone(),
                        )?;
                        s.wait = Some(Wait::Atlas(name, task, args));
                    }
                }
                71..=76 => {
                    let (id, picture) = picture::create(op, a, names, &s.screen)?;
                    s.screen.sprites.insert(id, picture);
                    s.sprite_sources.remove(&id);
                }
                78 => {
                    let [id, delayed] = integer(a)?;
                    s.screen.sprites.retain(|key, sp| {
                        if id >= 0 && *key != id {
                            return true;
                        }
                        sp.remove = true;
                        delayed != 0 && moving(sp, 110)
                    });
                }
                79 => {
                    // 0x447000 either resets the motion queue or appends a target.
                    let [id, time, x, y, queue, wait] = integer(a)?;
                    // 0x476340 selects triangular acceleration or deceleration by high word.
                    use crysirror_scene::layer::Easing;
                    let easing = match time >> 16 {
                        0 => Easing::Linear,
                        1 => Easing::EaseIn,
                        2 => Easing::EaseOut,
                        mode => bail!("unsupported picture motion curve {mode}"),
                    };
                    if let Some(sp) = s.screen.sprites.get_mut(&id) {
                        sp.tracks.stop_drift();
                        sp.pos.move_to(
                            sp.tracks.clock(now),
                            duration(time),
                            [x, y],
                            queue != 0,
                            easing,
                        )?;
                        if wait != 0 && sp.pos.moving() {
                            s.wait = Some(Wait::Motion(id, 111));
                        }
                    }
                }
                80..=99 | 101..=103 | 105 | 106 | 129..=131 => {
                    let (slot, args) = a.split_first().context("missing picture slot")?;
                    let [id] = integer(std::slice::from_ref(slot))?;
                    if let Some(sprite) = s.screen.sprites.get_mut(&id) {
                        let (kind, wait) = sprite.tracks.command(op, args, now)?;
                        if wait {
                            s.wait = Some(Wait::Motion(id, 110 + kind));
                        }
                    }
                }
                100 => {
                    let (slot, rest) = a.split_first().context("missing sprite slot")?;
                    let [id] = integer(std::slice::from_ref(slot))?;
                    if let Some(sp) = s.screen.sprites.get_mut(&id) {
                        if sp.opacity != 255 {
                            sp.tracks.initial_alpha(sp.opacity);
                            sp.opacity = 255;
                        }
                        let (_, wait) = sp.tracks.command(op, rest, now)?;
                        if wait {
                            s.wait = Some(Wait::Motion(id, 126));
                        }
                    }
                }
                104 | 107 => {
                    let (arg, rest) = a.split_first().context("missing picture id")?;
                    let [id] = integer(std::slice::from_ref(arg))?;
                    if let Some(sp) = s.screen.sprites.get_mut(&id) {
                        if op == 104 {
                            let [x, y, begin, end] = integer(rest)?;
                            sp.tracks.sync = Some([x, y, begin, end]);
                        } else {
                            sp.tracks.tile = integer::<2>(rest)?.map(|v| v != 0);
                        }
                    }
                }
                128 => {
                    let [pause] = integer(a)?;
                    for f in s.screen.effects.fields.values_mut() {
                        f.pause(now, pause != 0);
                    }
                    for sp in s.screen.sprites.values_mut() {
                        sp.tracks.pause(now, pause != 0);
                    }
                }
                143 => {
                    let [start, end] = integer(a)?;
                    ensure!(
                        (0..512).contains(&start) && (0..512).contains(&end),
                        "bad sprite range"
                    );
                    value = picture::vacant(&s.screen, start, end);
                }
                108 => {
                    let [id, enabled, _, _, _] = integer(a)?;
                    s.screen
                        .sprites
                        .get_mut(&id)
                        .context("missing button sprite")?
                        .button = enabled != 0;
                }
                109 => {
                    let [id, flags] = integer(a)?;

                    if let Some(sp) = s.screen.sprites.get_mut(&id) {
                        sp.tracks.flags = flags;
                        sp.button = false;
                    }
                }
                110..=127 => {
                    let [id, mode] = integer(a)?;
                    if mode != 0 {
                        for (key, sp) in &mut s.screen.sprites {
                            if id < 0 || *key == id {
                                sp.tracks.barrier(op - 110)?;
                            }
                        }
                    } else if s
                        .screen
                        .sprites
                        .iter()
                        .any(|(key, sp)| (id < 0 || id == *key) && moving(sp, op))
                    {
                        s.wait = Some(Wait::Motion(id, op));
                    }
                }
                133..=141 => {
                    let [id] = integer(a)?;
                    ensure!((0..512).contains(&id), "invalid picture query");
                    value = if op == 133 {
                        s.sprite_sources
                            .get(&id)
                            .filter(|_| s.screen.sprites.contains_key(&id))
                            .map_or(-1, |src| src.action)
                    } else {
                        s.screen.sprites.get(&id).map_or(0, |sp| sp.query(op))
                    };
                }
                132 => {
                    let [id, frame, mode] = integer(a)?;
                    ensure!(mode >= -1, "unsupported SPM frame transition");
                    let src = s
                        .sprite_sources
                        .get_mut(&id)
                        .context("unbound SPM sprite")?;
                    let atlas = &s.sheets[&src.name];
                    let (_, period) = atlas.sheet.sample(frame, 0)?;
                    if mode >= 0 {
                        src.start = now.saturating_sub((mode as u64 * 1000).div_ceil(60));
                    } else if period != src.period {
                        src.start = now;
                    }
                    let (raw, _) = atlas.sheet.sample(
                        frame,
                        now.saturating_sub(src.start).saturating_mul(60) / 1000,
                    )?;
                    let [x, y] = src.origin;
                    s.screen
                        .sprites
                        .get_mut(&id)
                        .context("missing SPM sprite")?
                        .parts = Sprite::new(atlas, raw, x, y)?.parts;
                    src.frame = raw;
                    src.action = frame;
                    src.period = period;
                }
                142 => {
                    // 0x43e859 compares slot +0x60 against the unused value -1.
                    let [id] = integer(a)?;
                    ensure!((0..512).contains(&id), "invalid picture query");
                    value = i32::from(s.screen.sprites.get(&id).is_some_and(|sp| !sp.remove));
                }
                144 => {
                    ensure!(a.len() == 5, "bad particle field");
                    let [id] = integer(&a[..1])?;
                    ensure!((0..1000).contains(&id), "invalid particle field slot");
                    let name = filename(names, a[1])?;
                    s.wait = Some(Wait::Field(
                        id,
                        integer(&a[2..])?,
                        load_atlas(&self.pool, host, client, assets.clone(), "system", name)?,
                    ));
                }
                145 => {
                    let [id] = integer(a)?;
                    s.screen
                        .effects
                        .fields
                        .retain(|key, _| id >= 0 && *key != id);
                }
                146..=156 => {
                    let (arg, rest) = a.split_first().context("missing emitter ID")?;
                    let [id] = integer(std::slice::from_ref(arg))?;
                    if let Some(field) = s.screen.effects.fields.get_mut(&id)
                        && field.command(op, rest, now)?
                    {
                        s.wait = Some(Wait::FieldAlpha(id));
                    }
                }
                157 => {
                    let [id] = integer(a)?;
                    value = i32::from(s.screen.effects.fields.contains_key(&id));
                }
                158 => {
                    ensure!(a.len() == 13, "invalid child script");
                    let [id] = integer(&a[..1])?;
                    ensure!(
                        (0..100).contains(&id) && s.active_child.is_none(),
                        "invalid or nested child slot"
                    );
                    if !s.children.contains_key(&id) {
                        let mut name = filename(names, a[1])?;
                        if name.to_ascii_lowercase().ends_with(".src") {
                            name.truncate(name.len() - 4);
                            name.push_str(".bin");
                        }
                        let path = assets.path("script", &name)?;
                        let storage = host.storage(client)?;
                        let task = self.pool.spawn(move |cancel| {
                            assets::script(storage.as_ref(), &path, &|| cancel.check())
                        })?;
                        s.wait = Some(Wait::Receiver(
                            id,
                            name,
                            integer(&a[2..5])?,
                            integer(&a[5..])?,
                            task,
                        ));
                    }
                }
                159 => {
                    let [id] = integer(a)?;
                    for (&key, child) in &mut s.children {
                        if id < 0 || id == key {
                            child.close();
                        }
                    }
                }
                160 => {
                    let [id] = integer(a)?;
                    value = i32::from(s.active_child == Some(id) || s.children.contains_key(&id));
                }
                161..=165 => {
                    let (id, path) = receivers::preload(op, a, names, assets)?;
                    let storage = host.storage(client)?;
                    let name = path.clone();
                    let task = self.pool.spawn(move |cancel| {
                        Ok(assets::read(storage.as_ref(), &name, &|| cancel.check())?.into())
                    })?;
                    s.wait = Some(Wait::Preload(id, path, task));
                }
                166 => {
                    let [id] = integer(a)?;
                    let storage = host.storage(client)?;
                    if id < 0 {
                        for (_, path) in std::mem::take(&mut s.preloads) {
                            receivers::release(storage.as_ref(), &s.preloads, &path)?;
                        }
                    } else if let Some(old) = s.preloads.remove(&id) {
                        receivers::release(storage.as_ref(), &s.preloads, &old)?;
                    }
                }
                167 => {
                    let [id] = integer(a)?;
                    value = i32::from(s.preloads.contains_key(&id));
                }
                168 => {
                    // 0x44ae00 fills the indexed text slots before the 0x20000 wait.
                    let [slot, label, flags] = a else {
                        bail!("invalid NeXAS choice")
                    };
                    let [id, flags] = integer(&[*slot, *flags])?;
                    ensure!(
                        (0..16).contains(&id) && flags == 0,
                        "unsupported choice slot or flags"
                    );
                    s.pending_choices.insert(id, filename(names, *label)?);
                }
                169 | 170 => {
                    let [initial, cancel, time, policy] = if op == 169 {
                        integer(a)?
                    } else {
                        let [c, t] = integer(a)?;
                        [s.screen.focus.unwrap_or(0), c, t, 1]
                    };
                    s.menu_deadline = (time != 0).then(|| now.saturating_add(duration(time)));
                    if policy != 0 {
                        s.history_enabled = true;
                    }
                    if !s.pending_choices.is_empty() {
                        s.screen.options(
                            std::mem::take(&mut s.pending_choices),
                            initial,
                            assets.canvas,
                        )?;
                    } else {
                        ensure!(!s.screen.choices.is_empty(), "missing choice set");
                    }
                    s.wait = Some(Wait::Menu {
                        cancel: cancel != 0,
                        exit: false,
                    });
                }
                171 => {
                    let [_, initial, cancel, time, _history] = integer(a)?;
                    s.menu_deadline = (time != 0).then(|| now.saturating_add(duration(time)));
                    ensure!(
                        s.screen.sprites.values().any(|sp| sp.button),
                        "no active NeXAS buttons"
                    );
                    s.screen.focus = Some(initial);
                    s.screen.choose(InputFrame::default(), false);
                    s.wait = Some(Wait::Menu {
                        exit: false,
                        cancel: cancel != 0,
                    });
                }
                172 => {
                    let [event, x, y] = integer(a)?;
                    let name = assets
                        .titles
                        .get(event as usize)
                        .context("invalid event title")?;
                    s.screen.event_title = Some((name.clone(), [x, y]));
                }
                173 => {
                    integer::<0>(a)?;
                    s.screen.event_title = None;
                }
                174 => {
                    let [index, mode, r, g, b] = integer(a)?;
                    s.screen.paint = screen::Paint::parse(mode, r, g, b)?;
                    let file = assets
                        .visuals
                        .get(index as usize)
                        .context("bad visual index")?;
                    // 0x423847 and 0x4238b5 reflect the visual viewport independently.

                    s.screen.visual = Some(assets.path("visual", file)?);
                    s.screen.reset_zoom();
                    s.screen.visual_opacity = None;
                    s.screen.dim = None;
                }
                175 => {
                    integer::<0>(a)?;
                    s.screen.visual = None;
                    s.screen.reset_zoom();
                }
                176 => {
                    let [time, x, y, cx, cy, wait] = integer(a)?;
                    ensure!((0..=65535).contains(&time), "unsupported NeXAS zoom curve");
                    s.screen
                        .zoom_to(now, duration(time), [x, y], [cx, cy], assets.canvas)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Visual(181));
                    }
                }
                177 => {
                    let [time, mode, alpha, radius, count, wait] = integer(a)?;
                    s.screen
                        .visual_blur
                        .set(now, [time, mode, alpha, radius, count], false)?;
                    if wait != 0 && s.screen.visual_busy(182) {
                        s.wait = Some(Wait::Visual(182));
                    }
                }
                178 | 179 => {
                    let [time, alpha, wait] = integer(a)?;
                    ensure!((0..=100).contains(&alpha), "invalid visual alpha");
                    if s.screen.brighten != (op == 179) {
                        s.screen.visual_opacity = None;
                    }
                    s.screen.brighten = op == 179;
                    s.screen.dim = Some(crysirror_scene::animation::ScalarTween::new(
                        s.screen
                            .visual_opacity
                            .unwrap_or(if op == 179 { 0 } else { 255 })
                            as f32,
                        alpha as f32 * 2.55,
                        now,
                        duration(time),
                        Default::default(),
                    )?);
                    if wait != 0 {
                        s.wait = Some(Wait::Visual(op + 5));
                    }
                }
                180..=184 => {
                    integer::<0>(a)?;
                    if s.screen.visual_busy(op) {
                        s.wait = Some(Wait::Visual(op));
                    }
                }
                186..=223 => {
                    let [time, mode, background] = match op {
                        193..=206 => {
                            let [
                                time,
                                from_angle,
                                from_x,
                                from_y,
                                px,
                                py,
                                to_angle,
                                to_x,
                                to_y,
                                qx,
                                qy,
                                bg,
                            ] = match op {
                                206 => integer(a)?,
                                199 => {
                                    let [t, x, y, cx, cy, u, v, dx, dy, bg] = integer(a)?;
                                    [t, 0, x, y, cx, cy, 0, u, v, dx, dy, bg]
                                }
                                _ => {
                                    let [t, angle, x, y, cx, cy, bg] = if op < 200 {
                                        let [t, x, y, cx, cy, bg] = integer(a)?;
                                        [t, 0, x, y, cx, cy, bg]
                                    } else {
                                        integer(a)?
                                    };
                                    if (if op < 200 { op - 193 } else { op - 200 }) % 2 == 0 {
                                        [t, angle, x, y, cx, cy, 0, 100, 100, cx, cy, bg]
                                    } else {
                                        [t, 0, 100, 100, cx, cy, angle, x, y, cx, cy, bg]
                                    }
                                }
                            };
                            s.screen
                                .zoom_to(now, 0, [from_x, from_y], [px, py], assets.canvas)?;
                            s.screen.zoom_to(
                                now,
                                duration(time),
                                [to_x, to_y],
                                [qx, qy],
                                assets.canvas,
                            )?;
                            s.screen.visual_angle.go(now, 0, [from_angle, 0], false)?;
                            s.screen
                                .visual_angle
                                .go(now, duration(time), [to_angle, 0], false)?;
                            [time, 0, bg]
                        }
                        214..=219 | 221 | 222 => integer(a)?,
                        220 | 223 => {
                            let [time, outgoing, incoming, bg] = integer(a)?;
                            ensure!(
                                (0..=8).contains(&outgoing) && (0..=8).contains(&incoming),
                                "invalid slide vectors"
                            );
                            [time, if outgoing == 0 { incoming } else { outgoing }, bg]
                        }
                        _ => {
                            let [time, bg] = integer(a)?;
                            [time, 0, bg]
                        }
                    };
                    s.screen.scene_change(op, mode, now, duration(time))?;
                    if background == 0 {
                        s.wait = Some(Wait::Transition);
                    }
                }
                224 | 225 => {
                    let [time, bg] = integer(a)?;
                    let ms = duration(time);
                    let [w, h] = assets.canvas;
                    // 0x495685 traverses 20-pixel cells, sweeping a 256-level
                    // feather over the canvas. Submit one rule texel per cell.
                    let columns = w.div_ceil(20);
                    let rows = h.div_ceil(20);
                    let mut data = Vec::with_capacity((columns * rows * 4) as usize);
                    for y in 0..rows {
                        for x in 0..columns {
                            let d = (x * 20 + y * 20 / rows).min(w);
                            let level = (d * 255 / w) as u8;
                            let g = if op == 224 { 255 - level } else { level };
                            data.extend_from_slice(&[g, g, g, 255]);
                        }
                    }
                    let path = host.upload_rgba(client, u32::from(op), columns, rows, &data)?;
                    s.screen.cover = if op == 225 { 255 } else { 0 };
                    s.screen.white = false;
                    s.screen.dissolve = Some((
                        ms,
                        json!({"kind":"mask","asset":path.relative(),"vague":(256*255/w).clamp(1,4096)}),
                    ));
                    s.screen.transition_end = Some(now.saturating_add(ms));
                    if bg == 0 {
                        s.wait = Some(Wait::Transition);
                    }
                }
                231..=234 => {
                    let [time, mode, background] = integer(a)?;
                    s.screen.flip(now, duration(time), mode, op % 2 == 1)?;
                    s.screen.white = op >= 233;
                    if background == 0 {
                        s.wait = Some(Wait::Transition);
                    }
                }
                235..=239 => {
                    let [time, amplitude, frequency, bg] = integer(a)?;
                    s.screen
                        .rings(op, now, duration(time), amplitude, frequency)?;
                    if bg == 0 {
                        s.wait = Some(Wait::Transition);
                    }
                }
                226..=230 => {
                    let [time, mode, background] = integer(a)?;
                    ensure!(
                        (0..=0x7ffff).contains(&mode),
                        "unsupported NeXAS rule flags {mode}"
                    );
                    let id = u32::from(mode as u16) + 1;
                    let path = assets.path("system", &format!("Rule{id:02}.fil"))?;
                    let canvas = assets.canvas;
                    let storage = host.storage(client)?;
                    s.wait = Some(Wait::Rule {
                        selector: op,
                        ms: duration(time),
                        id,
                        wait: background == 0,
                        task: self.pool.spawn(move |cancel| {
                            let check = || cancel.check();
                            let bytes = assets::read(storage.as_ref(), &path, &check)?;
                            assets::rule(&bytes, canvas, mode as u32 >> 16, &check)
                        })?,
                    });
                }
                240 => {
                    integer::<0>(a)?;
                    if s.screen.fade.is_some() || s.screen.transition_end.is_some() {
                        s.wait = Some(Wait::Transition);
                    }
                }
                241 | 242 => {
                    let [time, level, wait] = integer(a)?;
                    s.screen.tint(op, time, level, now)?;
                    if wait != 0 && s.screen.tint_moving() {
                        s.wait = Some(Wait::Camera(267));
                    }
                }
                243 | 244 => {
                    let [time, r, g, b, wait] = integer(a)?;
                    s.screen.tint_rgb(op == 244, time, [r, g, b], now)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(267));
                    }
                }
                245 => {
                    let [time, mode, amplitude, interval, wait] = integer(a)?;
                    s.screen.quake = if amplitude == 0 {
                        None
                    } else {
                        Some(quake::Quake::new(now, time, mode, amplitude, interval)?)
                    };
                    s.screen.shake_offset = [0; 2];
                    if wait != 0 {
                        s.wait = Some(Wait::Time(now.saturating_add(duration(time))));
                    }
                }
                246..=251 => {
                    let [time, h, p, r, wait] = if op < 250 {
                        integer(a)?
                    } else {
                        let [t, h, r, w] = integer(a)?;
                        [t, h, 4, r, w]
                    };
                    let i = usize::from(op - 246);
                    s.screen.wave[i].command(now, time, h, p, r, matches!(op, 247 | 248 | 251))?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(op + 23));
                    }
                }
                252 => {
                    let [t, mode, alpha, radius, count, wait] = integer(a)?;
                    s.screen
                        .blur
                        .set(now, [t, mode, alpha, radius, count], false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(275));
                    }
                }
                253 | 254 | 256 => {
                    let (track, t, goal, wait) = match op {
                        253 => {
                            let [t, v, w] = integer(a)?;
                            (&mut s.screen.uniform, t, [v.saturating_sub(100), 0], w)
                        }
                        254 => {
                            let [t, x, y, w] = integer(a)?;
                            (&mut s.screen.offset, t, [x, y], w)
                        }
                        _ => {
                            let [t, v, w] = integer(a)?;
                            (&mut s.screen.rotation, t, [v, 0], w)
                        }
                    };
                    track.go(now, duration(t), goal, false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(op + 23));
                    }
                }
                257 => {
                    let [time, x, y, wait] = integer(a)?;
                    s.screen.tilt.go(now, duration(time), [x, y], false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(280));
                    }
                }
                258..=260 => {
                    let [time, size, angle, level, wait] = match op {
                        258 => {
                            let [t, s, w] = integer(a)?;
                            [t, s, 0, 0, w]
                        }
                        259 => integer(a)?,
                        _ => {
                            let [t, s, v, w] = integer(a)?;
                            [t, 0, v, s, w]
                        }
                    };
                    s.screen
                        .grain
                        .go(now, duration(time), [angle, level], false)?;
                    ensure!((0..256).contains(&size), "invalid scene sampling scale");
                    s.screen
                        .mosaic
                        .go(now, duration(time), [256 - 256 / (size + 1), 0], false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(281));
                    }
                }
                255 => {
                    let [time, x, y, cx, cy, wait] = integer(a)?;
                    ensure!(
                        (1..=1600).contains(&x) && (1..=1600).contains(&y),
                        "invalid screen scale"
                    );
                    s.screen.camera_pivot = [cx, cy];
                    s.screen
                        .camera
                        .go(now, duration(time), [x - 100, y - 100], false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(278));
                    }
                }
                261 => {
                    let [time, x, y, wait] = if a.len() == 4 {
                        integer(a)?
                    } else {
                        let [t, x, y, w, _] = integer(a)?;
                        [t, x, y, w]
                    };
                    s.screen.pan.go(now, duration(time), [x, y], false)?;
                    if wait != 0 {
                        s.wait = Some(Wait::Camera(282));
                    }
                }
                262 | 265 | 266 => {
                    let (index, len) = match op {
                        262 => (0, 3),
                        265 => (1, 6),
                        _ => (2, 5),
                    };
                    ensure!(
                        a.len() == len && a.iter().all(|arg| arg.tag == 0),
                        "invalid camera register"
                    );
                    let params: Vec<_> = a[1..len - 1].iter().map(|arg| arg.value).collect();
                    let ramp = &mut s.screen.effects.registers[index];
                    ramp.set(now, a[0].value, &params)?;
                    if a[len - 1].value != 0 && ramp.busy() {
                        s.wait = Some(Wait::Camera(op + 21));
                    }
                }
                263 | 264 => {
                    let file = if op == 263 {
                        "SpeedLine.png"
                    } else {
                        "RadialLine.png"
                    };
                    if s.screen
                        .effects
                        .set_lines(op, now, assets.path("system", file)?, a)?
                    {
                        s.wait = Some(Wait::Camera(op + 21));
                    }
                }
                267..=280 | 282..=287 => {
                    integer::<0>(a)?;
                    s.wait = Some(Wait::Camera(op));
                }
                288 | 289 | 292 | 293 => {
                    let (show, name) = stage::Show::parse(op, a, assets)?;
                    s.wait = Some(Wait::Stand(
                        show,
                        load_atlas(&self.pool, host, client, assets.clone(), "stand", name)?,
                    ));
                }
                290 | 291 | 294..=330 => {
                    s.wait = s.screen.stage.command(op, a, now, assets)?;
                }
                331..=342 => {
                    let [id] = integer(a)?;
                    value = s.screen.stage.query(op, id, assets.slot(id)?)?;
                }
                347 => {
                    integer::<0>(a)?;
                    s.screen.dialogue = None;
                }
                348 => {
                    integer::<0>(a)?;
                    s.wait = Some(Wait::Key);
                }
                349 => {
                    s.message_flags = integer(a)?;
                    s.screen.message_color = Some(s.message_flags.map(|v| v.clamp(0, 255) as u8));
                }
                343 => {
                    let [mode, _] = integer(a)?;
                    s.message_mode = Some(mode);
                    s.screen.dialogue = None;
                }
                344 => {
                    if !a.is_empty() {
                        integer::<1>(a)?;
                    }
                    s.message_mode = None;
                    s.screen.dialogue = None;
                }
                345 | 346 => {
                    let line = if op == 345 {
                        ensure!(a.len() == 4, "bad NeXAS dialogue");
                        let [_speaker, index] = integer(&a[..2])?;
                        let speaker = filename(names, a[2])?;
                        let line = filename(names, a[3])?;
                        let mut dialogue = screen::Dialogue::new(speaker);
                        // Files with functions give the stand whose face shows.
                        dialogue.face = (script.layout == Layout::Split)
                            .then(|| assets.faces.get(usize::try_from(index).ok()?))
                            .flatten()
                            .and_then(|file| assets.path("face", file).ok());
                        s.screen.dialogue = Some(dialogue);
                        line
                    } else {
                        // 0x445900 appends to the current line and sets wait bit 4.
                        ensure!(a.len() == 1, "bad NeXAS dialogue continuation");
                        filename(names, a[0])?
                    };
                    let (cue, body) = message(&line, script.layout)?;
                    s.screen
                        .dialogue
                        .as_mut()
                        .context("NeXAS continuation without dialogue")?
                        .append(&body, |file| assets.path("face", file))?;
                    let cue = cue.filter(|_| !s.suppress_voice);
                    // A line without its voice file goes on in silence.
                    s.wait = Some(match cue.and_then(|cue| assets.voice(&cue)) {
                        Some(path) => {
                            s.cue_time[1] = 0;
                            play(host, client, path, 80, false, 100)?
                        }
                        None => Wait::Key,
                    });
                }
                350..=361 => {
                    let bank = &mut s.banks[usize::from((op - 350) / 2)];
                    if op % 2 == 0 {
                        let (key, v, persist) = if op == 350 {
                            let [k, v] = integer(a)?;
                            (k, v, 0)
                        } else {
                            let [k, v, p] = integer(a)?;
                            (k, v, p)
                        };
                        ensure!((0..65536).contains(&key), "invalid flag slot {key}");
                        if bank.get(&key).copied().unwrap_or(0) != v {
                            bank.insert(key, v);
                            if persist != 0 {
                                let mut persistent = s.banks.clone();
                                persistent[0].clear();
                                let storage = host.storage(client)?;
                                s.wait = Some(Wait::Saving(self.pool.spawn(move |cancel| {
                                    let bytes = serde_json::to_vec(&persistent)?;
                                    cancel.check()?;
                                    storage.write_atomic(
                                        &VfsPath::new(Mount::Save, "nexas-flags.json")?,
                                        &bytes,
                                    )?;
                                    Ok(())
                                })?));
                            }
                        }
                    } else {
                        let [key] = integer(a)?;
                        ensure!((0..65536).contains(&key), "invalid flag slot {key}");
                        value = bank.get(&key).copied().unwrap_or(0);
                    }
                }
                362 | 363 | 365 => {
                    let (mut name, label, args) = if op == 363 {
                        ensure!(a.len() == 9, "bad event jump");
                        let [id] = integer(&a[..1])?;
                        let (name, label) = assets
                            .events
                            .get(id as usize)
                            .context("unknown NeXAS event")?;
                        s.returns.clear();
                        s.replay = Some(id);
                        (name.clone(), *label, integer(&a[1..])?)
                    } else {
                        ensure!(a.len() == 10, "bad external call");
                        let [label] = integer(&a[1..2])?;
                        (filename(names, a[0])?, label as u32, integer(&a[2..])?)
                    };
                    if name.to_ascii_lowercase().ends_with(".src") {
                        name.truncate(name.len() - 4);
                        name.push_str(".bin");
                    }
                    ensure!(s.returns.len() < 16, "NeXAS return stack overflow");
                    let path = assets.path("script", &name)?;
                    let storage = host.storage(client)?;
                    let task = self.pool.spawn(move |cancel| {
                        assets::script(storage.as_ref(), &path, &|| cancel.check())
                    })?;
                    s.wait = Some(Wait::Script {
                        task,
                        name,
                        label,
                        args,
                        save: op == 365,
                    });
                }
                364 | 366 => {
                    let [label, p0, p1, p2, p3, p4, p5, p6, p7] = integer(a)?;
                    if op == 366 {
                        ensure!(s.returns.len() < 16, "NeXAS return stack overflow");
                        s.returns.push(Return::Local(s.machine.site()));
                    }
                    s.machine.enter(
                        &script,
                        &mut s.vars,
                        label as u32,
                        [p0, p1, p2, p3, p4, p5, p6, p7],
                    )?;
                    continue;
                }
                367 => {
                    integer::<0>(a)?;
                    let site = s.returns.pop().context("empty NeXAS return stack")?;
                    match site {
                        Return::Local(site) => s.machine.resume_after(&script, site)?,
                        Return::External {
                            script,
                            name,
                            machine,
                            vars,
                        } => {
                            s.script = script;
                            s.name = name;
                            s.machine = machine;
                            // Shared variables keep what the called file wrote.
                            s.vars.local = vars.local;
                            s.machine.complete(0)?;
                            break;
                        }
                    }
                    continue;
                }
                368 => {
                    let [character, name] = a else {
                        bail!("invalid voice request")
                    };
                    [s.voice_character] = integer(std::slice::from_ref(character))?;
                    let cue = filename(names, *name)?;
                    if let Some(path) = assets.voice(&cue) {
                        s.cue_time[1] = 0;
                        s.wait = Some(play(host, client, path, 80, false, 100)?);
                    }
                }
                369 => {
                    integer::<0>(a)?;
                    host.submit_audio(
                        client,
                        AudioRequest::Stop {
                            channel: 80,
                            fade_ms: 200.,
                        },
                    )?;
                }
                370 => {
                    [s.voice_character] = integer(a)?;
                }
                372..=374 => {
                    let (channel, rest) = if op == 372 {
                        (2, a)
                    } else {
                        let (slot, rest) = a.split_first().context("missing sound slot")?;
                        ensure!(
                            slot.tag == 0 && (0..64).contains(&slot.value),
                            "invalid sound slot"
                        );
                        (3 + slot.value as u32, rest)
                    };
                    ensure!(
                        rest.len() == if op == 374 { 7 } else { 5 },
                        "bad named sound arguments"
                    );
                    let file = format!("{}.ogg", filename(names, rest[0])?);
                    // The SE constructor at 0x42019c uses the same timed
                    // initial/target gain layout as paired BGM playback.
                    let [time, target, initial, pan, rate, repeat] = if op == 374 {
                        integer(&rest[1..])?
                    } else {
                        let [gain, pan, rate, repeat] = integer(&rest[1..])?;
                        [0, gain, gain, pan, rate, repeat]
                    };
                    let path = assets
                        .path("se", &file)
                        .or_else(|_| assets.path("system", &file))?;
                    let args = [0, time, target, initial, pan, rate, 0]
                        .map(|value| Argument { tag: 0, value });
                    let (_, _, mut parameters, fade) =
                        music::parameters(384, &args, if repeat != 0 { 0 } else { -1 })?;
                    parameters.bus = crysirror_core::service::PcmBus::Sfx;
                    let ticket = host.begin_audio(
                        client,
                        AudioRequest::PlayAsset {
                            channel,
                            source: AudioAsset {
                                path: VfsPath::new(Mount::Asset, &path)?,
                                frame_limit: None,
                            },
                            intro: None,
                            parameters,
                        },
                    )?;
                    s.wait = Some(Wait::Audio(
                        ticket,
                        fade.map(|(gain, ms)| (channel, gain, ms)),
                    ));
                    s.sound_slots
                        .insert(channel, music::Track::sound(rate as f32 / 100.));
                }
                376..=378 => {
                    let [slot, time, v] = integer(a)?;
                    ensure!((0..64).contains(&slot), "invalid sound slot");
                    let channel = slot as u32 + 3;
                    if let Some(track) = s.sound_slots.get_mut(&channel)
                        && let Some(request) = track.adjust(op, channel, time, v, now)?
                    {
                        host.submit_audio(client, request)?;
                    }
                }
                381 => {
                    let [slot] = integer(a)?;
                    ensure!((0..64).contains(&slot), "invalid sound slot");
                    value = i32::from(s.sound_slots.contains_key(&(3 + slot as u32)));
                }
                375 | 379 | 380 => {
                    let (slot, time, blocking) = match op {
                        375 => {
                            let [slot, time, wait] = integer(a)?;
                            (slot, time, wait != 0)
                        }
                        _ => {
                            let [slot] = integer(a)?;
                            (slot, 0, op == 380)
                        }
                    };
                    ensure!((-1..64).contains(&slot), "invalid sound slot");
                    let channels = if slot < 0 {
                        s.sound_slots.keys().copied().collect()
                    } else {
                        vec![slot as u32 + 3]
                    };
                    for &channel in &channels {
                        if op != 380 {
                            host.submit_audio(
                                client,
                                AudioRequest::Stop {
                                    channel,
                                    fade_ms: duration(time) as f32,
                                },
                            )?;
                            s.sound_slots.remove(&channel);
                        }
                    }
                    if blocking {
                        s.wait = Some(Wait::Playing(channels));
                    }
                }
                371 | 402 => {
                    let [target, relative] = integer(a)?;
                    let side = usize::from(op == 371);
                    let channel = [music::CHANNELS[0], 80][side];
                    if target <= 0 {
                        s.wait = Some(Wait::Playing(vec![channel]));
                    } else {
                        let base = if relative != 0 { s.cue_time[side] } else { 0 };
                        s.cue_time[side] = base.saturating_add(target as u64);
                        s.wait = Some(Wait::Cue(channel, s.cue_time[side]));
                    }
                }
                382..=401 | 403 | 404 => {
                    value = music::dispatch(s, assets, host, client, op, a)?;
                }
                // Keep the native interval exhaustive so that losing a case
                // is a compile error, including entries absent from scripts.
                405..=u16::MAX => bail!("unsupported NeXAS selector {op}"),
            }
            if s.wait.is_some() {
                break;
            }
            s.machine.complete(value)?;
        }
        Ok(VmYield::BudgetExhausted)
    }
}
impl VmAdapter for Adapter {
    fn engine_id(&self) -> &'static str {
        "nexas"
    }
    fn instruction_budget(&self) -> u32 {
        16384
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.assets.is_none()
    }
    fn presentation_pending(&self) -> bool {
        matches!(
            self.state.wait,
            Some(
                Wait::Wallpaper(_)
                    | Wait::Desktop(_)
                    | Wait::Field(..)
                    | Wait::Preload(..)
                    | Wait::Receiver(..)
                    | Wait::Saving(_)
                    | Wait::Loading(_)
                    | Wait::Rule { .. }
                    | Wait::Picture(..)
                    | Wait::Script { .. }
                    | Wait::Stand(..)
                    | Wait::Atlas(..)
                    | Wait::Audio(..)
                    | Wait::Clock(..)
            )
        )
    }
    fn step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        let outcome = self.advance(host, input, budget).map_err(|e| {
            Error::Io(format!(
                "NeXAS {} record {} line {} selector {:?}: {e:#}",
                self.state.name,
                self.state.machine.pc(),
                self.state.machine.source_line(),
                self.state.issued
            ))
        })?;
        // Keep the outgoing frame intact while the worker reads its reveal mask.
        if let Some(data) = &self.assets
            && !matches!(self.state.wait, Some(Wait::Rule { .. }))
        {
            self.state
                .screen
                .publish(host, self.client, data.canvas)
                .map_err(|e| Error::Io(format!("NeXAS layers: {e:#}")))?;
        }
        Ok(outcome)
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("NeXAS snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("NeXAS restore"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let s = &self.state;
        json!({
            "script":s.name, "pc":s.machine.pc(), "source_line":s.machine.source_line(),
            "steps":s.machine.steps(), "calls":s.calls, "selector":s.last_selector,
            "choices":s.screen.choices.len(),"replay":s.replay, "menu":matches!(s.wait,Some(Wait::Menu{..})), "focus":s.screen.focus,
            "sprites":s.screen.sprites.len(), "halted":s.halted,
            "dialogue":s.screen.dialogue.is_some(), "waiting_key":matches!(s.wait,Some(Wait::Key)),
            "window_flag":s.window_flag, "history_enabled":s.history_enabled,
            "message_mode":s.message_mode, "input_override":s.input_override
        })
        .to_string()
        .into_bytes()
    }
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "NeXAS requires native BIN scripts");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        let root = VfsPath::new(Mount::Asset, &config.root)?
            .relative()
            .to_owned();
        Ok(Box::new(Adapter {
            client,
            root,
            pool: TaskPool::new("nexas-assets", 1, 2)?,
            loading: None,
            assets: None,
            state: Session {
                seed: 1,
                ..Default::default()
            },
        }))
    }
}
/// Register the counted BIN Windows VM with the shared player.
pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("nexas", Arc::new(Factory))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_units_and_voice_cues() -> Result<()> {
        assert_eq!(
            [duration(0), duration(1), duration(50), duration(300)],
            [0, 17, 500, 3000]
        );
        assert_eq!(
            message("@v01234567A@nB", Layout::Single)?,
            (Some("01234567".into()), "A\nB".into())
        );
        assert!(message("@v/../x123bad", Layout::Single).is_err());
        assert!(message("@v123", Layout::Single).is_err());
        assert_eq!(message("plain", Layout::Split)?, (None, "plain".into()));
        assert_eq!(
            message("@vS212_A1_0001「x」", Layout::Split)?,
            (Some("S212_A1_0001".into()), "「x」".into())
        );
        assert!(message("@v「x」", Layout::Split).is_err());
        Ok(())
    }
    #[test]
    fn menu_uses_live_slots_and_original_hit_rectangles() {
        let mut screen = Screen::default();
        for id in [14, 16, 19] {
            screen.sprites.insert(
                id,
                Sprite {
                    pos: Default::default(),
                    parts: vec![([id * 10, 10, 10, 20], json!({}))],
                    button: true,
                    opacity: 255,
                    motion: None,
                    tracks: Default::default(),
                    remove: false,
                },
            );
        }
        let input = |buttons_pressed| InputFrame {
            buttons_pressed,
            ..Default::default()
        };
        assert_eq!(screen.choose(input(buttons::DOWN), false), None);
        assert_eq!(screen.choose(input(buttons::ENTER), false), Some(16));
        let click = InputFrame {
            pointer_x: 194,
            pointer_y: 15,
            ..input(buttons::MOUSE_LEFT)
        };
        assert_eq!(screen.choose(click, false), Some(19));
        assert_eq!(screen.choose(input(buttons::ESCAPE), false), None);
        assert_eq!(screen.choose(input(buttons::ESCAPE), true), Some(-1));
    }
}
