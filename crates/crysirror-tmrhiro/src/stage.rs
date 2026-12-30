// SPDX-License-Identifier: MPL-2.0
//! Native plane numbers, menu regions and text window placement.
//! The scene service owns textures, clipping, shaping, painting and transitions.
use crate::script::{key, number, part, text};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    service::{HostServices, InputFrame, buttons},
    state::ClientId,
};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
pub mod gallery;
mod map_buttons;
pub mod media;
pub(crate) mod message;
mod panel;
use panel::Panel;
type Rect = [i32; 4];
const FULL: Rect = [0, 0, 800, 600];
const UI: u32 = 64;
pub struct Stage {
    pub root: String,
    pub seen: std::collections::BTreeSet<String>,
    pub(crate) layers: BTreeMap<u32, Json>,
    pub captured: Option<String>,
    pub variant: Option<(u8, [String; 2])>,
    shown: BTreeMap<u32, Json>,
    control: Vec<Json>,
    offset: [i32; 2],
}
impl Stage {
    pub fn new(root: String) -> Self {
        Self {
            root,
            seen: Default::default(),
            layers: BTreeMap::new(),
            captured: None,
            variant: None,
            shown: BTreeMap::new(),
            control: vec![],
            offset: [0; 2],
        }
    }
    fn put(&mut self, id: u32, rect: Rect, paint: Json) {
        self.layers.insert(
            id,
            json!({"id":id,"order":[id,0],"rect":rect,"paint":paint}),
        );
    }
    pub(crate) fn image(&mut self, id: u32, name: &str, rect: Rect) {
        if name == "null" || name.is_empty() {
            self.layers.remove(&id);
        } else {
            if id <= 11 && self.seen.len() < 2048 && !self.seen.contains(name) {
                self.seen.insert(name.to_owned());
            }
            self.put(
                id,
                rect,
                json!({"kind":"image","asset":format!("{}/grd/{name}",self.root)}),
            );
        }
    }
    fn label(&mut self, id: u32, s: &str, rect: Rect, size: u32) {
        self.put(
            id,
            rect,
            json!({"kind":"text","font":"default","text":s,"color":[255,255,255,255],"size":size}),
        );
    }
    pub fn remove_ui(&mut self) {
        self.layers.retain(|&i, _| i < UI)
    }
    pub fn set_effect(&mut self, effect: Option<([i32; 2], [u8; 4])>) {
        let (offset, color) = effect.unwrap_or_default();
        for layer in self.layers.values_mut() {
            for i in 0..2 {
                if let Some(x) = layer["rect"][i].as_i64() {
                    layer["rect"][i] = json!(x + i64::from(offset[i] - self.offset[i]));
                }
            }
        }
        self.offset = offset;
        self.layers.remove(&63);
        if color[3] != 0 {
            self.put(63, FULL, json!({"kind":"solid","color":color}));
        }
    }
    pub fn finish(&mut self) {
        self.control.push(json!({"op":"end_transition"}))
    }
    pub fn picture(&mut self, op: u8, b: &[u8]) -> Result<Option<u64>> {
        let arg = |i: usize| b.get(i).copied().context("short picture operand");
        let layer = |i: usize| -> Result<u32> {
            let v = arg(i)?;
            ensure!((1..=10).contains(&v), "invalid picture plane");
            Ok(1 + v as u32)
        };
        let mode = arg(0)?;
        let mut ms = if mode <= 1 { 0 } else { mode as u64 * 16 };
        match op {
            0x32..=0x35 => {
                self.variant = None;
                if op < 0x34 {
                    self.layers.retain(|&i, _| !(2..=11).contains(&i))
                }
                let offset = 1 + (op & 1) as usize;
                let name = key(b.get(offset..).context("background")?)?;
                self.image(1, &name, FULL);
            }
            0x46 | 0x47 => {
                let i = if op == 0x46 { 1 } else { 2 };
                let id = layer(i)?;
                let x = match id {
                    3 => -200,
                    4 => 200,
                    _ => 0,
                };
                self.image(id, &key(&b[i + 1..])?, [x, 0, 800, 600]);
            }
            0x36..=0x39 => {
                let start = 1 + (op & 1) as usize;
                let x = number(part(b, start, 3)?, 16)?;
                let y = number(part(b, start + 3, 3)?, 16)?;
                self.variant = None;
                if op < 0x38 {
                    self.layers.retain(|&i, _| !(2..=11).contains(&i));
                }
                self.image(1, &key(&b[start + 6..])?, [x, y, 800, 600]);
            }
            0x50 | 0x51 => {
                let n = arg(1)?;
                ensure!((1..=5).contains(&n), "invalid portrait count");
                for id in 2..=if op == 0x50 { 11 } else { 5 } {
                    self.layers.remove(&id);
                }
                if n > 1 {
                    let names = b
                        .get(if op == 0x51 { 3.. } else { 2.. })
                        .context("portrait header")?
                        .split(|&v| v == 32);
                    let order: &[u32] = match n {
                        2 => &[5],
                        3 => &[3, 4],
                        4 => &[3, 5, 4],
                        _ => &[3, 5, 4, 2],
                    };
                    for (i, (&id, name)) in order.iter().zip(names).enumerate() {
                        if !name.is_empty() {
                            let x = match (n, i) {
                                (3..=5, 0) => -200,
                                (3, 1) | (4..=5, 2) => 200,
                                _ => 0,
                            };
                            self.image(id, &key(name)?, [x, 0, 800, 600]);
                        }
                    }
                }
            }
            0x55 => {
                ensure!(number(part(b, 0, 3)?, 16)? == 1, "unsupported overlay kind");
                match arg(3)? {
                    1 => {
                        self.layers.remove(&12);
                    }
                    2 => self.image(12, &key(&b[4..])?, [0, 42, 160, 40]),
                    _ => bail!("unsupported overlay operation"),
                }
                ms = 0;
            }
            _ => bail!("unknown GRD operation"),
        }
        if ms == 0 {
            return Ok(None);
        }
        self.control.push(json!({"op":"transition","transition":{"effect":{"kind":"crossfade"},"duration_ms":ms}}));
        Ok(Some(ms))
    }
    pub fn menu(&mut self, m: &Menu) -> Result<()> {
        self.remove_ui();
        if let Some(Panel::Map { base, day, icons }) = &m.panel {
            self.map(m, base, day, icons);
            return Ok(());
        }
        if let Some(Panel::Tree { base, .. }) = &m.panel {
            self.image(UI, base, FULL);
        }
        if let Some((normal, hover)) = &m.images {
            self.image(UI, normal, FULL);
            if let Some(focus) = m.focus {
                let [x, y, w, h] = m.rows[focus].rect;
                self.image(UI + 1, hover, [x, y, w, h]);
                let view = self
                    .layers
                    .get_mut(&(UI + 1))
                    .context("missing hover plane")?;
                let [sx, sy] = m.rows[focus].source.unwrap_or([x, y]);
                let [width, height] = m.atlas.map(|v| v as f32);
                view["uv"] = json!([
                    sx as f32 / width,
                    sy as f32 / height,
                    (sx + w) as f32 / width,
                    (sy + h) as f32 / height
                ]);
            }
        } else {
            for (i, item) in m.rows.iter().enumerate() {
                let id = UI + 1 + i as u32 * 2;
                let [x, y, w, height] = item.rect;
                self.image(id, "sys_select", item.rect);
                let v = if Some(i) == m.focus { 1. / 3. } else { 0. };
                self.layers.get_mut(&id).unwrap()["uv"] = json!([0., v, 1., v + 1. / 3.]);
                self.label(
                    id + 1,
                    &item.caption,
                    [x + 16, y + 6, w - 32, height - 6],
                    20,
                );
            }
        }
        if let Some(Panel::Buttons(panel)) = &m.panel {
            self.button_tiles(panel);
        }
        Ok(())
    }
    pub fn publish(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let mut ops = std::mem::take(&mut self.control);
        for k in self.shown.keys() {
            if !self.layers.contains_key(k) {
                ops.push(json!({"op":"remove","id":k}));
            }
        }
        for (k, item) in &self.layers {
            if self.shown.get(k) != Some(item) {
                ops.push(json!({"op":"put","layer":item}));
            }
        }
        if !ops.is_empty() {
            h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
            self.shown.clone_from(&self.layers);
        }
        Ok(())
    }
}
pub struct Menu {
    panel: Option<Panel>,
    images: Option<(String, String)>,
    atlas: [u32; 2],
    rows: Vec<Row>,
    focus: Option<usize>,
    pointer: Option<[i32; 2]>,
}
struct Row {
    rect: Rect,
    source: Option<[i32; 2]>,
    caption: String,
    dest: Vec<u8>,
}
impl Menu {
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn parse(op: u8, b: &[u8]) -> Result<Self> {
        let [a, b, body @ ..] = b else {
            bail!("short SRP choice")
        };
        let mut parts = body.split(|&v| v == 32);
        let header = parts.next().unwrap();
        let n = if op == 0x23 { *b } else { *a } as usize;
        ensure!((1..=64).contains(&n), "menu size");
        let images = if op == 0x23 {
            None
        } else {
            let mut names = header.split(|&x| x == b',').skip(1);
            Some((
                key(names.next().context("missing menu asset")?)?,
                key(names.next().context("missing highlight")?)?,
            ))
        };
        let mut rows = vec![];
        for (i, record) in parts.enumerate() {
            if images.is_some() {
                let v = |pos| number(part(record, pos, 3)?, 16);
                let (x, y, right, bottom) = (v(0)?, v(3)?, v(6)?, v(9)?);
                ensure!(
                    x < right && y < bottom && right <= 800 && bottom <= 600,
                    "invalid menu bounds"
                );
                rows.push(Row {
                    rect: [x, y, right - x, bottom - y],
                    source: if op == 0x26 {
                        Some([v(12)?, v(15)?])
                    } else {
                        None
                    },
                    caption: String::new(),
                    dest: record[if op == 0x26 { 18 } else { 12 }..].to_vec(),
                });
            } else {
                let n = n as i32;
                let y = if n % 2 == 0 { 203 } else { 215 } - 16 * (n / 2) - 40 * ((n - 1) / 2)
                    + 56 * i as i32;
                let line = record.get(2..).context("truncated choice")?;
                let p = line
                    .iter()
                    .rposition(|&c| c == b',')
                    .context("choice label")?;
                rows.push(Row {
                    rect: [172, y, 456, 40],
                    source: None,
                    caption: text(&line[..p])?,
                    dest: line[p + 1..].to_vec(),
                });
            }
        }
        ensure!(
            rows.len() == n && rows.iter().all(|r| !r.dest.is_empty()),
            "choice count or label"
        );
        Ok(Self {
            panel: None,
            atlas: [800, 600],
            images,
            rows,
            focus: Some(0),
            pointer: None,
        })
    }
    pub fn measure_atlas(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        root: &str,
    ) -> Result<()> {
        let (_, name) = self.images.as_ref().context("missing atlas")?;
        self.atlas = h.image_size(id, &format!("{root}/grd/{name}"))?;
        for row in &self.rows {
            let [x, y] = row.source.context("missing hover coordinates")?;
            ensure!(
                x >= 0
                    && y >= 0
                    && (x + row.rect[2]) as u32 <= self.atlas[0]
                    && (y + row.rect[3]) as u32 <= self.atlas[1],
                "menu sprite outside atlas"
            );
        }
        Ok(())
    }
    pub fn apply_flags(&mut self, vars: &crate::script::Vars) -> Result<()> {
        let rows = std::mem::take(&mut self.rows);
        for (i, row) in rows.into_iter().enumerate() {
            if vars.read(format!("$map{i:03}").as_bytes())? != 0 {
                self.rows.push(row);
            }
        }
        ensure!(!self.rows.is_empty(), "all image choices disabled");
        Ok(())
    }
    pub fn input(&mut self, input: InputFrame) -> Option<Vec<u8>> {
        let i = self.choose(input)?;
        self.focus = Some(i);
        self.select(i)
    }
    fn choose(&mut self, input: InputFrame) -> Option<usize> {
        let p = [input.pointer_x, input.pointer_y];
        let hit = self.rows.iter().position(|r| {
            let [x, y, w, h] = r.rect;
            (x..x + w).contains(&p[0]) && (y..y + h).contains(&p[1])
        });
        if self.pointer != Some(p) {
            if self.pointer.is_some() || hit.is_some() {
                self.focus = hit;
            }
            self.pointer = Some(p);
        }
        let b = input.buttons_pressed;
        let n = self.rows.len();
        if b & (buttons::UP | buttons::LEFT) != 0 {
            self.focus = Some((self.focus.unwrap_or(0) + n - 1) % n);
        } else if b & (buttons::DOWN | buttons::RIGHT) != 0 {
            self.focus = Some((self.focus.map_or(0, |i| i + 1)) % n);
        }
        let chosen = if b & buttons::MOUSE_LEFT != 0 {
            hit
        } else if b & (buttons::ENTER | buttons::SPACE) != 0 {
            self.focus
        } else {
            None
        };
        if b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            self.back();
            return None;
        }
        chosen
    }
}

impl Stage {
    pub fn close_picker(&mut self) {
        self.layers.retain(|&id, _| id < 256);
    }
    pub fn picker(&mut self, p: &crate::slots::Picker) {
        let page = (p.selected - 1) / 10;
        self.put(
            256,
            [156, 35, 488, 520],
            json!({"kind":"solid","color":[14,21,41,245]}),
        );
        let title = if p.save { "Save" } else { "Load" };
        self.label(
            257,
            &format!("{title}      {} / 20", page + 1),
            [272, 48, 274, 36],
            24,
        );
        for i in 0..10 {
            let n = page * 10 + i + 1;
            let y = 90 + 40 * i32::from(i);
            let id = 258 + 2 * u32::from(i);
            let color = if n == p.selected {
                [54, 114, 165, 255]
            } else {
                [30, 41, 64, 255]
            };
            self.put(id, [180, y, 440, 38], json!({"kind":"solid","color":color}));
            self.label(id + 1, &format!("Slot {n:03}"), [202, y + 4, 400, 32], 20);
        }
        let prompt = if p.overwrite {
            "Overwrite?"
        } else if p.empty {
            "Empty slot"
        } else {
            "Page Up / Down"
        };
        self.label(278, prompt, [188, 506, 194, 34], 18);
        self.button(279, crate::slots::PREV, "Prev");
        self.button(281, crate::slots::NEXT, "Next");
        self.button(
            283,
            crate::slots::ACCEPT,
            if p.overwrite { "Confirm" } else { title },
        );
        self.button(285, crate::slots::CANCEL, "Cancel");
    }
}

impl Stage {
    pub fn move_plane(&mut self, m: &crate::effects::Motion, ms: u64) {
        if m.id == 1 {
            self.variant = None;
        }
        if m.id == 1 && m.clear {
            self.layers.retain(|&i, _| !(2..=11).contains(&i));
        }
        let [x, y, w, h, alpha] = m.sample(ms);
        if w == 0 || h == 0 || alpha == 0 {
            self.layers.remove(&m.id);
            return;
        }
        self.image(m.id, &m.name, [x, y, w, h]);
        if let Some(layer) = self.layers.get_mut(&m.id) {
            layer["opacity"] = json!(alpha);
        }
    }
}

impl Stage {
    pub fn dialog(
        &mut self,
        d: &crate::dialog::Dialog,
        levels: &[u8; 4],
        vars: &crate::script::Vars,
    ) {
        use crate::dialog::Dialog;
        self.put(
            256,
            [165, 150, 470, 300],
            json!({"kind":"solid","color":[14,21,41,245]}),
        );
        let title = match d {
            Dialog::QuickEmpty => "No quick save yet".to_owned(),
            Dialog::QuickLoad => "Load quick save?".to_owned(),
            Dialog::Quit => "Quit game?".to_string(),
            Dialog::Names {
                index,
                limits,
                fields,
                ..
            } => {
                self.put(
                    266,
                    [210, 254, 382, 50],
                    json!({"kind":"solid","color":[30,50,78,255]}),
                );
                self.label(268, &fields[*index], [218, 260, 360, 36], 24);
                format!("Name {} / {}", *index + 1, limits.len())
            }
            Dialog::Options(index, _) => {
                for (i, kind) in [
                    "Music",
                    "Voice",
                    "SFX",
                    "Music FX",
                    "Variant 1",
                    "Variant 2",
                    "Variant 3",
                ]
                .into_iter()
                .enumerate()
                {
                    let y = 204 + i as i32 * 26;
                    self.label(258 + i as u32 * 2, kind, [193, y, 144, 26], 17);
                    let color = if *index == i {
                        [60, 180, 235, 255]
                    } else {
                        [90, 110, 138, 255]
                    };
                    let level = if i < 4 {
                        i32::from(levels[i])
                    } else {
                        i32::from(vars.0.get(&("$sys".into(), 116 + i)).copied().unwrap_or(0) != 0)
                            * 10
                    };
                    self.put(
                        259 + i as u32 * 2,
                        [340, y + 5, 4 + 26 * level, 16],
                        json!({"kind":"solid","color":color}),
                    );
                }
                "Options".to_string()
            }
        };
        self.label(257, &title, [193, 168, 400, 40], 24);
        let accept = match d {
            Dialog::Quit => "Quit",
            Dialog::QuickLoad => "Load",
            Dialog::Options(..) => "Done",
            Dialog::Names { index, limits, .. } if *index + 1 < limits.len() => "Next",
            _ => "OK",
        };
        self.button(272, crate::dialog::ACCEPT, accept);
        self.button(
            274,
            crate::dialog::CANCEL,
            if matches!(d, Dialog::Options(..)) {
                "Back"
            } else {
                "Cancel"
            },
        );
    }
}
