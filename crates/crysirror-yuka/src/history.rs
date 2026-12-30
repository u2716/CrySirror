// SPDX-License-Identifier: MPL-2.0
//! What has been read: one entry for each page, and its display.
use crate::{
    keys as key,
    settings::{Button, Keys},
    stage::{Content, Item, Stage},
    vm::{Player, Step},
    zones::{Kind, System, Zone, Zones},
};
use anyhow::Result;
use crysirror_core::service::{HostServices};
use crysirror_tasks::Task;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const LIMIT: usize = 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Entry {
    /// Text by the layer it was on, with its position in the text area there.
    pub parts: Vec<(i32, Content)>,
    /// Sound files said with it.
    pub voices: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Book {
    pub entries: VecDeque<Entry>,
    /// Voices since the last entry.
    pub voices: Vec<String>,
}

fn at(content: &Content) -> [i32; 2] {
    match content {
        Content::Text(_, glyphs) => glyphs.first().map_or([0; 2], |glyph| glyph.at),
        Content::Picture(sprite) | Content::Tinted(sprite, _) => sprite.at,
        _ => [0; 2],
    }
}
/// Right and bottom edge.
fn end(content: &Content) -> [i32; 2] {
    match content {
        Content::Text(style, glyphs) => glyphs.iter().fold([0; 2], |[r, b], glyph| {
            let size = [style.font.step(glyph.character), style.font.height];
            [r.max(glyph.at[0] + size[0]), b.max(glyph.at[1] + size[1])]
        }),
        Content::Picture(sprite) | Content::Tinted(sprite, _) => {
            let [w, h] = sprite.image.frame_size(sprite.sequence);
            [sprite.at[0] + w, sprite.at[1] + h]
        }
        _ => [0; 2],
    }
}
fn shift(content: &mut Content, [dx, dy]: [i32; 2], colour: i32) {
    match content {
        Content::Text(style, glyphs) => {
            if colour != -1 {
                style.colour = colour;
            }
            for glyph in glyphs {
                glyph.at[0] += dx;
                glyph.at[1] += dy;
            }
        }
        Content::Picture(sprite) | Content::Tinted(sprite, _) => {
            sprite.at[0] += dx;
            sprite.at[1] += dy;
        }
        _ => {}
    }
    if let Content::Tinted(_, tint) = content
        && colour != -1
    {
        *tint = colour;
    }
}

impl Book {
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Takes the text of `layers` that is not in an entry yet. A preview does
    /// not mark it, so that the page is recorded once it is turned.
    pub fn record(&mut self, stage: &mut Stage, layers: &[i32], preview: bool) -> bool {
        let mut parts = vec![];
        for id in layers {
            let Some(layer) = stage.layers.get_mut(id) else {
                continue;
            };
            let [left, top, ..] = layer.pen.rect;
            for item in &mut layer.items {
                if item.recorded || !item.content.is_text() {
                    continue;
                }
                item.recorded |= !preview;
                if !matches!(item.content, Content::Ruby(..)) {
                    let mut content = item.content.clone();
                    shift(&mut content, [-left, -top], -1);
                    parts.push((*id, content));
                }
            }
        }
        if parts.is_empty() {
            return false;
        }
        let voices = if preview {
            self.voices.clone()
        } else {
            std::mem::take(&mut self.voices)
        };
        self.entries.push_back(Entry { parts, voices });
        while self.entries.len() > LIMIT {
            self.entries.pop_front();
        }
        true
    }
}

/// An entry set for the window: positions from its top left corner.
struct Page {
    parts: Vec<Content>,
    size: [i32; 2],
}

pub(crate) struct HistoryWait {
    preview: bool,
    opened: bool,
    /// Layers this shows on: what they had, and whether they were visible.
    saved: Vec<(i32, Vec<Item>, bool)>,
    pages: Vec<Page>,
    first: usize,
    last_first: usize,
    zones: Zones,
    /// Zones of the shown entries, by entry.
    voiced: Vec<(usize, [i32; 4])>,
    playing: VecDeque<String>,
    resolve: Option<(String, Task<()>)>,
    drag: bool,
}

pub(crate) fn open(p: &mut Player, preview: bool) -> Box<HistoryWait> {
    let group = p.settings.text_group.clone();
    let preview = preview && p.history.record(&mut p.stage, &group, true);
    Box::new(HistoryWait {
        preview,
        opened: false,
        saved: vec![],
        pages: vec![],
        first: 0,
        last_first: 0,
        zones: Zones::default(),
        voiced: vec![],
        playing: VecDeque::new(),
        resolve: None,
        drag: false,
    })
}

impl HistoryWait {
    fn begin(&mut self, p: &mut Player) {
        self.opened = true;
        let layers: Vec<i32> = match p.settings.history_window {
            Some((layer, _)) => vec![layer],
            None => p.settings.text_group.clone(),
        };
        for id in layers {
            if let Some(layer) = p.stage.edit(id) {
                let (text, rest) = std::mem::take(&mut layer.items)
                    .into_iter()
                    .partition(|item| item.content.is_text());
                layer.items = rest;
                self.saved.push((id, text, layer.visible));
                layer.visible = true;
            }
        }
        let Some((_, rect)) = p.settings.history_window else {
            self.last_first = p.history.len() - 1;
            self.first = self.last_first;
            return;
        };
        let colours = p.settings.history_colours;
        for entry in &p.history.entries {
            let colour = colours[usize::from(!entry.voices.is_empty())];
            let mut page = Page {
                parts: vec![],
                size: [0; 2],
            };
            let mut layer = None;
            let mut offset = [0; 2];
            for (id, content) in &entry.parts {
                if layer != Some(*id) {
                    // Lines keep their distance from the top of the text area.
                    offset = [-at(content)[0], page.size[1] + p.profile.history_lines];
                    layer = Some(*id);
                }
                let mut content = content.clone();
                shift(&mut content, offset, colour);
                if let (Content::Text(style, _), Some(effect)) =
                    (&mut content, p.profile.history_effect)
                {
                    style.effect = effect + 1;
                }
                let [r, b] = end(&content);
                page.size = [page.size[0].max(r), page.size[1].max(b)];
                page.parts.push(content);
            }
            self.pages.push(page);
        }
        // The last screen is filled from its bottom.
        let room = rect[3] - rect[1];
        let mut used = 0;
        self.last_first = self.pages.len() - 1;
        for (i, page) in self.pages.iter().enumerate().rev() {
            used += page.size[1] + p.profile.history_rows;
            if used >= room {
                break;
            }
            self.last_first = i;
        }
        self.first = self.last_first;
    }

    fn show(&mut self, p: &mut Player, now: u64) {
        self.zones.clear(&mut p.stage);
        self.zones = Zones::default();
        self.voiced.clear();
        for (id, ..) in &self.saved {
            if let Some(layer) = p.stage.edit(*id) {
                layer.items.retain(|item| !item.content.is_text());
            }
        }
        let icon = p.settings.history_icon;
        if let Some((layer, [left, top, _, bottom])) = p.settings.history_window {
            let origin = p.stage.layer(layer).map_or([0; 2], |layer| layer.origin());
            let mut y = top;
            for i in self.first..self.pages.len() {
                let page = &self.pages[i];
                let height = page.size[1];
                if y > bottom {
                    break;
                }
                // Characters that do not fit are left out, or the whole entry.
                let cut = p.profile.history_whole && y + height > bottom;
                for part in page.parts.iter().filter(|_| !cut) {
                    let mut part = part.clone();
                    shift(&mut part, [left, y], -1);
                    if let Content::Text(style, glyphs) = &mut part {
                        glyphs.retain(|glyph| glyph.at[1] + style.font.height <= bottom);
                        if glyphs.is_empty() {
                            continue;
                        }
                    } else if end(&part)[1] > bottom {
                        continue;
                    }
                    p.stage.add(layer, part);
                }
                if !p.history.entries[i].voices.is_empty() {
                    let rect = [
                        origin[0] + left,
                        origin[1] + y,
                        origin[0] + left + page.size[0],
                        origin[1] + y + height,
                    ];
                    let mut sprites = [None; 3];
                    let mut wide = rect;
                    if let Some([source, normal, hover]) = icon
                        && let Some(size) = p
                            .stage
                            .layer(source)
                            .and_then(|l| Some(l.image.as_ref()?.frame_size(normal.max(0) as usize)))
                    {
                        let at = icon_place(p.profile.icon_place, page.size, size);
                        let at = [
                            left + at[0] + p.profile.icon_offset[0],
                            y + at[1] + p.profile.icon_offset[1],
                        ];
                        for (slot, sequence) in sprites.iter_mut().zip([normal, hover]) {
                            *slot =
                                self.zones
                                    .sprite(&mut p.stage, [layer, source], sequence, at, now);
                        }
                        let corner = [origin[0] + at[0], origin[1] + at[1]];
                        wide = [
                            wide[0].min(corner[0]),
                            wide[1].min(corner[1]),
                            wide[2].max(corner[0] + size[0]),
                            wide[3].max(corner[1] + size[1]),
                        ];
                    }
                    self.voiced.push((i, wide));
                    self.zones.list.push(Zone {
                        number: i as i32,
                        rect: Some(wide),
                        sprites,
                        ..Zone::default()
                    });
                }
                y += height + p.profile.history_rows;
            }
        } else {
            let entry = p.history.entries[self.first].clone();
            let colour = p.settings.history_colours[usize::from(!entry.voices.is_empty())];
            let mut bounds: Option<[i32; 4]> = None;
            for (id, mut content) in entry.parts {
                let place = |layer: &crate::stage::Layer| (layer.origin(), layer.pen.rect);
                let ([x, y], [left, top, ..]) = p.stage.layer(id).map(place).unwrap_or_default();
                shift(&mut content, [left, top], colour);
                let ([l, t], [r, b]) = (at(&content), end(&content));
                let part = [x + l, y + t, x + r, y + b];
                bounds = Some(bounds.map_or(part, |all| {
                    [
                        all[0].min(part[0]),
                        all[1].min(part[1]),
                        all[2].max(part[2]),
                        all[3].max(part[3]),
                    ]
                }));
                p.stage.add(id, content);
            }
            if !entry.voices.is_empty()
                && let Some(rect) = bounds
            {
                self.zones.list.push(Zone {
                    number: self.first as i32,
                    rect: Some(rect),
                    ..Zone::default()
                });
            }
        }
        let (start, finish) = (self.first == 0, self.first >= self.last_first);
        let list = [
            (Button::HistoryPrev, start),
            (Button::HistoryPagePrev, start),
            (Button::HistoryHead, start),
            (Button::HistoryNext, finish && !p.settings.history_exit_next),
            (Button::HistoryPageNext, finish && !p.settings.history_exit_next),
            (Button::HistoryLast, finish),
            (Button::HistoryExit, false),
            (Button::HistoryIndicate, false),
        ];
        for (button, disabled) in list {
            for area in p.settings.areas(button).to_vec() {
                let zone = self
                    .zones
                    .button(&mut p.stage, System::Button(button), &area, now);
                zone.disabled = disabled;
                if button == Button::HistoryIndicate {
                    zone.kind = Kind::Indicate;
                }
            }
        }
        for (button, axis) in [(Button::HistoryBarV, 1), (Button::HistoryBarH, 0)] {
            for area in p.settings.areas(button).to_vec() {
                // The knob moves along the area.
                let mut placed = area.clone();
                let knob = p
                    .stage
                    .layer(area.source)
                    .and_then(|l| Some(l.image.as_ref()?.frame_size(area.states[0].max(0) as usize)))
                    .unwrap_or([0; 2])[axis];
                let room = (area.rect[axis + 2] - area.rect[axis] - knob).max(0);
                let step = room as i64 * self.first as i64 / self.last_first.max(1) as i64;
                placed.at[axis] = area.rect[axis] + step as i32;
                self.zones
                    .button(&mut p.stage, System::Button(button), &placed, now)
                    .inert = true;
            }
        }
        p.stage.dirty = true;
    }

    /// The entry a drag on a scroll bar points at.
    fn dragged(&self, p: &Player) -> Option<usize> {
        for (button, axis) in [(Button::HistoryBarV, 1), (Button::HistoryBarH, 0)] {
            for area in p.settings.areas(button) {
                let origin = p.stage.layer(area.layer)?.origin();
                let at = [0, 1].map(|i| p.input.at[i] - origin[i]);
                let [l, t, r, b] = area.rect;
                let inside = (l..=r).contains(&at[0]) && (t..=b).contains(&at[1]);
                if inside || self.drag {
                    let length = (area.rect[axis + 2] - area.rect[axis]).max(1) as i64;
                    let along = i64::from((at[axis] - area.rect[axis]).max(0)).min(length);
                    return Some((along * self.last_first as i64 / length) as usize);
                }
            }
        }
        None
    }

    fn close(&mut self, p: &mut Player) {
        self.zones.clear(&mut p.stage);
        for (id, text, visible) in self.saved.drain(..) {
            if let Some(layer) = p.stage.edit(id) {
                layer.items.retain(|item| !item.content.is_text());
                layer.items.extend(text);
                layer.visible = visible;
            }
        }
        if self.preview {
            p.history.entries.pop_back();
        }
    }

    /// Plays the voices of an entry one after another.
    fn speak(&mut self, p: &mut Player, h: &mut dyn HostServices) -> Result<()> {
        let Some(channel) = p.settings.history_channel else {
            self.playing.clear();
            return Ok(());
        };
        if let Some((name, task)) = &mut self.resolve {
            if task.try_take()?.is_none() {
                return Ok(());
            }
            let name = std::mem::take(name);
            self.resolve = None;
            let found = p.found(&name);
            p.sounds.load(channel, &name, found);
            let profile = p.profile.clone();
            return p.sounds.play(h, channel, &profile);
        }
        if !self.playing.is_empty() && !p.sounds.playing(h, channel)? {
            let name = self.playing.pop_front().unwrap();
            let volumes = p.volumes()?;
            let wanted = name.clone();
            let task = p
                .pool
                .spawn(move |cancel| volumes.resolve([wanted.as_str()], &cancel))?;
            self.resolve = Some((name, task));
        }
        Ok(())
    }
}

/// Where the icon of a voice goes, from the entry's top left corner.
fn icon_place(place: i32, [width, height]: [i32; 2], [w, h]: [i32; 2]) -> [i32; 2] {
    let x = match place {
        3..=5 => width,
        6 | 7 => width,
        8..=10 => -w,
        _ => 0,
    };
    let y = match place {
        1 | 4 | 9 => height / 2 - h / 2,
        2 => height - h + 5,
        5 | 7 | 10 => height - h,
        _ => 0,
    };
    [x, y]
}

pub(crate) fn poll(
    p: &mut Player,
    h: &mut dyn HostServices,
    w: &mut HistoryWait,
) -> Result<Step> {
    let now = h.now_ms();
    if p.history.entries.is_empty() {
        return Ok(Step::Done(None));
    }
    if !w.opened {
        w.begin(p);
        w.show(p, now);
        p.input.pressed = 0;
        return Ok(Step::Pending);
    }
    w.speak(p, h)?;
    let touch = p.touch();
    let answer = w
        .zones
        .poll(&mut p.stage, &p.settings, touch, false, now);
    crate::keywait::sound(p, h, &answer)?;
    let pressed = p.input.pressed;
    let page = p.settings.history_page.max(1) as isize;
    let mut step = 0;
    let mut exit = false;
    if p.input.down & key::MOUSE_LEFT == 0 {
        w.drag = false;
    } else if let Some(first) = w.dragged(p) {
        w.drag = true;
        step = first as isize - w.first as isize;
    }
    if let Some(i) = answer.fired {
        let zone = &w.zones.list[i];
        let all = w.last_first as isize + 1;
        match zone.system {
            Some(System::Button(Button::HistoryNext)) => step = 1,
            Some(System::Button(Button::HistoryPrev)) => step = -1,
            Some(System::Button(Button::HistoryPageNext)) => step = page,
            Some(System::Button(Button::HistoryPagePrev)) => step = -page,
            Some(System::Button(Button::HistoryHead)) => step = -all,
            Some(System::Button(Button::HistoryLast)) => {
                step = w.last_first as isize - w.first as isize;
            }
            Some(System::Button(Button::HistoryExit)) => exit = true,
            _ => {
                if let Some(channel) = p.settings.history_channel {
                    p.sounds.stop(h, channel, 0)?;
                }
                w.resolve = None;
                w.playing = p.history.entries[zone.number as usize].voices.clone().into();
            }
        }
    } else if !w.drag && pressed != 0 {
        let keys = |keys| p.settings.mask(keys);
        let right_area = p.settings.areas(Button::HistoryVoice);
        let right = pressed & key::MOUSE_RIGHT != 0
            && (right_area.is_empty()
                || right_area.iter().any(|area| {
                    p.stage.layer(area.layer).is_some_and(|layer| {
                        let [x, y] = layer.origin();
                        let [l, t, r, b] = area.rect;
                        (l + x..=r + x).contains(&p.input.at[0])
                            && (t + y..=b + y).contains(&p.input.at[1])
                    })
                }));
        let anywhere = p.settings.areas(Button::HistoryExit).is_empty();
        if pressed & (key::WHEEL_UP | key::UP | keys(Keys::Previous)) != 0 {
            step = -1;
        } else if pressed & (key::WHEEL_DOWN | key::DOWN | keys(Keys::Next)) != 0 {
            step = 1;
        } else if pressed & (key::LEFT | key::PAGE_UP) != 0 {
            step = -page;
        } else if pressed & (key::RIGHT | key::PAGE_DOWN) != 0 {
            step = page;
        } else if right
            || pressed & (keys(Keys::Erase) | keys(Keys::History)) != 0
            || anywhere && pressed & key::MOUSE_LEFT != 0
        {
            exit = true;
        }
    }
    if step > 0 && w.first >= w.last_first && p.settings.history_exit_next {
        exit = true;
    }
    if exit {
        if let Some(channel) = p.settings.history_channel
            && !p.settings.history_keep_voice
        {
            p.sounds.stop(h, channel, 100)?;
        }
        w.close(p);
        return Ok(Step::Done(None));
    }
    let first = w
        .first
        .saturating_add_signed(step)
        .min(w.last_first);
    if first != w.first {
        w.first = first;
        w.show(p, now);
    }
    Ok(Step::Pending)
}
