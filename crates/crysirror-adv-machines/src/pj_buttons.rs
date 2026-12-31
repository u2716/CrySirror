// SPDX-License-Identifier: MPL-2.0
//! PJADV numbered input groups and ANM2 button image states.
use super::*;
use crate::player::{Output, State};
use crysirror_core::service::{InputFrame, buttons};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Button {
    #[serde(default)]
    pub(crate) draw_group: Option<u8>,
    #[serde(default)]
    pub(crate) images: Option<Images>,
    pub(crate) bounds: [i32; 4],
    callback: u32,
    /// Applied on a fresh group open, independently of later 01020304
    /// changes. Older saves and non-rectangular records have no such reset.
    #[serde(default)]
    opening: Option<Opening>,
    #[serde(default)]
    pub(crate) disabled: bool,
    #[serde(default)]
    pub(crate) indexed: bool,
    #[serde(default)]
    pub(crate) extra: Option<u32>,
    #[serde(default)]
    pub(crate) children: Vec<i32>,
    pub(crate) animation: Option<String>,
    pub(crate) frames: Option<[[i32; 2]; 2]>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Opening {
    Disabled,
    Normal,
    Highlight,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Groups {
    #[serde(skip)]
    pub cue: Option<String>,
    #[serde(default)]
    resume_message: Vec<usize>,
    #[serde(default)]
    pub(crate) resume_timeouts: BTreeMap<usize, u32>,
    pub(crate) entries: BTreeMap<i32, Button>,
    #[serde(default)]
    allocated: BTreeSet<i32>,
    enabled: BTreeSet<i32>,
    #[serde(default)]
    suspended: BTreeSet<i32>,
    #[serde(default)]
    modes: BTreeMap<i32, i32>,
    focus: Option<i32>,
    mouse: Option<[i32; 2]>,
    pub events: BTreeMap<i32, u32>,
    #[serde(default)]
    pub extended_events: bool,
    pub polling: bool,
    #[serde(default)]
    pub post_click: bool,
    #[serde(default)]
    pub(crate) clip: BTreeMap<i32, [i32; 4]>,
    #[serde(default)]
    areas: BTreeMap<i32, Area>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Area {
    rect: [i32; 4],
    enter: u32,
    leave: u32,
    inside: bool,
}

// Each ANM2 directory entry carries its own type and resource ID.
// A graphic tagged 0x11 can precede the sound tagged 0x20.
fn animation_name(bytes: &[u8], count: usize, tag: u8, id: u32) -> Result<String> {
    ensure!(id < 16, "ANM2 resource index {id}");
    let entry = bytes[32..32 + count * 32]
        .chunks_exact(32)
        .find(|r| r[0] == (tag | id as u8))
        .context("missing ANM2 resource tag")?;
    sjis(&entry[1..])
}
pub type Atlas = ([[i32; 2]; 2], Images);
pub fn button_frames(bytes: &[u8]) -> Result<Atlas> {
    let mut cues = Images::default();
    ensure!(bytes.starts_with(b"ANM2"), "unsupported button program");
    let mut frames = [[0; 2]; 2];
    for (n, xy) in frames.iter_mut().enumerate() {
        let mut p = word(bytes, 12 + n * 4)? as usize;
        let end = word(bytes, 16 + n * 4)? as usize;
        let count = word(bytes, 4)? as usize;
        ensure!(
            count <= 16 && p >= 32 + count * 32 && p <= end && end <= bytes.len(),
            "invalid ANM2 atlas directory"
        );
        if word(bytes, p)? == 0x10 {
            cues.states[n].cue = Some(animation_name(bytes, count, 0x20, word(bytes, p + 4)?)?);
            p += 8;
        }
        ensure!(
            p + 12 <= end && word(bytes, p)? == 0x1a,
            "unsupported ANM2 button state {n}"
        );
        *xy = [word(bytes, p + 4)? as i32, word(bytes, p + 8)? as i32];
        ensure!(
            xy.iter().all(|v| (0..=16384).contains(v)),
            "bad button frame"
        );
    }
    Ok((frames, cues))
}
impl Groups {
    pub fn key(group: i32, index: i32) -> Result<i32> {
        ensure!(
            (0..32).contains(&group) && (0..256).contains(&index),
            "invalid button group or index"
        );
        Ok(32768 + group * 256 + index)
    }
    fn group(k: i32) -> i32 {
        (k - 32768) / 256
    }
    pub fn register(
        &mut self,
        key: i32,
        bounds: [i32; 4],
        callback: u32,
        animation: Option<String>,
    ) -> Result<()> {
        ensure!(
            bounds[0] <= bounds[2] && bounds[1] <= bounds[3],
            "reversed button bounds"
        );
        self.allocated.insert(Self::group(key));
        self.entries.insert(
            key,
            Button {
                draw_group: None,
                opening: None,
                bounds,
                callback,
                animation,
                frames: None,
                disabled: false,
                indexed: false,
                extra: None,
                children: vec![],
                images: None,
            },
        );
        Ok(())
    }
    pub(crate) fn rectangle_mode(
        &mut self,
        key: i32,
        mode: i32,
        early: bool,
        late: bool,
    ) -> Result<()> {
        let b = self
            .entries
            .get_mut(&key)
            .context("missing rectangular button")?;
        // 416CAC writes 0/5/2 at registration. On a fresh activation
        // 414BB9 resets ordinary items to 5, as does 423D62 on later
        // players. Only 41D713 consults the saved mode *at activation*.
        // Built-ins take the separate +4 high-bit path in all three.
        let builtin = matches!(b.callback, 0xffff0001..=0xffff0004 | 0xffff0101);
        b.disabled = early && mode == 0;
        b.opening = if early || late || builtin {
            Some(Opening::Normal)
        } else {
            match mode {
                0 => Some(Opening::Disabled),
                1 => Some(Opening::Normal),
                2 => Some(Opening::Highlight),
                // 41D723 jumps past all state assignments when unmatched.
                _ => None,
            }
        };
        Ok(())
    }
    pub fn animation(&self, slot: i32) -> Option<&str> {
        self.entries.get(&slot)?.animation.as_deref()
    }
    pub fn publish(
        &mut self,
        key: i32,
        size: [i32; 2],
        crop: Option<[i32; 4]>,
        frames: [[i32; 2]; 2],
    ) -> Result<()> {
        let [_, _, w, h] = crop.context("ANM2 button needs a source rectangle")?;
        ensure!(
            frames
                .iter()
                .all(|[x, y]| *x <= size[0] - w && *y <= size[1] - h),
            "button frame outside atlas"
        );
        self.entries
            .get_mut(&key)
            .context("missing button binding")?
            .frames = Some(frames);
        Ok(())
    }
    pub fn clear(&mut self, g: i32, scene: &mut crate::scene::Scene) {
        self.clip.remove(&g);
        self.entries.retain(|&k, item| {
            if Self::group(k) == g {
                scene.remove(k);
                for &layer in &item.children {
                    scene.remove(layer);
                }
                if self.focus == Some(k) {
                    self.focus = None;
                }
                false
            } else {
                true
            }
        });
        self.enabled.remove(&g);
        self.suspended.remove(&g);
        self.modes.remove(&g);
        self.mouse = None;
        self.polling = false;
    }
    pub fn exists(&self, g: i32) -> bool {
        self.allocated.contains(&g) || self.entries.keys().any(|k| Self::group(*k) == g)
    }
    pub fn enabled(&self, g: i32) -> bool {
        self.enabled.contains(&g)
    }
    pub fn decorate(&self, layers: &mut crate::scene::Layers) {
        for (&key, item) in &self.entries {
            let group = Self::group(key);
            // 4265AE -> 43CAD0 retains the graphic's draw group. The
            // input slot orders siblings, not the button vs. the window.
            let order = item.draw_group.map_or(key, |g| 41000 + i32::from(g));
            let secondary = if item.draw_group.is_some() {
                if let Some(layer) = layers.get_mut(&(100002 + key as u32)) {
                    layer["order"] = serde_json::json!([order, key * 512]);
                }
                key as usize * 512 + 1
            } else {
                150000
            };
            for (n, &child) in item.children.iter().enumerate() {
                if let Some(layer) = layers.get_mut(&(100002 + child as u32)) {
                    layer["order"] = serde_json::json!([order, secondary + n]);
                }
            }
            if !self.enabled(group) && !self.suspended.contains(&group) {
                layers.remove(&(100002 + key as u32));
                for &child in &item.children {
                    layers.remove(&(100002 + child as u32));
                }
            }
        }
    }
    pub fn activate(&mut self, group: i32, mode: i32) {
        let targets = if (0..32).contains(&group) {
            group..group + 1
        } else {
            0..32
        };
        for id in targets {
            if self.exists(id) {
                self.modes.insert(id, mode);
                self.enable(id, true);
            }
        }
    }
    pub(crate) fn activate_scene(
        &mut self,
        group: i32,
        mode: i32,
        scene: &mut crate::scene::Scene,
    ) {
        // 41D73F / 41D725 choose animation 3 (normal) or 5 (hover).
        // The highlighted pose does not itself acquire keyboard focus.
        let start: Vec<_> = self
            .entries
            .iter()
            .filter_map(|(&key, item)| {
                let g = Self::group(key);
                if ((0..32).contains(&group) && group != g)
                    || self.enabled(g)
                    || self.suspended.contains(&g)
                {
                    return None;
                }
                if item.frames.is_none() && item.images.is_none() {
                    return None;
                }
                let hot = match item.opening? {
                    Opening::Highlight => true,
                    Opening::Normal => false,
                    // Animation 8 has no proven mapping in the five-state
                    // ANM2 reader. Do not substitute a different animation.
                    Opening::Disabled => return None,
                };
                Some((key, hot, item.frames))
            })
            .collect();
        self.activate(group, mode);
        for (key, hot, frames) in start {
            if let Some(frames) = frames
                && let Some(crop) = scene.sprites.get_mut(&key).and_then(|sp| sp.crop.as_mut())
            {
                crop[..2].copy_from_slice(&frames[usize::from(hot)]);
                scene.dirty = true;
            }
            self.select(scene, key, usize::from(hot), hot);
        }
    }
    pub fn enable(&mut self, g: i32, on: bool) {
        let suspended = self.suspended.remove(&g);
        if on {
            if self.enabled.insert(g) && !suspended && (0..32).contains(&g) {
                for (_, b) in self
                    .entries
                    .range_mut((32768 + g * 256)..(32768 + (g + 1) * 256))
                {
                    if let Some(opening) = b.opening {
                        b.disabled = matches!(opening, Opening::Disabled);
                    }
                }
            }
        } else {
            self.enabled.remove(&g);
            if self.focus.is_some_and(|k| Self::group(k) == g) {
                self.focus = None;
            }
            if self.enabled.is_empty() {
                self.polling = false;
            }
        }
        self.mouse = None;
    }
    pub fn active(&self) -> bool {
        !self.enabled.is_empty()
    }
    pub fn event_count(&self) -> i32 {
        if self.extended_events { 19 } else { 14 }
    }
    // LYRSADV 402740 consumes WM_KEYUP and mouse releases. Input tracks
    // can also supply a complete tap as a pressed bit without a held edge.
    pub fn callback_edges(&self, keys: u64, down: u64, previous: u64) -> u64 {
        if !self.extended_events || self.active() {
            return keys;
        }
        let mut eligible = 0;
        for (event, mask) in self.bindings() {
            if self.events.contains_key(&event) {
                eligible |= mask;
            }
        }
        eligible &= !(buttons::WHEEL_DOWN | buttons::WHEEL_UP);
        (keys & !(eligible & down)) | (eligible & previous & !down)
    }
    fn bindings(&self) -> [(i32, u64); 15] {
        let (primary, space) = if self.extended_events {
            (buttons::MOUSE_LEFT | buttons::ENTER, buttons::SPACE)
        } else {
            (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE, 0)
        };
        [
            (0, primary),
            (1, buttons::MOUSE_RIGHT),
            (2, buttons::MOUSE_MIDDLE),
            (3, buttons::LEFT),
            (4, buttons::RIGHT),
            (5, buttons::UP),
            (6, buttons::DOWN),
            (
                7,
                if self.extended_events {
                    buttons::ESCAPE
                } else {
                    0
                },
            ),
            (8, buttons::WHEEL_DOWN),
            (9, buttons::WHEEL_UP),
            (14, space),
            (15, buttons::PAGE_UP),
            (16, buttons::PAGE_DOWN),
            (17, buttons::HOME),
            (18, buttons::END),
        ]
    }
    pub fn event(s: &mut State, keys: u64) -> Result<u64> {
        let parked = s.pj.parked(s.returns.len());
        let groups = &mut s.pj.groups;
        let posted = std::mem::take(&mut groups.post_click);
        let keys = keys | if posted { buttons::MOUSE_LEFT } else { 0 };
        if s.scene.choosing || groups.active() || (!posted && !parked && !s.scene.waiting) {
            return Ok(keys);
        }
        for (event, mask) in groups.bindings() {
            if keys & mask != 0
                && let Some(&target) = groups.events.get(&event)
            {
                s.call(target)?;
                s.scene.pj_timeout = None;
                s.scene.waiting = false;
                return Ok(keys & !mask);
            }
        }
        Ok(keys)
    }
    pub fn message_input(s: &mut State, f: &InputFrame, keys: u64) -> Result<u64> {
        let group = s.pj.message_group();
        if group == 0 || !s.scene.waiting || s.scene.choosing || !s.pj.groups.enabled(group) {
            return Ok(keys);
        }
        let was = s.pj.groups.polling;
        s.pj.groups.polling = true;
        let depth = s.returns.len();
        let mouse = keys & buttons::MOUSE_LEFT;
        Self::dispatch_group(s, f, mouse, Some(group))?;
        s.pj.groups.polling = was;
        if depth != s.returns.len() {
            s.pj.groups.resume_message.push(s.returns.len());
            if let Some(left) = s.scene.pj_timeout.take() {
                s.pj.groups.resume_timeouts.insert(s.returns.len(), left);
            }
            s.scene.waiting = false;
            return Ok(0);
        }
        if s.pj.groups.focus.is_some() {
            Ok(keys & !mouse)
        } else {
            Ok(keys)
        }
    }
    pub fn returned(&mut self, depth: usize) -> bool {
        if self.resume_message.last() == Some(&depth) {
            self.resume_message.pop();
            return true;
        }
        false
    }
    pub fn dispatch(s: &mut State, f: &InputFrame, keys: u64) -> Result<()> {
        Self::dispatch_group(s, f, keys, None)
    }
    fn dispatch_group(s: &mut State, f: &InputFrame, keys: u64, only: Option<i32>) -> Result<()> {
        let groups = &mut s.pj.groups;
        if !groups.polling || !groups.active() {
            return Ok(());
        }
        let mut active = groups.entries.iter().filter(|(k, item)| {
            !item.disabled
                && groups.enabled.contains(&Self::group(**k))
                && only.is_none_or(|id| Self::group(**k) == id)
        });
        let pos = [f.pointer_x, f.pointer_y];
        let mut focus = groups.focus;
        if only.is_some() || groups.mouse != Some(pos) || keys & buttons::MOUSE_LEFT != 0 {
            groups.mouse = Some(pos);
            focus = active.clone().find_map(|(&k, button)| {
                let [l, t, r, b] = button.bounds;
                (!button.indexed
                    && (l..=r).contains(&pos[0])
                    && (t..=b).contains(&pos[1])
                    && groups
                        .clip
                        .get(&Self::group(k))
                        .is_none_or(|&[x, y, w, h]| {
                            (x..w).contains(&pos[0]) && (y..h).contains(&pos[1])
                        }))
                .then_some(k)
            });
        }
        if keys & (buttons::UP | buttons::DOWN) != 0 {
            let items: Vec<_> = active.by_ref().map(|(&k, _)| k).collect();
            if !items.is_empty() {
                let n = items.len();
                let i = items.iter().position(|k| Some(*k) == focus);
                focus = Some(
                    items[if keys & buttons::DOWN != 0 {
                        i.map_or(0, |i| (i + 1) % n)
                    } else {
                        i.map_or(n - 1, |i| (i + n - 1) % n)
                    }],
                );
            }
        }
        if focus != groups.focus {
            for k in [groups.focus, focus].into_iter().flatten() {
                if let Some(frames) = groups.entries.get(&k).and_then(|b| b.frames)
                    && let Some(crop) = s.scene.sprites.get_mut(&k).and_then(|sp| sp.crop.as_mut())
                {
                    crop[..2].copy_from_slice(&frames[usize::from(focus == Some(k))]);
                    s.scene.dirty = true;
                }
            }
            if let Some(old) = groups.focus {
                groups.select(&mut s.scene, old, 2, false);
            }
            if let Some(new) = focus {
                groups.select(&mut s.scene, new, 1, true);
            }
            groups.focus = focus;
        }
        if keys & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0
            && let Some(k) = focus
            && groups.enabled.contains(&Self::group(k))
            && let Some(button) = groups.entries.get(&k)
            && !button.disabled
        {
            let callback = button.callback;
            let extra = button.extra;
            groups.select(&mut s.scene, k, 3, true);
            match callback {
                // 403314 is a four-entry native dispatch, separate from
                // auto mode. Persistent skip retains its high mode bit
                // while temporarily suspended on an unread message.
                0xffff0001..=0xffff0004 => {
                    if s.pj.skip & 0xc3 != 0 {
                        s.pj.skip &= !0xff;
                        s.pj.button_skip = false;
                        groups.select(&mut s.scene, k, 4, false);
                    } else {
                        match callback {
                            0xffff0001 if !s.pj.skip_unread => s.pj.skip |= 2,
                            0xffff0001 => groups.select(&mut s.scene, k, 4, false),
                            0xffff0002 => s.pj.skip |= if s.pj.skip_unread { 0x40 } else { 0x42 },
                            _ => {
                                s.pj.button_skip = true;
                                s.pj.skip |= if callback == 0xffff0003 { 1 } else { 0x81 };
                            }
                        }
                    }
                    s.pj.auto_elapsed = 0;
                }
                0xffff0101 => {
                    s.pj.skip ^= 0x800;
                    if s.pj.skip & 0x800 == 0 {
                        groups.select(&mut s.scene, k, 4, false);
                    }
                    s.pj.auto_elapsed = 0;
                }
                _ => {
                    // The 2011 activation stores +414. Table 40594C
                    // consumes it after activation of an ordinary button.
                    let g = Self::group(k);
                    match groups.modes.get(&g).copied() {
                        Some(0) => {
                            groups.clear(g, &mut s.scene);
                            groups.allocated.remove(&g);
                        }
                        Some(2) => groups.enable(g, false),
                        Some(3) => {
                            // 41D660 sets bit 1 without clearing bit 0.
                            // Still visible, but 41D650 requires exactly 1.
                            groups.enable(g, false);
                            groups.suspended.insert(g);
                        }
                        _ => {}
                    }
                    s.scene.dirty = true;
                    groups.polling = false;
                    s.call(callback)?;
                }
            }
            if let Some(pc) = extra {
                s.call(pc)?;
            }
        }
        Ok(())
    }
}

pub fn bank(s: &mut State, op: u32, id: i32) -> Result<Output> {
    ensure!((1..=3).contains(&id), "invalid variable bank {id}");
    let start = (id as u32) << 28;
    let len = if id == 3 && op != 0x02000002 {
        256
    } else {
        1000
    };
    let range = start..start + len;
    if op == 0x02020002 {
        ensure!(s.pj.banks.len() < 255, "PJADV bank stack overflow");
        let mut values = vec![0; len as usize];
        for (&k, &v) in s.ints.range(range) {
            values[(k - start) as usize] = v;
        }
        s.pj.banks.push(values);
    } else {
        let values = if op == 0x02020102 {
            let Some(values) = s.pj.banks.pop() else {
                return Ok(Output::Continue);
            };
            Some(values)
        } else {
            None
        };
        s.ints.retain(|k, _| !range.contains(k));
        if let Some(values) = values {
            for (i, v) in values.into_iter().take(len as usize).enumerate() {
                if v != 0 {
                    s.put(start + i as u32, v)?;
                }
            }
        }
    }
    Ok(Output::Continue)
}

// In a resource-backed ANM2 each entry contains a tagged index and a
// 31-byte name. Unlike atlas buttons, state zero can have no image.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Visual {
    pub image: Option<String>,
    pub cue: Option<String>,
    #[serde(default)]
    resume_message: Vec<usize>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Images {
    pub states: [Visual; 5],
}
pub fn images(bytes: &[u8], size: [i32; 2]) -> Result<Images> {
    ensure!(
        bytes.starts_with(b"ANM2"),
        "unsupported PJADV button animation"
    );
    let count = word(bytes, 4)? as usize;
    ensure!(
        (1..=16).contains(&count) && bytes.len() >= 32 + count * 32,
        "invalid ANM2 directory"
    );
    let name = |n: u32, tag: u8| animation_name(bytes, count, tag, n);
    let mut result = Images::default();
    for (i, v) in result.states.iter_mut().enumerate() {
        let mut at = word(bytes, 12 + 4 * i)? as usize;
        let end = if i == 4 {
            bytes.len()
        } else {
            word(bytes, 16 + 4 * i)? as usize
        };
        ensure!(
            at >= 32 + count * 32 && at <= end && end <= bytes.len() && end - at <= 4096,
            "invalid ANM2 state {i}"
        );
        while at < end {
            ensure!(end - at >= 8, "short ANM2 command");
            let arg = word(bytes, at + 4)?;
            match word(bytes, at)? {
                0 => {
                    ensure!(at + 8 == end, "trailing ANM2 commands");
                    break;
                }
                0x18 => {
                    ensure!(
                        end - at >= 32
                            && word(bytes, at + 8)? == 0
                            && word(bytes, at + 12)? == 0
                            && word(bytes, at + 16)? == size[0] as u32
                            && word(bytes, at + 20)? == size[1] as u32
                            && word(bytes, at + 24)? == 0
                            && word(bytes, at + 28)? == 0,
                        "unsupported ANM2 subrectangle"
                    );
                    v.image = Some(name(arg, 0)?);
                    at += 32;
                }
                0x10 => {
                    v.cue = Some(name(arg, 0x20)?);
                    at += 8;
                }
                0x12 if arg == 1 => {
                    v.cue = None;
                    at += 8;
                }
                op => anyhow::bail!("unsupported ANM2 button command {op:#x}"),
            }
        }
    }
    Ok(result)
}
impl Groups {
    pub fn publish_images(&mut self, slot: i32, images: Images) -> Result<()> {
        self.entries
            .get_mut(&slot)
            .context("missing PJADV animated button")?
            .images = Some(images);
        Ok(())
    }
    pub(crate) fn release_hover(&mut self, scene: &mut crate::scene::Scene) {
        if let Some(k) = self.focus.take() {
            if let Some(frames) = self.entries.get(&k).and_then(|b| b.frames)
                && let Some(crop) = scene.sprites.get_mut(&k).and_then(|sp| sp.crop.as_mut())
            {
                crop[..2].copy_from_slice(&frames[0]);
                scene.dirty = true;
            }
            self.select(scene, k, 2, false);
        }
    }
    fn select(&mut self, scene: &mut crate::scene::Scene, key: i32, state: usize, play: bool) {
        let Some(images) = self.entries.get(&key).and_then(|b| b.images.as_ref()) else {
            return;
        };
        let visual = &images.states[state];
        if let Some(asset) = &visual.image {
            scene.pictures.insert(key, asset.clone());
            scene.dirty = true;
        }
        if play && visual.cue.is_some() {
            self.cue = visual.cue.clone();
        }
    }
    pub fn initial_image(&mut self, scene: &mut crate::scene::Scene, key: i32) {
        self.select(scene, key, 0, false);
    }
}

impl Groups {
    pub fn allocate(&mut self, g: i32) {
        self.allocated.insert(g);
    }
    pub(crate) fn clear_focus(&mut self) {
        self.focus = None;
        self.mouse = None;
    }
    pub(crate) fn reset_returns(&mut self) {
        self.resume_message.clear();
        self.resume_timeouts.clear();
    }
    pub(crate) fn release_group(&mut self, g: i32, scene: &mut crate::scene::Scene) {
        self.clear(g, scene);
        self.allocated.remove(&g);
    }
    pub fn forget_all(&mut self) {
        self.allocated.clear();
    }
    pub fn area(&mut self, id: i32, rect: [i32; 4], enter: u32, leave: u32) -> Result<()> {
        ensure!(
            self.areas.len() < 65536 || self.areas.contains_key(&id),
            "PJADV hover areas"
        );
        self.areas.insert(
            id,
            Area {
                rect,
                enter,
                leave,
                inside: false,
            },
        );
        Ok(())
    }
    pub fn move_area(&mut self, id: i32, delta: Option<[i32; 2]>) {
        if let Some(d) = delta {
            if let Some(area) = self.areas.get_mut(&id) {
                for i in 0..4 {
                    area.rect[i] = area.rect[i].wrapping_add(d[i % 2]);
                }
                area.inside = false;
            }
        } else {
            self.areas.remove(&id);
        }
    }
    // 42A600, 42A1F0, 42A1A0 alternate PtInRect and its complement.
    pub fn hover(s: &mut State, f: &InputFrame, keys: u64) -> Result<u64> {
        let mut targets = Vec::new();
        for a in s.pj.groups.areas.values_mut() {
            let [l, t, r, b] = a.rect;
            let inside = (l..r).contains(&f.pointer_x) && (t..b).contains(&f.pointer_y);
            if inside != a.inside {
                a.inside = inside;
                targets.push(if inside { a.enter } else { a.leave });
            }
        }
        for pc in targets.into_iter().rev() {
            crate::pajamas::pj_menu::Menus::interrupt(s, pc)?;
        }
        Ok(keys)
    }
    pub fn remove_entry(&mut self, k: i32, scene: &mut crate::scene::Scene) {
        if let Some(item) = self.entries.remove(&k) {
            scene.remove(k);
            for child in item.children {
                scene.remove(child);
            }
            if self.focus == Some(k) {
                self.focus = None;
            }
        }
    }
    pub fn item_state(&mut self, k: i32, mode: i32, scene: &mut crate::scene::Scene) {
        if let Some(button) = self.entries.get_mut(&k) {
            button.disabled = mode == 0;
            if mode == 2 || (mode == 0 && self.focus == Some(k)) {
                self.focus = (mode == 2).then_some(k);
                if let Some(frames) = button.frames
                    && let Some(r) = scene.sprites.get_mut(&k).and_then(|s| s.crop.as_mut())
                {
                    r[..2].copy_from_slice(&frames[usize::from(mode == 2)]);
                }
                self.select(scene, k, if mode == 2 { 1 } else { 0 }, mode == 2);
            }
        }
    }
}
