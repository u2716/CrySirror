// SPDX-License-Identifier: MPL-2.0
//! Cyberworks native M-command runtime. The service host owns all devices.
#![forbid(unsafe_code)]
mod animation2005;
mod callback;
mod capture;
mod choice;
mod curve;
mod effect;
mod expression;
mod gallery;
mod message;
mod movie;
mod panel;
mod profile2005;
mod scenario;
mod screens;
mod script;
mod skip;
mod slots;
mod stage;
mod timeline;
mod tone;
mod transition2005;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, PcmBus,
        PreparedAudioChannels, SessionSeedQuery, SessionSeedSource, SessionSeedState, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_resource::legacy_stream::Mt19937Split;
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use script::{Instruction, Record, Script, Tables, Vars};
use serde_json::json;
use std::sync::Arc;

#[derive(serde::Deserialize)]
pub struct Config {
    /// Script ABI. Empty selects 2018. Only an explicit 2005 profile reads uncounted S strings.
    #[serde(default)]
    pub profile: String,
    /// Mounted directory of a0 scenario records indexed by numeric file ID.
    pub scripts: String,
    /// Optional asset-relative paths for numeric .a0 scenes or typed DAT members.
    /// When supplied, scene changes never fall back to guessed DAT names.
    #[serde(default)]
    pub script_paths: std::collections::BTreeMap<i32, String>,
    /// Optional mounted directory of ordinary audio members.
    #[serde(default)]
    pub audio: Option<String>,
    /// Optional volume detection failure, reported only when requested.
    #[serde(default)]
    pub audio_error: Option<String>,
    /// Ordered archive IDs for mixed picture, voice, effects and music banks.
    #[serde(default)]
    pub media_ids: std::collections::BTreeMap<String, Vec<u32>>,
    /// Dialogue and slot captions are XORed with their length (2018 ABI).
    #[serde(default)]
    pub ciphered_text: bool,
    /// First and last loop frame of each packed music cue. Two zeros repeat
    /// the whole stream.
    #[serde(default)]
    pub music_loops: Vec<[u32; 2]>,
    /// Indexed k0 file IDs with no supported media profile, for one-shot M#46.
    #[serde(default)]
    pub unavailable_effects: std::collections::BTreeSet<u32>,
    /// External h0 assets, indexed in native music cue order.
    #[serde(default)]
    pub music_paths: Vec<String>,
    /// Paths by native DirectShow movie ID. Empty when no mapping is known.
    #[serde(default)]
    pub movies: Vec<String>,
    /// Looping y0 movies shown by layers, in native order.
    #[serde(default)]
    pub layer_movies: Vec<String>,
    /// Source f0 file IDs in native layer order.
    #[serde(default)]
    pub layers: Vec<u32>,
    /// 2005 c0 animation file IDs in native bank order, under the picture root.
    #[serde(default)]
    pub sprites: Vec<u32>,
    /// Drawing orders omitted by M#47, loaded from the l0 table.
    #[serde(default)]
    pub masked_orders: Vec<i32>,
    /// Static integer grids in table, row, column order for M#137.
    #[serde(default)]
    pub grids: Vec<Vec<Vec<i32>>>,
    /// Optional file ID of the x0 scene-selection table.
    #[serde(default)]
    pub gallery: Option<u32>,
    /// Source e0 file IDs in native button group order.
    #[serde(default)]
    pub panels: Vec<u32>,
    /// Source r0 file IDs in native motion order.
    #[serde(default)]
    pub curves: Vec<u32>,
    /// Source m0 file IDs in native timeline order.
    #[serde(default)]
    pub timelines: Vec<u32>,
    /// Optional mounted directory of numeric PNG members.
    #[serde(default)]
    pub pictures: Option<String>,
    /// Optional volume detection failure, reported only when requested.
    #[serde(default)]
    pub picture_error: Option<String>,
    /// Highest resettable variable address and number of retained positive slots.
    #[serde(default)]
    pub variable_banks: Option<[i32; 2]>,
    /// v0 callback arguments in archive order, as (kind, value) pairs.
    #[serde(default)]
    pub callback_args: Vec<[i32; 2]>,
    /// Adventure text x, y, width, height and font size in logical pixels.
    #[serde(default)]
    pub message_layout: Option<[u32; 5]>,
    /// Logical width and height of the game view.
    pub canvas: [u32; 2],
}

impl Config {
    fn picture_root(&self) -> Result<&str> {
        self.pictures.as_deref().with_context(|| {
            let reason = self
                .picture_error
                .as_deref()
                .unwrap_or("no picture directory configured");
            format!("Cyberworks image volume unavailable: {reason}")
        })
    }
}

/// Parse the 422730 callback parameter table from a v0 entry.
pub fn callback_args(bytes: &[u8]) -> Result<Vec<[i32; 2]>> {
    let (head, data) = bytes
        .split_first_chunk::<4>()
        .context("truncated v0 count")?;
    let count = u32::from_le_bytes(*head) as usize;
    ensure!(
        count <= 65536 && data.len() == count * 8,
        "invalid v0 callback table"
    );
    Ok(data
        .as_chunks::<8>()
        .0
        .iter()
        .map(|pair| {
            let [a, b] = *pair.as_chunks::<4>().0.first_chunk::<2>().unwrap();
            [i32::from_le_bytes(a), i32::from_le_bytes(b)]
        })
        .collect())
}

/// Recognize a complete ordinary 2018-compatible script. S may precede M.
/// Text or labels alone are insufficient. Malformed candidates return an error.
pub fn recognizes_scenario(bytes: &[u8]) -> Result<bool> {
    if bytes.get(4) != Some(&b'S') && !matches!(bytes.get(4..7), Some(b"M#N" | b"M$N" | b"MLN")) {
        return Ok(false);
    }
    let mut script = Script::parse(bytes)?;
    if script.cipher_votes() > 0 {
        script.decipher();
    }
    script.check_profile()
}

/// Require a fully valid stream with at least one distinct 2005 command layout.
/// Common commands and uncounted dialogue alone cannot identify the ABI.
pub fn recognizes_scenario_2005(bytes: &[u8]) -> Result<bool> {
    if bytes.get(4) != Some(&b'S') && !matches!(bytes.get(4..7), Some(b"M#N" | b"M$N" | b"MLN")) {
        return Ok(false);
    }
    Ok(profile2005::parse(bytes)?.1)
}

/// Follow a short chain of unconditional startup transfers. Only a valid
/// 2005-only layout can select the earlier ABI. Never scan unused scenes or
/// infer the ABI from a missing target. Loaders supply only bounded a0 data.
pub fn recognizes_startup_2005(bytes: &[u8], mut load: impl FnMut(i32) -> Option<Vec<u8>>) -> bool {
    let mut seen = vec![0];
    let mut data = std::borrow::Cow::Borrowed(bytes);
    loop {
        let Ok((parsed, distinct)) = profile2005::parse(&data) else {
            return false;
        };
        if distinct {
            return true;
        }
        let Some(record) = parsed.records.first() else {
            return false;
        };
        let scene = match (record.op, record.args.as_ref()) {
            (Instruction::Command(0 | 2), [script::Arg::Number(n)])
            | (Instruction::Command(11), [script::Arg::Number(n), script::Arg::Number(0)]) => *n,
            _ => return false,
        };
        if scene < 0 || seen.contains(&scene) || seen.len() >= 4 {
            return false;
        }
        seen.push(scene);
        let Some(next) = load(scene) else {
            return false;
        };
        data = std::borrow::Cow::Owned(next);
    }
}

/// Evidence for the text form of an ordinary scene. Positive: XORed with the
/// length. Negative: plain. A caller sums several scenes to decide.
pub fn scenario_text_votes(bytes: &[u8]) -> Result<i32> {
    Ok(Script::parse(bytes)?.cipher_votes())
}

/// Validate a complete, bounded scenario without executing its instructions.
pub fn validate_scenario(bytes: &[u8]) -> Result<usize> {
    Ok(Script::parse(bytes)?.records.len())
}

/// Parse the 420AE0 / 423A00 l0 list. The byte length supplies its count.
pub fn masked_orders(bytes: &[u8]) -> Result<Vec<i32>> {
    ensure!(
        bytes.len() <= 65536 && bytes.len().is_multiple_of(4),
        "invalid l0 length"
    );
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(i32::from_le_bytes)
        .collect())
}

/// Validate one native f0 resource table without requesting any of its images.
pub fn validate_layer(bytes: &[u8]) -> Result<()> {
    stage::Definition::parse(bytes).map(|_| ())
}

/// Validate an x0 scene-selection table and count its entries.
pub fn validate_gallery(bytes: &[u8]) -> Result<usize> {
    Ok(gallery::Library::parse(bytes)?.len())
}

/// Validate a native e0 group and return the number of controls.
pub fn validate_panel(bytes: &[u8]) -> Result<usize> {
    panel::validate(bytes)
}

/// Validate a complete native motion definition against its script index.
pub fn validate_curve(bytes: &[u8], index: u32) -> Result<()> {
    curve::Curve::parse(bytes, index).map(|_| ())
}

/// Read and count the ten-millisecond frames of a native timeline.
pub fn validate_timeline(bytes: &[u8]) -> Result<usize> {
    timeline::validate(bytes)
}

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("cyberworks", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(
            spec.program.is_empty(),
            "Cyberworks requires native scenarios"
        );
        let mut config: Config = serde_json::from_value(spec.config.clone())?;
        VfsPath::new(Mount::Asset, &config.scripts)?;
        ensure!(
            matches!(config.profile.as_str(), "" | "2018" | "2005"),
            "unknown Cyberworks profile {}",
            config.profile
        );
        config.validate_scenes()?;
        ensure!(
            config.layers.len() <= 4096
                && config.panels.len() <= 4096
                && config.sprites.len() <= 4096,
            "layer count limit"
        );
        ensure!(
            config.grids.len() <= 4096
                && config.grids.iter().flatten().map(Vec::len).sum::<usize>() <= 1048576,
            "grid size limit"
        );
        ensure!(
            config.callback_args.len() <= 65536,
            "callback argument limit"
        );
        if let Some(path) = &config.pictures {
            VfsPath::new(Mount::Asset, path)?;
        }
        ensure!(
            [&config.music_paths, &config.movies, &config.layer_movies]
                .iter()
                .all(|paths| paths.len() <= 4096),
            "external media count limit"
        );
        for path in config
            .movies
            .iter()
            .chain(&config.music_paths)
            .chain(&config.layer_movies)
            .filter(|path| !path.is_empty())
        {
            VfsPath::new(Mount::Asset, path)?;
        }
        if let Some(root) = &config.audio {
            VfsPath::new(Mount::Asset, root)?;
        }
        ensure!(
            config.canvas.iter().all(|n| (1..=16384).contains(n)),
            "invalid Cyberworks canvas"
        );
        if let Some([x, y, w, h, f]) = config.message_layout {
            ensure!(
                w > 0
                    && h > 0
                    && (1..=512).contains(&f)
                    && x.checked_add(w).is_some_and(|v| v <= config.canvas[0])
                    && y.checked_add(h).is_some_and(|v| v <= config.canvas[1]),
                "invalid message layout"
            );
        }
        for (name, ids) in &config.media_ids {
            ensure!(
                matches!(name.as_str(), "pictures" | "voice" | "effects" | "music")
                    && ids.len() <= 1 << 20,
                "invalid Cyberworks media bank"
            );
        }
        if !config.unavailable_effects.is_empty() {
            let effects = config
                .media_ids
                .get("effects")
                .context("missing effects bank")?;
            let count = effects
                .iter()
                .filter(|&id| config.unavailable_effects.contains(id))
                .count();
            ensure!(
                count == config.unavailable_effects.len(),
                "invalid unavailable effects bank"
            );
        }
        let picture_ids = config
            .media_ids
            .remove("pictures")
            .unwrap_or_default()
            .into();
        Ok(Box::new(Player {
            picture_ids,
            id,
            vars: Vars::with_banks(config.variable_banks)?,
            queued: Default::default(),
            enabled: Default::default(),
            message: message::Message::with_layout(config.message_layout),
            choice: None,
            skip: Default::default(),
            slots: Default::default(),
            config,
            pool: TaskPool::new("cyberworks", 1, 2)?,
            program: None,
            cursor: Cursor::default(),
            stack: Vec::new(),

            tables: Tables::default(),
            rng: None,
            interval: None,
            voice: (-1, -1),
            music: [-1; 2],
            gains: [1.; 6],
            color: 0,
            stage: stage::Stage::default(),
            state: State::Boot,
            close_requested: false,
            channels: PreparedAudioChannels::new(id),
            flags: Flags::default(),
            steps: 0,
            commands: Default::default(),
            selectors: Default::default(),
            loads: 0,
            sounds: 0,
            skipped_effects: Default::default(),
        }))
    }
}

#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
struct Cursor {
    scene: i32,
    pc: usize,
    depth: u32,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Flags {
    lock: bool,
    lock_right: bool,
    advance_mark: bool,
    input_jump: Option<usize>,
    field_10793: bool,
    field_7564: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    counters: std::collections::BTreeMap<u16, (u32, bool)>,
    auto: bool,
}

enum State {
    Boot,
    Scan(slots::Request, Task<Vec<slots::Entry>>),
    System(Task<Option<slots::System>>),
    ReadGame(Task<Box<slots::Game>>),
    Loading(Task<Script>),
    Seed(Box<dyn SessionSeedQuery>),
    Running,
    Capture(crysirror_core::image_processing::ImageJob),
    Writing(Task<()>),
    Closing(Task<()>),
    LegacySaveTime(usize, Box<dyn crysirror_core::service::CivilTimeQuery>),
    PreparingPanel(Task<panel::Panel>),
    Panel(panel::Panel),
    PreparingGallery(Task<gallery::Gallery>),
    Gallery(gallery::Gallery),
    Menu,
    Screen(screens::Screen),
    Dialog(i32),
    Desktop(Box<dyn crysirror_core::service::DesktopRequestJob>),
    Waiting(Wait),
    Pulse(effect::Pulse),
    Movie(movie::Movie),
    PreparingTimeline(Task<timeline::Playback>),
    Timeline(timeline::Playback),
    Drawing(Task<stage::Image>),
    /// A layer movie before its first picture.
    Reel(Box<stage::Image>),
    /// A loaded game before the first picture of its layer movies.
    Rewinding(Box<slots::Game>),
    LegacyPicture(Task<animation2005::Prepared>),
    LegacyTransition(transition2005::Transition),
    Tone(i32, Task<Arc<crysirror_core::image_processing::RgbaImage>>),
    Motion(curve::Playing),
    Slide { slot: i32, until: u64, hide: bool },
    Bounds(Task<(i32, [i32; 3], [i32; 3])>),
    Halted,
}

// 4557E0 dispatches WM_LBUTTONUP, WM_RBUTTONUP, WM_MOUSEWHEEL.
// 4559C0 performs the second branch on timeout. A simple delay has no branch.
#[derive(Clone, Copy)]
enum Wait {
    Delay(u64),
    Fixed(u64),
    Interval(u64),
    // A page advances to the next record. Unlike M#50 it has no jump table.
    Page(Option<u64>),
    Click([usize; 4]),
    Auto([usize; 4], u64),
    Timed {
        input: usize,
        timeout: usize,
        deadline: u64,
    },
}
impl Wait {
    fn resume(self, now: u64, b: u64, flags: &Flags) -> Option<Option<usize>> {
        let button = if flags.lock {
            None
        } else if b & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0 {
            Some(0)
        } else if !flags.lock_right && b & buttons::MOUSE_RIGHT != 0 {
            Some(1)
        } else if b & buttons::WHEEL_DOWN != 0 {
            Some(2)
        } else if b & buttons::WHEEL_UP != 0 {
            Some(3)
        } else {
            None
        };
        match self {
            Self::Fixed(t) | Self::Interval(t) => (now >= t).then_some(None),
            Self::Delay(t) => (button.is_some() || now >= t).then_some(None),
            Self::Page(deadline) => (matches!(button, Some(0 | 2))
                || deadline.is_some_and(|t| now >= t))
            .then_some(None),
            Self::Click(pcs) => button.map(|i| Some(pcs[i])),
            Self::Auto(pcs, deadline) => button
                .or((now >= deadline).then_some(0))
                .map(|i| Some(pcs[i])),
            Self::Timed { input, .. } if button.is_some() => Some(Some(input)),
            Self::Timed {
                timeout, deadline, ..
            } if now >= deadline => Some(Some(timeout)),
            _ => None,
        }
    }
    fn yielded(self) -> VmYield {
        match self {
            Self::Page(None) | Self::Click(_) => VmYield::WaitForInput,
            Self::Page(Some(t)) => VmYield::WaitUntil(t),
            Self::Auto(_, until) => VmYield::WaitUntil(until),
            Self::Timed { deadline, .. }
            | Self::Delay(deadline)
            | Self::Interval(deadline)
            | Self::Fixed(deadline) => VmYield::WaitUntil(deadline),
        }
    }
}

struct Player {
    picture_ids: Arc<[u32]>,
    id: ClientId,
    config: Config,
    pool: TaskPool,
    program: Option<Arc<Script>>,
    cursor: Cursor,
    stack: Vec<(Cursor, script::Locals)>,
    choice: Option<choice::Choice>,
    skip: skip::Skip,
    slots: slots::Slots,
    queued: std::collections::VecDeque<i32>,
    enabled: std::collections::BTreeMap<i32, std::collections::BTreeSet<i32>>,
    message: message::Message,
    vars: Vars,
    tables: Tables,
    rng: Option<Mt19937Split>,
    interval: Option<u64>,
    voice: (i32, i32),
    music: [i32; 2],
    gains: [f32; 6],
    color: i32,
    stage: stage::Stage,
    flags: Flags,
    state: State,
    close_requested: bool,
    channels: PreparedAudioChannels,
    steps: u64,
    // Session diagnostics count accepted dispatches only. Skipped commands,
    // synthetic layer publications and failed operand checks never count.
    commands: std::collections::BTreeSet<i32>,
    selectors: std::collections::BTreeSet<i32>,
    loads: u64,
    sounds: u64,
    skipped_effects: std::collections::BTreeSet<u32>,
}

fn index(program: &Script, target: i32) -> Result<usize> {
    let pc = usize::try_from(target).context("negative branch target")?;
    ensure!(
        pc < program.records.len(),
        "branch target {pc} outside scenario"
    );
    Ok(pc)
}
fn timer(now: u64, ms: i32) -> Result<u64> {
    Ok(now.saturating_add(u64::try_from(ms).context("negative delay")?))
}
impl Player {
    // 4689A0 loads a scenario by its archive ID. Save only the return
    // cursor, so nested calls do not pin an unbounded set of scripts.
    fn load(&mut self, h: &mut dyn HostServices, cursor: Cursor) -> Result<()> {
        ensure!(cursor.scene >= 0, "invalid scenario {}", cursor.scene);
        let store = h.storage(self.id)?;
        let path = self.config.scenario_path(cursor.scene)?;
        let old = self.config.profile == "2005";
        let ciphered = self.config.ciphered_text;
        let loose = path
            .relative()
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("a0"));
        let task = self.pool.spawn(move |cancel| {
            let reader = store.open_asset(&path)?;
            let bytes =
                crysirror_resource::io::read_all_checked(reader.as_ref(), 8 << 20, &|| {
                    cancel.check()
                })?;
            let script = if old {
                profile2005::parse(&bytes).map(|(script, _)| script)
            } else {
                Script::parse(&bytes).map(|mut script| {
                    if ciphered {
                        script.decipher();
                    }
                    script
                })
            }
            .with_context(|| format!("Cyberworks scene {}", cursor.scene))?;
            if loose && !old {
                let executable = script
                    .check_profile()
                    .with_context(|| format!("Cyberworks scene {}", cursor.scene))?;
                ensure!(
                    executable
                        || (cursor.scene != 0
                            && matches!(
                                script.records.first().map(|r| r.op),
                                Some(Instruction::Text(_))
                            )),
                    "Cyberworks scene {} has no M command",
                    cursor.scene
                );
            }
            ensure!(
                cursor.pc < script.records.len(),
                "invalid scenario entry {}",
                cursor.pc
            );
            cancel.check()?;
            Ok(script)
        })?;
        self.cursor = cursor;
        self.program = None;
        self.state = State::Loading(task);
        Ok(())
    }
    fn sound(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        id: i32,
        fade_ms: f32,
    ) -> Result<()> {
        if id == -1 {
            self.channels.stop(h, channel, fade_ms)?;
            return Ok(());
        }
        ensure!(id >= 0, "invalid sound ID {id}");
        let bus = match channel {
            0 => PcmBus::Sfx,
            1 => PcmBus::Voice,
            2 | 5 => PcmBus::Music,
            3 | 4 => PcmBus::Ambient,
            _ => bail!("invalid sound channel"),
        };
        let packed_music = channel == 5 || (channel == 2 && self.config.music_paths.is_empty());
        let path = if channel == 2 && !self.config.music_paths.is_empty() {
            let name = self
                .config
                .music_paths
                .get(usize::try_from(id)?)
                .filter(|name| !name.is_empty())
                .with_context(|| format!("missing h0 music cue {id}"))?;
            VfsPath::new(Mount::Asset, name)?
        } else {
            let root = self.config.audio.as_deref().with_context(|| {
                let reason = self
                    .config
                    .audio_error
                    .as_deref()
                    .unwrap_or("no audio directory configured");
                format!("Cyberworks audio volume unavailable for sound {id}: {reason}")
            })?;
            let bank = match channel {
                1 => "voice",
                2 | 5 => "music",
                _ => "effects",
            };
            let member = match self.config.media_ids.get(bank) {
                Some(ids) => *ids
                    .get(usize::try_from(id)?)
                    .with_context(|| format!("missing {bank} cue {id}"))?,
                None => u32::try_from(id)?,
            };
            // M#46 has neither a wait nor a result. Preserve the remaining
            // scene when a one-shot cue cannot be decoded. Do not suppress
            // actual host errors, broken media, missing banks or bad indices.
            if channel == 0
                && self.config.profile == "2018"
                && self.config.unavailable_effects.contains(&member)
            {
                if self.skipped_effects.insert(member) {
                    let _ = h.append_log(self.id, &format!(
                        "Cyberworks scene {} record {} M#46: unsupported sound effect {id} (k0 member {member})", self.cursor.scene, self.cursor.pc.saturating_sub(1)
                    ));
                }
                return Ok(());
            }
            VfsPath::new(Mount::Asset, &format!("{root}/{member}.dat"))?
        };
        // 47F260 keeps playing up to the end frame and returns to the start.
        let [loop_start, loop_end] = usize::try_from(id)
            .ok()
            .filter(|_| packed_music)
            .and_then(|id| self.config.music_loops.get(id).copied())
            .unwrap_or_default();
        self.channels.begin(
            h,
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    bus,
                    looping: matches!(channel, 2..=5),
                    loop_start: loop_start.into(),
                    loop_end: (loop_end > loop_start).then_some(loop_end.into()),
                    fade_ms,
                    gain: self.gains[channel as usize],
                    ..Default::default()
                },
            },
        )?;
        self.sounds += 1;
        Ok(())
    }
    // 4580B0 resets the current run while preserving system variables.
    fn restart(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.channels.shutdown(h)?;
        self.channels = PreparedAudioChannels::new(self.id);
        self.stage.clear(h, self.id)?;
        self.stage.replace_tone(h, self.id, None)?;
        self.stage = stage::Stage::default();
        self.voice = (-1, -1);
        self.music = [-1; 2];
        self.vars.restart();
        self.tables = Tables::default();
        self.flags = Flags::default();
        self.stack.clear();
        self.queued.clear();
        self.enabled.clear();
        self.skip.restart();
        self.slots = Default::default();
        self.choice = None;
        self.message.hide(h, self.id, self.config.canvas)?;
        self.message = message::Message::with_layout(self.config.message_layout);
        self.color = 0;
        effect::backdrop(h, self.id, self.config.canvas, 0)?;
        self.load(h, Cursor::default())
    }
    fn command(&mut self, h: &mut dyn HostServices, p: &Script, op: i32, r: &Record) -> Result<()> {
        if self.config.profile == "2005" && self.command_2005(h, op, r)? {
            return Ok(());
        }
        match op {
            0 | 2 | 11 => {
                let (scene, pc) = if op == 11 {
                    let [scene, pc] = r.numbers()?;
                    (scene, usize::try_from(pc)?)
                } else {
                    (r.numbers::<1>()?[0], 0)
                };
                if op == 0 && scene == self.cursor.scene {
                    return Ok(());
                }
                if op == 2 {
                    if self.message.finish() {
                        self.message.render(h, self.id, self.config.canvas)?;
                    }
                    ensure!(self.stack.len() < 256, "scenario call stack limit");
                    self.stack
                        .push((self.cursor, self.vars.swap_locals(Default::default())));
                }
                self.load(
                    h,
                    Cursor {
                        scene,
                        pc,
                        depth: 0,
                    },
                )?;
            }
            1 => self.cursor.pc = index(p, r.numbers::<1>()?[0])?,
            3..=7 => self.vars.assign(op, r)?,
            8 | 139 => {
                let pc = if op == 139 {
                    expression::branch(&self.vars, p, r, self.cursor.pc)?
                } else {
                    self.vars.branch(p, r, self.cursor.pc)?
                };
                // A false test skips the matching else or end itself.
                if pc == self.cursor.pc || matches!(p.records[pc - 1].op, Instruction::Command(9)) {
                    self.cursor.depth = self
                        .cursor
                        .depth
                        .checked_add(1)
                        .context("conditional depth overflow")?;
                }
                self.cursor.pc = pc;
            }
            9 => {
                let [id] = r.numbers()?;
                ensure!(self.cursor.depth != 0, "else outside conditional");
                self.cursor.pc = p.after_marker(self.cursor.pc, id, false)?;
                self.cursor.depth -= 1;
            }
            10 => {
                r.numbers::<1>()?;
                self.cursor.depth = self.cursor.depth.saturating_sub(1);
            }
            17..=19 | 21..=23 | 40..=42 | 90..=94 | 127..=129 | 134..=136 => {
                self.choice_command(h, op, r)?
            }
            13 | 24 | 29 | 30 | 53 | 55..=57 | 61 | 95 | 68 | 69 | 70 | 80..=84 => {
                // 442520 / 456BB0 latch the completed page. The reader
                // clears it only on acknowledgement (4315E9 / 431634).
                let page = op == 70
                    && self.message.can_break_page()
                    && !self.flags.lock
                    && !self.skip.advancing()
                    && self.choice.is_none();
                self.message.command(op, r, &self.vars)?;
                self.message.render(h, self.id, self.config.canvas)?;
                if page {
                    if self.flags.advance_mark {
                        self.message
                            .indicate(h, self.id, self.config.canvas, true)?;
                    }
                    let until = self.flags.auto.then(|| h.now_ms().saturating_add(1000));
                    self.state = State::Waiting(Wait::Page(until));
                }
            }
            25 | 27 => {
                let [slot] = r.numbers()?;
                self.stage.withdraw(h, self.id, slot, op == 25)?;
            }
            26 => {
                r.expect::<0>()?;
                self.stage.restore(h, self.id)?;
            }
            // 45C7A0 / 4718F0 count down elapsed time independently of
            // M#143's pacing interval and M#167's interruptible delay.
            31 => {
                let [ms] = r.numbers()?;
                self.state = State::Waiting(Wait::Fixed(timer(h.now_ms(), ms.max(0))?));
            }
            33 => {
                // 456D60 tears down the active button list. Live sprites
                // are retired as soon as the modal panel yields a result.
                r.expect::<0>()?;
                self.enabled.clear();
            }
            59 => {
                // 45C230 consumes one temporary S operand and destroys
                // it on return. No text, variable or branch is published.
                ensure!(
                    r.args.is_empty() && r.string.is_some(),
                    "expected one S operand"
                );
            }
            87 => {
                r.expect::<0>()?;
                self.message.finish();
                self.message.render(h, self.id, self.config.canvas)?;
            }
            103 | 104 => {
                r.expect::<0>()?;
                self.stage.pause_animation(h, self.id, op == 103)?;
            }
            105 | 106 => {
                let [threshold, effect] = if op == 105 {
                    r.numbers()?
                } else {
                    [-1, r.numbers::<1>()?[0]]
                };
                self.stage.split_order(threshold);
                self.stage.refresh(h, self.id)?;
                self.state = effect::transition(h, self.id, effect, None)?;
            }
            120 | 121 => {
                // 45D770 / 45D760 set and reset the renderer latch. No
                // render-side reader is present in this executable.
                r.expect::<0>()?;
                self.flags.field_7564 = op == 120;
            }
            155 => {
                let [id] = r.numbers()?;
                self.slots
                    .callback
                    .begin(id, &self.config.callback_args, &self.vars, h.now_ms());
            }
            170 => {
                r.expect::<0>()?;
                self.prompt(h, 170)?;
            }
            34 => {
                r.expect::<0>()?;
                self.write_system(h)?;
            }
            60 => {
                ensure!(r.args.is_empty(), "unexpected caption operands");
                let caption = r.string.as_deref().context("missing slot caption")?;
                ensure!(caption.len() <= 65536, "caption size limit");
                self.slots.caption = caption.to_vec();
            }
            63 | 64 => {
                let dest = r.expect::<1>()?[0].address()?;
                self.scan(
                    h,
                    slots::Request::Select {
                        load: op == 64,
                        dest,
                    },
                )?;
            }
            85 | 86 => {
                r.expect::<0>()?;
                self.scan(
                    h,
                    if op == 85 {
                        slots::Request::QuickSave
                    } else {
                        slots::Request::QuickLoad
                    },
                )?;
            }
            144 => {
                let [target, source] = r.expect()?;
                let i = usize::try_from(target.number()?)?;
                let slot = self
                    .slots
                    .substitutions
                    .get_mut(i)
                    .context("invalid M#144 slot")?;
                if source.address()? != -1 {
                    *slot = self.vars.value(source);
                }
            }
            32 | 112 => {
                let (effect, asset) = if op == 32 {
                    let [variant, asset] = r.numbers()?;
                    (variant.checked_add(3000).context("invalid wipe ID")?, asset)
                } else {
                    (2000, r.numbers::<1>()?[0])
                };
                // 457BF0 and 45E280 use the same picture cache (4216F0) as
                // 45C5F0. A mixed bank's ordinal is not its volume member ID.
                let asset = stage::picture_id(&self.picture_ids, asset)?;
                let root = self.config.picture_root()?;
                let path = VfsPath::new(Mount::Asset, &format!("{root}/{asset}.png"))?;
                self.state = effect::transition(h, self.id, effect, Some(path.relative()))?;
            }
            28 | 36 => self.panel(h, op, r)?,
            37 => self.enable_button(r)?,
            96 => {
                let [group, _effect] = r.numbers()?;
                ensure!(
                    self.config.panels.get(usize::try_from(group)?).is_some(),
                    "missing panel"
                );
                self.enabled.remove(&group);
            }
            116 | 154 => {
                r.expect::<0>()?;
                self.skip.end();
                self.flags.lock = false;
            }
            118 => {
                r.expect::<0>()?;
                self.skip.no_choices = true;
            }
            65 | 75 | 117 | 119 | 153 => {
                r.expect::<0>()?;
                self.prompt(h, op)?;
            }
            74 => {
                r.expect::<0>()?;
                self.restart(h)?;
            }
            77 => self.vars.declare(r.numbers::<1>()?[0])?,
            16 | 39 => {
                let [mut color] = r.numbers()?;
                if op == 16 {
                    color = *[0xffffff, 0, 0xff, 0xff00, 0xff0000]
                        .get(usize::try_from(color)?)
                        .context("unknown solid fill selector")?;
                }
                if color >= 0 {
                    self.color = color;
                    effect::backdrop(h, self.id, self.config.canvas, color)?;
                }
            }
            66 | 67 | 110 | 111 => {
                self.state = State::Pulse(effect::Pulse::start(op, r, h.now_ms())?);
            }
            35 => {
                let [effect] = r.numbers()?;
                self.skip.clear();
                self.slots.callback = Default::default();
                self.stage.clear(h, self.id)?;
                self.state = effect::transition(h, self.id, effect, None)?;
            }
            47..=49 => {
                let effect = if op == 49 {
                    r.expect::<0>()?;
                    9999
                } else {
                    r.numbers::<1>()?[0]
                };
                self.stage.masked.clear();
                if op == 47 {
                    self.stage
                        .masked
                        .extend(self.config.masked_orders.iter().copied());
                }
                self.stage.refresh(h, self.id)?;
                self.state = effect::transition(h, self.id, effect, None)?;
            }
            // 45DBC0 refreshes layers and message state, then commits a cut.
            168 => {
                r.expect::<0>()?;
                self.stage.refresh(h, self.id)?;
                self.message.render(h, self.id, self.config.canvas)?;
                self.state = State::Waiting(Wait::Fixed(h.now_ms()));
            }
            115 => {
                let [slot, dest] = r.numbers()?;
                if slot != -1 {
                    self.vars.set(dest, self.stage.current(slot))?;
                }
            }
            148 => {
                r.expect::<0>()?;
                self.begin_capture(h)?;
            }
            156 => {
                r.expect::<0>()?;
                if let Some(deadline) = self.stage.join(h.now_ms()) {
                    self.state = State::Waiting(Wait::Fixed(deadline));
                }
            }
            157 | 159 => {
                r.expect::<0>()?;
                let screen = if op == 157 {
                    screens::Screen::Mixer
                } else {
                    self.message.save_line();
                    screens::Screen::History(0)
                };
                self.screen(h, screen)?;
            }
            164 => {
                let [source] = r.numbers()?;
                self.select_tone(h, source)?;
            }
            166 => {
                let [slot, position] = r.numbers()?;
                self.stage.remember(slot, position)?;
            }
            43 | 109 | 158 => {
                match op {
                    43 => self.voice = r.numbers::<2>()?.into(),
                    109 => self.voice.0 = r.numbers::<1>()?[0],
                    _ => r.expect::<0>().map(|_| ())?,
                }
                let (cue, speaker) = self.voice;
                self.message.set_voice(cue);
                if cue != -1 && !self.skip.advancing() && (op == 109 || speaker != -1) {
                    self.sound(h, 1, cue, 0.)?;
                }
            }
            44 | 131 | 138 => {
                let (cue, fade) = if op == 131 {
                    let [cue, fade] = r.numbers()?;
                    (cue, fade)
                } else {
                    (r.numbers::<1>()?[0], 0)
                };
                ensure!(fade >= -1, "invalid music fade");
                let track = usize::from(op != 44);
                if cue != -1 && cue != self.music[track] {
                    self.sound(h, [2, 5][track], cue, fade.max(0) as f32)?;
                    self.music[track] = cue;
                }
            }
            45 | 73 | 97 | 98 | 132 => {
                let fade = if op == 132 {
                    let [ms] = r.numbers()?;
                    u32::try_from(ms)? as f32
                } else if op == 73 {
                    // 47EA30 reduces the legacy BGM by 1 dB every 25 ms for up to 50 steps.
                    r.expect::<0>()?;
                    1250.
                } else {
                    r.expect::<0>()?;
                    0.
                };
                let channel = match op {
                    45 | 73 => {
                        self.music[0] = -1;
                        2
                    }
                    97 => 1,
                    98 => 0,
                    _ => {
                        self.music[1] = -1;
                        5
                    }
                };
                self.channels.stop(h, channel, fade)?;
            }
            46 | 114 | 150 => {
                let [id] = r.numbers()?;
                let channel = match op {
                    46 => 0,
                    114 => 3,
                    _ => 4,
                };
                if op != 46 || id != -1 {
                    self.sound(h, channel, id, 0.)?;
                }
            }
            50 => {
                let [l, right, down, up] = r.numbers()?;
                let targets = [
                    index(p, l)?,
                    index(p, right)?,
                    index(p, down)?,
                    index(p, up)?,
                ];
                if self.flags.advance_mark && !self.skip.advancing() {
                    self.message
                        .indicate(h, self.id, self.config.canvas, true)?;
                }
                self.state = State::Waiting(if self.skip.advancing() {
                    Wait::Auto(targets, h.now_ms())
                } else if self.flags.auto {
                    // 471AF0 accumulates elapsed time once the page has
                    // finished. Use a portable page delay in the absence
                    // of the title's auto/voice timing settings.
                    Wait::Auto(targets, h.now_ms().saturating_add(1000))
                } else {
                    Wait::Click(targets)
                });
            }
            // 45DF60/45DF70 gate the page advance indicator drawn by 471F60.
            51 | 52 => {
                r.expect::<0>()?;
                self.flags.advance_mark = op == 52;
            }
            58 => {
                r.expect::<0>()?;
                self.skip.advance();
            }
            54 | 62 | 76 => {
                r.expect::<0>()?;
                if op != 54 {
                    self.flags.lock = false;
                    self.flags.lock_right = false;
                }
                // 45D220 performs 45D350 followed by 46E330.
                if op == 76 {
                    self.stack.pop();
                }
                let (caller, locals) = self.stack.pop().unwrap_or_default();
                self.vars.swap_locals(locals);
                self.load(h, caller)?;
            }
            71 => {
                r.expect::<0>()?;
                if self.message.finish() {
                    self.message.render(h, self.id, self.config.canvas)?;
                }
                if self.persist_on_close() {
                    self.close_requested = true;
                    self.write_system(h)?;
                } else {
                    self.state = State::Halted;
                }
            }
            72 => {
                let [number, mode] = r.numbers()?;
                if number != -1 {
                    let path = self
                        .config
                        .movies
                        .get(usize::try_from(number)?)
                        .filter(|name| !name.is_empty())
                        .with_context(|| format!("no path for movie {number}"))?;
                    self.state = State::Movie(movie::Movie::start(h, self.id, path, mode)?);
                }
            }
            79 => {
                let [number, _mode] = r.numbers()?;
                self.timeline(h, number)?;
            }
            99 => {
                r.expect::<0>()?;
                if let Some(cue) = self.message.voice() {
                    self.sound(h, 1, cue, 0.)?;
                }
            }
            100 => {
                let [input, timeout, ms] = r.numbers()?;
                self.state = State::Waiting(Wait::Timed {
                    input: index(p, input)?,
                    timeout: index(p, timeout)?,
                    deadline: timer(h.now_ms(), ms)?,
                });
            }
            101 | 102 | 107 | 108 | 162 | 163 => {
                r.expect::<0>()?;
                match op {
                    101 | 102 => {
                        self.flags.lock = op == 101;
                        if op == 101 {
                            self.skip.allow_advance();
                        }
                    }
                    107 | 108 => self.flags.lock_right = op == 107,
                    // 45D2C0/45D2B0 write this field. No dispatch-side reader
                    // beyond initialization was found in this build.
                    _ => self.flags.field_10793 = op == 162,
                }
            }
            122 => {
                let [pc] = r.numbers()?;
                self.flags.input_jump = if pc == -1 { None } else { Some(index(p, pc)?) };
            }
            123 => {
                r.expect::<0>()?;
                self.flags.input_jump = None;
            }
            124 | 125 => self.tables.access(&mut self.vars, r, op == 124)?,
            126 => {
                r.expect::<0>()?;
                self.flags.lock = false;
                self.flags.lock_right = false;
            }
            130 => {
                r.expect::<0>()?;
                self.flags.auto = !self.flags.auto;
                let title = if self.flags.auto {
                    "Cyberworks (Auto)"
                } else {
                    "Cyberworks"
                };
                h.submit_engine(
                    self.id,
                    1,
                    &serde_json::to_vec(&json!({"ui":[{"op":"set_title","text":title}]}))?,
                )?;
            }
            137 => self.vars.grid(&self.config.grids, r)?,
            143 => {
                let [arg] = r.expect()?;
                let ms = u64::try_from(self.vars.value(arg))?;
                let now = h.now_ms();
                let deadline = self
                    .interval
                    .unwrap_or(now)
                    .saturating_add(ms)
                    .saturating_add(1);
                if deadline > now {
                    self.state = State::Waiting(Wait::Interval(deadline));
                } else {
                    self.interval = Some(now);
                }
            }
            145 => self.vars.interpolate(r)?,
            146 => {
                if let Some(rng) = &mut self.rng {
                    self.vars.random(r, rng.next_u32())?;
                } else {
                    self.state = State::Seed(
                        h.begin_session_seed(self.id, SessionSeedSource::Os { words: 1 })?,
                    );
                }
            }
            147 => {
                let [dest, src] = r.numbers()?;
                self.tables.replace(dest, src)?;
            }
            149 | 165 => {
                // 45DB60 and 45A660 discard the resolved first argument.
                // The latter consumes a second N. Neither writes VM state.
                let operand = if op == 149 {
                    r.expect::<1>()?[0]
                } else {
                    let [operand, extra] = r.expect()?;
                    extra.number()?;
                    operand
                };
                let _ = self.vars.value(operand);
            }
            151 | 152 => {
                r.expect::<0>()?;
                self.stage.pause(h.now_ms(), op == 151);
            }
            160 => {
                r.expect::<0>()?;
                self.gallery(h)?;
            }
            161 => {
                let dest = r.expect::<1>()?[0].address()?;
                if let Some(scene) = self.queued.pop_front() {
                    self.vars
                        .set(dest, if self.queued.is_empty() { 9999 } else { 1 })?;
                    ensure!(self.stack.len() < 256, "scenario call stack limit");
                    self.stack
                        .push((self.cursor, self.vars.swap_locals(Default::default())));
                    self.load(
                        h,
                        Cursor {
                            scene,
                            ..Default::default()
                        },
                    )?;
                } else {
                    self.vars.set(dest, 0)?;
                }
            }
            167 => {
                let [ms] = r.expect()?;
                self.state = State::Waiting(Wait::Delay(timer(h.now_ms(), self.vars.value(ms))?));
            }
            _ => match script::native_handler(op) {
                Some(va) => bail!("unsupported Cyberworks M# command {op} (2018 handler {va:06X})"),
                None => bail!("invalid Cyberworks M# command {op} for 2018"),
            },
        }
        Ok(())
    }

    fn present(&mut self, h: &mut dyn HostServices, mut image: Box<stage::Image>) -> Result<()> {
        if !self.stage.ready(h, self.id, &mut image)? {
            self.state = State::Reel(image);
            return Ok(());
        }
        let anim = image.take_animation();
        self.state = self.stage.show(h, self.id, *image)?;
        if let Some((slot, point, animation)) = anim {
            self.stage
                .legacy
                .layer(slot, point, animation, h.now_ms())?;
        }
        Ok(())
    }

    fn persist_on_close(&self) -> bool {
        // The earlier ABI can have retained variables without any M#34.
        // Never replace a system file before its startup read has completed.
        self.config.profile == "2005"
            && self.config.variable_banks.is_some()
            && !matches!(self.state, State::Boot | State::System(_) | State::Halted)
    }

    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        if let State::Closing(task) = &mut self.state {
            if task.try_take()?.is_none() {
                return Ok(VmYield::BudgetExhausted);
            }
            self.state = State::Halted;
            self.channels.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        if self.close_requested
            && !matches!(
                self.state,
                State::Writing(_) | State::LegacySaveTime(..) | State::Halted
            )
        {
            if let State::Movie(movie) = &mut self.state {
                movie.release(h, self.id)?;
            }
            self.write_system(h)?;
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(failure) = self.channels.poll(h)?.into_iter().next() {
            bail!("Cyberworks audio failure {failure:?}");
        }
        if !matches!(
            self.state,
            State::Panel(_) | State::Menu | State::Screen(_) | State::Dialog(_)
        ) {
            self.slots.callback.advance(h.now_ms());
        }
        if self.message.advance(h.now_ms()) {
            self.message.render(h, self.id, self.config.canvas)?;
        }
        self.stage.animate(h, self.id)?;
        match &mut self.state {
            State::Capture(_) => self.poll_capture(h)?,
            State::LegacySaveTime(index, clock) => {
                use crysirror_core::service::CivilTimeState;
                match clock.poll()? {
                    CivilTimeState::Pending => {}
                    CivilTimeState::Failed(reason) => bail!("Cyberworks save clock: {reason}"),
                    CivilTimeState::Ready(time) => {
                        ensure!(time.client == self.id, "incorrect save time owner");
                        self.slots.caption = slots::timestamp(time);
                        let index = *index;
                        self.write_game(h, false, index)?;
                    }
                }
            }
            State::Writing(task) => {
                if task.try_take()?.is_some() {
                    if let Some(dest) = self.slots.pending_result.take() {
                        self.vars.set(dest, 1)?;
                    }
                    self.state = State::Running;
                }
            }
            State::PreparingPanel(task) => {
                if let Some(panel) = task.try_take()? {
                    panel.draw(h, self.id)?;
                    self.state = State::Panel(panel);
                }
            }
            State::Panel(panel) => {
                if let Some((value, call)) = panel.update(h, self.id, input, &self.flags)? {
                    panel.clear(h, self.id)?;
                    self.enabled.remove(&panel.group);
                    if value != -1 {
                        self.vars.set(panel.dest, value)?;
                    }
                    if call != -1 {
                        ensure!(self.stack.len() < 256, "scenario call stack limit");
                        self.stack
                            .push((self.cursor, self.vars.swap_locals(Default::default())));
                        self.load(
                            h,
                            Cursor {
                                scene: call,
                                ..Default::default()
                            },
                        )?;
                    } else {
                        self.state = State::Running;
                    }
                }
            }
            State::PreparingGallery(task) => {
                if let Some(gallery) = task.try_take()? {
                    gallery.draw(h, self.id, &self.vars, self.config.canvas)?;
                    self.state = State::Gallery(gallery);
                }
            }
            State::Gallery(gallery) => {
                if let Some(queue) = gallery.update(h, self.id, &self.vars, self.config.canvas)? {
                    self.queued = queue;
                    self.state = State::Running;
                }
            }
            State::Screen(screen) => {
                let screen = *screen;
                self.poll_screen(h, screen)?;
            }
            State::Menu => self.poll_menu(h)?,
            State::Desktop(job) => {
                use crysirror_core::service::{DesktopRequestState, DesktopResponse};
                match job.poll()? {
                    DesktopRequestState::Pending => {}
                    DesktopRequestState::Ready(DesktopResponse::Opened) => {
                        self.state = State::Running
                    }
                    DesktopRequestState::Ready(_) => bail!("wrong response for Cyberworks URL"),
                }
            }
            State::Dialog(op) => {
                let op = *op;
                self.poll_prompt(h, op)?;
            }
            State::Boot => {
                if self.config.profile == "2005" {
                    effect::backdrop(h, self.id, self.config.canvas, 0)?;
                }
                self.read_system(h)?;
            }
            State::System(task) => {
                if let Some(sys) = task.try_take()? {
                    if let Some(sys) = sys {
                        self.install_system(sys)?;
                    }
                    self.load(h, self.cursor)?;
                }
            }
            State::Scan(request, task) => {
                if let Some(entries) = task.try_take()? {
                    let request = *request;
                    self.scanned(h, request, entries)?;
                }
            }
            State::ReadGame(task) => {
                if let Some(mut game) = task.try_take()? {
                    self.stage
                        .rewind(h, self.id, &mut game.stage, &self.config)?;
                    self.state = State::Rewinding(game);
                }
            }
            State::Seed(query) => match query.poll()? {
                SessionSeedState::Pending => {}
                SessionSeedState::Ready(seed) => {
                    ensure!(
                        seed.client == self.id && seed.words.len() == 1,
                        "invalid random seed"
                    );
                    // 4782A0 uses the split-word MT stream with a 15-bit initial seed.
                    let mut rng = Mt19937Split::new(seed.words[0] & 0x7fff);
                    let p = self
                        .program
                        .as_ref()
                        .context("random command without scene")?;
                    self.vars
                        .random(&p.records[self.cursor.pc - 1], rng.next_u32())?;
                    self.rng = Some(rng);
                    self.state = State::Running;
                }
                SessionSeedState::Failed(reason) => bail!("random seed: {reason}"),
                SessionSeedState::Cancelled => bail!("random seed cancelled"),
            },
            State::Loading(task) => {
                if let Some(script) = task.try_take()? {
                    self.program = Some(Arc::new(script));
                    self.loads += 1;
                    self.state = State::Running;
                    if let Some(source) = self.slots.pending_tone.take() {
                        self.select_tone(h, source)?;
                    }
                }
            }
            State::Tone(source, task) => {
                if let Some(image) = task.try_take()? {
                    self.stage.publish_tone(h, self.id, *source, image)?;
                    self.state = State::Running;
                }
            }
            State::Drawing(task) => {
                if let Some(image) = task.try_take()? {
                    self.present(h, Box::new(image))?;
                }
            }
            State::Reel(_) => {
                if let State::Reel(image) = std::mem::replace(&mut self.state, State::Running) {
                    self.present(h, image)?;
                }
            }
            State::Rewinding(game) => {
                if game.stage.rewound(h, self.id)?
                    && let State::Rewinding(game) =
                        std::mem::replace(&mut self.state, State::Running)
                {
                    self.install_game(h, *game)?;
                }
            }
            State::LegacyPicture(task) => {
                if let Some(prepared) = task.try_take()? {
                    self.state =
                        self.stage
                            .legacy
                            .install(h, self.id, self.config.canvas, prepared)?;
                }
            }
            State::LegacyTransition(transition) => {
                if transition.advance(h, self.id)? {
                    self.state = State::Running;
                }
            }
            State::Slide { slot, until, hide } => {
                if h.now_ms() >= *until {
                    if *hide {
                        h.submit_engine(
                            self.id,
                            1,
                            &serde_json::to_vec(&json!({"layers":[{"op":"remove","id":*slot+1}]}))?,
                        )?;
                        self.stage.forget(*slot);
                    }
                    self.state = State::Running;
                }
            }
            State::Bounds(task) => {
                if let Some(bounds) = task.try_take()? {
                    self.stage.bounds = Some(bounds);
                    self.state = State::Running;
                }
            }
            State::Motion(track) => {
                if track.update(h, self.id)? {
                    if track.hide {
                        self.stage.forget(track.slot);
                    }
                    self.state = State::Running;
                }
            }
            State::PreparingTimeline(task) => {
                if let Some(sequence) = task.try_take()? {
                    self.state = State::Timeline(sequence);
                }
            }
            State::Timeline(sequence) => {
                let skip = input.buttons_pressed
                    & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE)
                    != 0;
                if sequence.update(h, self.id, &mut self.stage, skip)? {
                    self.state = State::Running;
                }
            }
            State::Movie(movie) => {
                if movie.update(h, self.id, self.config.canvas, input.buttons_pressed)? {
                    self.state = State::Running;
                }
            }
            State::Pulse(pulse) => {
                if pulse.advance(
                    h,
                    self.id,
                    self.config.canvas,
                    self.color,
                    self.config.profile == "2005",
                )? {
                    self.state = State::Running;
                }
            }
            State::Waiting(wait) => {
                let wait = *wait;
                // 472260/472C50 and 46A5A0 consume the input target before
                // the ordinary wait branch. Timers never consume it.
                if !matches!(wait, Wait::Fixed(_))
                    && !self.flags.lock
                    && input.buttons_pressed
                        & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE)
                        != 0
                    && let Some(pc) = self.flags.input_jump.take()
                {
                    self.cursor.pc = pc;
                    self.state = State::Running;
                } else if let Some(next) =
                    wait.resume(h.now_ms(), input.buttons_pressed, &self.flags)
                {
                    if matches!(wait, Wait::Interval(_)) {
                        self.interval = Some(h.now_ms());
                    }
                    if let Some(pc) = next {
                        self.cursor.pc = pc;
                    }
                    self.state = State::Running;
                }
                if matches!(self.state, State::Running) {
                    if matches!(wait, Wait::Page(_)) {
                        self.message.clear();
                        self.message.render(h, self.id, self.config.canvas)?;
                    }
                    self.message
                        .indicate(h, self.id, self.config.canvas, false)?;
                }
            }
            _ => {}
        }
        // Finish any in-flight slot write before the final system write.
        // A pending close must not dispatch another scenario command.
        if self.close_requested && matches!(self.state, State::Running) {
            self.write_system(h)?;
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(program) = self.program.clone() {
            for _ in 0..budget {
                if !matches!(self.state, State::Running) {
                    break;
                }
                if let Some((slot, row)) = self.skip.publication() {
                    self.layer(h, slot, &row)?;
                    continue;
                }
                let pc = self.cursor.pc;
                let record = program
                    .records
                    .get(pc)
                    .context("scenario exhausted without return or quit")?;
                if let Instruction::Command(17 | 21 | 40 | 91 | 127 | 134 | 154) = record.op
                    && self.skip.active()
                {
                    self.skip.end();
                    continue;
                }
                self.cursor.pc += 1;
                self.steps += 1;
                match record.op {
                    Instruction::Command(op) if self.skip.bypass(op) => continue,
                    Instruction::Command(op) => {
                        self.command(h, &program, op, record)
                            .with_context(|| format!("record {pc}, M# {op}"))?;
                        self.commands.insert(op);
                    }
                    Instruction::Label(n) => {
                        ensure!(n == 0, "unsupported label marker {n}");
                        record.expect::<0>()?;
                    }
                    Instruction::Text(len) => {
                        if self.choice.is_none()
                            && !self.skip.page(self.cursor.scene, pc, self.flags.lock)?
                        {
                            continue;
                        }
                        let label = record.string.as_deref().context("missing S bytes")?;
                        let text = if self.config.profile == "2005" {
                            profile2005::text(label)
                        } else {
                            message::plain_text(label)
                        }
                        .with_context(|| {
                            format!("record {pc}: unsupported S encoding ({len} bytes)")
                        })?;
                        if let Some(menu) = &mut self.choice {
                            menu.label(&text)?;
                        } else {
                            self.message.append(&text)?;
                            if !self.skip.advancing() {
                                self.message.begin_reveal(&text, h.now_ms());
                            }
                            self.message.render(h, self.id, self.config.canvas)?;
                        }
                    }
                    Instruction::Layer(slot) if self.skip.active() => {
                        ensure!(
                            (slot as usize) < self.config.layers.len(),
                            "layer slot out of range"
                        );
                        self.skip.queue(
                            slot,
                            record,
                            &self.vars,
                            self.stage.visible.contains_key(&slot),
                        )?;
                    }
                    Instruction::Layer(slot) => {
                        self.layer(h, slot, record)
                            .with_context(|| format!("record {pc}, M$ layer {slot}"))?;
                        if let Some(script::Arg::Number(selector)) = record.args.first() {
                            self.selectors.insert(*selector);
                        }
                    }
                }
            }
        }
        Ok(self.message.wake(match self.state {
            State::Halted => {
                self.channels.shutdown(h)?;
                VmYield::Halted
            }
            State::Panel(_) => self.stage.wake(VmYield::WaitForInput),
            State::Waiting(wait) => self.stage.wake(wait.yielded()),
            State::Slide { until, .. } => self.stage.wake(VmYield::WaitUntil(until)),
            State::Pulse(pulse) => VmYield::WaitUntil(pulse.deadline),
            State::LegacyTransition(ref transition) => VmYield::WaitUntil(transition.deadline),
            _ => VmYield::BudgetExhausted,
        }))
    }
}
impl VmAdapter for Player {
    fn request_close(&mut self) -> bool {
        self.close_requested = self.persist_on_close();
        self.close_requested
    }
    fn engine_id(&self) -> &'static str {
        "cyberworks"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        // A captured prefix is fulfilled by the presenter. The offline boot
        // fence only polls VMs and cannot service a pending render request.
        if matches!(self.state, State::Capture(_)) {
            return false;
        }
        matches!(
            self.state,
            State::Boot
                | State::Scan(..)
                | State::System(_)
                | State::ReadGame(_)
                | State::Loading(_)
                | State::Seed(_)
                | State::Writing(_)
                | State::Closing(_)
                | State::LegacySaveTime(..)
                | State::Drawing(_)
                | State::LegacyPicture(_)
                | State::Tone(..)
                | State::Bounds(_)
                | State::PreparingGallery(_)
                | State::PreparingPanel(_)
                | State::PreparingTimeline(_)
        ) || [0, 1, 2, 3, 4, 5]
            .into_iter()
            .any(|c| self.channels.is_pending(c))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget).map_err(|err| {
            if let State::Movie(movie) = &mut self.state {
                let _ = movie.release(h, self.id);
            }
            let _ = self.channels.shutdown(h);
            Error::Io(format!(
                "Cyberworks scenario {} PC {}: {err:#}",
                self.cursor.scene, self.cursor.pc
            ))
        })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("Cyberworks snapshot"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("Cyberworks restore"))
    }
    fn diagnostics(&self) -> Vec<u8> {
        json!({"scene":self.cursor.scene,"pc":self.cursor.pc,"steps":self.steps,"loads":self.loads,
            "commands":self.commands,"selectors":self.selectors,"skipped_effects":self.skipped_effects,
            "stack":self.stack.len(),"visible":self.stage.len(),"sounds":self.sounds,"waiting":matches!(self.state,State::Waiting(_)),
            "page_wait":matches!(self.state, State::Waiting(Wait::Page(_))),
            "panel":match &self.state {State::Panel(p)=>Some(p.group), _=>None},
            "gains":self.gains,"halted":matches!(self.state,State::Halted)}).to_string().into_bytes()
    }
}

#[cfg(test)]
mod tests;
