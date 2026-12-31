// SPDX-License-Identifier: MPL-2.0
//! The boxes of the screen and the picture that they make. As in the original
//! the screen keeps what was drawn until a box asks for its place anew, so a
//! change may leave something that no box holds.
use crate::{
    files::Image,
    model::{Kind, Object},
    shape::{FRAME, ONE, Shape, trail},
    world::World,
};
use crysirror_runtime::classic::sheet::{Art, Rect, Sheet, overlap};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

pub(crate) const SPRITE: u32 = 1;
pub(crate) const HIDDEN: u32 = 2;
/// Changes of its picture do not reach the screen.
pub(crate) const LOCKED: u32 = 4;
/// It lets the ones behind it be drawn.
const THROUGH: u32 = 0x8000;
/// The box takes the size of its picture.
pub(crate) const FIT: u32 = 0x10;

/// Where a change was started: the script and the line.
pub(crate) type Origin = (String, usize);

/// A change that draws a box in its own way until it is taken off.
#[derive(Clone, Debug)]
pub(crate) struct Hook {
    pub origin: Origin,
    pub shape: Arc<Shape>,
    /// How far it is, to [`ONE`], and the clock of its waves.
    pub time: i32,
    pub clock: u64,
    /// Frames since it began, and what was there before.
    pub frames: u64,
    pub base: Vec<Art>,
    /// Part of the time that one frame takes.
    pub step: f32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Board {
    pub key: String,
    pub kind: Kind,
    pub style: u32,
    pub own: u32,
    pub enabled: bool,
    pub place: Rect,
    /// What it holds, moved against the box.
    pub body: Rect,
    pub sheet: Sheet,
    /// Drawn over it on the screen only.
    pub over: Vec<Art>,
    /// How much of it shows and how light it is, to 255.
    pub level: i32,
    pub light: i32,
    pub hook: Option<Hook>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Period {
    /// Milliseconds.
    Time(u64),
    /// Until something ends it.
    Forever,
}

/// A change that goes on.
#[derive(Clone, Debug)]
pub(crate) struct Job {
    pub origin: Origin,
    pub shape: Arc<Shape>,
    /// Two that it draws from and the one it draws to.
    pub boxes: [usize; 3],
    pub since: u64,
    pub period: Period,
    /// Styles of the first two when it began.
    pub sprites: [bool; 2],
    /// What the target held.
    pub base: Option<Vec<Art>>,
    pub lasting: bool,
}

impl Job {
    pub fn time(&self, now: u64) -> i32 {
        let past = now.saturating_sub(self.since);
        match self.period {
            Period::Time(all) if past >= all => ONE,
            Period::Time(all) => (past * ONE as u64 / all) as i32,
            Period::Forever => 0,
        }
    }
    /// Which part of the time a frame takes.
    fn step(&self) -> f32 {
        match self.period {
            Period::Time(all) if all > 0 => (FRAME * ONE as u64) as f32 / all as f32,
            Period::Time(_) => ONE as f32,
            Period::Forever => 0.0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Stage {
    pub size: [i32; 2],
    /// By slot, back to front. The first one is the screen.
    pub boards: Vec<Board>,
    /// The window of the messages as it is now, on the screen.
    pub window: Vec<Art>,
    pub now: u64,
}

/// Takes an area out of drawings.
fn erase(arts: &mut Vec<Art>, area: Rect) {
    let old = std::mem::take(arts);
    for art in old {
        let own = art.clip.unwrap_or(art.rect);
        let Some(gone) = overlap(own, area) else {
            arts.push(art);
            continue;
        };
        let [x, y, w, h] = own;
        let below = gone[1] + gone[3];
        let right = gone[0] + gone[2];
        let rests = [
            [x, y, w, gone[1] - y],
            [x, below, w, y + h - below],
            [x, gone[1], gone[0] - x, gone[3]],
            [right, gone[1], x + w - right, gone[3]],
        ];
        arts.extend(rests.into_iter().filter(|r| r[2] > 0 && r[3] > 0).filter_map(|rest| art.clone().cut(rest)));
    }
}

/// Drawings as one that properties can be given to. A black ground is put
/// under them when they may let something through but are not to.
fn single(arts: Vec<Art>, size: [i32; 2], at: [i32; 2], ground: bool, uncut: bool) -> Art {
    let mut sheet = if ground { Sheet::filled(size, [0; 3]) } else { Sheet { size, arts: vec![] } };
    arts.into_iter().for_each(|art| sheet.draw(art));
    if let [own] = &*sheet.arts {
        let plain = own.more.is_empty();
        let full = own.rect == sheet.whole() && own.clip.is_none() && own.source.is_none();
        if plain && (full || !uncut) {
            return own.clone().moved(at);
        }
    }
    sheet.snapshot(at)
}

pub(crate) fn shown(art: Art, part: f32) -> Art {
    let part = (part.max(0.0) * 255.0).round() as u8;
    if part == 255 { art } else { art.with("opacity", json!(part)) }
}
/// Light is added as in the original, byte by byte.
pub(crate) fn added() -> serde_json::Value {
    json!({"stored_byte": {"mode": "add"}})
}
fn multiply(part: f32) -> serde_json::Value {
    json!({"multiply": [part, part, part]})
}
pub(crate) fn filtered(art: Art, filter: Option<serde_json::Value>) -> Art {
    match filter {
        Some(filter) => art.with("filter", filter),
        None => art,
    }
}

impl Stage {
    pub fn new(world: &World, first: bool) -> Self {
        let mut out = Self::default();
        let Some(Object::Screen { boxes }) = world.object("BoxOcean") else { return out };
        // Before the slots stand the screen and the box that was used last.
        for refer in boxes.iter().skip(if first { 2 } else { 1 }) {
            let mut board = Board { level: 255, light: 255, ..Board::default() };
            if let (Some(refer), Some(Object::Frame(own))) = (refer, world.at(refer)) {
                board.key = world.key(refer);
                board.kind = own.kind;
                board.style = own.style;
                board.own = own.own;
                board.enabled = own.enabled;
                board.place = own.place.map(i32::from);
                board.body = own.body.map(i32::from);
                if own.kind != Kind::Talk {
                    board.body = [0, 0, board.body[2], board.body[3]];
                }
                board.sheet.size = [board.body[2].max(1), board.body[3].max(1)];
            }
            out.boards.push(board);
        }
        if let Some(screen) = out.boards.first_mut() {
            screen.sheet = Sheet::filled(screen.sheet.size, [0; 3]);
            out.size = screen.sheet.size;
        }
        out
    }
    pub fn find(&self, key: &str) -> Option<usize> {
        self.boards.iter().position(|own| own.key == key)
    }
    pub fn talk(&self) -> Option<usize> {
        self.boards.iter().position(|own| own.kind == Kind::Talk)
    }

    fn origin(&self, i: usize) -> [i32; 2] {
        let own = &self.boards[i];
        [own.place[0] + own.body[0], own.place[1] + own.body[1]]
    }
    /// A part of what a box holds, moved to a place.
    fn part(&self, i: usize, source: Rect, at: [i32; 2]) -> Vec<Art> {
        let area = [at[0], at[1], source[2], source[3]];
        let by = [at[0] - source[0], at[1] - source[1]];
        self.boards[i].sheet.arts.iter().filter_map(|art| art.clone().moved(by).cut(area)).collect()
    }
    /// The same as one drawing.
    fn layer(&self, i: usize, source: Rect, at: [i32; 2], ground: bool, uncut: bool) -> Art {
        single(self.part(i, source, [0; 2]), [source[2], source[3]], at, ground, uncut)
    }

    /// Draws a place of the screen anew, as far as no box before that one
    /// covers it.
    pub fn invalidate(&mut self, rect: Rect, slot: usize) {
        self.invalidate_as(rect, slot, None);
    }
    fn invalidate_as(&mut self, rect: Rect, slot: usize, solid: Option<usize>) {
        if let Some(rect) = overlap(rect, [0, 0, self.size[0], self.size[1]]) {
            self.redraw(rect, 15.min(self.boards.len().saturating_sub(1)), slot, solid);
        }
    }
    fn redraw(&mut self, rect: Rect, top: usize, slot: usize, solid: Option<usize>) {
        let mut found = None;
        for i in (1..=top).rev() {
            let own = &self.boards[i];
            let covers = own.style & 0x20_0003 == 0 || solid == Some(i) && own.style & HIDDEN == 0;
            if !own.enabled || !covers {
                continue;
            }
            let Some(part) = overlap(own.place, rect) else { continue };
            if i <= slot || own.style & THROUGH == 0 {
                found = Some((i, part));
                break;
            }
        }
        let Some((i, part)) = found else {
            self.compose(rect, 1, solid);
            return;
        };
        if i <= slot {
            self.compose(part, i, solid);
        }
        let [x, y, w, h] = rect;
        let (below, right) = (part[1] + part[3], part[0] + part[2]);
        let rests = [
            [x, below, w, y + h - below],
            [x, y, w, part[1] - y],
            [right, part[1], x + w - right, part[3]],
            [x, part[1], part[0] - x, part[3]],
        ];
        for rest in rests.into_iter().filter(|r| r[2] > 0 && r[3] > 0) {
            self.redraw(rest, i - 1, slot, solid);
        }
    }
    fn compose(&mut self, rect: Rect, from: usize, solid: Option<usize>) {
        let mut arts = vec![Art::solid(rect, [0; 3], 255)];
        for i in from..self.boards.len() {
            let own = &self.boards[i];
            let through = own.style & (SPRITE | THROUGH) != 0 && solid != Some(i);
            if own.enabled && own.style & HIDDEN == 0 && (through || i == from || solid == Some(i)) {
                arts.extend(self.paint(i, rect, !through));
            }
        }
        let screen = &mut self.boards[0].sheet;
        arts.into_iter().for_each(|art| screen.draw(art));
    }
    /// A box as the screen shows it.
    fn paint(&self, i: usize, rect: Rect, ground: bool) -> Vec<Art> {
        let own = &self.boards[i];
        let Some(area) = overlap(rect, own.place) else { return vec![] };
        let cut = |arts: Vec<Art>| arts.into_iter().filter_map(|art| art.cut(area)).collect();
        if own.kind == Kind::Talk {
            return cut(self.window.clone());
        }
        let origin = self.origin(i);
        let source = [own.place[0] - origin[0], own.place[1] - origin[1], own.place[2], own.place[3]];
        let place = [own.place[0], own.place[1]];
        if let Some(hook) = &own.hook {
            return cut(self.hooked(i, hook, source, place, ground));
        }
        if own.level >= 255 && own.light >= 255 {
            let mut out = if ground { vec![Art::solid(own.place, [0; 3], 255)] } else { vec![] };
            out.extend(self.part(i, source, place));
            out.extend(own.over.iter().map(|art| art.clone().moved(origin)));
            return cut(out);
        }
        let layer = self.layer(i, source, place, ground, false);
        cut(vec![if own.light >= 255 {
            shown(layer, own.level as f32 / 255.0)
        } else {
            filtered(layer, Some(multiply(own.light as f32 / 255.0)))
        }])
    }
    fn hooked(&self, i: usize, hook: &Hook, source: Rect, place: [i32; 2], ground: bool) -> Vec<Art> {
        let size = [source[2], source[3]];
        let shape = &hook.shape;
        let level = |ago: u64| {
            shape.level((hook.time as f32 - ago as f32 * hook.step).max(0.0) as i32) as f32 / ONE as f32
        };
        let draw = |time: i32, clock: u64| {
            if let Some([from, to]) = shape.stretch_box(time, size) {
                let layer = self.layer(i, source, [0; 2], ground, true);
                return stretched(layer, size, from, to, place, [place[0], place[1], size[0], size[1]]);
            }
            Some(filtered(self.layer(i, source, place, ground, true), shape.program(time, size, clock)))
        };
        if level(0) >= 1.0 {
            return draw(hook.time, hook.clock).into_iter().collect();
        }
        let (trail, left) = trail(hook.frames.max(1), level);
        let mut out = if left > 0.0 { hook.base.clone() } else { vec![] };
        for (ago, part) in trail {
            let time = (hook.time as f32 - ago as f32 * hook.step).max(0.0) as i32;
            out.extend(draw(time, hook.clock.saturating_sub(ago * FRAME)).map(|art| shown(art, part)));
        }
        out
    }

    pub fn restyle(&mut self, i: usize, set: u32, clear: u32) {
        let own = &mut self.boards[i];
        let old = own.style;
        own.style = old & !clear | set;
        if (own.style ^ old) & HIDDEN != 0 {
            self.refresh(i);
        }
    }
    /// Shows the box as it is now, unless it is not to.
    pub fn refresh(&mut self, i: usize) {
        let own = &self.boards[i];
        if own.enabled && own.style & LOCKED == 0 {
            self.invalidate(own.place, i);
        }
    }
    fn refresh_part(&mut self, i: usize, part: Rect) {
        let own = &self.boards[i];
        if i == 0 || !own.enabled || own.style & LOCKED != 0 {
            return;
        }
        let at = self.origin(i);
        if let Some(rect) = overlap([part[0] + at[0], part[1] + at[1], part[2], part[3]], own.place) {
            self.invalidate(rect, i);
        }
    }
    pub fn resize(&mut self, i: usize, size: [i32; 2]) {
        let own = &mut self.boards[i];
        if [own.place[2], own.place[3]] == size && own.sheet.size == size.map(|n| n.max(1)) {
            return;
        }
        let old = own.place;
        own.place = [old[0], old[1], size[0], size[1]];
        own.body = [0, 0, size[0], size[1]];
        own.sheet = Sheet { size: size.map(|n| n.max(1)), arts: vec![] };
        if own.enabled && own.style & LOCKED == 0 {
            let place = own.place;
            self.invalidate(old, i);
            self.invalidate(place, i);
        }
    }
    /// The size of what it holds, but not of the box.
    pub fn resize_body(&mut self, i: usize, size: [i32; 2]) {
        let own = &mut self.boards[i];
        (own.body[2], own.body[3]) = (size[0], size[1]);
        own.sheet.size = size.map(|n| n.max(1));
        let whole = own.sheet.whole();
        own.sheet.arts = std::mem::take(&mut own.sheet.arts).into_iter().filter_map(|art| art.cut(whole)).collect();
        self.refresh(i);
    }
    pub fn place(&mut self, i: usize, rect: Rect) {
        let old = self.boards[i].place;
        if old == rect {
            return;
        }
        if [old[2], old[3]] != [rect[2], rect[3]] && i > 0 {
            self.resize(i, [rect[2], rect[3]]);
        }
        let old = std::mem::replace(&mut self.boards[i].place, rect);
        let own = &self.boards[i];
        if own.enabled && own.style & (LOCKED | HIDDEN) == 0 {
            self.invalidate(old, i);
            self.invalidate(rect, i);
        }
    }
    pub fn scroll(&mut self, i: usize, at: [i32; 2]) {
        let own = &mut self.boards[i];
        if [own.body[0], own.body[1]] != at {
            (own.body[0], own.body[1]) = (at[0], at[1]);
            self.refresh(i);
        }
    }

    /// Puts a picture into a box, or empties one that takes its size.
    pub fn load(&mut self, i: usize, image: Option<&Image>, at: [i32; 2], now: bool, fit: bool) {
        let old = self.boards[i].style;
        self.boards[i].style = if now { old & !LOCKED } else { old | LOCKED };
        if self.boards[i].own & FIT != 0 {
            self.resize(i, image.map_or([0; 2], |image| image.size));
        }
        if let (false, Some(image)) = (fit, image) {
            let area = [at[0], at[1], image.size[0], image.size[1]];
            let part = [at[0] + image.at[0], at[1] + image.at[1]];
            let sheet = &mut self.boards[i].sheet;
            erase(&mut sheet.arts, area);
            sheet.draw(Art::picture(&image.picture, part));
            self.refresh_part(i, area);
        }
        self.boards[i].style = old;
    }
    /// Draws over what a box holds.
    pub fn draw(&mut self, i: usize, arts: Vec<Art>) {
        for art in arts {
            let area = art.rect;
            self.boards[i].sheet.draw(art);
            self.refresh_part(i, area);
        }
    }

    pub fn start(&self, origin: Origin, shape: Arc<Shape>, boxes: [usize; 3], period: Period, lasting: bool) -> Job {
        let sprites = [0, 1].map(|n| self.boards[boxes[n]].style & SPRITE != 0);
        Job { origin, shape, boxes, since: self.now, period, sprites, base: None, lasting }
    }
    /// Draws a change as it is at a time of it.
    pub fn show(&mut self, job: &mut Job, time: i32) {
        let shape = job.shape.clone();
        let [from, other, to] = job.boxes;
        match &*shape.kind {
            "XsRatio" | "XsMergeBlack" => {
                let value = (shape.ratio(time) >> 5).clamp(0, 255);
                let own = &mut self.boards[from];
                let old = if shape.kind == "XsRatio" { &mut own.level } else { &mut own.light };
                if std::mem::replace(old, value) != value && shape.more(0) & 2 == 0 {
                    self.refresh(from);
                }
                return;
            }
            "Shock" => {
                self.boards[from].style &= !LOCKED;
                let shake = |n: u64| ((self.now / FRAME).wrapping_mul(n) >> 7 & 31) as i32 - 16;
                let at = if time >= ONE { [0; 2] } else { [shake(0x9E37_79B9), shake(0x85EB_CA6B)] };
                self.scroll(from, at);
                return;
            }
            _ => {}
        }
        if shape.hooks() {
            let place = self.boards[from].place;
            let old = self.boards[from].hook.take().filter(|hook| hook.origin == job.origin);
            let base = match old {
                Some(hook) => hook.base,
                None => self.part(0, place, [place[0], place[1]]),
            };
            self.boards[from].hook = Some(Hook {
                origin: job.origin.clone(),
                shape: shape.clone(),
                time,
                clock: self.now,
                frames: self.now.saturating_sub(job.since) / FRAME + 1,
                base,
                step: job.step(),
            });
            let own = &self.boards[from];
            if shape.more(0) & 4 != 0 {
                self.invalidate_as(own.place, from, Some(from));
            } else if shape.more(0) & 2 == 0 {
                self.refresh(from);
            }
            return;
        }
        let source = shape.places[0];
        if source[2] <= 0 || source[3] <= 0 {
            return;
        }
        if shape.flags & 0x10 != 0 && from == 0 {
            self.invalidate(source, 15);
        }
        let mut place = shape.places[1];
        if shape.flags & 1 != 0 {
            let (a, b) = (self.origin(from), self.origin(to));
            place = [place[0] + source[0] + a[0] - b[0], place[1] + source[1] + a[1] - b[1], source[2], source[3]];
        }
        // A change between two is placed within the other one.
        let by = if other != to && !matches!(&*shape.kind, "Normal" | "StepRatio") { self.origin(other) } else { [0; 2] };
        let at = [place[0] + by[0], place[1] + by[1]];
        let area = [at[0], at[1], source[2], source[3]];
        let sprite = job.sprites[0];
        let ratio = shape.ratio(time);
        let part = ratio as f32 / ONE as f32;
        let size = [source[2], source[3]];
        let base = job.base.get_or_insert_with(|| self.boards[to].sheet.arts.clone()).clone();
        let frames = self.now.saturating_sub(job.since) / FRAME + 1;
        let (step, now) = (job.step(), self.now);
        let earlier = |ago: u64| (time as f32 - ago as f32 * step).max(0.0) as i32;
        // The screen has nothing behind it.
        let ground = !sprite;
        let layer = |uncut: bool| self.layer(from, source, at, ground, uncut);
        // Until the end of this the target goes on from what it held.
        let mut arts = base;
        let copy = |arts: &mut Vec<Art>, i: usize, source: Rect, at: [i32; 2], sprite: bool| {
            let own = self.part(i, source, at);
            let area = [at[0], at[1], source[2], source[3]];
            if !sprite {
                erase(arts, area);
                if to == 0 {
                    arts.push(Art::solid(area, [0; 3], 255));
                }
            }
            arts.extend(own);
        };
        // The other one of a change between two.
        let second = |arts: &mut Vec<Art>| -> Rect {
            let (a, b, c) = (self.origin(to), self.origin(other), self.boards[other].place);
            let Some(area) = overlap(area, [c[0] - a[0], c[1] - a[1], c[2], c[3]]) else { return [0; 4] };
            if other != to {
                let source = [area[0] + a[0] - b[0], area[1] + a[1] - b[1], area[2], area[3]];
                copy(arts, other, source, [area[0], area[1]], false);
            }
            area
        };
        match &*shape.kind {
            "Normal" => copy(&mut arts, from, source, at, sprite),
            "Ratio" | "StepRatio" | "Override" => {
                let (trail, _) = trail(frames, |ago| shape.ratio(earlier(ago)) as f32 / ONE as f32);
                let left: f32 = trail.iter().map(|(_, part)| 1.0 - part).product();
                if left < 1.0 / 255.0 {
                    copy(&mut arts, from, source, at, sprite);
                } else {
                    arts.push(shown(layer(false), 1.0 - left));
                }
            }
            "MergeBlack" | "MergeColor" | "MergeWhite" if !sprite => {
                copy(&mut arts, from, source, at, false);
                let colour = if shape.kind == "MergeWhite" { [255; 3] } else { [0; 3] };
                let over = (255.0 * (1.0 - part)).round().clamp(0.0, 255.0) as u8;
                if over > 0 {
                    arts.push(Art::solid(area, colour, over));
                }
            }
            "MergeBlack" | "MergeColor" => {
                arts.push(filtered(layer(false), Some(multiply(part.clamp(0.0, 1.0)))));
            }
            "SdtRatio" | "OrsdtRatio" => {
                let area = second(&mut arts);
                if ratio >= ONE {
                    copy(&mut arts, from, source, at, sprite);
                } else if ratio > 0 {
                    arts.extend(shown(layer(false), part).cut(area));
                }
            }
            "SdtMulQube" | "SdtCircleRaster" => {
                let area = second(&mut arts);
                let mut own = Shape::clone(&shape);
                let mut part = part;
                if shape.kind == "SdtMulQube" {
                    // It counts frames.
                    own.more = vec![match job.period {
                        Period::Time(all) => (all / FRAME) as i32,
                        Period::Forever => 1,
                    }];
                } else {
                    part = 1.0 - part;
                }
                let art = filtered(layer(true), own.program(time, size, now));
                arts.extend(shown(art, part).cut(area));
            }
            "MulRotate" => {
                let (trail, _) = trail(frames, |_| 0.25);
                for (ago, part) in trail {
                    let ratio = shape.ratio(earlier(ago)) >> 5;
                    let (turn, zoom) = if shape.more(4) != 0 {
                        ((256 - ratio) as f32, (256 - ratio) as f32 * shape.more(2) as f32)
                    } else {
                        ((ratio + 15) as f32, ratio as f32 * shape.more(2) as f32)
                    };
                    let (s, c) = (turn / 180.0).sin_cos();
                    let values = [c * zoom / 65536.0, s * zoom / 65536.0, 320.0, 240.0, 0., 0., 0.];
                    let body = "vec2 d = p - uB.zw;
                        vec2 q = floor(uB.zw + vec2(d.x * uB.x - d.y * uB.y, d.y * uB.x + d.x * uB.y));
                        c = q.x < 0.0 || q.y < 0.0 || q.x >= uA.x || q.y >= uA.y ? vec4(0.0, 0.0, 0.0, 1.0) : at(q);";
                    arts.push(shown(filtered(layer(true), Some(crate::shape::glsl(size, values, "", body))), part));
                }
            }
            "VertScrollStretch" => {
                let (trail, _) = trail(frames, |ago| shape.level(earlier(ago)) as f32 / ONE as f32);
                for (ago, part) in trail {
                    arts.push(shown(filtered(layer(true), shape.program(earlier(ago), size, now)), part));
                }
            }
            "FreeStretch" => {
                let corner = |i: usize| {
                    let from = [[0, 0], [1, 0], [0, 1], [1, 1]][i];
                    let from = [at[0] + from[0] * size[0], at[1] + from[1] * size[1]];
                    [0, 1].map(|n| from[n] as f32 * (1.0 - part) + shape.more(i * 2 + n) as f32 * part)
                };
                let corners = [0, 1, 2, 3].map(corner);
                arts.extend(bent(layer(true), corners));
            }
            "OverStretchAnti" => {
                let whole = self.boards[from].sheet.whole();
                let bounds = self.boards[to].sheet.whole();
                let (trail, _) = trail(frames, |ago| shape.level(earlier(ago)) as f32 / ONE as f32);
                for (ago, part) in trail {
                    let Some([a, b]) = shape.stretch(earlier(ago)) else { continue };
                    let layer = self.layer(from, whole, [0; 2], ground, true);
                    let art = stretched(layer, [whole[2], whole[3]], a, b, [0; 2], bounds);
                    arts.extend(art.map(|art| shown(art, part)));
                }
            }
            "Stretch" | "StretchAnti" | "SdtSpriteStretch" | "SdtSpriteStretchAnti" => {
                if shape.kind.starts_with("Sdt") {
                    second(&mut arts);
                }
                let (all, bounds) = (self.boards[from].sheet.whole(), self.boards[to].sheet.whole());
                if let Some([a, b]) = shape.stretch(time) {
                    let layer = self.layer(from, all, [0; 2], ground, true);
                    arts.extend(stretched(layer, [all[2], all[3]], a, b, [0; 2], bounds));
                }
            }
            _ => arts.push(filtered(layer(true), shape.program(time, size, now))),
        }
        let sheet = &mut self.boards[to].sheet;
        sheet.arts.clear();
        for art in arts {
            sheet.draw(art);
        }
        self.refresh_part(to, area);
    }
    /// Takes a change off the box that it draws.
    pub fn unhook(&mut self, i: usize, redraw: bool) {
        if self.boards[i].hook.take().is_some() && redraw {
            self.refresh(i);
        }
    }

    /// What all of the screen shows.
    pub fn scene(&self) -> Sheet {
        self.boards.first().map(|own| own.sheet.clone()).unwrap_or_default()
    }
}

/// The largest picture that can be drawn.
const WIDEST: f32 = 16384.0;

/// A part of a picture put into another place, in parts of pixels.
pub(crate) fn stretched(layer: Art, size: [i32; 2], from: [f32; 4], to: [f32; 4], by: [i32; 2], bounds: Rect) -> Option<Art> {
    if to[2] < 0.5 || to[3] < 0.5 || from[2] < 0.5 || from[3] < 0.5 {
        return None;
    }
    // Where all of the picture would be.
    let scale = [to[2] / from[2], to[3] / from[3]];
    let place = [to[0] + by[0] as f32, to[1] + by[1] as f32];
    let end = [place[0] + to[2], place[1] + to[3]].map(|n| n.round() as i32);
    let start = place.map(|n| n.round() as i32);
    let bounds = overlap(bounds, [start[0], start[1], end[0] - start[0], end[1] - start[1]])?;
    let held = layer.held.clone();
    let mut inner = layer.json();
    inner["id"] = json!(2);
    inner["parent"] = json!(1);
    inner["order"] = json!([0, 1]);
    // Everything lies within a sheet of the size of the bounds.
    let mut rect: [f32; 4] = std::array::from_fn(|i| match i {
        0 | 1 => place[i] - from[i] * scale[i] - bounds[i] as f32,
        _ => size[i - 2] as f32 * scale[i - 2],
    });
    if rect[2].max(rect[3]) > WIDEST && inner["source_crop"].is_null() {
        // Only the part that is seen is made that large.
        let old: [f64; 4] = serde_json::from_value(inner["uv"].clone()).unwrap_or([0., 0., 1., 1.]);
        let mut uv = old;
        for i in 0..2 {
            let whole = size[i] as f32;
            let low = (-rect[i] / scale[i] - 2.0).floor().clamp(0.0, whole);
            let high = ((bounds[i + 2] as f32 - rect[i]) / scale[i] + 2.0).ceil().clamp(low, whole);
            (rect[i], rect[i + 2]) = (rect[i] + low * scale[i], (high - low) * scale[i]);
            let part = |n: f32| old[i] + (old[i + 2] - old[i]) * f64::from(n) / f64::from(whole);
            (uv[i], uv[i + 2]) = (part(low), part(high));
        }
        inner["uv"] = json!(uv);
    }
    if rect[2] <= 0.0 || rect[3] <= 0.0 || rect[2].max(rect[3]) > WIDEST {
        return None;
    }
    inner["rect"] = json!(rect);
    let ground = json!({
        "id": 1, "order": [0, 0], "rect": [0, 0, bounds[2], bounds[3]],
        "paint": {"kind": "solid", "color": [0, 0, 0, 0]},
    });
    let paint = json!({"kind": "snapshot", "size": [bounds[2], bounds[3]], "layers": [ground, inner]});
    Some(Art { held, ..Art::new(bounds, paint) })
}

/// A picture between four corners: left and right above, left and right below.
fn bent(layer: Art, corners: [[f32; 2]; 4]) -> Option<Art> {
    let low = |n: usize| corners.iter().fold(f32::MAX, |all, own| all.min(own[n])).floor();
    let high = |n: usize| corners.iter().fold(f32::MIN, |all, own| all.max(own[n])).ceil();
    let (from, to) = ([low(0), low(1)], [high(0), high(1)]);
    let size = [to[0] - from[0], to[1] - from[1]];
    if !(1.0..=WIDEST).contains(&size[0]) || !(1.0..=WIDEST).contains(&size[1]) {
        return None;
    }
    let [a, b, c, d] = corners.map(|own| [own[0] - from[0], own[1] - from[1]]);
    // Which place of the picture lies here, found step by step.
    let text = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform vec4 uA; uniform vec4 uB; uniform vec4 uC;
        void main() { vec2 p = vTextureCoord * uA.xy; vec2 t = vec2(0.5);
        for (int i = 0; i < 8; i++) {
            vec2 top = mix(uB.xy, uB.zw, t.x); vec2 low = mix(uC.xy, uC.zw, t.x);
            vec2 e = p - mix(top, low, t.y);
            vec2 u = mix(uB.zw - uB.xy, uC.zw - uC.xy, t.y); vec2 v = low - top;
            float k = u.x * v.y - u.y * v.x;
            if (abs(k) > 1e-6) t += vec2(e.x * v.y - e.y * v.x, u.x * e.y - u.y * e.x) / k; }
        bool gone = t.x < 0.0 || t.y < 0.0 || t.x > 1.0 || t.y > 1.0;
        gl_FragColor = gone ? vec4(0.0) : texture2D(uSampler, t); }";
    let values = [size[0], size[1], 0., 0., a[0], a[1], b[0], b[1], c[0], c[1], d[0], d[1]];
    let filter = json!({"program": {"glsl": text, "params": values.map(f32::to_bits)}});
    let rect = [from[0] as i32, from[1] as i32, size[0] as i32, size[1] as i32];
    Some(filtered(Art { rect, ..layer }, Some(filter)))
}

#[cfg(test)]
#[path = "stage_tests.rs"]
mod tests;
