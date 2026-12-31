// SPDX-License-Identifier: MPL-2.0
//! PJADV SF0001. Labels and text offsets are absolute bytes, FL entries start at 1.
use super::*;
use crate::player::{Output, State};
use anyhow::bail;
#[path = "pj_object_anim.rs"]
mod object_anim;
#[path = "pj_calculate.rs"]
mod calculate;
#[derive(Debug, PartialEq)]
pub(crate) enum PjWindow {
    Minimize,
    Visible(bool),
    Caption(String),
}
impl PjWindow {
    pub(crate) fn commands(self) -> Result<Vec<u8>> {
        use serde_json::json;
        let op = match self {
            Self::Minimize => json!({"op":"set_window_minimized","minimized":true}),
            Self::Visible(visible) => json!({"op":"set_window_visible","visible":visible}),
            Self::Caption(text) => json!({"op":"set_title","text":text}),
        };
        Ok(serde_json::to_vec(&json!({"ui":[op]}))?)
    }
}
#[path = "pj_capture.rs"]
pub(crate) mod capture;
#[path = "pj_context.rs"]
mod context;
#[path = "pj_extra.rs"]
mod extra;
#[path = "pj_field.rs"]
mod field;
#[path = "pj_404.rs"]
pub(crate) mod graphic;
#[path = "pj_high.rs"]
mod high;
#[path = "pj_log_controls.rs"]
mod log_controls;
#[path = "pj_playback.rs"]
pub(crate) mod playback;
#[path = "pj_more_text.rs"]
mod more_text;
#[path = "pj_picture_ops.rs"]
mod picture_ops;
#[path = "pj_buttons_ops.rs"]
mod pj_buttons_ops;
#[path = "pj_menu.rs"]
pub(crate) mod pj_menu;
#[path = "pj_text_extra.rs"]
pub(crate) mod screen;
#[path = "pj_text_glyphs.rs"]
mod glyphs;
#[path = "pj_scroll_controller.rs"]
mod scroll_controller;
#[path = "pj_select_more.rs"]
mod select_more;
#[path = "pj_slots.rs"]
pub(crate) mod slots;
#[path = "pj_speaker.rs"]
mod speaker;
#[path = "pj_transition_external.rs"]
mod transition_external;
#[path = "pj_external.rs"]
mod external;
#[path = "pj_system_more.rs"]
mod system_more;
#[path = "pj_timeline.rs"]
mod timeline;
pub(crate) use timeline::draw_mark_ripple;
pub(crate) const UI_SOUND: u32 = 0x80000010;

// PJADV keeps completed hours separate from the remainder. This clock
// never consumes time skipped by fast-forwarding a scene transition.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct PlayTime {
    hours: u32,
    ms: u32,
}
impl PlayTime {
    fn set(&mut self, packed: u32) {
        self.hours = packed / 10000;
        self.ms = ((packed / 100 % 100) * 60 + packed % 100) * 1000;
    }

    pub fn tick(&mut self, dt: u32) {
        // The comparison at 472B57 uses JBE, including exact equality.
        self.ms = self.ms.wrapping_add(dt);
        if self.ms > 3600000 {
            self.ms -= 3600000;
            self.hours = self.hours.wrapping_add(1);
        }
    }

    fn query(&self, unit: i32, scope: i32) -> Option<i32> {
        let h = self.hours as i32;
        let ms = self.ms as i32;
        Some(match (unit, scope) {
            (0, 0 | 3) => ms,
            (0, 1) => ms % 1000,
            (0, 2) => ms % 60000,
            (1, 0 | 2) => ms / 1000,
            (1, 1) => ms / 1000 % 60,
            (1, 3) => h % 24 * 3600 + ms / 1000,
            (2, 0 | 1) => ms / 60000,
            (2, 2) => h % 24 * 60 + ms / 60000,
            (3, 0) => h,
            (3, 1) => h % 24,
            (3, 2) => h % 168,
            (4, _) => h / 24,
            _ => return None,
        })
    }
}

pub(crate) fn calendar(now: chrono::NaiveDateTime) -> [i32; 6] {
    use chrono::{Datelike, Timelike};
    [
        now.year(),
        now.month() as i32,
        now.day() as i32,
        now.hour() as i32,
        now.minute() as i32,
        now.second() as i32,
    ]
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default)]
    pub(crate) playback: playback::Players,
    #[serde(skip)]
    external: external::Requests,
    #[serde(default)]
    high: high::High,
    #[serde(default)]
    timeline_sounds: Vec<i32>,
    #[serde(default)]
    aliases: std::collections::BTreeMap<i32, u32>,
    #[serde(default)]
    pub(crate) read_choices: std::collections::BTreeSet<u32>,
    #[serde(default)]
    contexts: context::Contexts,
    #[serde(default)]
    log_controls: log_controls::Controls,
    #[serde(default)]
    picture_ops: picture_ops::Pictures,
    #[serde(default)]
    object_anim: object_anim::Objects,
    #[serde(default)]
    pub graphic: graphic::Objects,
    #[serde(default)]
    pub menus: pj_menu::Menus,
    #[serde(default)]
    pub weather: crate::pj_weather::Weather,
    #[serde(default)]
    extra: extra::Extra,
    #[serde(default)]
    pub play_time: PlayTime,
    #[serde(default)]
    pub cursor: bool,
    #[serde(default)]
    pub marks: [Option<crate::pj_mark::Mark>; 2],
    #[serde(default)]
    mark_index: Option<usize>,
    #[serde(default)]
    pub thumbnails: crate::pj_thumb::Thumbnails,
    #[serde(default)]
    pub planes: crate::pj_planes::Planes,
    // The native slot writer and the empty-slot view share one pair.
    #[serde(default)]
    pub thumbnail_size: Option<[i32; 2]>,
    #[serde(default)]
    pub loops: std::collections::BTreeMap<u32, (String, f32)>,
    #[serde(default)]
    pub scrolls: crate::pj_scroll::Scrolls,
    flags: u32,
    #[serde(default)]
    routing: u32,
    #[serde(default)]
    secondary: [Option<i32>; 2],
    #[serde(default)]
    effect_routes: std::collections::BTreeMap<u32, bool>,
    #[serde(default)]
    movie_volume: Option<i32>,
    #[serde(default)]
    cancel_auto: bool,
    #[serde(default)]
    pub(crate) auto_elapsed: u32,
    #[serde(default)]
    voice_ms: Option<u32>,
    #[serde(default)]
    voice_rules: Vec<(String, i32, i32)>,
    #[serde(default)]
    speakers: speaker::Speakers,
    #[serde(default)]
    field: field::Field,
    #[serde(default)]
    voice_default: Option<(i32, i32)>,
    #[serde(default)]
    playing_voice_level: Option<i32>,
    #[serde(default)]
    pub has_voice: bool,
    #[serde(default)]
    message_flags: u32,
    #[serde(default)]
    options: u32,
    #[serde(default)]
    text_speed: i32,
    #[serde(default)]
    pub(super) typing: Option<(u32, u32, u32)>, // prefix chars, elapsed ms, ticks per glyph
    #[serde(default)]
    default_name: Option<String>,
    #[serde(default)]
    current_name: String,
    #[serde(default)]
    clock: u32,
    #[serde(default)]
    deadline: u32,
    #[serde(default)]
    timers: std::collections::BTreeMap<usize, u32>,
    #[serde(default)]
    random_state: Option<(u32, u32)>,
    #[serde(default)]
    transforms: std::collections::BTreeMap<i32, [i32; 4]>,
    #[serde(default)]
    channels: timeline::Channels,
    #[serde(default)]
    system_flush: slots::Flush,
    #[serde(default)]
    copy_order: std::collections::BTreeMap<i32, i32>,
    #[serde(default)]
    pub objects: std::collections::BTreeMap<i32, String>,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default)]
    controller: Option<Controller>,
    #[serde(default)]
    display_mode: i32,
    #[serde(default)]
    controller_level: i32,
    #[serde(default)]
    pub groups: crate::pj_buttons::Groups,
    #[serde(default)]
    pub banks: Vec<Vec<i32>>,
    #[serde(default)]
    history: std::collections::VecDeque<(String, String)>,
    #[serde(default)]
    alpha: std::collections::BTreeMap<i32, i32>,
    #[serde(default)]
    tracks: std::collections::BTreeMap<i32, Track>,
    #[serde(default)]
    sequences: std::collections::BTreeMap<i32, Vec<Keyframe>>,
    #[serde(default)]
    duration: u32,
    #[serde(default)]
    pub(crate) skip: u32,
    #[serde(default)]
    pub(crate) skip_unread: bool,
    #[serde(default)]
    cancel_skip: bool,
    #[serde(default)]
    pub(crate) button_skip: bool,
    #[serde(default)]
    read_lines: std::collections::BTreeSet<u32>,
    #[serde(default)]
    read_files: std::collections::BTreeSet<u32>,
    #[serde(default)]
    music_word: u32,
    #[serde(default)]
    log_view: [i32; 5],
    #[serde(default)]
    log_style: [i32; 20],
    #[serde(default)]
    log_assets: Vec<String>,
    #[serde(default)]
    next_sound: u32,
    // Native mixer notifications 505, 512 and 50b carry a level on 0..10000.
    levels: [Option<i32>; 3],
    scene: [i32; 7],
}
// SF0001 motion slots are independent. A sprite may orbit and fade concurrently.
// Keep unclamped opacity (negative starts implement delayed fade-ins).
#[derive(Clone, Serialize, Deserialize)]
struct Keyframe {
    #[serde(default)]
    action: Option<timeline::Action>,
    slot: i32,
    channel: usize,
    #[serde(default)]
    movement: Option<[[i32; 2]; 2]>,
    from: i32,
    delta: i32,
    ms: u32,
}
#[derive(Clone, Serialize, Deserialize)]
enum Track {
    Accelerate {
        slot: i32,
        from: [i32; 2],
        velocity: [i32; 2],
        acceleration: [i32; 2],
    },
    Orbit {
        slot: i32,
        from: [i32; 2],
        pivot: [i32; 2],
        degrees: i32,
    },
    Alpha {
        slot: i32,
        from: i32,
        delta: i32,
    },
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Controller {
    #[serde(default)]
    idle: scroll_controller::Idle,
    level: i32,
    interval: i32,
    factor: Option<f32>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Ui {
    #[serde(default)]
    more: select_more::More,
    #[serde(default)]
    selection: Option<Selection>,
    #[serde(default)]
    font: Option<(u32, i32)>,
    #[serde(default)]
    pointer: Option<[i32; 2]>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    button_group: i32,
    #[serde(default)]
    formats: std::collections::BTreeMap<i32, crate::pj_text::Format>,
    #[serde(default)]
    glyphs: glyphs::Glyphs,
    boxes: std::collections::BTreeMap<i32, [i32; 9]>,
    routes: std::collections::BTreeMap<i32, [i32; 2]>,
    active: i32,
    windows: Vec<String>,
    #[serde(default)]
    alpha: Option<i32>,
    click: Option<crate::pj_mark::Reference>,
    #[serde(default)]
    auto_click: Option<crate::pj_mark::Reference>,
    #[serde(default)]
    window_groups: Vec<i32>,
    #[serde(default)]
    choice_layout: Option<[i32; 6]>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Selection {
    images: [Option<String>; 2],
    colors: [u32; 3],
    sounds: [Option<String>; 3],
}
impl Settings {
    pub(crate) fn mark_sounds(&mut self) -> Result<Vec<Output>> {
        let Some(i) = self.mark_index else { return Ok(vec![]) };
        let Some(mark) = &mut self.marks[i] else { return Ok(vec![]) };
        mark.take_audio(&mut self.next_sound, &mut self.effect_routes)
    }

    fn show_text(&mut self, on: bool) {
        self.ui.hidden = !on;
        let g = self.ui.button_group;
        if g > 0 && self.groups.exists(g) {
            self.groups.enable(g, on);
        }
    }
    pub(crate) fn weather_group(&self, slot: i32) -> Option<i32> {
        self.picture_ops.group(slot).or_else(|| self.planes.group(slot))
    }
    pub(crate) fn weather_owner(&self, slot: i32) -> u8 {
        self.contexts.owner(slot)
    }
    pub(crate) fn weather_level(&self) -> u8 {
        self.contexts.level()
    }
    pub fn message_group(&self) -> i32 {
        if self.ui.hidden {
            0
        } else {
            self.ui.button_group
        }
    }
    pub fn choice_input(
        &mut self,
        scene: &mut crate::scene::Scene,
        f: &crysirror_core::service::InputFrame,
        canvas: [u32; 2],
        keys: u64,
    ) -> Option<String> {
        self.choice_more_input(scene, f, canvas, keys)
    }
}
impl Ui {
    pub(crate) fn decorate(&self, scene: &crate::scene::Scene, layers: &mut crate::scene::Layers) {
        self.choice_layers(scene, layers);
        if let Some((style, size)) = self.font {
            for (&id, l) in layers.iter_mut() {
                if (1501..=1502).contains(&id) || crate::scene::Scene::choice_label(id) {
                    l["paint"]["size"] = serde_json::json!(size);
                    if style & 0x80000000 != 0 {
                        l["paint"]["bold"] = serde_json::json!(true);
                    }
                }
            }
        }
        // 41C408/41C5B6 use the selection's actual background rectangle.
        // Only the first four fields affect this renderer. The last two
        // survive a checkpoint even when the executable never reads them.
        if scene.choosing
            && let Some([mode, dx, dy, span, _, _]) = self.choice_layout
        {
            for (i, (title, _)) in scene.choices.iter().enumerate() {
                let id = crate::scene::Scene::choice_layer(i);
                let Some(bg) = layers.get(&id) else { continue };
                let [x, y, w, h] = std::array::from_fn(|j: usize| {
                    bg["rect"][j].as_i64().unwrap_or_default() as i32
                });
                let Some(label) = layers.get_mut(&(id + 1)) else {
                    continue;
                };
                let size = label["paint"]["size"].as_i64().unwrap_or(16) as i32;
                let len = title.chars().count() as i32 * size;
                let left = match mode {
                    0 => x + (w - len) / 2,
                    1 => x + dx,
                    2 => x + dx + span - len,
                    _ => x + dx + (span - len) / 2,
                };
                let top = if mode == 0 {
                    y + (h - size) / 2
                } else {
                    y + dy
                };
                label["rect"] = serde_json::json!([left, top, len.max(1), size]);
                let glyphs = title
                    .chars()
                    .enumerate()
                    .map(
                        |(j, c)| serde_json::json!({"character":c,"baseline":[j as i32*size,size]}),
                    )
                    .collect::<Vec<_>>();
                label["paint"]["kind"] = serde_json::json!("glyph_run");
                label["paint"]["glyphs"] = serde_json::json!(glyphs);
                label["paint"].as_object_mut().unwrap().remove("text");
            }
        }
        if self.hidden {
            for id in 1500..=1502 {
                layers.remove(&id);
            }
            for i in 0..self.windows.len() {
                layers.remove(&(141002 + i as u32));
            }
            return;
        }
        let Some(route) = self.routes.get(&self.active) else {
            return;
        };
        for (i, slot) in route.iter().enumerate() {
            let Some([x, y, width, height, _, _, _, rgb, _]) = self.boxes.get(slot).copied() else {
                continue;
            };
            let Some(layer) = layers.get_mut(&(1501 + i as u32)) else {
                continue;
            };
            let size = self.boxes[slot][4];
            let [_, r, g, b] = (rgb as u32).to_be_bytes();
            layer["rect"] = serde_json::json!([x, y, width, height]);
            layer["paint"]["size"] = serde_json::json!(size);
            layer["paint"]["color"] = serde_json::json!([r, g, b, 255]);
            layer["order"] = serde_json::json!([50000, i]);
        }
    }
}
impl Settings {
    pub fn decorate(&self, scene: &crate::scene::Scene, layers: &mut crate::scene::Layers) {
        for (&slot, &order) in &self.copy_order {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                layer["order"] = serde_json::json!([order, slot]);
            }
        }
        self.planes.draw_order(layers);
        self.menus.decorate(layers);
        if !self.ui.windows.is_empty() {
            layers.remove(&1500);
            for i in 0..self.ui.windows.len() {
                let key = 141002 + i as u32;
                if self.ui.routes.contains_key(&self.ui.active) && scene.message.is_empty() {
                    layers.remove(&key);
                } else if let Some(layer) = layers.get_mut(&key) {
                    layer["order"] = serde_json::json!([
                        41000 + self.ui.window_groups.get(i).copied().unwrap_or(13),
                        i
                    ]);
                }
            }
        }
        if !self.ui.hidden
            && scene.waiting
            && !scene.choosing
            && self.typing.is_none()
            && let Some(mark) = self
                .mark_index
                .and_then(|i| self.marks.get(i))
                .and_then(Option::as_ref)
        {
            mark.draw(layers);
        }
        self.ui.decorate(scene, layers);
        self.groups.decorate(layers);
        self.scrolls.decorate(layers);
        if let Some(alpha) = self.ui.alpha {
            // 433707 combines the window multiplier with each image's own
            // opacity. Work on the published layer to avoid accumulating it.
            for i in 0..self.ui.windows.len() {
                if matches!(self.ui.window_groups.get(i), Some(12 | 14 | 16)) {
                    continue;
                }
                if let Some(layer) = layers.get_mut(&(141002 + i as u32)) {
                    let tint = &mut layer["paint"]["tint"][3];
                    let a = tint.as_i64().unwrap_or(255);
                    *tint = serde_json::json!((a * alpha.max(0) as i64 / 255).min(255));
                }
            }
        }
        if let Some((start, elapsed, ticks)) = self.typing
            && let Some(layer) = layers.get_mut(&1502)
        {
            let n = start as u64 + elapsed as u64 * 60 / (1000 * ticks.max(1) as u64);
            layer["paint"]["text"] =
                serde_json::json!(crate::pj_text::prefix(&scene.message, n as usize));
        }
        for (&id, format) in &self.ui.formats {
            if let Some(area) = self.ui.boxes.get(&id) {
                format.draw(area, id, layers);
            }
        }
        if let Some(route) = self.ui.routes.get(&self.ui.active) {
            for (i, id) in route.iter().enumerate() {
                if let (Some(format), Some(area)) = (self.ui.formats.get(id), self.ui.boxes.get(id))
                {
                    let layer_id = 1501 + i as u32;
                    if format.hidden {
                        layers.remove(&layer_id);
                    } else if let Some(layer) = layers.get_mut(&layer_id) {
                        format.message(area, layer);
                    }
                }
            }
        }
        for (&slot, &[x, y, angle, percent]) in &self.transforms {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                let scale = percent as f32 / 100.;
                layer["transform"] = serde_json::json!({"pivot_x":x,"pivot_y":y,
                    "rotate":(angle as f32).to_radians(),"scale_x":scale,"scale_y":scale});
            }
        }
        self.channels.decorate(layers);
        self.extra_decorate(layers);
        self.speaker_layers(layers);
        self.picture_ops.decorate(layers);
        self.field.draw(layers);
        self.high_decorate(scene, layers);
        self.contexts.order(layers);
        self.object_anim.decorate(layers);
    }
    pub fn valid(&self) -> bool {
        self.ui
            .boxes
            .iter()
            .all(|(id, b)| (0..256).contains(id) && crate::pj_text::valid(b))
            && self
                .ui
                .formats
                .iter()
                .all(|(id, f)| self.ui.boxes.contains_key(id) && f.valid())
            && self.ui.glyphs.valid()
            && self.object_anim.valid()
            && self.marks.iter().flatten().all(crate::pj_mark::Mark::valid)
            && self.ui.choice_layout.is_none_or(|a| {
                (0..=3).contains(&a[0]) && a[1..4].iter().all(|x| x.unsigned_abs() <= 16384)
            })
            && self.ui.windows.len() <= 256
            && self.ui.window_groups.iter().all(|g| (11..=16).contains(g))
            && self.thumbnails.valid()
            && self.graphic.valid()
            && self.log_controls.valid()
            && self.picture_ops.valid()
            && self.planes.valid()
            && self.channels.valid()
            && self.menus.valid()
            && self.weather.valid()
            && self.timers.keys().all(|&level| level <= 256)
            && self.field.valid()
            && self.playback.valid()
            && self.high.valid()
            && self.timeline_sounds.len() <= 1280
            && self.aliases.len() <= 65536
            && self.read_choices.len() <= 1048576
            && self.speakers.valid()
            && self.extra.valid()
            && self.read_files.len() <= 1_048_576
            && self.loops.len() <= 4097
            && self.loops.values().all(|(_, pan)| pan.is_finite())
            && self.scrolls.valid()
            && self.sequences.iter().all(|(id, frames)| {
                (0..64).contains(id)
                    && frames.len() <= 20
                    && frames.iter().all(|v| match v.slot {
                        -1 => v.movement.is_none(),
                        slot if self.planes.editable(slot) => {
                            v.channel <= 2
                                && v.movement.is_none_or(|points| {
                                    points.iter().flatten().all(|v| v.unsigned_abs() <= 65536)
                                })
                        }
                        _ => false,
                    })
            })
            && self
                .transforms
                .keys()
                .chain(self.copy_order.keys())
                .all(|k| self.planes.editable(*k))
            && self
                .groups
                .events
                .keys()
                .all(|k| (0..self.groups.event_count()).contains(k))
    }
    // tsadv 0x442460 mixes timeGetTime's low word, the CRT rand
    // stream and a counter. All three must resume at the same VM tick.
    fn random(&mut self, bound: u32) -> Result<i32> {
        ensure!(bound != 0, "zero PJADV random divisor");
        let (seed, counter) = self.random_state.get_or_insert((1, 1));
        *seed = seed.wrapping_mul(214013).wrapping_add(2531011);
        let sum = ((*seed >> 16) & 32767)
            .wrapping_add(self.clock & 65535)
            .wrapping_add(*counter);
        *counter = counter.wrapping_add(1);
        Ok((sum % bound) as i32)
    }
    // LYRSADV 46EF94: setting the continuous rate clears the preset.
    fn glyph_ticks(&self) -> u32 {
        match (self.flags >> 4) & 15 {
            0 if self.text_speed == 0 => 0,
            0 => (100 - self.text_speed.clamp(0, 100)).max(1) as u32,
            1 | 2 => 3,
            3 => 1,
            _ => 0,
        }
    }
    pub fn tick_message(&mut self, scene: &mut crate::scene::Scene, dt: u32, keys: u64) -> u64 {
        use crysirror_core::service::buttons as b;
        let Some((start, elapsed, ticks)) = self.typing else {
            return keys;
        };
        let press = b::ENTER | b::SPACE | b::MOUSE_LEFT;
        let elapsed = elapsed.saturating_add(dt);
        let n = start as u64 + elapsed as u64 * 60 / (1000 * ticks.max(1) as u64);
        scene.dirty = true;
        if keys & press != 0
            || self.skip & 15 != 0
            || n >= crate::pj_text::units(&scene.message) as u64
        {
            self.typing = None;
        } else {
            self.typing = Some((start, elapsed, ticks));
        }
        keys & !press
    }
    // LYRSADV 402B8D: automatic waits fall back to the manual marker
    // only if the auto slot itself was never set or was cleared (-1).
    fn active_mark(&self, scene: &crate::scene::Scene) -> Option<usize> {
        (!self.ui.hidden && scene.waiting && !scene.choosing && self.typing.is_none()).then_some(
            usize::from(self.skip & 0x800 != 0 && self.ui.auto_click.is_some()),
        )
    }

    pub fn advance(&mut self, scene: &mut crate::scene::Scene, dt: u32) -> Result<()> {
        self.weather
            .advance(scene, dt, self.random_state.get_or_insert((1, 1)));
        if dt != 0 {
            scene.dirty |= self
                .field
                .tick(self.random_state.get_or_insert((1, 1)), self.clock);
        }
        self.high_advance(scene, dt)?;
        self.extra_advance(scene, dt);
        self.advance_text_handles(scene, dt);
        scene.dirty |= self.tick_sheets(scene);
        self.tick_objects(scene, dt)?;
        self.menus.advance(scene, dt)?;
        self.clock = self.clock.wrapping_add(dt);
        let index = self.active_mark(scene);
        if index != self.mark_index {
            if let Some(i) = index
                && let Some(mark) = &mut self.marks[i]
            {
                mark.reset();
            }
            self.mark_index = index;
            scene.dirty = true;
        }
        if let Some(i) = index
            && let Some(mark) = &mut self.marks[i]
        {
            scene.dirty |= mark.advance_checked(dt, self.random_state.get_or_insert((1, 1)), self.clock)?;
        }
        if self.duration == 0 {
            scene.dirty |= self.channels.tick();
            return Ok(());
        }
        let remaining = scene.delay.saturating_sub(dt);
        let elapsed = self.duration.saturating_sub(remaining);
        self.advance_field_actions(elapsed)?;
        let t = elapsed as f64 / self.duration as f64;
        for track in self.tracks.values() {
            match *track {
                Track::Alpha { slot, from, delta } => {
                    let value = from.saturating_add((t * delta as f64).round() as i32);
                    let sp = scene
                        .sprites
                        .get_mut(&slot)
                        .context("missing fade sprite")?;
                    self.alpha.insert(slot, value);
                    sp.pose[4] = value.clamp(0, 255);
                }
                Track::Accelerate {
                    slot,
                    from,
                    velocity,
                    acceleration,
                } => {
                    // Type 2 uses elapsed seconds, independent of the length of the batch.
                    let sp = scene
                        .sprites
                        .get_mut(&slot)
                        .context("missing motion sprite")?;
                    let seconds = elapsed as f64 / 1000.;
                    for axis in 0..2 {
                        let coord = from[axis] as f64
                            + seconds
                                * (velocity[axis] as f64
                                    + 0.5 * acceleration[axis] as f64 * seconds);
                        ensure!(coord.abs() <= 65536., "motion coordinate outside limits");
                        sp.pose[axis] = coord.trunc() as i32;
                    }
                }
                Track::Orbit {
                    slot,
                    from,
                    pivot,
                    degrees,
                } => {
                    let sp = scene
                        .sprites
                        .get_mut(&slot)
                        .context("missing orbit sprite")?;
                    let (sn, cs) = (t * degrees as f64).to_radians().sin_cos();
                    let [x, y] = pivot.map(|v| v as f64);
                    let px = from[0] as f64 + x - (cs * x + sn * y);
                    let py = from[1] as f64 + y - (cs * y - sn * x);
                    ensure!(
                        px.abs() <= 65536. && py.abs() <= 65536.,
                        "orbit coordinates outside canvas bounds"
                    );
                    sp.pose[0] = px.trunc() as i32;
                    sp.pose[1] = py.trunc() as i32;
                }
            }
        }
        let mut positions = timeline::Positions::default();
        let finish = elapsed >= self.duration;
        for frames in self.sequences.values() {
            let mut offset = 0u32;
            let mut active = false;
            for key in frames {
                if active {
                    break;
                }
                // 42c62a / 43825e: zero spans inherit the batch start
                // and duration. 42f450 finalizes all keys on skip or end.
                let (start, span) = if key.ms == 0 {
                    (0, self.duration)
                } else {
                    let start = offset;
                    offset = offset.saturating_add(key.ms);
                    (start, key.ms)
                };
                if !finish && elapsed < start {
                    break;
                }
                let t = if finish {
                    1.
                } else {
                    (elapsed - start).min(span) as f64 / span as f64
                };
                active = t < 1.;
                if key.slot == -1 {
                    continue;
                }
                if let Some(action) = &key.action {
                    action.apply(
                        scene,
                        &mut self.transforms,
                        &mut self.channels,
                        &mut positions,
                        &mut self.random_state,
                        key.slot,
                        t,
                        span,
                    )?;
                    continue;
                }
                if let Some([from, to]) = key.movement {
                    // Legacy saved relative movement records.
                    let pos = std::array::from_fn(|axis| {
                        let delta = to[axis] as f64 - from[axis] as f64;
                        (from[axis] as f64 + delta * t).trunc() as i32
                    });
                    positions.add(key.slot, from, pos);
                    continue;
                }
                let v = key
                    .from
                    .saturating_add((key.delta as f64 * t).round() as i32);
                if key.channel == 0 {
                    let sp = scene
                        .sprites
                        .get_mut(&key.slot)
                        .context("missing animated sprite")?;
                    self.alpha.insert(key.slot, v);
                    sp.pose[4] = v.clamp(0, 255);
                } else {
                    let transform = self.transforms.entry(key.slot).or_insert([0, 0, 0, 100]);
                    transform[4 - key.channel] = v;
                }
            }
        }
        positions.commit(scene)?;
        self.channels.tick();
        scene.dirty = true;
        if remaining == 0 {
            self.sequences.clear();
            self.duration = 0;
            self.tracks.clear();
        }
        Ok(())
    }

    pub fn manual_confirm(&mut self, keys: u64) {
        use crysirror_core::service::buttons as b;
        if self.cancel_skip
            && self.skip & 3 != 0
            && keys & (b::MOUSE_LEFT | b::ENTER | b::SPACE) != 0
        {
            self.skip &= !0xff;
            self.button_skip = false;
        }
    }
    pub fn input(&mut self, held: u64) {
        use crysirror_core::service::buttons;
        self.skip = (self.skip & !1) | u32::from(self.button_skip || held & buttons::CTRL != 0);
    }
    pub fn movie_gain(&self) -> f32 {
        self.movie_volume.unwrap_or(10000).clamp(0, 10000) as f32 / 10000.
    }
    pub fn auto(&self) -> bool {
        self.skip & 0x800 != 0
    }
    pub(super) fn auto_limit(&self, scene: &crate::scene::Scene) -> u32 {
        let text = (self.message_flags & 0xffffff)
            .wrapping_mul(crate::pj_text::units(&scene.message) as u32)
            .wrapping_mul(10);
        match self.voice_ms {
            Some(v) if v > text && self.message_flags & (1 << 26) != 0 => v,
            Some(v) if v != 0 && v <= text && self.message_flags & (1 << 24) == 0 => v,
            _ => text,
        }
    }
    pub fn auto_key(
        &mut self,
        scene: &crate::scene::Scene,
        keys: u64,
        dt: u32,
        pending: bool,
        voice: Option<u32>,
    ) -> u64 {
        use crysirror_core::service::buttons as b;
        if !self.auto() || !scene.waiting || scene.choosing {
            return keys;
        }
        if keys & (b::MOUSE_LEFT | b::ENTER | b::SPACE) != 0 {
            if self.cancel_auto {
                self.skip &= !0x800;
            }
            return keys;
        }
        if scene.pj_timeout.is_some() {
            return keys;
        }
        if self.has_voice && voice.is_some() {
            self.voice_ms = voice;
        }
        if self.typing.is_some() || self.has_voice && pending {
            return keys;
        }
        self.auto_elapsed = self.auto_elapsed.saturating_add(dt);
        // LYRSADV 402990, 4197B4. Text cost is in tens of ms. The two
        // high bits choose a shorter and a longer voice independently.
        let limit = self.auto_limit(scene);
        if self.auto_elapsed > limit {
            keys | b::ENTER
        } else {
            keys
        }
    }
    fn voice_level(&self, name: &str) -> i32 {
        // Ordered prefix matching, not a longest-prefix or case-folded lookup.
        self.voice_rules
            .iter()
            .find(|(key, _, _)| name.starts_with(key))
            .map(|e| e.1)
            .or(self.voice_default.map(|v| v.0))
            .unwrap_or(10000)
    }
    pub fn prepare_voice(&mut self, name: &str) -> bool {
        let v = self.voice_level(name);
        if v == 0 {
            return false;
        }
        self.extra.playing_voice(name);
        self.playing_voice_level = Some(v);
        true
    }
    pub fn stop_before_voice(&self) -> Option<u32> {
        match (self.routing >> 12) & 15 {
            1 => Some(0),
            2 => Some(1000),
            _ => None,
        }
    }
    pub fn mixer(&self, channel: u32) -> usize {
        match channel {
            0 => 0,
            1 => 1,
            6 => 3,
            _ if self.effect_routes.get(&channel) == Some(&true) => 4,
            _ => 2,
        }
    }
    fn level(&self, mixer: usize) -> i32 {
        if mixer < 3 {
            self.levels[mixer]
        } else {
            self.secondary[mixer - 3]
        }
        .unwrap_or(10000)
    }
    pub fn gain(&self, channel: u32) -> f32 {
        let mut level = self.level(self.mixer(channel)).clamp(0, 10000);
        if channel == 1 {
            level = level * self.playing_voice_level.unwrap_or(10000).clamp(0, 10000) / 10000;
        }
        self.pj_extra_gain(channel, level) as f32 / 10000.
    }
    pub fn prune_effects(&mut self, mut playing: impl FnMut(u32) -> Result<bool>) -> Result<()> {
        let mut expired = Vec::new();
        for ch in self.active_effects() {
            if !playing(ch)? {
                expired.push(ch);
            }
        }
        for ch in expired {
            self.loops.remove(&ch);
            self.effect_routes.remove(&ch);
        }
        Ok(())
    }
    pub fn active_effects(&self) -> impl Iterator<Item = u32> + '_ {
        self.effect_routes.keys().copied()
    }
}
// 44F910 (2011) / 46B4C0 (2019) prepare one replaceable working
// record. The argument is the resume label, not an on-disk slot number.
// Preserve only game-local cells. The 2xxxxxxx system bank is stored
// independently and must not roll back when a record is loaded.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    pub label: i32,
    pub cells: std::collections::BTreeMap<u32, i32>,
    pub returns: Vec<u32>,
    pub visual: crate::scene::Scene,
    pub controls: Settings,
    pub chapter: String,
    pub font_size: i32,
    pub color: Option<[u8; 4]>,
    pub spacing: i32,
}
impl Checkpoint {
    fn capture(s: &State, label: i32, extended: bool) -> Self {
        // Both builds copy 0x1f40 bytes from bank 1. Bank 3 is
        // 0x100 dwords in the older layout and 0x1f40 bytes later.
        let transient = if extended { 2000 } else { 256 };
        let cells = s
            .ints
            .iter()
            .filter_map(|(&key, &v)| {
                let index = key & 0x0fff_ffff;
                ((key >> 28 == 1 && index < 2000)
                    || (key >> 28 == 3 && index < transient)
                    || key == 0x40000000)
                    .then_some((key, v))
            })
            .collect();
        Self {
            label,
            cells,
            returns: s.returns.clone(),
            visual: s.scene.clone(),
            controls: s.pj.clone(),
            chapter: s.chapter.clone(),
            font_size: s.size,
            color: s.color,
            spacing: s.spacing,
        }
    }

    pub fn valid(&self) -> bool {
        self.cells.len() <= 4001
            && self.cells.keys().all(|n| {
                matches!(*n,
            0x10000000..=0x100007cf | 0x30000000..=0x300007cf | 0x40000000)
            })
            && self.returns.len() <= 256
            && self.controls.context_valid(self.returns.len())
            && self.controls.valid()
            && self.controls.banks.len() <= 255
            && self
                .controls
                .banks
                .iter()
                .all(|v| matches!(v.len(), 256 | 1000))
    }
}

#[derive(Default)]
struct Song {
    ogg: bool,
    src: String,
    intro: String,
    repeat: String,
}
pub(crate) struct Script {
    extensions: transition_external::Extensions,
    playlists: playback::Lists,
    songs: std::collections::BTreeMap<String, Song>,
    code: Vec<u8>,
    text: Vec<u8>,
    files: Vec<u8>,
    starts: Vec<bool>,
    defs: std::collections::BTreeMap<String, String>,
    voice_capacity: usize,
    has_rewind: bool,
    early_timeline: bool,
    native_groups: std::collections::BTreeMap<String, i32>,
    elapsed_api: bool,
    extended_duck: bool,
    pub(crate) fonts: crate::pj_text::Fonts,
    pub(crate) star: screen::Stars,
    anim_sheets: picture_ops::Sheets,
    pub(crate) screen_size: [u32; 2],
}

// Some handlers read beyond the low-byte count, including
// 2004 40b763..40b97b (twenty style values), 2019 40ced2..40cf8a (ID + rectangle).
fn instruction_words(op: u32) -> u32 {
    match op {
        0x80030b14 => 21,
        0x01040805 => 6,
        // Both 406471 (2011) and 4079C6 (2019) leave ESI unchanged.
        // 408C5D jumps to the next fetch without advancing ESI.
        0x00200c02 | 0x00201b02 | 0x01008103 => 1,
        0x80030e02 | 0x80000202 => 3,
        0x04050203 => 4,
        // 412E80 consumes the plane ID and delta, despite the length byte.
        0x04031505 => 3,
        0x04020408 => 9,
        _ => op & 255,
    }
}
pub(crate) fn value(s: &State, n: u32) -> Result<i32> {
    match n >> 28 {
        0 => Ok(((n << 4) as i32) >> 4),
        1..=4 => Ok(*s.ints.get(&n).unwrap_or(&0)),
        _ => bail!("unsupported PJADV operand {n:#x}"),
    }
}
fn indexed_cell(bank: u32, index: i32) -> Result<u32> {
    match bank >> 28 {
        1..=3 if (0..=0x07ff_ffff).contains(&index) => Ok((bank & 0xf0000000) | index as u32),
        4 => Ok(0x40000000),
        _ => bail!("invalid indexed variable {bank:#x}[{index}]"),
    }
}
fn arithmetic(op: u32, a: i32, b: i32) -> Result<i32> {
    Ok(match op {
        1 => b,
        2 | 7 => a.wrapping_add(b),
        3 | 8 => a.wrapping_sub(b),
        4 => a.wrapping_mul(b),
        5 => a.checked_div(b).context("PJADV division fault")?,
        6 => a.checked_rem(b).context("PJADV remainder fault")?,
        9 => a & b,
        10 => a | b,
        _ => bail!("invalid arithmetic selector {op}"),
    })
}
impl Script {
    pub fn new(code: Vec<u8>, text: Vec<u8>, files: Vec<u8>) -> Result<Self> {
        ensure!(
            code.starts_with(PJ_HEADER) && code.len() > 32 && code.len() % 4 == 0,
            "invalid SF0001"
        );
        ensure!(
            text.is_empty() || text.starts_with(b"PJADV_TF0001"),
            "expected PJADV_TF0001 text table"
        );
        if !files.is_empty() {
            ensure!(
                files.starts_with(b"PJADV_FL0001")
                    && word(&files, 12)? as u64 * 32 + 16 == files.len() as u64,
                "invalid PJADV_FL0001 filename table"
            );
        }
        let mut starts = vec![false; code.len() / 4];
        let mut p = 32;
        let mut voice_capacity = 32;
        let mut has_rewind = false;
        let mut early_timeline = false;
        let mut elapsed_query = false;
        let mut extended_duck = false;
        while p < code.len() {
            has_rewind |= word(&code, p)? == 0xf0020302;
            // The 80030b14 style block belongs to the 2004 table only.
            early_timeline |= word(&code, p)? == 0x80030b14;
            // SF0001 has no ABI revision field. Only the extended voice
            // dialect has the second mixer and explicit channel commands.
            if matches!(
                word(&code, p)?,
                0x00101902 | 0x00101c02 | 0x05020005 | 0x05060404 | 0x05040002
            ) {
                voice_capacity = 64;
            }
            extended_duck |= matches!(
                word(&code, p)?,
                0x00100d02 | 0x00200d01 | 0x05020005 | 0x00101b02
            );
            elapsed_query |= word(&code, p)? == 0x00410103;
            starts[p / 4] = true;
            let words = if word(&code, p)? == 0x01008002 {
                // 408C52 skips an inline array of DWORDs. None is a label target.
                word(&code, p + 4)?
                    .checked_add(2)
                    .context("PJ inline record overflow")? as usize
            } else if word(&code, p)? == 0x01002701
                && extended_duck
                && voice_capacity != 64
                && !elapsed_query
            {
                // TSADV 40712E consumes a mask despite the one-word tag.
                2
            } else {
                match instruction_words(word(&code, p)?) {
                    n @ 1..=127 => n as usize,
                    _ => 1,
                }
            };
            ensure!(words <= (code.len() - p) / 4, "truncated PJADV instruction");
            p += words * 4;
        }
        ensure!(p == code.len(), "truncated PJADV instruction");
        Ok(Self {
            code,
            text,
            files,
            starts,
            extensions: Default::default(),
            playlists: Default::default(),
            defs: Default::default(),
            voice_capacity,
            has_rewind,
            early_timeline,
            native_groups: Default::default(),
            extended_duck,
            fonts: Default::default(),
            star: Default::default(),
            anim_sheets: Default::default(),
            screen_size: [800, 600],
            elapsed_api: elapsed_query || voice_capacity == 64,
            songs: Default::default(),
        })
    }
    pub fn music_table(&mut self, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= 4 << 20, "oversized BGM.ini");
        let mut table = std::collections::BTreeMap::<String, Song>::new();
        let mut current = None;
        for raw in data.split(|&c| c == b'\n') {
            let decoded = sjis(raw)?;
            let line = decoded.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with("//") {
                continue;
            }
            if let Some(section) = line.strip_prefix('[') {
                current = None;
                if let Some((name, _)) = section.split_once(']') {
                    ensure!(table.len() < 16384, "too many BGM.ini tracks");
                    current = Some(table.entry(name.trim().to_ascii_lowercase()).or_default());
                }
                continue;
            }
            let (Some(row), Some((key, raw))) = (current.as_deref_mut(), line.split_once('='))
            else {
                continue;
            };
            let value = raw.trim().trim_matches('"');
            match key.trim().to_ascii_lowercase().as_str() {
                "is_ogg" => row.ogg = value == "1",
                "ogg_intro_src" => row.intro = value.to_owned(),
                "ogg_loop_src" => row.repeat = value.to_owned(),
                "src" => row.src = value.to_owned(),
                _ => {}
            }
        }
        self.songs = table;
        Ok(())
    }

    pub fn music_files<'a>(&'a self, name: &'a str) -> (&'a str, Option<&'a str>) {
        let Some(row) = self.songs.get(&name.to_ascii_lowercase()) else {
            return (name, None);
        };
        match (row.ogg, row.repeat.is_empty(), row.intro.is_empty()) {
            (false, _, _) => (
                if row.src.is_empty() {
                    name
                } else {
                    row.src.as_str()
                },
                None,
            ),
            (true, false, _) => (
                row.repeat.as_str(),
                (!row.intro.is_empty()).then_some(row.intro.as_str()),
            ),
            (true, true, false) => (row.intro.as_str(), None),
            _ => (name, None),
        }
    }

    pub fn definitions(mut self, data: &[u8]) -> Result<Self> {
        if data.starts_with(b"PJGraphicDef") {
            let count = word(data, 12)? as usize;
            ensure!(
                count > 0 && (data.len() - 16) % count == 0,
                "invalid graphic directory"
            );
            let stride = (data.len() - 16) / count;
            ensure!(
                matches!(stride, 3400 | 5752),
                "unknown PJGraphicDef record size {stride}"
            );
            self.elapsed_api = stride == 5752;
            for entry in data[16..].chunks_exact(stride) {
                let key = sjis(&entry[68..100])?.to_ascii_lowercase();
                let source = sjis(&entry[100..132])?;
                if key.is_empty() {
                    continue;
                }
                if source.is_empty() {
                    if stride == 3400 && word(entry, 0)? == 5 && entry[164] == 0 {
                        self.defs
                            .entry(key)
                            .or_insert_with(|| "type=empty".to_owned());
                    }
                    continue;
                }
                ensure!(
                    !source.contains(['\r', '\n', ';']),
                    "invalid graphic symbol"
                );
                let mut def = format!("src={source}");
                // 438804 reads flags from +4, independent of the group.
                // 41BB63 stores srclist at the same offset as src.
                let video = stride == 5752 && word(entry,4)? & 0xf0000000 == 0x20000000;
                if video {
                    let mode = word(entry,4)?;
                    let layer = if mode==0x20000000 {"v_none".to_owned()} else {format!("v_{mode:x}")};
                    let key = if word(entry,5748)?!=0 {"srclist"} else {"src"};
                    def=format!("layer={layer}\n{key}={source}\nlcount={}",word(entry,5676)? as i32);
                }
                // PJGraphicDef (3400 bytes): sprites and buttons share a sheet.
                // The layout stores top-left XY as floats, followed by the
                // pivot, and a separate integer rectangle near the tail.
                // TSADV type 20 and LYRSADV type 29 also use atlas rectangles.
                let kind = word(entry, 0)?;
                if stride == 5752 && kind != 0 {
                    self.native_groups.entry(key.clone()).or_insert(kind as i32);
                }
                if stride == 5752 && kind == 29 {
                    def.push_str("\ndrawgroup=29");
                }
                if stride == 5752 && !video {
                    pj_menu::compiled_menu(entry, &mut def)?;
                }
                let bound_animation = stride == 5752
                    && kind == 0
                    && entry[164] == 1
                    && sjis(&entry[197..229])?
                        .to_ascii_lowercase()
                        .ends_with(".anm");
                // LYRSADV's 4B12A8 entry maps graphic layer 7 to l_trueadd.
                if bound_animation && word(entry, 4)? == 7 {
                    def.push_str("\nlayer=l_trueadd");
                }
                if video || bound_animation || matches!((stride, kind), (3400, 1 | 5 | 20) | (5752, 0 | 29))
                {
                    let (xy, uv) = if stride == 5752 {
                        (5620, 5704)
                    } else {
                        (3292, 3368)
                    };
                    let x = f32::from_bits(word(entry, xy)?);
                    let y = f32::from_bits(word(entry, xy + 4)?);
                    let [u, v, w, h] = [uv, uv + 4, uv + 8, uv + 12]
                        .map(|i| i32::from_le_bytes(entry[i..i + 4].try_into().unwrap()));
                    if (w > 0 && h > 0)
                        || ((video || kind == 5 || (stride == 5752 && kind == 0)) && (x != 0. || y != 0.))
                    {
                        ensure!(
                            x.is_finite() && y.is_finite(),
                            "invalid compiled graphic position"
                        );
                        def.push_str(&format!("\nxpos={}\nypos={}", x as i32, y as i32));
                        if w > 0 && h > 0 {
                            def.push_str(&format!("\nfilepos={u},{v},{w},{h}"));
                        }
                        let program = if bound_animation {
                            let px = f32::from_bits(word(entry, xy + 8)?);
                            let py = f32::from_bits(word(entry, xy + 12)?);
                            ensure!(px.is_finite() && py.is_finite(), "invalid animation pivot");
                            def.push_str(&format!("\npivot={px},{py}"));
                            sjis(&entry[197..229])?
                        } else if kind == 5 {
                            sjis(&entry[164..196])?
                        } else {
                            String::new()
                        };
                        if !program.is_empty() {
                            ensure!(
                                !program.contains(['\r', '\n', ';']),
                                "invalid button program name"
                            );
                            def.push_str(&format!("\nanime={program}"));
                        }
                    }
                }
                self.defs.entry(key).or_insert(def);
            }
            return Ok(self);
        }
        ensure!(data.len() <= 8 << 20, "oversize graphic.def");
        let mut current = None;
        for line in data.split(|&b| b == 10) {
            if line.starts_with(b";") {
                continue;
            }
            let decoded = sjis(line)?;
            let line = decoded.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if let Some(section) = line.strip_prefix('[').and_then(|s| s.split_once(']')) {
                ensure!(self.defs.len() < 65536, "too many graphic definitions");
                let key = section.0.trim().to_ascii_lowercase();
                self.defs.insert(key.clone(), String::new());
                current = Some(key);
            } else if let Some(body) = current.as_ref().and_then(|key| self.defs.get_mut(key)) {
                body.push_str(line);
                body.push('\n');
            }
        }
        Ok(self)
    }

    // Only index sidecars actually referenced by ordinary layer loads.
    // A compiled definition, even an intentionally empty one, wins.
    pub fn layer_definitions(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut names = std::collections::BTreeSet::new();
        for (i, &start) in self.starts.iter().enumerate() {
            if !start {
                continue;
            }
            let skip = match word(&self.code, i * 4)? {
                0x04000004 => 8,
                0x06000003 | 0x06010003 => 4,
                _ => continue,
            };
            let Ok(name) = self.file(word(&self.code, i * 4 + skip)?) else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            if !key.contains('.') && !self.defs.contains_key(&key) {
                ensure!(names.len() < 65536, "too many layer names");
                names.insert(key);
            }
        }
        Ok(names)
    }
    pub fn layer_definition(&mut self, key: &str, bytes: &[u8]) -> Result<()> {
        let body = sjis(bytes)?;
        ensure!(self.defs.len() < 65536, "too many graphic definitions");
        self.defs.entry(key.to_owned()).or_insert(body);
        Ok(())
    }
    pub(crate) fn wait_mark(&self, s: &State) -> Result<Option<Output>> {
        let Some(id) = s.pj.active_mark(&s.scene) else {
            return Ok(None);
        };
        if s.pj.marks[id].is_some() {
            return Ok(None);
        }
        let name = match if id == 0 {
            &s.pj.ui.click
        } else {
            &s.pj.ui.auto_click
        } {
            Some(crate::pj_mark::Reference::Index(i)) => self.file(*i as u32)?,
            Some(crate::pj_mark::Reference::Name(name)) => name.clone(),
            None => return Ok(None),
        };
        // 441B50 scans the compiled definitions first. 441B8A then tries
        // "%s%s\%s.def" for a separate unsectioned definition.
        match self.defs.get(&name.to_ascii_lowercase()) {
            Some(def) if def == "type=empty" => Ok(None),
            Some(def) => Ok(Some(crate::pj_mark::from_fields(id, def)?)),
            None => Ok(Some(Output::WaitMark(
                id,
                format!("{name}.def"),
                [0; 2],
                None,
            ))),
        }
    }

    // The 2004 interpreter has no extended blit selectors. TSADV's
    // 433231 table stops at 8, LYRSADV 441908 at 12. Use positive
    // dialect evidence only, including when decoding small test scripts.
    pub(crate) fn mark_blend_limit(&self) -> Option<u8> {
        if self.early_timeline { None } else if self.voice_capacity == 64 || !self.extended_duck { Some(12) } else { Some(8) }
    }
    fn layer(&self, s: &mut State, slot: i32, name: String) -> Result<Output> {
        self.place(s, slot, name, false)
    }
    fn place(&self, s: &mut State, slot: i32, name: String, button: bool) -> Result<Output> {
        s.pj.drop_object_anim(&mut s.scene, slot);
        s.pj.contexts.layer(slot);
        s.pj.playback.objects.remove(&slot);
        s.scene.remove(slot);
        s.pj.transforms.remove(&slot);
        s.pj.channels.remove(slot);
        s.pj.picture_ops.remove(slot);
        s.pj.alpha.remove(&slot);
        let Some(body) = self.defs.get(&name.to_ascii_lowercase()) else {
            if !button {
                s.scene.set_sprite(slot, 0, 0);
            }
            return Ok(Output::Picture(slot, name));
        };
        let field = |key: &str| {
            body.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
                .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
        };
        if let Some(group) = self
            .native_groups
            .get(&name.to_ascii_lowercase())
            .copied()
            .or(field("drawgroup").map(str::parse).transpose()?)
        {
            s.pj.picture_ops.set_group(slot, group);
        }
        let kind = field("type").unwrap_or("normal").to_ascii_lowercase();
        ensure!(
            matches!(kind.as_str(), "background" | "normal" | "window" | "filter")
                || (button && kind == "button"),
            "unsupported PJADV graphic type {kind} in {name}"
        );
        if button && let Some(entry) = s.pj.groups.entries.get_mut(&slot) {
            entry.draw_group = field("drawgroup").map(str::parse).transpose()?;
        }
        if button && field("show") == Some("0") {
            return Ok(Output::Continue);
        }
        let src = field("src");
        let x: i32 = field("xpos").unwrap_or("0").parse()?;
        let y: i32 = field("ypos").unwrap_or("0").parse()?;
        let alpha: i32 = field("alpha").unwrap_or("255").parse()?;
        s.scene.set_sprite(slot, x, y);
        s.pj.alpha.insert(slot, alpha);
        let sp = s.scene.sprites.get_mut(&slot).unwrap();
        sp.animate([x, y, 1000, 1000, alpha.clamp(0, 255)], 0)?;
        if button
            && src.is_none()
            && let Some(anim) = field("anime")
        {
            let size = [
                field("xsize")
                    .context("missing button width")?
                    .parse::<i32>()?,
                field("ysize")
                    .context("missing button height")?
                    .parse::<i32>()?,
            ];
            ensure!(
                size.iter().all(|&v| (1..=16384).contains(&v)),
                "invalid button dimensions"
            );
            sp.size = Some(size);
            return Ok(Output::ButtonImages(slot, anim.to_owned(), size));
        }
        if !button && field("layer").is_some_and(|layer|layer.to_ascii_lowercase().starts_with("v_")) {
            return self.start_playback(s,slot,body);
        }
        if !button && let Some(out) = self.sheet(s, slot, body)? {
            return Ok(out);
        }
        let src = src.with_context(|| format!("missing graphic source in {name}"))?;
        if let Some(pos) = field("filepos") {
            let mut v = pos.split(',').map(|n| n.trim().parse::<i32>());
            let mut r = [0; 4];
            for n in &mut r {
                *n = v.next().context("short graphic rectangle")??;
            }
            ensure!(
                v.next().is_none() && r[0] >= 0 && r[1] >= 0 && r[2] > 0 && r[3] > 0,
                "invalid graphic rectangle"
            );
            s.scene
                .sprites
                .get_mut(&slot)
                .context("graphic lost its sprite")?
                .crop = Some(r);
        }
        if !button && kind == "normal" && let Some(anim) = field("anime")
            && anim.to_ascii_lowercase().ends_with(".anm")
        {
            self.bind_object_anim(s, slot, anim, body)?;
        }
        Ok(Output::Picture(slot, src.to_string()))
    }
    fn target(&self, label: u32) -> Result<u32> {
        ensure!(
            label % 4 == 0 && self.starts.get(label as usize / 4) == Some(&true),
            "bad label {label:#x}"
        );
        Ok(label)
    }
    fn text(&self, at: u32) -> Result<String> {
        if at == 0 {
            return Ok(String::new());
        }
        ensure!(at >= 12, "text offset inside header");
        let b = self
            .text
            .get(at as usize..)
            .context("missing text table or offset")?;
        let end = b
            .iter()
            .take(65537)
            .position(|v| *v == 0)
            .context("unterminated text")?;
        sjis(&b[..end])
    }
    fn used_file(&self, s: &mut State, id: u32) -> Result<String> {
        let name = self.file(id)?;
        ensure!(
            s.pj.read_files.len() < 1_048_576 || s.pj.read_files.contains(&id),
            "PJADV file history limit"
        );
        s.pj.read_files.insert(id);
        Ok(name)
    }
    fn file(&self, id: u32) -> Result<String> {
        ensure!(
            id > 0 && (id as u64) * 32 + 16 <= self.files.len() as u64,
            "invalid FL0001 index {id}"
        );
        let p = 16 + (id as usize - 1) * 32;
        sjis(&self.files[p..p + 32])
    }
    // LYRSADV 46EE3C expands the current name, independently of the
    // speaker field. Do not recursively interpret the inserted string.
    fn expand_name(&self, at: u32, settings: &Settings) -> Result<String> {
        let original = self.text(at)?;
        let mut out = String::new();
        let mut chars = original.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' && matches!(chars.peek(), Some('y' | 'Y')) {
                chars.next();
                ensure!(
                    out.len().saturating_add(settings.current_name.len()) <= 65536,
                    "name expansion exceeds message limit"
                );
                out.push_str(&settings.current_name);
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    }
    pub fn step(&self, s: &mut State) -> Result<Output> {
        s.pj.check_external_windowed()?;
        if s.halted || s.pj.parked(s.returns.len()) {
            return Ok(Output::Frame);
        }
        if let Some(out) = self.extra_pending(s)? {
            return Ok(out);
        }
        if s.pj.history_blocked(s.returns.len()) {
            return Ok(Output::Frame);
        }
        if let Some(out) = self.pending_choice_image(s)? {
            return Ok(out);
        }
        s.pj.scrolls.prepare(&mut s.scene)?;
        if let Some((slot, file, xy)) = s.pj.scrolls.pending(&s.scene) {
            s.pj.scrolls.bind_animation(
                slot,
                self.defs
                    .get(&self.file(file)?.to_ascii_lowercase())
                    .map(String::as_str),
            );
            let out = self.place(s, slot, self.file(file)?, true)?;
            ensure!(
                matches!(out, Output::Picture(..)),
                "scrollbar graphic has no visible source"
            );
            if !s.scene.sprites.contains_key(&slot) {
                s.scene.set_sprite(slot, xy[0], xy[1]);
            }
            let sprite = s.scene.sprites.get_mut(&slot).unwrap();
            let mut pose = sprite.pose;
            if !s.pj.scrolls.native_position(slot) {
                pose[..2].copy_from_slice(&xy);
            }
            sprite.animate(pose, 0)?;
            return Ok(out);
        }
        if s.pc as usize == self.code.len() {
            s.halted = true;
            return Ok(Output::Continue);
        }
        let pos = self.target(s.pc)? as usize;
        let op = word(&self.code, pos)?;
        let arg = |i| word(&self.code, pos + i * 4usize);
        s.pc += 4 * instruction_words(op);
        match op {
            0x80010304 | 0x80010404 | 0x80010504 | 0x80010705 | 0x80010804 | 0x80010906
            | 0x80010a04 | 0x80010b04 => return self.screen_step(s, op, pos),
            0x02001703 | 0x02001803 | 0x02001b03 | 0x03001d05 | 0x03001e02 | 0x03010302
            | 0x03000903 | 0x03010202 => return self.calculate_step(s, op, pos),
            0xf0000308 | 0xf0000408 | 0xf0020101 | 0xf0020209 | 0xf0020302 | 0xf0020401
            | 0xf0020505 | 0xffff0102 => return self.history_step(s, op, pos),
            0x04000102 | 0x04000201 | 0x04000403 | 0x04000606 | 0x04000a0a | 0xf000000a
            | 0x04001704 | 0x04001705 | 0x04001803 | 0x04000e03 | 0x04000f03 | 0x04001003
            | 0x04001204 | 0x04001306 | 0x04001405 => {
                return self.picture_step(s, op, pos);
            }
            0x06010001 | 0x06010103 | 0x06010104 | 0x06010106 | 0x06010202 => {
                self.speaker_op(s, op, pos)?;
            }
            0x01001c01 | 0x01001d01 | 0x01001e01 | 0x01001f01 | 0x01002001 | 0x01002101
            | 0x01002201 | 0x01030a02 | 0x01030405 | 0x01030002 | 0x01030102 | 0x01030202
            | 0x01030505 | 0x01030606 | 0x01030706 | 0x01030806 | 0x01030b06 | 0x01030c06
            | 0x01030301 | 0x01031503 | 0x01031702 | 0x01032002 | 0x01032102 | 0x01032202
            | 0x01032302 | 0x01032402 | 0x01032502 | 0x01032602 | 0x01033002 | 0x01033102
            | 0x01033202 | 0x01033402 | 0x01033502 | 0x01033602 | 0x01030e08 | 0x01030f03
            | 0x01031001 | 0x01031303 | 0x01031402 => return self.slot_step(s, op, pos),
            0x01020304 | 0x01020603 | 0x01020705 | 0x01020706 | 0x01020903 | 0x01020a05
            | 0x01020b04 | 0x01020c03 | 0x01020d0b | 0x01020e05 | 0x01020f05 | 0x01021006
            | 0x01070008 | 0x01070102 | 0x01070204 => return self.button_op(s, op, pos),
            0x04010205 | 0x04010206 | 0x04010307 | 0x04010407 | 0x04010504 | 0x04010505
            | 0x04010604 | 0x04010605 | 0x04010704 | 0x04010705 | 0x04010b03
            | 0x04010f08 | 0x04010f09 | 0x04010906 | 0x04010907 | 0x04010d04 | 0x04010d05
            | 0x04011105 | 0x04011106 | 0x04011205 | 0x04011206 | 0x04011606 | 0x04011607
            | 0x04011807 | 0x04011808 | 0x04010a07 | 0x04010a08 | 0x04011705 | 0x04011706
            | 0x04010308 | 0x04010406 | 0x04010808 | 0x04010809 | 0x04010c02 | 0x04010e07
            | 0x04010e08 | 0x04011005 | 0x04011006 | 0x04011307 | 0x04011308 | 0x04011409
            | 0x0401140a | 0x04011508 | 0x04011509 | 0x04012006 | 0x04012007 | 0x04012106
            | 0x04012107 | 0x04012204 | 0x04012205 | 0x04018004 => {
                let operands = self
                    .code
                    .get(pos + 4..s.pc as usize)
                    .context("truncated PJADV timeline")?;
                timeline::dispatch(s, op, operands, self)?;
            }
            0x01060002 | 0x01060107 | 0x0106020b | 0x0106030c | 0x0106040a | 0x01060502
            | 0x01060602 | 0x01060703 | 0x01060804 => return self.menu_op(s, op, pos),
            0x0403010e => {
                let mut params = [0; 13];
                for (i, dst) in params.iter_mut().enumerate() {
                    if i != 1 {
                        *dst = value(s, arg(i + 1)?)?;
                    }
                }
                let name = self.file(arg(2)?)?;
                return Ok(Output::FieldRegister(name, params));
            }
            0x04030502 | 0x04030606 | 0x04031505 | 0x04031604 | 0x0403000a | 0x04030210
            | 0x04030302 | 0x04030401 | 0x04031005 | 0x04031105 | 0x04031205 | 0x04031305
            | 0x04031403 => {
                let mut params = [0; 15];
                let count = instruction_words(op) as usize - 1;
                for (i, dst) in params[..count].iter_mut().enumerate() {
                    *dst = value(s, arg(i + 1)?)?;
                }
                s.pj.field_step(op, &params[..count])?;
                s.scene.dirty = true;
                if op == 0x04030401 {
                    s.pj.high.reset_batch();
                }
            }
            0x04020005 | 0x04020101 | 0x04020204 | 0x04020305 | 0x04020405 | 0x04020406
            | 0x04020408 | 0x04020507 => {
                let operands = self
                    .code
                    .get(pos + 4..s.pc as usize)
                    .context("truncated PJADV controller")?;
                crate::pj_weather::dispatch(s, op, operands, self.voice_capacity == 64, self.early_timeline)?;
            }
            0x00100002 | 0x00100202 | 0x00100302 | 0x00100702 | 0x00100802 | 0x00100d02
            | 0x00200001 | 0x00200201 | 0x00200301 | 0x00200701 | 0x00200801 | 0x00200d01
            | 0x05000302 | 0x05000402 | 0x00100b02 | 0x00200b01 | 0x03001b02 | 0x03001c04
            | 0x05050004 | 0x05050102 | 0x05050204 | 0x05050303 | 0x05060004 | 0x05060102
            | 0x05060204 | 0x05020005 | 0x05020602 | 0x05020201 | 0x05020501 | 0x80030e02
            | 0x80030d07 => return self.extra_step(s, op, pos),
            0x80020102 | 0x80020a02 | 0x80021202 | 0x80030005 | 0x80030007 | 0x80030c05
            | 0x80030101 | 0x80030201 | 0x80030301 | 0x80030401 | 0x80030501 | 0x80030801
            | 0x80030901 | 0x80040101 | 0x80040201 | 0x80040301 | 0x80050005 | 0x80050102
            | 0x80050202 | 0x80050302 | 0x80060104 | 0x80060201 | 0x80060301 | 0x80060401
            | 0x80060504 => return self.panel_step(s, op, pos),
            // LYRSADV 4081B3 posts SC_MINIMIZE. 40811E calls
            // ShowWindow and 4081D1 reads an unexpanded TF string.
            // 408166: nonzero selects this HWND, zero its GW_HWNDNEXT.
            0x00500102 => return Ok(Output::Foreground(value(s, arg(1)?)? != 0)),
            0x01001a04 | 0x01001b01 | 0x01002303 | 0x01002401 => {
                return self.external_step(s, op, pos);
            }
            0x00500001 => return Ok(Output::PjWindow(PjWindow::Minimize)),
            0x00500202 => return Ok(Output::PjWindow(PjWindow::Visible(value(s, arg(1)?)? != 0))),
            0x00500302 => return Ok(Output::PjWindow(PjWindow::Caption(self.text(arg(1)?)?))),
            0x00400001 | 0x00400101 | 0x00400201 | 0x00400301 | 0x00400401 | 0x00400501 => {
                let fields = calendar(chrono::Local::now().naive_local());
                s.put(0x40000000, fields[((op >> 8) & 255) as usize])?;
            }
            // The 3400-byte profile falls through to the width handler at
            // 411D4E without evaluating the operands. Only the later table
            // at 407D61/407E2B implements the elapsed-time operations.
            0x00410002 => {
                if self.elapsed_api {
                    let v = value(s, arg(1)?)?;
                    s.pj.play_time.set(v as u32);
                }
            }
            0x00410103 => {
                if self.elapsed_api {
                    let unit = value(s, arg(1)?)?;
                    let scope = value(s, arg(2)?)?;
                    if let Some(v) = s.pj.play_time.query(unit, scope) {
                        s.put(0x40000000, v)?;
                    }
                }
            }
            0x00100102 => return Ok(Output::Fullscreen(Some(value(s, arg(1)?)? != 0))),
            // LYRSADV 40753D..4077B6 writes two distinct words. The
            // 24-bit setter also deselects the corresponding four-bit preset.
            0x00101402 => {
                let v = value(s, arg(1)?)? as u32;
                s.pj.flags &= !0x0f000000;
                s.pj.message_flags = (s.pj.message_flags & 0xff000000) | (v & 0xffffff);
            }
            0x00201401 => s.put(0x40000000, (s.pj.message_flags & 0xffffff) as i32)?,
            0x00101502 | 0x00101602 | 0x00101a02 | 0x00101702 | 0x00101802 => {
                let set = value(s, arg(1)?)? != 0;
                let (word, bit) = match op {
                    0x00101502 => (&mut s.pj.message_flags, 24),
                    0x00101602 => (&mut s.pj.message_flags, 25),
                    0x00101a02 => (&mut s.pj.message_flags, 26),
                    0x00101702 => (&mut s.pj.options, 0),
                    _ => (&mut s.pj.options, 1),
                };
                *word = (*word & !(1 << bit)) | ((set as u32) << bit);
            }
            0x00201501 | 0x00201601 | 0x00201a01 | 0x00201701 | 0x00201801 => {
                let v = match op {
                    0x00201501 => s.pj.message_flags >> 24,
                    0x00201601 => s.pj.message_flags >> 25,
                    0x00201a01 => s.pj.message_flags >> 26,
                    0x00201701 => s.pj.options,
                    _ => s.pj.options >> 1,
                };
                s.put(0x40000000, (v & 1) as i32)?;
            }
            0x00100f02 => s.pj.cancel_skip = value(s, arg(1)?)? != 0,
            0x00200f01 => s.put(0x40000000, i32::from(s.pj.cancel_skip))?,
            0x00100c02 => s.pj.weather.enabled = value(s, arg(1)?)? != 0,
            0x00200c02 => s.put(0x40000000, i32::from(s.pj.weather.enabled))?,
            0x00101002 => s.pj.cancel_auto = value(s, arg(1)?)? != 0,
            0x00201001 => s.put(0x40000000, s.pj.cancel_auto as i32)?,
            0x00101102 => s.pj.movie_volume = Some(value(s, arg(1)?)?),
            0x00201101 => s.put(0x40000000, s.pj.movie_volume.unwrap_or(10000))?,
            0x00101302 => {
                s.pj.text_speed = value(s, arg(1)?)?;
                s.pj.flags &= !0xf0;
            }
            0x00201301 => s.put(0x40000000, s.pj.text_speed)?,
            0x00101202 => s.pj.display_mode = value(s, arg(1)?)?,
            0x00201201 => s.put(0x40000000, s.pj.display_mode)?,
            // The 2019 controller is separately allocated on every reset.
            // The 0x1050102 retail handler advances ESI by one operand.
            0x01040107 | 0x01040204 | 0x01050504 => return self.scroll_step(s, op, pos),
            0x01050001 => self.reset_pointer_controller(s),
            0x01050102 => {}
            // 40d195 -> 42a2f0. This is a literal, not an SF variable.
            0x01051102 => {
                let selector = arg(1)?;
                if s.pj.controller.is_some() && selector <= 1 {
                    s.pj.cursor = selector == 1;
                    return Ok(Output::Frame);
                }
            }
            0x01050202 => {
                let v = value(s, arg(1)?)?;
                s.pj.controller_level = v;
                if let Some(c) = &mut s.pj.controller {
                    c.level = v;
                }
            }
            0x01050301 => s.put(0x40000000, s.pj.controller_level)?,
            0x01050402 => {
                let v = value(s, arg(1)?)?.min(5000);
                if let Some(c) = &mut s.pj.controller {
                    c.interval = v;
                    if v != 0 {
                        c.factor = Some(5000. / v as f32);
                    }
                }
            }
            0x03000802 => {
                let id = value(s, arg(1)?)? as u32;
                s.put(0x40000000, i32::from(s.pj.read_lines.contains(&id)))?;
            }
            0x03001a01 => s.pj.ui.sweep_glyphs(),
            0x0300000b => {
                let id = value(s, arg(1)?)?;
                let mut spec = [0; 9];
                for (i, v) in spec.iter_mut().enumerate() {
                    *v = value(s, arg(i + 2)?)?;
                }
                ensure!(
                    (0..256).contains(&id) && crate::pj_text::valid(&spec),
                    "invalid PJADV text area"
                );
                // 4542A0 checks the count before even looking for an existing ID.
                if s.pj.ui.boxes.len() >= 127 || spec[2] < spec[4] || spec[3] < spec[4] {
                    s.put(0x40000000, -1)?;
                    return Ok(Output::Continue);
                }
                s.put(0x40000000, id)?;
                s.pj.ui.boxes.insert(id, spec);
                s.pj.ui.detach_glyphs(id);
                s.pj.ui.formats.insert(id, Default::default());
                s.scene.dirty = true;
            }
            // TSADV 40A7FB and 453390. Removal releases the handle, clear
            // keeps the handle, colour state, font and geometry.
            0x03000102 => {
                let id = value(s, arg(1)?)?;
                s.pj.ui.detach_glyphs(id);
                if id == -1 {
                    s.pj.ui.boxes.clear();
                    s.pj.ui.formats.clear();
                } else {
                    s.pj.ui.boxes.remove(&id);
                    s.pj.ui.formats.remove(&id);
                }
                s.scene.dirty = true;
            }
            0x03000202 | 0x03000303 | 0x03000403 | 0x03000503 | 0x03000604 | 0x03000702
            | 0x03001103 | 0x03001206 | 0x03001303 | 0x03001403 | 0x03001503 | 0x03001606
            | 0x03001704 | 0x03001804 | 0x03001906 => {
                let id = value(s, arg(1)?)?;
                let mut a = [0; 4];
                let mut text = None;
                if op == 0x03000303 {
                    text = Some(crate::pj_text::expand_numbers(
                        &self.text(arg(2)?)?,
                        &s.ints,
                    )?);
                } else {
                    for i in 2..(op & 255) as usize {
                        a[i - 2] = value(s, arg(i)?)?;
                    }
                }
                if matches!(op, 0x03000303 | 0x03000403) {
                    s.pj.ui.prepare_glyphs(id);
                }
                if let Some(b) = s.pj.ui.boxes.get_mut(&id) {
                    let f = s.pj.ui.formats.entry(id).or_default();
                    let colors = || {
                        if op & 255 == 3 {
                            [a[0] as u32 & 0xffffff; 4]
                        } else {
                            a.map(|v| v as u32 & 0xffffff)
                        }
                    };
                    match op {
                        0x03000202 => f.clear(),
                        0x03000303 => f.write(b, text.as_deref().unwrap()),
                        0x03000403 => {
                            // 454150 -> 452DF0 uses double-byte decimal
                            // digits and a full-width minus, including zero.
                            let digits: String = a[0]
                                .to_string()
                                .chars()
                                .map(|c| char::from_u32(c as u32 + 0xfee0).unwrap())
                                .collect();
                            f.write(b, &digits);
                        }
                        0x03000503 => f.hidden = a[0] == 0,
                        0x03000604 => f.locate(b, a[0], a[1]),
                        0x03000702 => f.erase(),
                        0x03001103 | 0x03001206 => {
                            f.face = Some(colors());
                            b[7] = colors()[0] as i32;
                        }
                        0x03001303 => b[8] = a[0],
                        0x03001403 => f.flags = a[0] as u32,
                        0x03001503 | 0x03001606 => f.edge = Some(colors()),
                        0x03001704 => {
                            ensure!(
                                a[..2].iter().all(|x| x.unsigned_abs() <= 16384),
                                "invalid text origin"
                            );
                            b[..2].copy_from_slice(&a[..2]);
                        }
                        0x03001804 => {
                            ensure!(
                                (1..=512).contains(&a[0]) && a[1].unsigned_abs() <= 16384,
                                "invalid ruby metrics"
                            );
                            f.ruby = Some([a[0], a[1]]);
                        }
                        0x03001906 => {
                            let offset =
                                [crate::pj_text::offset(a[1])?, crate::pj_text::offset(a[2])?];
                            f.edge = Some([a[0] as u32 & 0xffffff; 4]);
                            f.shadow =
                                (offset != [0., 0.]).then_some((offset, a[3] as u32 & 0xffffff));
                        }
                        _ => unreachable!(),
                    }
                    s.scene.dirty = true;
                }
            }
            // 414B6F resolves both operands. The second becomes the
            // per-context wait limit. Zero and -1 defer to manual/auto.
            0x80000202 => {
                let _ = value(s, arg(1)?)?;
                let limit = value(s, arg(2)?)? as u32;
                s.scene.pj_timeout = (limit != 0 && limit != u32::MAX).then_some(limit);
                s.scene.waiting = true;
                s.scene.dirty = true;
                s.pj.auto_elapsed = 0;
            }
            0x80000104 => {
                let id = value(s, arg(1)?)?;
                ensure!((0..5).contains(&id), "invalid message window group");
                let route = [value(s, arg(2)?)?, value(s, arg(3)?)?];
                s.pj.ui.routes.insert(id, route);
            }
            0x80020b02 => {
                s.pj.ui.alpha = Some(value(s, arg(1)?)?);
                s.scene.dirty = true;
            }
            0x80020302 | 0x80020e02 => {
                let id = usize::from(op == 0x80020e02);
                let index = value(s, arg(1)?)?;
                let target = if id == 0 {
                    &mut s.pj.ui.click
                } else {
                    &mut s.pj.ui.auto_click
                };
                s.pj.marks[id] = None;
                s.pj.mark_index = None;
                s.scene.dirty = true;
                // 41689B / 416CFA only store the evaluated file index.
                *target = (index != -1).then_some(crate::pj_mark::Reference::Index(index));
            }
            0x80020602 | 0x80020802 => {
                let slot = if op == 0x80020602 { 41711 } else { 41712 };
                return self.place(s, slot, self.file(arg(1)?)?, false);
            }
            0x80020701 | 0x80020901 => {
                let slot = if op == 0x80020701 { 41711 } else { 41712 };
                s.scene.remove(slot);
                s.pj.alpha.remove(&slot);
                s.pj.transforms.remove(&slot);
                s.pj.channels.remove(slot);
                s.pj.picture_ops.remove(slot);
            }
            // 40b26c writes the group selected by 4033fb and 4034ad.
            0x80020402 => {
                let g = value(s, arg(1)?)?;
                ensure!((0..32).contains(&g), "invalid PJADV message button group");
                if s.pj.ui.button_group != 0 && s.pj.ui.button_group != g {
                    s.pj.groups.enable(s.pj.ui.button_group, false);
                }
                s.pj.ui.button_group = g;
                if !s.scene.message.is_empty() && !s.pj.ui.hidden && g != 0 && s.pj.groups.exists(g)
                {
                    s.pj.groups.enable(g, true);
                }
                s.scene.dirty = true;
            }
            0x80020501 => {
                s.pj.ui.window_groups.clear();
                for (i, _) in s.pj.ui.windows.drain(..).enumerate() {
                    s.pj.alpha.remove(&(41000 + i as i32));
                    s.pj.transforms.remove(&(41000 + i as i32));
                    s.pj.channels.remove(41000 + i as i32);
                    s.pj.planes.forget(41000 + i as i32);
                    s.scene.remove(41000 + i as i32);
                }
            }
            0x80020002 | 0x80020003 | 0x80020c03 => {
                let group = if op == 0x80020002 {
                    13
                } else {
                    // 416699 and 416B8E choose one of three pairs of groups.
                    let pair = match value(s, arg(2)?)? {
                        0 => 0,
                        2 if self.elapsed_api => 2,
                        _ => 1,
                    };
                    11 + i32::from(op == 0x80020c03) + 2 * pair
                };
                let symbol = self.file(arg(1)?)?;
                ensure!(s.pj.ui.windows.len() < 256, "window resource limit");
                let slot = 41000 + s.pj.ui.windows.len() as i32;
                s.pj.ui.window_groups.resize(s.pj.ui.windows.len(), 13);
                s.pj.ui.window_groups.push(group);
                s.pj.ui.windows.push(symbol.clone());
                let picture = self.place(s, slot, symbol, false)?;
                // Plain window images can still be positioned by handle.
                // Size them from the image instead of stretching to canvas.
                if !s.scene.sprites.contains_key(&slot) {
                    s.scene.set_sprite(slot, 0, 0);
                }
                let handle = s.pj.planes.window(slot, group)?;
                s.put(0x40000000, handle)?;
                return Ok(picture);
            }
            0x01001702 => {
                let n = value(s, arg(1)?)?;
                let v = s.pj.random(n as u32)?;
                s.put(0x40000000, v)?;
            }
            0x01001902 => s.pj.deadline = s.pj.clock.wrapping_add(value(s, arg(1)?)? as u32),
            0x01001801 => {
                if s.pj.clock >= s.pj.deadline {
                    // Post the same logical message as a left release.
                    s.pj.groups.post_click = true;
                    return Ok(Output::Frame);
                }
            }
            0x01000f03 => {
                let event = value(s, arg(1)?)?;
                s.pj.groups.extended_events = self.elapsed_api;
                ensure!(
                    (0..s.pj.groups.event_count()).contains(&event),
                    "invalid event number {event}"
                );
                let target = value(s, arg(2)?)? as u32;
                if target == 0 {
                    s.pj.groups.events.remove(&event);
                } else {
                    s.pj.groups.events.insert(event, self.target(target)?);
                }
            }
            // 040917 406F5C, 110331 408C5A, 190314 40B30C. Both
            // parameters use the variable resolver, not literal dimensions.
            0x01030903 => {
                let size = [value(s, arg(1)?)?, value(s, arg(2)?)?];
                s.pj.thumbnail_size = Some(size);
            }
            0x01031203 | 0x01031204 => {
                let slot = value(s, arg(1)?)?;
                let index = value(s, arg(2)?)?;
                ensure!(
                    (1..=65535).contains(&slot),
                    "unsupported thumbnail handle {slot}"
                );
                // 40BE93, 40BF43 and 40BFB7. A missing file allocates a
                // blank layer only in mode zero (also the legacy form).
                let blank = op == 0x01031203 || value(s, arg(3)?)? == 0;
                return Ok(Output::ThumbRead(slot, index, blank));
            }
            0x01031103 => {
                let slot = value(s, arg(1)?)?;
                let index = value(s, arg(2)?)?;
                return Ok(Output::ThumbWrite(slot, index));
            }
            0x01030d02 => {
                let label = value(s, arg(1)?)?;
                s.pj_checkpoint = Some(Box::new(Checkpoint::capture(
                    s,
                    label,
                    self.voice_capacity == 64,
                )));
            }
            0x01040002 => {
                s.pj.scrolls
                    .clear(value(s, arg(1)?)?, self.voice_capacity == 64, &mut s.scene)
            }
            0x01040118 => {
                let mut a = [0; 23];
                let link_mode = value(s, arg(22)?)? & 255;
                for (i, v) in a.iter_mut().enumerate() {
                    *v = if i == 22 && link_mode == 1 {
                        arg(i + 1)? as i32
                    } else {
                        value(s, arg(i + 1)?)?
                    };
                }
                if (a[0] as u32) >= if self.voice_capacity == 64 { 16 } else { 10 } {
                    return Ok(Output::Continue);
                }
                self.file(a[1] as u32)?;
                self.file(a[2] as u32)?;
                s.pj.scrolls.rail(a[0], a, &mut s.scene)?;
            }
            0x0104020a => {
                let id = value(s, arg(1)?)?;
                let mut a = [0; 8];
                a[0] = value(s, arg(2)?)?;
                if !s.pj.scrolls.accepts_button(id, self.voice_capacity == 64) {
                    return Ok(Output::Continue);
                }
                self.file(a[0] as u32)?;
                for i in 1..8 {
                    a[i] = value(s, arg(i + 2)?)?;
                }
                s.pj.scrolls.button(id, a)?;
            }
            0x01040302 | 0x01040402 => {
                let id = value(s, arg(1)?)?;
                s.pj.scrolls.show(id, op == 0x01040302, &mut s.scene);
            }
            0x01040503 => {
                let id = value(s, arg(1)?)?;
                let n = value(s, arg(2)?)?;
                s.pj.scrolls.set(id, n, &mut s.scene);
            }
            0x01040602 => {
                if let Some(on) = s.pj.scrolls.visible(value(s, arg(1)?)?) {
                    s.put(0x40000000, on as i32)?;
                }
            }
            0x01040704 => {
                let id = value(s, arg(1)?)?;
                let by = [value(s, arg(2)?)?, value(s, arg(3)?)?];
                if let Some(ok) = s.pj.scrolls.translate(id, by, &mut s.scene)? {
                    s.put(0x40000000, ok as i32)?;
                }
            }
            0x01040805 => {
                let r = [
                    value(s, arg(2)?)?,
                    value(s, arg(3)?)?,
                    value(s, arg(4)?)?,
                    value(s, arg(5)?)?,
                ];
                s.pj.scrolls.clip(value(s, arg(1)?)?, r);
                s.scene.dirty = true;
            }
            0x01020002 | 0x01020402 => {
                let g = value(s, arg(1)?)?;
                // Unsigned IDs >=32 select the whole table. Reset replaces
                // allocated groups, whereas hiding preserves all bindings.
                let targets = if (0..32).contains(&g) {
                    g..g + 1
                } else {
                    0..32
                };
                for id in targets {
                    if op == 0x01020002 {
                        s.pj.groups.clear(id, &mut s.scene);
                        s.pj.alpha.retain(|k, _| {
                            !((32768 + id * 256)..(32768 + (id + 1) * 256)).contains(k)
                        });
                    } else {
                        s.pj.groups.enable(id, false);
                    }
                }
                s.scene.dirty = true;
            }
            0x01020502 | 0x01020802 => {
                let g = value(s, arg(1)?)?;
                crate::pj_buttons::Groups::key(g, 0)?;
                let result = if op == 0x01020502 {
                    s.pj.groups.enabled(g)
                } else {
                    s.pj.groups.exists(g)
                };
                s.put(0x40000000, result as i32)?;
            }
            0x01020109 | 0x0102010a => {
                let key = crate::pj_buttons::Groups::key(value(s, arg(1)?)?, value(s, arg(2)?)?)?;
                let bounds = [
                    value(s, arg(3)?)?,
                    value(s, arg(4)?)?,
                    value(s, arg(5)?)?,
                    value(s, arg(6)?)?,
                ];
                let ext = usize::from(op == 0x0102010a);
                let initial = if ext == 0 { 0 } else { value(s, arg(7)?)? };
                let graphic = self.file(arg(7 + ext)?)?;
                let callback = match arg(8 + ext)? {
                    // Both record lengths use the same registration vtable.
                    n @ (0xffff0001..=0xffff0004 | 0xffff0101) => n,
                    pc => self.target(pc)?,
                };
                let anim = self
                    .defs
                    .get(&graphic.to_ascii_lowercase())
                    .and_then(|body| {
                        body.lines()
                            .filter_map(|l| l.split_once('='))
                            .find(|(k, _)| k.trim().eq_ignore_ascii_case("anime"))
                            .map(|(_, v)| v.trim().to_string())
                    });
                if !s.pj.groups.exists((key - 32768) / 256) {
                    s.pj.contexts.group((key - 32768) / 256);
                }
                s.pj.groups.register(key, bounds, callback, anim)?;
                s.pj.groups
                    .rectangle_mode(key, initial, self.early_timeline, self.elapsed_api)?;
                return self.place(s, key, graphic, true);
            }
            0x01020203 => {
                let g = value(s, arg(1)?)?;
                let mode = value(s, arg(2)?)?;
                ensure!((0..=3).contains(&mode), "unsupported button group mode");
                s.pj.groups.activate_scene(g, mode, &mut s.scene);
                s.scene.dirty = true;
            }
            0x02000002 | 0x02020002 | 0x02020102 => {
                let bank = value(s, arg(1)?)?;
                crate::pj_buttons::bank(s, op, bank)?;
                // Cooperatively yield at the end of a menu polling pass.
                if op == 0x02020102 && s.pj.groups.active() {
                    s.pj.groups.polling = true;
                    return Ok(Output::Frame);
                }
            }
            0x05000102 => {
                let fade = value(s, arg(1)?)?.max(0) as u32;
                s.pj.music_word = 0;
                return Ok(Output::Stop(0, fade));
            }
            0x05000201 => {
                if s.pj.music_word != 0 {
                    s.pj.music_word ^= 0x40000000;
                    return Ok(Output::PjMusicPause(s.pj.music_word & 0x40000000 != 0));
                }
            }
            0x80030a01 => {
                s.pj.history.clear();
                s.pj.extra.clear_history();
                s.pj.log_controls.clear_entries();
                s.pj.extra.record_voice(None);
            }
            0x00300001 => s.put(0x40000000, (s.pj.skip & 15 != 0) as i32)?,
            0x00300101 => s.put(0x40000000, ((s.pj.skip >> 11) & 1) as i32)?,
            0x00300201 => {
                s.pj.skip |= 1 << 11;
                s.pj.auto_elapsed = 0;
            }
            0x00300301 => s.pj.skip &= !(1 << 11),
            0x80030006 => {
                s.pj.extra.short_log();
                for i in 0..5 {
                    s.pj.log_view[i] = value(s, arg(i + 1)?)?;
                }
            }
            0x80030b14 | 0x80030b15 => {
                for i in 1..instruction_words(op) as usize {
                    s.pj.log_style[i - 1] = value(s, arg(i)?)?;
                }
            }
            0x80030701 => s.pj.log_assets.clear(),
            0x80030602 => {
                let name = self.file(arg(1)?)?;
                ensure!(s.pj.log_assets.len() < 256, "too many log resources");
                s.pj.log_assets.push(name);
            }
            0x00100902 | 0x00100a02 | 0x00100e02 => {
                let n = value(s, arg(1)?)? as u32;
                let (bits, mask) = match op {
                    0x00100902 => (n << 4, 0xf0),
                    _ => (n << 24, 0x0f000000),
                };
                s.pj.flags = (s.pj.flags & !mask) | (bits & mask);
            }
            0x00200901 => s.put(0x40000000, ((s.pj.flags >> 4) & 15) as i32)?,
            0x00200a01 | 0x00200e01 => s.put(0x40000000, ((s.pj.flags >> 24) & 15) as i32)?,
            0x00200101 => return Ok(Output::Fullscreen(None)),
            // The 2011 and 2019 interpreters store the routing nibbles in a
            // different word from the continuous text-speed presets.
            0x00102002 | 0x00101b02 | 0x00101e02 => {
                let v = value(s, arg(1)?)? as u32 & 15;
                let shift = match op {
                    0x00102002 => 4,
                    0x00101b02 => 8,
                    _ => 12,
                };
                // LYRSADV 407858 uses OR without clearing the old nibble.
                if shift != 12 {
                    s.pj.routing &= !(15 << shift);
                }
                s.pj.routing |= v << shift;
            }
            0x00202001 | 0x00201b01 | 0x00201b02 | 0x00201e01 => {
                let shift = match op {
                    0x00202001 => 4,
                    0x00201b01 | 0x00201b02 => 8,
                    _ => 12,
                };
                s.put(0x40000000, ((s.pj.routing >> shift) & 15) as i32)?;
            }
            0x00101d02 => {
                let on = value(s, arg(1)?)? != 0;
                s.pj.options = (s.pj.options & !256) | ((on as u32) << 8);
            }
            0x00201d01 => s.put(0x40000000, ((s.pj.options >> 8) & 1) as i32)?,
            0x00100402 | 0x00100502 | 0x00100602 | 0x00101902 | 0x00101c02 => {
                let bus = match op {
                    0x00100402 => 0,
                    0x00100502 => 1,
                    0x00100602 => 2,
                    0x00101902 => 3,
                    _ => 4,
                };
                let level = value(s, arg(1)?)?;
                if bus < 3 {
                    s.pj.levels[bus] = Some(level);
                } else {
                    s.pj.secondary[bus - 3] = Some(level);
                }
                return Ok(Output::PjGain(bus));
            }
            0x00200401 | 0x00200501 | 0x00200601 | 0x00201901 | 0x00201c01 => {
                let bus = match op {
                    0x00200401 => 0,
                    0x00200501 => 1,
                    0x00200601 => 2,
                    0x00201901 => 3,
                    _ => 4,
                };
                s.put(0x40000000, s.pj.level(bus))?;
            }
            // LYRSADV 40E66B, 40E622 and 40E983. Reset copies the
            // default to the editable name. A reset before setup uses "".
            0x03010002 => {
                ensure!(arg(1)? != 0, "missing default name");
                let name = self.text(arg(1)?)?;
                s.pj.current_name = name.clone();
                s.pj.default_name = Some(name);
            }
            0x03010101 => {
                let name = s.pj.default_name.get_or_insert_with(String::new);
                s.pj.current_name.clone_from(name);
            }
            0x03010401 => s.put(
                0x40000000,
                (s.pj.default_name.as_ref() == Some(&s.pj.current_name)) as i32,
            )?,
            0x01000e04 | 0x01001502 | 0x01001604 => {
                let offset = match op {
                    0x01000e04 => 0,
                    0x01001502 => 3,
                    _ => 4,
                };
                for i in 1..(op & 255) as usize {
                    s.pj.scene[offset + i - 1] = value(s, arg(i)?)?;
                }
            }
            0x80010104 | 0x80010204 => {
                let handle = value(s, arg(1)?)?;
                let position = value(s, arg(3)?)?;
                let name = if op == 0x80010104 {
                    self.background_file(s, arg(2)?)?
                } else {
                    self.used_file(s, arg(2)?)?
                };
                let old = s.pj.planes.slots();
                let (slot, id) =
                    s.pj.planes
                        .assign(&mut s.scene, handle, op == 0x80010204, position)?;
                for k in old {
                    if !s.pj.planes.has(k) {
                        capture::clear(s, k);
                    }
                }
                s.pj.thumbnails.0.remove(&slot);
                let output = self.layer(s, slot, name)?;
                if !s.scene.sprites.contains_key(&slot) {
                    s.scene.set_sprite(slot, 0, 0);
                }
                s.put(0x40000000, id)?;
                return Ok(output);
            }
            // tsadv 41104D uses a filename ID instead of a numeric
            // effect. A zero ID or an eligible fast-forward cuts immediately.
            0x80010604 | 0x80010c04 => {
                let id = arg(1)?;
                let ms = value(s, arg(2)?)?.max(0) as u32;
                let flags = value(s, arg(3)?)?;
                s.pj.planes.presented(flags);
                let skip = !s.pj.weather.enabled || (flags & 1 == 0 && s.pj.skip & 15 != 0);
                if id == 0 || skip || ms == 0 {
                    s.pj.ui.sweep_glyphs();
                    s.scene.reveal(0);
                } else {
                    return Ok(Output::MaskTransition(self.file(id)?, ms));
                }
            }
            0x80010d04 => return self.external_transition(s, pos),
            0x80010003 | 0x80010004 | 0xff010004 => {
                let flags = if op != 0x80010003 {
                    value(s, arg(3)?)?
                } else {
                    0
                };
                s.pj.planes.presented(flags);
                // tsadv 410821..410860. The transition switch shares bit
                // 28 with the effect controllers. Only zero permits skipping.
                let skip = op != 0x80010003
                    && (!s.pj.weather.enabled
                        || ((if op == 0xff010004 {
                            flags & 1 == 0
                        } else {
                            flags == 0
                        }) && s.pj.skip & 15 != 0));
                let raw = value(s, arg(1)?)?;
                let packed = op == 0xff010004 && raw as u32 >= 100;
                let kind = if packed { 1 } else { raw };
                ensure!(
                    skip || (0..=1).contains(&kind)
                        || (op != 0x80010003 && kind >= 0 && crate::pj_transition::supports(kind)),
                    "unsupported background transition {kind}"
                );
                let duration = value(s, arg(2)?)?;
                let ms = if packed { raw } else { duration }.max(0) as u32;
                // An immediate display update can be the only yield in a
                // button loop. Even when skipping the visual transition,
                // give the enabled groups one pass over the next input frame.
                if skip || kind == 0 {
                    s.pj.ui.sweep_glyphs();
                    s.scene.reveal(0);
                    if s.pj.groups.active() {
                        s.pj.groups.polling = true;
                        return Ok(Output::Frame);
                    }
                    return Ok(Output::Continue);
                }
                if op != 0x80010003 {
                    return Ok(Output::Transition(kind, ms));
                }
                s.scene.reveal(ms);
            }
            // 405200 / 406947 / 4083DB. A regular gosub stays in the
            // same interpreter context. 01001302 switches timer banks.
            0x01000801 => {
                s.pj.timers
                    .insert(s.pj.contexts.boundaries.len(), s.pj.clock);
            }
            0x01000901 | 0x01008103 => {
                // 4051FB, 40692F and 4083F7 branch straight to dispatch.
                // 01008103 also has this behavior in the 2019 player.
                return Ok(Output::Continue);
            }
            0x01008002 => {
                s.pc =
                    s.pc.checked_add(arg(1)?.checked_mul(4).context("PJ payload size")?)
                        .context("PJ payload end")?;
            }
            0x01000a02 | 0x01002602 => {
                let v = value(s, arg(1)?)?;
                let level = s.pj.contexts.boundaries.len() as i64
                    + if op == 0x01002602 { i64::from(v) } else { 0 };
                ensure!((0..=256).contains(&level), "invalid PJ timer context");
                let start =
                    s.pj.timers
                        .get(&(level as usize))
                        .copied()
                        .unwrap_or_default();
                let elapsed = s.pj.clock.wrapping_sub(start);
                if op == 0x01002602 {
                    s.put(0x40000000, elapsed as i32)?;
                } else {
                    // 40CFDD / 41374C / 41982C use unsigned JBE. At
                    // equality the wait still owns the next clock tick.
                    let end = v as u32;
                    if elapsed <= end {
                        s.scene.delay = (end - elapsed).saturating_add(1);
                        s.scene.skippable = false;
                    }
                    return Ok(Output::Frame);
                }
            }
            0x01000b02 => s.put(0x40000000, value(s, arg(1)?)?)?,
            0x01000c03 => {
                let id = indexed_cell(0x20000000, value(s, arg(1)?)?)?;
                s.put(id, value(s, arg(2)?)?)?;
            }
            0x01000202 => s.pc = self.target(arg(1)?)?,
            0x01000001 | 0x01000101 | 0x01000302 | 0x01000401 | 0x01001001 | 0x01001102
            | 0x01001201 | 0x01001302 | 0x01001401 => return self.context_step(s, op, pos),
            0x01000502 => s.scene.delay = value(s, arg(1)?)?.max(0) as u32,
            0x01000602 => {
                // 40517C / 4068A9 / 408342 resolve a millisecond limit,
                // not flags. 40CDC1 / 413729 / 4196A4 keep both sentinels
                // on the ordinary manual/auto path. Scene::resume uses JBE.
                let limit = value(s, arg(1)?)? as u32;
                s.scene.pj_timeout = (limit != 0 && limit != u32::MAX).then_some(limit);
                s.scene.waiting = true;
                s.scene.dirty = true;
                s.pj.auto_elapsed = 0;
            }
            0x01000703 => {
                if value(s, arg(1)?)? == 0 {
                    s.pc = self.target(arg(2)?)?
                }
            }
            0x01000d02 => s.chapter = self.chapter_text(arg(1)?)?,
            0x01010009 => {
                let optional = |id: u32| (id != 0).then(|| self.file(id)).transpose();
                let sel = Selection {
                    images: [optional(arg(1)?)?, optional(arg(2)?)?],
                    colors: [
                        value(s, arg(3)?)? as u32,
                        value(s, arg(4)?)? as u32,
                        value(s, arg(5)?)? as u32,
                    ],
                    sounds: [
                        optional(value(s, arg(6)?)? as u32)?,
                        optional(value(s, arg(7)?)? as u32)?,
                        optional(value(s, arg(8)?)? as u32)?,
                    ],
                };
                s.pj.ui.selection = Some(sel);
                for i in 41700..=41701 {
                    s.scene.remove(i);
                }
            }
            0x03001003 => {
                let style = value(s, arg(1)?)? as u32;
                let size = value(s, arg(2)?)?.unsigned_abs();
                ensure!((1..=512).contains(&size), "invalid PJADV font height");
                s.pj.ui.font = Some((style, size as i32));
                s.scene.dirty = true;
            }
            0x01010707 => {
                let mut layout = [0; 6];
                for (i, v) in layout.iter_mut().enumerate() {
                    *v = value(s, arg(i + 1)?)?;
                }
                ensure!(
                    (0..=3).contains(&layout[0])
                        && layout[1..4].iter().all(|x| x.unsigned_abs() <= 16384),
                    "invalid PJADV choice placement"
                );
                s.pj.ui.choice_layout = Some(layout);
                s.scene.dirty = true;
            }
            0x01010005 | 0x01010006 | 0x01010101 | 0x01010203 | 0x01010301 | 0x01010401
            | 0x01010501 | 0x01010505 | 0x01010601 | 0x01010606 | 0x01010709 | 0x01010804 => {
                return self.select_more(s, op, pos);
            }
            0x80020d01 | 0x80020f05 | 0x80021001 | 0x80021103 | 0x80021303 | 0x80021401
            | 0xf0000101 | 0xf0000201 | 0xf0000301 | 0xf002000f => {
                return self.high_step(s, op, pos);
            }
            0x01002501 | 0x01002701 | 0x01002803 | 0x01009004 | 0x01009103 => {
                return self.system_more(s, op, pos);
            }
            0x06000003 | 0x06010003 | 0x06000104 | 0x04060103 | 0x04060203 | 0x04060304 | 0x04050104 | 0x04050203
            | 0x04050303 => return self.more_text_step(s, op, pos),
            0x02010003 | 0x02010103 | 0x02010203 | 0x02010303 | 0x02010403 | 0x02010503
            | 0x02010603 | 0x02010703 => {
                let dest = arg(1)?;
                ensure!(
                    (1..=4).contains(&(dest >> 28)),
                    "invalid comparison destination"
                );
                let a = value(s, dest)?;
                let b = value(s, arg(2)?)?;
                let yes = match (op >> 8) & 255 {
                    0 => a == b,
                    1 => a < b,
                    2 => a > b,
                    3 => a <= b,
                    4 => a >= b,
                    5 => a != 0 && b != 0,
                    6 => a != 0 || b != 0,
                    _ => a != b,
                };
                s.put(dest, yes as i32)?;
            }
            0x02000b02 | 0x02010802 => {
                let dest = arg(1)?;
                ensure!((1..=4).contains(&(dest >> 28)), "invalid unary destination");
                let a = value(s, dest)?;
                s.put(
                    dest,
                    if op == 0x02000b02 {
                        !a
                    } else {
                        i32::from(a != 0)
                    },
                )?;
            }
            // tsadv 401E30 resolves the right-hand bank and subscript
            // through 4010E0 before it reads the destination subscript.
            0x02001105 | 0x02001205 | 0x02001305 | 0x02001405 | 0x02001505 | 0x02001605
            | 0x02001905 | 0x02001a05 => {
                let source = arg(3)?;
                let index = value(s, arg(4)?)?;
                let b = if source >> 28 == 0 {
                    index
                } else {
                    value(s, indexed_cell(source, index)?)?
                };
                let dest = indexed_cell(arg(1)?, value(s, arg(2)?)?)?;
                let result = arithmetic((op >> 8) & 15, value(s, dest)?, b)?;
                s.put(dest, result)?;
            }
            0x02000103 | 0x02000203 | 0x02000303 | 0x02000403 | 0x02000503 | 0x02000603
            | 0x02000702 | 0x02000802 | 0x02000903 | 0x02000a03 => {
                let dest = arg(1)?;
                ensure!((1..=4).contains(&(dest >> 28)), "invalid PJADV destination");
                let a = value(s, dest)?;
                let b = if op & 255 == 3 { value(s, arg(2)?)? } else { 1 };
                let v = arithmetic((op >> 8) & 255, a, b)?;
                s.put(dest, v)?;
            }
            // 2011 handlers 411118/4111ff toggle the saved text planes together.
            0x80020101 | 0x80020201 => {
                s.pj.show_text(op == 0x80020101);
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            0x80000307 | 0x80000406 => {
                if op == 0x80000307 {
                    s.pj_checkpoint = Some(Box::new(Checkpoint::capture(
                        s,
                        arg(4)? as i32,
                        self.voice_capacity == 64,
                    )));
                }
                s.pj.show_text(true);
                let mode = value(s, arg(if op == 0x80000307 { 5 } else { 4 })?)?;
                ensure!(
                    matches!(mode, 0 | 0x20000 | 0x30000),
                    "unknown PJADV text mode {mode:#x}"
                );
                s.pj.ui.active = value(s, arg(if op == 0x80000307 { 6 } else { 5 })?)?;
                // 410291/4105DA: the fourth operand, independent of the
                // text offset, indexes the per-line read bitset.
                if op == 0x80000307 {
                    let line = arg(4)?;
                    ensure!(
                        s.pj.read_lines.len() < 1_048_576 || s.pj.read_lines.contains(&line),
                        "read line limit"
                    );
                    let fresh = s.pj.read_lines.insert(line);
                    s.pj.high.set_read(!fresh);
                    if fresh {
                        s.pj.system_flush.new_line();
                    }
                    s.pj.skip_unread = fresh && s.pj.routing & 0x100 != 0;
                    if s.pj.skip_unread {
                        s.pj.skip &= !2;
                    } else if !fresh && s.pj.skip & 0x40 != 0 {
                        s.pj.skip |= 2;
                    }
                }
                let alternate =
                    s.pj.default_name
                        .as_ref()
                        .is_some_and(|name| name != &s.pj.current_name)
                        && self
                            .text(arg(2)?)?
                            .as_bytes()
                            .windows(2)
                            .any(|w| w.eq_ignore_ascii_case(b"\\y"));
                let prefix = if s.append {
                    crate::pj_text::units(&s.scene.message) as u32
                } else {
                    0
                };
                s.scene.say(
                    crate::pj_text::expand_numbers(&self.expand_name(arg(2)?, &s.pj)?, &s.ints)?,
                    crate::pj_text::expand_numbers(&self.expand_name(arg(3)?, &s.pj)?, &s.ints)?,
                    s.append,
                    mode != 0x20000,
                )?;
                if !s.append {
                    s.pj.has_voice = false;
                    s.pj.extra.record_voice(None);
                    s.pj.voice_ms = None;
                    s.pj.auto_elapsed = 0;
                }
                if op == 0x80000307 && arg(1)? != 0 {
                    s.pj.has_voice = s.pj.voice_level(&self.file(arg(1)?)?) != 0;
                    s.pj.voice_ms = None;
                }
                let ticks = s.pj.glyph_ticks();
                if ticks > 0 && !s.scene.message.is_empty() && s.pj.skip & 15 == 0 {
                    s.pj.typing = Some((prefix, 0, ticks));
                }
                if mode != 0x20000 {
                    if s.pj.history.len() >= 256 {
                        s.pj.history.pop_front();
                    }
                    s.pj.history
                        .push_back((s.scene.speaker.clone(), s.scene.message.clone()));
                    s.pj.extra.push_history();
                    if self.has_rewind {
                        s.pj.log_controls.remember(s.pj_checkpoint.as_deref());
                    }
                }
                s.append = mode == 0x20000;
                s.lines = s.lines.saturating_add(1);
                if op == 0x80000307 && arg(1)? != 0 {
                    let mut voice = self.file(arg(1)?)?;
                    if alternate {
                        // 402360 inserts 'z' before the extension, or appends it.
                        let i = voice.find('.').unwrap_or(voice.len());
                        voice.insert(i, 'z');
                    }
                    s.pj.extra.record_voice(Some(voice.clone()));
                    if mode != 0x20000 {
                        s.pj.extra.update_history_voice();
                    }
                    if s.pj.has_voice {
                        return Ok(Output::Audio(1, voice, false));
                    }
                }
            }
            0x80010102 => return Ok(Output::Picture(-1, self.background_file(s, arg(1)?)?)),
            0x04000902 => {
                let id = value(s, arg(1)?)? as u32;
                s.put(0x40000000, i32::from(s.pj.read_files.contains(&id)))?;
            }
            0x04000004 => {
                return self.place_file_layer(value(s, arg(1)?)?, arg(2)?, value(s, arg(3)?)?, s);
            }
            // 434670 replaces the four source edges. 4331B0 sets
            // independent scale percentages. 437F50 stores raw RGB,
            // clamping only when packing the output colour.
            0x04000c06 | 0x04000d04 | 0x04001105 => {
                let slot = s.pj.planes.slot(value(s, arg(1)?)?);
                let mut v = [0; 4];
                for (i, n) in v.iter_mut().take((op & 255) as usize - 2).enumerate() {
                    *n = value(s, arg(i + 2)?)?;
                }
                if let Some(sp) = s.scene.sprites.get_mut(&slot) {
                    let [x, y, r, b] = v;
                    match op {
                        0x04000c06 => {
                            let [w, h] = sp.size.context("missing PJ source dimensions")?;
                            ensure!(
                                x >= 0 && y >= 0 && r > x && b > y && r <= w && b <= h,
                                "PJ source rectangle outside texture"
                            );
                            sp.crop = Some([x, y, r - x, b - y]);
                        }
                        0x04000d04 => {
                            s.pj.channels.set_scale(slot, x, y)?;
                            s.pj.transforms.entry(slot).or_insert([0, 0, 0, 100])[3] = x;
                        }
                        _ => s.pj.channels.tint(slot, [x, y, r]),
                    }
                    s.scene.dirty = true;
                }
            }
            0x04000304 | 0x04000503 | 0x04000603 | 0x04000703 | 0x04000804 | 0x04001504
            | 0x04001604 => {
                let handle = value(s, arg(1)?)?;
                let x = value(s, arg(2)?)?;
                let y = if op & 255 == 4 { value(s, arg(3)?)? } else { 0 };
                // 41D910 / 428E90 / 434380 compare the complete handle.
                // After reading every operand the setters (e.g. 437860,
                // 432D90, 434830) return on null, leaving RET untouched.
                let Some(slot) = s.pj.planes.setter_slot(handle) else {
                    return Ok(Output::Continue);
                };
                if op == 0x04001504
                    && !s.scene.sprites.contains_key(&slot)
                    && s.scene.pictures.contains_key(&slot)
                {
                    s.scene.set_sprite(slot, 0, 0);
                }
                // The retail setters return immediately for an empty handle.
                if let Some(sprite) = s.scene.sprites.get_mut(&slot) {
                    match op {
                        // 427D30 (2011), 432D90 (2019). Translate the
                        // existing pose without changing the pivot.
                        0x04001504 => {
                            let mut pose = sprite.pose;
                            pose[0] = pose[0].checked_add(x).context("PJ x overflow")?;
                            pose[1] = pose[1].checked_add(y).context("PJ y overflow")?;
                            sprite.animate(pose, 0)?;
                        }
                        // 4348BA changes only the origin of the source rectangle.
                        0x04001604 => {
                            let [tw, th] = sprite.size.context("PJ atlas size unavailable")?;
                            let [w, h] = sprite.crop.map(|[_, _, w, h]| [w, h]).unwrap_or([tw, th]);
                            ensure!(
                                x >= 0 && y >= 0 && x <= tw - w && y <= th - h,
                                "PJ atlas origin outside image"
                            );
                            sprite.crop = Some([x, y, w, h]);
                        }
                        0x04000304 => {
                            let mut pose = sprite.pose;
                            pose[..2].copy_from_slice(&[x, y]);
                            sprite.animate(pose, 0)?;
                        }
                        0x04000503 => {
                            let mut pose = sprite.pose;
                            pose[4] = x.clamp(0, 255);
                            sprite.animate(pose, 0)?;
                            s.pj.alpha.insert(slot, x);
                        }
                        _ => {
                            let transform = s.pj.transforms.entry(slot).or_insert([0, 0, 0, 100]);
                            match op {
                                0x04000603 => {
                                    s.pj.picture_ops.clear_fraction(slot);
                                    transform[2] = x.rem_euclid(360)
                                }
                                0x04000703 => {
                                    transform[3] = x;
                                    s.pj.channels.uniform(slot);
                                }
                                _ => transform[..2].copy_from_slice(&[x, y]),
                            }
                        }
                    }
                    s.scene.dirty = true;
                }
            }
            0x04000b03 => {
                let handle = value(s, arg(1)?)?;
                let limit = value(s, arg(2)?)?;
                return Ok(Output::PjCapture(capture::Request::merge(
                    s,
                    handle,
                    limit,
                    self.voice_capacity == 64,
                )));
            }
            0x04040c02 => {
                let id = value(s, arg(1)?)?;
                return Ok(match s.pj.graphic.capture_size(id) {
                    Some(size) => Output::PjCapture(capture::Request::object(s, id, size)),
                    None => Output::Continue,
                });
            }
            0x04041206 | 0x0404130c | 0x0404140b | 0x0404150c | 0x04040d0b | 0x0404110b
            | 0x04040004 | 0x04040103 | 0x04040207 | 0x04040404 | 0x04040504 | 0x04040603
            | 0x04040703 | 0x04040803 | 0x04040905 | 0x04040b05 | 0x04040e02 | 0x04041003 => {
                let operands = self
                    .code
                    .get(pos + 4..s.pc as usize)
                    .context("truncated PJADV graphic object")?;
                return graphic::dispatch(self, s, op, operands);
            }
            0x04040a03 => {
                let source = value(s, arg(1)?)?;
                let dest = value(s, arg(2)?)?;
                return Ok(Output::ObjectCopy(source, dest));
            }
            0x04040302 => {
                let key = value(s, arg(1)?)?;
                s.pj.objects.remove(&key);
                s.pj.graphic.remove(key);
            }
            0x05030002 | 0x05030003 => {
                let stop_music = op == 0x05030002 || value(s, arg(2)?)? == 0;
                return Ok(Output::Movie(self.used_file(s, arg(1)?)?, stop_music));
            }
            0x05030101 => return Ok(Output::StopMovie),
            0x04010001 => {
                s.pj.tracks.clear();
                s.pj.sequences.clear();
            }
            0x04010102 | 0x04010103 => {
                let duration = value(s, arg(1)?)?;
                ensure!(duration > 0, "invalid animation duration");
                let skippable = op == 0x04010103 && value(s, arg(2)?)? == 0;
                s.pj.duration = duration as u32;
                s.scene.delay = s.pj.duration;
                s.scene.skippable = skippable;
            }
            0x05000003 | 0x05000504 => {
                let id = value(s, arg(1)?)? as u32;
                let faded = op == 0x05000504;
                let second = value(s, arg(2)?)?;
                let looping = if faded { value(s, arg(3)?)? } else { second } != 0;
                // 40F772 and 40F884 use different masks. A paused
                // ordinary play restarts, whereas a faded play is ignored.
                let mask = if faded { 0x0fffffff } else { 0x7fffffff };
                if s.pj.music_word & mask != id {
                    let name = self.used_file(s, id)?;
                    // The saved flag follows EDI (40F7AA), even on the
                    // faded form where EDI holds the duration.
                    s.pj.music_word = id | if second != 0 { 0x80000000 } else { 0 };
                    return Ok(Output::PjMusic(
                        0,
                        name,
                        looping,
                        if faded { second.max(0) as u32 } else { 0 },
                    ));
                }
            }
            // 44F180/44F1A0 (32 records), 46A660/46A680 (64 records).
            // Slot zero is the optional fallback, separate from the ordered rules.
            0x05020301 => {
                s.pj.voice_rules.clear();
                s.pj.voice_default = None;
            }
            0x05020403 | 0x05020404 => {
                let i = if op == 0x05020404 { 2 } else { 1 };
                let group = if i == 2 { value(s, arg(1)?)? } else { -1 };
                let id = arg(i)?;
                let gain = value(s, arg(i + 1)?)?;
                if id == 0 {
                    s.pj.voice_default = Some((gain, group));
                } else {
                    let key = self.file(id)?;
                    ensure!(!key.is_empty(), "empty voice key");
                    if let Some(rule) = s.pj.voice_rules.iter_mut().find(|r| r.0 == key) {
                        *rule = (key, gain, group);
                    } else if s.pj.voice_rules.len() + 1 < self.voice_capacity {
                        s.pj.voice_rules.push((key, gain, group));
                    }
                }
            }
            0x05020502 => {
                let id = arg(1)?;
                let volume = if id == 0 {
                    s.pj.voice_default.map_or(0, |pair| pair.0)
                } else {
                    let key = self.file(id)?;
                    s.pj.voice_rules
                        .iter()
                        .find(|e| e.0 == key)
                        .map_or(-1, |e| e.1)
                };
                s.put(0x40000000, volume)?;
            }
            0x05040002 => {
                let id = value(s, arg(1)?)?;
                if id != 0 {
                    return Ok(Output::Audio(6, self.file(id as u32)?, false));
                }
            }
            0x05040102 => return Ok(Output::Stop(6, value(s, arg(1)?)?.max(0) as u32)),
            0x05010004 | 0x05060404 | 0x05020003 => {
                let effect = op != 0x05020003;
                let pan = match value(s, arg(if effect { 3 } else { 2 })?)? {
                    0 => -10000,
                    1 => -100,
                    2 => -10,
                    3 => 0,
                    4 => 10,
                    5 => 100,
                    6 => 10000,
                    n => bail!("invalid PJADV sound pan {n}"),
                };
                let channel = if effect {
                    let slot = s.pj.next_sound;
                    ensure!(slot <= i32::MAX as u32, "invalid PJ sound id");
                    s.pj.next_sound = if slot == i32::MAX as u32 { 9 } else { slot + 1 };
                    s.put(0x40000000, slot as i32)?;
                    let channel = if slot < 4 { 2 + slot } else { 3 + slot };
                    ensure!(
                        s.pj.effect_routes.len() < 4096,
                        "too many simultaneous effects"
                    );
                    s.pj.effect_routes.insert(channel, op == 0x05060404);
                    channel
                } else {
                    1
                };
                let id = value(s, arg(1)?)? as u32;
                let name = if op == 0x05010004 {
                    self.used_file(s, id)?
                } else {
                    self.file(id)?
                };
                if !effect {
                    s.pj.extra.record_voice(Some(name.clone()));
                }
                return Ok(Output::Pan(
                    channel,
                    name,
                    effect && value(s, arg(2)?)? != 0,
                    pan,
                ));
            }
            0x05010103 => {
                let slot = value(s, arg(1)?)?;
                let fade = value(s, arg(2)?)?.max(0) as u32;
                if slot < 0 {
                    return Ok(Output::StopEffects(fade));
                }
                let slot = slot as u32;
                return Ok(Output::Stop(
                    if slot < 4 { slot + 2 } else { slot + 3 },
                    fade,
                ));
            }
            0x05010101 | 0x05010102 => {
                // 40A414 (2004), 40FA95 (2011): pass -1 for the slot,
                // then the duration. Voice and music have separate buses.
                let ms = if op == 0x05010101 {
                    0
                } else {
                    value(s, arg(1)?)?.max(0) as u32
                };
                s.pj.next_sound = 0;
                return Ok(Output::StopEffects(ms));
            }
            0x05020102 => return Ok(Output::Stop(1, value(s, arg(1)?)?.max(0) as u32)),
            0x05020101 => return Ok(Output::Stop(1, 0)),
            _ => bail!("unsupported PJADV opcode {op:#010x}"),
        }
        Ok(Output::Continue)
    }
}
