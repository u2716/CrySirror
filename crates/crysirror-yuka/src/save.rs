// SPDX-License-Identifier: MPL-2.0
//! Saved games: what continues, how it looked, and the files that keep it.
use crate::{
    assets::Volumes,
    history::Book,
    script::{Script, Value},
    settings::{SelectColours, SelectPlace},
    sound::Sound,
    stage::{Content, Stage},
    vm::{Bank, Flow, Frame, Player, Step, is_global, pairs},
    wait::Wait,
};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    Error,
    image_processing::{ImageJob, ImageProcessState},
    path::{Mount, VfsPath},
    service::{CivilTime, ClientStorage, HostServices},
};
use crysirror_tasks::{Cancellation, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

const MAGIC: &[u8; 8] = b"YUKASAV1";
const LIMIT: usize = 64 << 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct State {
    pub frames: Vec<Frame>,
    #[serde(with = "pairs")]
    pub shared: Bank,
    pub stage: Stage,
    pub sounds: BTreeMap<i32, Sound>,
    pub music: Option<String>,
    pub text_window: i32,
    pub name_window: i32,
    pub key_show: Vec<i32>,
    pub key_hide: Vec<i32>,
    pub select_colours: SelectColours,
    pub select_place: SelectPlace,
    pub select_mode: i32,
    pub select_marker: [i32; 2],
    /// Milliseconds each running timer has counted.
    pub timers: [Option<u64>; 16],
    pub elapsed: i32,
    pub window_name: String,
    pub index: String,
    pub play_ms: u64,
    pub history: Option<Book>,
    #[serde(default)]
    pub icon_sequence: Option<i32>,
    /// Whether the player's own save and load menus were on.
    #[serde(default)]
    pub menus: [bool; 2],
}

/// A point to continue from, and the picture of it.
#[derive(Debug)]
pub(crate) struct Checkpoint {
    pub state: State,
    pub scene: Vec<Json>,
}

impl Checkpoint {
    /// The running script continues at operation `at`.
    pub fn take(p: &mut Player, at: usize) -> Result<Self> {
        let now = p.now();
        let mut frames = p.frames.clone();
        frames.last_mut().context("no Yuka script to save")?.pc = at;
        let mut stage = p.stage.clone();
        for id in &p.profile.without_layer {
            stage.layers.remove(id);
        }
        for layer in stage.layers.values_mut() {
            layer
                .items
                .retain(|item| !matches!(item.content, Content::Owned(_) | Content::Label(..)));
        }
        let shared = p.shared.iter().filter(|(slot, _)| !is_global(slot));
        Ok(Self {
            state: State {
                frames,
                shared: shared.map(|(slot, v)| (slot.clone(), v.clone())).collect(),
                stage,
                sounds: p.sounds.list.clone(),
                music: p.sounds.music.clone(),
                text_window: p.text_window,
                name_window: p.name_window,
                key_show: p.key_show.clone(),
                key_hide: p.key_hide.clone(),
                select_colours: p.settings.select_colours,
                select_place: p.settings.select_place,
                select_mode: p.settings.select_mode,
                select_marker: p.settings.select_marker,
                timers: p.timers.map(|since| since.map(|at| now.saturating_sub(at))),
                elapsed: p.elapsed,
                window_name: p.window_name.clone(),
                index: p.index.clone(),
                play_ms: p.play_ms,
                history: p.profile.history_saved.then(|| p.history.clone()),
                icon_sequence: Some(p.settings.icon_sequence),
                menus: [p.settings.save_enabled, p.settings.load_enabled],
            },
            scene: p.composer.shown(),
        })
    }
}

/// What a slot shows in the save menus.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Head {
    pub unix_ms: i64,
    pub utc_offset_seconds: i32,
    pub index: String,
    pub comment: String,
    #[serde(skip)]
    pub picture: Option<Thumbnail>,
}
#[derive(Clone, Debug)]
pub(crate) struct Thumbnail {
    pub size: [u32; 2],
    pub rgba: Arc<[u8]>,
}

#[derive(Debug, Default)]
pub(crate) struct Slots {
    pub heads: BTreeMap<i32, Head>,
}

fn path(slot: i32) -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, &format!("yuka-{slot:03}.sav"))?)
}

/// The slot every selection writes, for going back to it.
pub(crate) const SELECTION: i32 = 0;

/// Header, picture, state and the last selection's slot follow each other,
/// each with its length.
fn pack(head: &Head, state: &[u8], selection: &[u8]) -> Result<Vec<u8>> {
    let header = serde_json::to_vec(head)?;
    let picture = match &head.picture {
        Some(picture) => {
            crysirror_image::encode_png_pixels(picture.size[0], picture.size[1], &picture.rgba)?
        }
        None => vec![],
    };
    let mut out = MAGIC.to_vec();
    for part in [&header[..], &picture, state, selection] {
        out.extend(u32::try_from(part.len())?.to_le_bytes());
        out.extend(part);
    }
    Ok(out)
}
fn unpack(bytes: &[u8]) -> Result<(Head, &[u8], &[u8])> {
    let mut rest = bytes.strip_prefix(MAGIC).context("not a Yuka save")?;
    fn part<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8]> {
        let (length, tail) = rest.split_first_chunk::<4>().context("short Yuka save")?;
        let (part, tail) = tail
            .split_at_checked(u32::from_le_bytes(*length) as usize)
            .context("short Yuka save")?;
        *rest = tail;
        Ok(part)
    }
    let mut head: Head = serde_json::from_slice(part(&mut rest)?)?;
    let picture = part(&mut rest)?;
    if !picture.is_empty() {
        let surface = crysirror_image::decode_standard(picture)?;
        head.picture = Some(Thumbnail {
            size: [surface.width, surface.height],
            rgba: surface.rgba.into(),
        });
    }
    let state = part(&mut rest)?;
    // Saves from before selections were kept end here.
    let selection = if rest.is_empty() { rest } else { part(&mut rest)? };
    Ok((head, state, selection))
}

fn load(storage: &dyn ClientStorage, slot: i32) -> Result<Option<Vec<u8>>> {
    match storage.read(&path(slot)?) {
        Ok(bytes) => {
            ensure!(bytes.len() <= LIMIT, "oversized Yuka save");
            Ok(Some(bytes))
        }
        Err(Error::NotFound) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Every slot there is, for the menus.
pub(crate) fn heads(
    storage: &dyn ClientStorage,
    cancel: &Cancellation,
) -> Result<BTreeMap<i32, Head>> {
    let mut heads = BTreeMap::new();
    let names = match storage.list(Mount::Save, "") {
        Ok(names) => names,
        Err(Error::NotFound | Error::Unsupported(_)) => vec![],
        Err(error) => return Err(error.into()),
    };
    for name in names {
        let slot = name
            .strip_prefix("yuka-")
            .and_then(|name| name.strip_suffix(".sav"))
            .and_then(|number| number.parse().ok());
        let Some(slot) = slot else { continue };
        cancel.check()?;
        if let Some(bytes) = load(storage, slot)? {
            match unpack(&bytes) {
                Ok((head, ..)) => {
                    heads.insert(slot, head);
                }
                Err(error) => log::warn!("Yuka: save {slot}: {error:#}"),
            }
        }
    }
    Ok(heads)
}

/// Averages the source pixels under each target pixel.
pub(crate) fn resize(rgba: &[u8], from: [u32; 2], to: [u32; 2]) -> Result<Vec<u8>> {
    if from == to {
        return Ok(rgba.to_vec());
    }
    if to[0] * 2 <= from[0] && to[1] * 2 <= from[1] {
        return crysirror_image::box_downscale::box_downscale_rgba(from, rgba, to);
    }
    let mut out = Vec::with_capacity(to[0] as usize * to[1] as usize * 4);
    for y in 0..to[1] {
        for x in 0..to[0] {
            let at = |n: u32, axis: usize| {
                (u64::from(n) * u64::from(from[axis]) / u64::from(to[axis])) as usize
            };
            let i = (at(y, 1) * from[0] as usize + at(x, 0)) * 4;
            out.extend(&rgba[i..i + 4]);
        }
    }
    Ok(out)
}

/// The size thumbnails are kept in.
fn thumbnail_size(p: &Player) -> [u32; 2] {
    let [w, h] = p.settings.slot_picture.map_or([80, 60], |[_, _, w, h]| [w, h]);
    [w.clamp(1, 2048) as u32, h.clamp(1, 2048) as u32]
}

enum Stored {
    Render(Option<ImageJob>),
    Write(Task<(i32, Option<Head>)>),
}
pub(crate) struct SaveWait {
    slot: i32,
    head: Head,
    checkpoint: Option<Arc<Checkpoint>>,
    size: [u32; 2],
    stored: Stored,
}

fn head(p: &Player, now: u64, comment: String) -> Head {
    let time = p.civil(now);
    Head {
        unix_ms: time.map_or(0, |time| time.unix_ms),
        utc_offset_seconds: time.map_or(0, |time| time.utc_offset_seconds),
        index: p.index.clone(),
        comment,
        picture: None,
    }
}

fn render(p: &Player, h: &mut dyn HostServices, scene: &[Json]) -> Result<Option<ImageJob>> {
    let ops: Vec<Json> = scene
        .iter()
        .map(|layer| json!({"op": "put", "layer": layer}))
        .collect();
    let job = h.begin_detached_layers_image(
        p.client,
        p.stage.canvas,
        [i32::MAX; 2],
        &serde_json::to_vec(&ops)?,
    );
    match job {
        Ok(job) => Ok(Some(job)),
        Err(error) => {
            log::warn!("Yuka: no save picture: {error}");
            Ok(None)
        }
    }
}

/// `SaveDataSave`. A menu saves the story it was opened from.
pub(crate) fn save(
    p: &mut Player,
    h: &mut dyn HostServices,
    slot: i32,
    comment: String,
) -> Result<Flow> {
    let checkpoint = match &p.autosave {
        Some(checkpoint) if !p.in_story() || !p.waits.is_empty() => checkpoint.clone(),
        _ => {
            let at = p.frame()?.pc;
            Arc::new(Checkpoint::take(p, at)?)
        }
    };
    Ok(Flow::Wait(store(p, h, slot, comment, checkpoint)?))
}

pub(crate) fn store(
    p: &Player,
    h: &mut dyn HostServices,
    slot: i32,
    comment: String,
    checkpoint: Arc<Checkpoint>,
) -> Result<Wait> {
    let mut head = head(p, h.now_ms(), comment);
    head.index = checkpoint.state.index.clone();
    let job = render(p, h, &checkpoint.scene)?;
    Ok(Wait::Save(Box::new(SaveWait {
        slot,
        head,
        checkpoint: Some(checkpoint),
        size: thumbnail_size(p),
        stored: Stored::Render(job),
    })))
}

/// Gives a slot another picture, taken from a layer or the screen.
pub(crate) fn change_picture(
    p: &mut Player,
    h: &mut dyn HostServices,
    slot: i32,
    layer: Option<i32>,
) -> Result<Flow> {
    let Some(head) = p.slots.heads.get(&slot).cloned() else {
        return Ok(Flow::NONE);
    };
    let mut scene = p.composer.shown();
    if let Some(layer) = layer {
        scene.retain(|json| json["order"][0] == layer);
    }
    let job = render(p, h, &scene)?;
    Ok(Flow::Wait(Wait::Save(Box::new(SaveWait {
        slot,
        head,
        checkpoint: None,
        size: thumbnail_size(p),
        stored: Stored::Render(job),
    }))))
}

/// Rewrites a slot's file from what `change` makes of it.
pub(crate) fn rewrite(
    p: &Player,
    h: &mut dyn HostServices,
    from: i32,
    to: i32,
    change: impl FnOnce(&mut Head) + Send + 'static,
) -> Result<Flow> {
    let storage = h.storage(p.client)?;
    let task = p.pool.spawn(move |cancel| {
        let Some(bytes) = load(storage.as_ref(), from)? else {
            return Ok((to, None));
        };
        let (mut head, state, selection) = unpack(&bytes)?;
        change(&mut head);
        cancel.check()?;
        storage.write_atomic(&path(to)?, &pack(&head, state, selection)?)?;
        Ok((to, Some(head)))
    })?;
    Ok(Flow::Wait(Wait::Save(Box::new(SaveWait {
        slot: to,
        head: Head::default(),
        checkpoint: None,
        size: [1; 2],
        stored: Stored::Write(task),
    }))))
}

pub(crate) fn delete(p: &mut Player, h: &mut dyn HostServices, slot: i32) -> Result<Flow> {
    let storage = h.storage(p.client)?;
    p.slots.heads.remove(&slot);
    let task = p.pool.spawn(move |_| {
        match storage.remove(&path(slot)?) {
            Ok(()) | Err(Error::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
        Ok((slot, None))
    })?;
    Ok(Flow::Wait(Wait::Save(Box::new(SaveWait {
        slot,
        head: Head::default(),
        checkpoint: None,
        size: [1; 2],
        stored: Stored::Write(task),
    }))))
}

pub(crate) fn poll(p: &mut Player, h: &mut dyn HostServices, w: &mut SaveWait) -> Result<Step> {
    match &mut w.stored {
        Stored::Render(job) => {
            let picture = match job.as_mut().map(|job| job.poll()).transpose()? {
                Some(ImageProcessState::Pending) => return Ok(Step::Pending),
                Some(ImageProcessState::Ready(image)) => Some(image),
                Some(ImageProcessState::Failed(error)) => {
                    log::warn!("Yuka: no save picture: {error}");
                    None
                }
                None => None,
            };
            let storage = h.storage(p.client)?;
            let (slot, size) = (w.slot, w.size);
            let mut head = w.head.clone();
            let checkpoint = w.checkpoint.take();
            let keeps = p.profile.select_saved && slot != SELECTION;
            w.stored = Stored::Write(p.pool.spawn(move |cancel| {
                if let Some(image) = picture {
                    head.picture = Some(Thumbnail {
                        size,
                        rgba: resize(&image.rgba(), image.size(), size)?.into(),
                    });
                }
                cancel.check()?;
                let file = match &checkpoint {
                    Some(checkpoint) => {
                        let selection = match keeps {
                            true => load(storage.as_ref(), SELECTION)?.unwrap_or_default(),
                            false => vec![],
                        };
                        pack(&head, &serde_json::to_vec(&checkpoint.state)?, &selection)?
                    }
                    None => {
                        let bytes = load(storage.as_ref(), slot)?.context("save is gone")?;
                        let (_, state, selection) = unpack(&bytes)?;
                        pack(&head, state, selection)?
                    }
                };
                storage.write_atomic(&path(slot)?, &file)?;
                Ok((slot, Some(head)))
            })?);
            Ok(Step::Pending)
        }
        Stored::Write(task) => {
            let Some((slot, head)) = task.try_take()? else {
                return Ok(Step::Pending);
            };
            if let Some(head) = head {
                p.slots.heads.insert(slot, head);
            }
            Ok(Step::Done(None))
        }
    }
}

pub(crate) struct LoadWait {
    task: Task<Option<Loaded>>,
}
struct Loaded {
    state: State,
    scripts: BTreeMap<String, Script>,
    /// What the menus show of the selection that came along.
    selection: Option<Head>,
}

pub(crate) fn begin_load(p: &Player, slot: i32) -> Result<Wait> {
    let volumes = p.volumes()?;
    let keeps = p.profile.select_saved && slot != SELECTION;
    let task = p.pool.spawn(move |cancel| {
        let Some(bytes) = load(volumes.storage.as_ref(), slot)? else {
            return Ok(None);
        };
        let (_, state, kept) = unpack(&bytes)?;
        let (state, scripts) = prepare(&volumes, serde_json::from_slice(state)?, &cancel)?;
        let mut selection = None;
        if keeps && !kept.is_empty() {
            selection = Some(unpack(kept)?.0);
            volumes.storage.write_atomic(&path(SELECTION)?, kept)?;
        }
        Ok(Some(Loaded {
            state,
            scripts,
            selection,
        }))
    })?;
    Ok(Wait::Load(LoadWait { task }))
}

fn prepare(
    volumes: &Volumes,
    mut state: State,
    cancel: &Cancellation,
) -> Result<(State, BTreeMap<String, Script>)> {
    let mut scripts = BTreeMap::new();
    for frame in &state.frames {
        if !scripts.contains_key(&frame.name) {
            scripts.insert(frame.name.clone(), volumes.script(&frame.name, cancel)?);
        }
    }
    let names: Vec<String> = state
        .stage
        .images()
        .map(|image| image.name.clone())
        .chain(state.sounds.values().map(|sound| sound.name.clone()))
        .chain(state.music.clone())
        .filter(|name| !name.is_empty())
        .collect();
    volumes.resolve(names.iter().map(String::as_str), cancel)?;
    Ok((state, scripts))
}

pub(crate) fn poll_load(
    p: &mut Player,
    h: &mut dyn HostServices,
    w: &mut LoadWait,
) -> Result<Step> {
    let Some(loaded) = w.task.try_take()? else {
        return Ok(Step::Pending);
    };
    let Some(Loaded {
        mut state,
        scripts,
        selection,
    }) = loaded
    else {
        return Ok(Step::Done(None));
    };
    if let Some(head) = selection {
        p.slots.heads.insert(SELECTION, head);
    }
    let now = h.now_ms();
    p.waits.clear();
    p.interrupts.clear();
    p.modes = Default::default();
    p.messages.clear();
    for (name, script) in scripts {
        p.scripts.insert(name, Arc::new(script));
    }
    for frame in &mut state.frames {
        frame.script = p.scripts[&frame.name].clone();
    }
    p.frames = state.frames;
    p.shared.retain(|slot, _| is_global(slot));
    p.shared.extend(state.shared);
    for image in state.stage.images() {
        // Font sheets keep their asset name; they are not files of a script.
        if let Some(picture) = p.found(&image.name).and_then(|found| found.picture.clone()) {
            image.picture = picture;
        } else if !image.name.is_empty() {
            log::warn!("Yuka: a saved layer lost its picture {}", image.name);
        }
    }
    for id in &p.profile.without_layer {
        if let Some(layer) = p.stage.layers.remove(id) {
            state.stage.layers.insert(*id, layer);
        }
    }
    for (list, whole) in [
        (&p.profile.without_transmittance, false),
        (&p.profile.without_file, true),
    ] {
        for id in list {
            if let (Some(old), Some(new)) =
                (p.stage.layers.get(id), state.stage.layers.get_mut(id))
            {
                if whole {
                    new.image = old.image.clone();
                } else {
                    new.transmittance = old.transmittance;
                }
            }
        }
    }
    state.stage.canvas = p.stage.canvas;
    p.stage = state.stage;
    p.stage.resume(now);
    p.icons.clear();
    p.sounds.stop_all(h, 0)?;
    p.sounds.stop_music(h)?;
    p.sounds.list = state.sounds;
    let profile = p.profile.clone();
    for id in p.sounds.list.keys().copied().collect::<Vec<_>>() {
        let sound = p.sounds.list.get_mut(&id).unwrap();
        sound.found = p.catalog.get(&sound.name).flatten();
        // Only what loops was meant to be heard all along.
        let again = std::mem::take(&mut sound.on) && sound.looping;
        if again {
            sound.spent = false;
            p.sounds.play(h, id, &profile)?;
        }
    }
    if let Some(name) = state.music {
        let found = p.found(&name);
        p.sounds.play_music(h, &name, found)?;
    }
    p.text_window = state.text_window;
    p.name_window = state.name_window;
    p.key_show = state.key_show;
    p.key_hide = state.key_hide;
    p.settings.select_colours = state.select_colours;
    p.settings.select_place = state.select_place;
    p.settings.select_mode = state.select_mode;
    p.settings.select_marker = state.select_marker;
    [p.settings.save_enabled, p.settings.load_enabled] = state.menus;
    if let Some(sequence) = state.icon_sequence.filter(|_| p.profile.icon_saved) {
        p.settings.icon_sequence = sequence;
    }
    p.timers = state.timers.map(|ms| ms.map(|ms| now.saturating_sub(ms)));
    p.elapsed = state.elapsed;
    p.window_name = state.window_name;
    p.index = state.index;
    p.play_ms = state.play_ms;
    p.auto_wait = 0;
    p.history = state.history.unwrap_or_default();
    p.shake = [0; 2];
    crate::entry::set_title(h, p.client, &p.window_name)?;
    p.drawing_stopped = p.settings.load_stops_drawing;
    p.loaded = p.settings.load_stops_drawing;
    if let Some(script) = p.settings.load_script.clone()
        && let Flow::Wait(wait) = p.push(&script, None, false)?
    {
        return Ok(Step::Become(wait));
    }
    Ok(Step::Resumed)
}

/// The native date pattern: C integer conversions filled from coded fields.
pub(crate) fn date(pattern: &str, codes: &[i32], time: &CivilTime) -> String {
    let mut values = codes.iter().map(|code| match code {
        1 => time.year,
        2 => time.year % 100,
        3 => i32::from(time.month),
        4 => i32::from(time.day),
        11 => i32::from(time.hour) % 12,
        12 => i32::from(time.hour),
        13 => i32::from(time.minute),
        14 => i32::from(time.second),
        _ => 0,
    });
    let mut out = String::new();
    let mut rest = pattern.chars().peekable();
    while let Some(c) = rest.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        if rest.peek() == Some(&'%') {
            rest.next();
            out.push('%');
            continue;
        }
        let mut width = String::new();
        let mut precision = None;
        for c in rest.by_ref() {
            match c {
                '.' => precision = Some(String::new()),
                '0'..='9' => precision.as_mut().unwrap_or(&mut width).push(c),
                'd' | 'i' | 'u' => break,
                _ => {}
            }
        }
        let zero = width.starts_with('0');
        let number = |text: &str| text.parse::<usize>().unwrap_or(0).min(64);
        let digits = precision.as_deref().map_or(0, number);
        let digits = if zero { digits.max(number(&width)) } else { digits };
        let text = format!("{:0digits$}", values.next().unwrap_or(0));
        out.push_str(&format!("{text:>width$}", width = number(&width)));
    }
    out
}

/// `GraphicCreateSaveData`: a layer that shows what is in a slot.
pub(crate) fn show_slot(
    p: &mut Player,
    h: &mut dyn HostServices,
    [id, slot, x, y]: [i32; 4],
) -> Result<bool> {
    let Some(head) = p.slots.heads.get(&slot).cloned() else {
        return Ok(false);
    };
    p.stage.delete(id);
    let layer = p.stage.make(id);
    layer.at = [f64::from(x), f64::from(y)];
    layer.visible = true;
    let now = h.now_ms();
    if let (Some([x, y, w, hgt]), Some(picture)) = (p.settings.slot_picture, &head.picture) {
        let size = [w.clamp(1, 2048) as u32, hgt.clamp(1, 2048) as u32];
        let rgba = resize(&picture.rgba, picture.size, size)?;
        // One upload for each layer: a menu page shows a slot on each.
        let path = h.upload_rgba(p.client, slot_upload(id), size[0], size[1], &rgba)?;
        let picture = crate::assets::Picture {
            asset: path.relative().to_owned(),
            size,
            sequences: vec![],
        };
        let image = crate::stage::Image::new("", Arc::new(picture));
        let sprite = crate::stage::Sprite::new(image, 0, [x, y], 0, now);
        p.stage.add(id, Content::Owned(sprite));
    }
    let base = p.settings.slot_font;
    let time = CivilTime::from_unix_ms(p.client, head.unix_ms, head.utc_offset_seconds);
    let mut lines = vec![];
    if let (Some((at, pattern, codes)), Some(time)) = (&p.settings.slot_date, time) {
        lines.push((date(pattern, codes, &time), base, *at, None));
    }
    let own = |font: crate::settings::SlotFont| {
        let pick = |own: i32, base: i32| if own == -1 { base } else { own };
        crate::settings::SlotFont {
            font: pick(font.font, base.font),
            colour: pick(font.colour, base.colour),
            effect: pick(font.effect, base.effect),
        }
    };
    if let Some(at) = p.settings.slot_index {
        let mut skipped = 0;
        let start = p.profile.index_start;
        let index = head.index.chars().filter(|c| {
            let kept = skipped >= start;
            skipped += if crate::text::narrow(*c) { 1 } else { 2 };
            kept
        });
        lines.push((index.collect(), own(p.settings.slot_index_font), at, None));
    }
    if let Some(place) = &p.settings.slot_comment
        && let [x, y, ref edge @ ..] = place[..]
    {
        let edge = match edge {
            [right, bottom, ..] => Some([*right, *bottom]),
            _ => None,
        };
        lines.push((head.comment.clone(), own(p.settings.slot_comment_font), [x, y], edge));
    }
    for (text, font, at, edge) in lines {
        let metrics = p.settings.font(font.font);
        for (row, text) in wrap(&metrics, &text, at, edge).into_iter().enumerate() {
            let at = [at[0], at[1] + row as i32 * metrics.line().max(metrics.height)];
            let content = p.setter(now, |setter, _| {
                setter.label(&text, font.font, font.colour, font.effect, at)
            });
            p.stage.add(id, content);
        }
    }
    Ok(true)
}

fn slot_upload(layer: i32) -> u32 {
    0x1_0000 + layer.rem_euclid(0x1_0000) as u32
}

/// Breaks a comment where its area ends.
fn wrap(
    font: &crate::settings::Font,
    text: &str,
    at: [i32; 2],
    edge: Option<[i32; 2]>,
) -> Vec<String> {
    let Some([right, bottom]) = edge else {
        return vec![text.to_owned()];
    };
    let mut lines = vec![String::new()];
    for c in text.chars() {
        let line = lines.last_mut().unwrap();
        line.push(c);
        if at[0] + crate::text::label_width(font, line) > right && line.chars().count() > 1 {
            line.pop();
            lines.push(c.to_string());
        }
    }
    let rows = (bottom - at[1]) / font.line().max(font.height).max(1);
    lines.truncate(rows.max(1) as usize);
    lines
}

/// The installation's own variables and what has been read.
pub(crate) fn write_system(
    p: &mut Player,
    h: &mut dyn HostServices,
    variables: bool,
    read: bool,
) -> Result<Flow> {
    let storage = h.storage(p.client)?;
    let globals: Vec<_> = p
        .shared
        .iter()
        .filter(|(slot, _)| variables && is_global(slot))
        .map(|(slot, value)| (slot.clone(), value.clone()))
        .collect();
    let words = read.then(|| p.read.clone());
    if variables {
        p.system_dirty = false;
    }
    Ok(Flow::Wait(Wait::Write(p.pool.spawn(move |cancel| {
        cancel.check()?;
        if variables {
            let path = VfsPath::new(Mount::Save, SYSTEM)?;
            storage.write_atomic(&path, &serde_json::to_vec(&globals)?)?;
        }
        if let Some(words) = words {
            let path = VfsPath::new(Mount::Save, READ)?;
            storage.write_atomic(&path, &serde_json::to_vec(&words)?)?;
        }
        Ok(Some(Value::Num(1)))
    })?)))
}
const SYSTEM: &str = "yuka-variables.json";
const READ: &str = "yuka-words.json";

pub(crate) fn read_system(
    storage: &dyn ClientStorage,
) -> Result<(Bank, BTreeMap<String, Vec<u64>>)> {
    let load = |name: &str| -> Result<Option<Vec<u8>>> {
        match storage.read(&VfsPath::new(Mount::Save, name)?) {
            Ok(bytes) => {
                ensure!(bytes.len() <= LIMIT, "oversized Yuka system data");
                Ok(Some(bytes))
            }
            Err(Error::NotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    };
    let bank: Vec<(crate::script::Slot, Value)> = match load(SYSTEM)? {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => vec![],
    };
    let words = match load(READ)? {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => BTreeMap::new(),
    };
    Ok((bank.into_iter().collect(), words))
}
