// SPDX-License-Identifier: MPL-2.0
//! Things that play frame by frame: animation files on a layer of their
//! own, and strips of cells drawn into a bitmap, such as text cursors.
use crate::{
    memory::decode,
    layers::{Entry, Home, Layer},
    motion::Clock,
    player::{Answer, Args, Player, given, unhandled},
    surface::{Kernel, Place, Rect, Surface},
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

const COPY: Kernel = Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false };

/// One step of an animation file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Step {
    /// Negative after the last step of a sequence.
    pub picture: i32,
    pub ms: u32,
    pub at: [i32; 2],
}

/// An animation file: pictures, steps, and where each sequence starts.
pub(crate) struct Sheet {
    pub pictures: Vec<i32>,
    pub steps: Vec<Step>,
    pub starts: Vec<usize>,
}

/// A strip of cells and the place its present cell is drawn to.
pub(crate) struct Strip {
    /// Cells side by side.
    source: i32,
    cells: i32,
    ms: u32,
    /// Bitmaps the cells go to; the first gave the size.
    targets: Vec<i32>,
    at: [i32; 2],
    /// Cell that stays when the strip stops: 0, 1 (left alone), or the ground.
    rest: i32,
    /// 0 forward, 1 there and back, 2 by chance.
    order: i32,
    /// 0 replaces the ground, 1 blends over it, 2 blends by colour key.
    blend: i32,
    ground: Option<Surface>,
}

pub(crate) enum Task {
    Sheet { sheet: i32, layer: i32, sequence: usize, step: usize, since: Option<u64>, loops: i32, counted: bool, steady: bool, close: bool, over: bool, by: [i32; 2], delay: u32, next: Option<i32> },
    Strip { strip: i32, shown: i32, chance: bool },
    /// The cell follows how loud a sound is.
    Meter { strip: i32, sound: i32, shown: i32 },
}
impl Task {
    fn sort(&self) -> i32 {
        match self {
            Self::Sheet { .. } => 13000,
            Self::Strip { .. } => 13001,
            Self::Meter { .. } => 13002,
        }
    }
    fn owner(&self) -> i32 {
        match self {
            Self::Sheet { sheet, .. } => *sheet,
            Self::Strip { strip, .. } | Self::Meter { strip, .. } => *strip,
        }
    }
}

#[derive(Default)]
pub(crate) struct Animations {
    sheets: BTreeMap<i32, Sheet>,
    strips: BTreeMap<i32, Strip>,
    tasks: BTreeMap<i32, (Clock, Task)>,
    /// What the last layout file made: bitmap, layer, width, height, kind.
    layout: Vec<[i32; 5]>,
}

fn word(b: &[u8], at: usize) -> Result<i32> {
    let bytes = b.get(at..at + 4).context("truncated animation file")?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}
fn half(b: &[u8], at: usize) -> Result<i32> {
    let bytes = b.get(at..at + 2).context("truncated animation file")?;
    Ok(i32::from(i16::from_le_bytes([bytes[0], bytes[1]])))
}

/// Steps, sequence starts, and the bytes of each picture with its colour key.
type Parts<'a> = (Vec<Step>, Vec<usize>, Vec<(&'a [u8], [i32; 2])>);
pub(crate) fn parse(b: &[u8]) -> Result<Parts<'_>> {
    ensure!(b.starts_with(b"LAG\0"), "not a Lucifen animation file");
    let sequences = half(b, 10)?;
    let mut at = 20 + word(b, 16)? as usize;
    let count = word(b, at)?;
    ensure!((0..65_536).contains(&count) && sequences > 0, "animation file step count");
    at += 4;
    let (mut steps, mut starts) = (vec![], vec![0]);
    for _ in 0..count {
        let step = Step {
            picture: word(b, at)?,
            ms: word(b, at + 4)?.max(0) as u32,
            at: [half(b, at + 8)?, half(b, at + 10)?],
        };
        steps.push(step);
        if step.picture < 0 && starts.len() < sequences as usize {
            starts.push(steps.len());
        }
        at += 16;
    }
    steps.push(Step { picture: -1, ms: 0, at: [0; 2] });
    ensure!(starts.len() == sequences as usize, "animation file sequences");
    let count = word(b, at)?;
    ensure!((0..65_536).contains(&count), "animation file picture count");
    let mut pictures = vec![];
    for n in 0..count as usize {
        let entry = at + 4 + n * 12;
        let (size, from) = (word(b, entry)? as usize, word(b, entry + 4)? as usize);
        let bytes = b.get(from..from.saturating_add(size)).context("animation file picture range")?;
        pictures.push((bytes, [half(b, entry + 8)?, half(b, entry + 10)?]));
    }
    Ok((steps, starts, pictures))
}

/// One layer of a layout file.
#[derive(Debug, PartialEq)]
struct Part {
    name: String,
    at: [i32; 2],
    opacity: u8,
    visible: bool,
    /// Size of a cell and how many it has, when that is not the picture.
    cell: Option<([i32; 2], u8)>,
}
fn parse_layout(b: &[u8]) -> Result<(Option<String>, Vec<Part>)> {
    ensure!(b.starts_with(b"LGM\0"), "not a Lucifen layout file");
    let mut rest = &b[4..];
    let mut take = |n: usize| -> Result<&[u8]> {
        let (head, tail) = rest.split_at_checked(n).context("truncated layout file")?;
        rest = tail;
        Ok(head)
    };
    let n = take(1)?[0];
    let background = (n > 0).then(|| take(n.into()).map(|name| decode(name).into_owned())).transpose()?;
    let count = half(take(2)?, 0)? as u16;
    let mut parts = vec![];
    for _ in 0..count {
        let n = take(1)?[0];
        let name = decode(take(n.into())?).into_owned();
        let head = take(7)?;
        let (at, opacity, visible) = ([half(head, 1)?, half(head, 3)?], head[5], head[6] != 0);
        let cell = (head[0] != 0).then(|| take(5)).transpose()?;
        let cell = cell.map(|b| Ok::<_, anyhow::Error>(([half(b, 0)?, half(b, 2)?], b[4]))).transpose()?;
        parts.push(Part { name, at, opacity, visible, cell });
    }
    Ok((background, parts))
}

impl Player {
    /// `[screen, sheet, sequence, loops, priority, x, y, steady, close, delay]`
    fn play_later(&mut self, a: &Args) -> i32 {
        let mut first = *a;
        (first[5], first[6]) = (a[7], a[8]);
        let handle = self.play_sheet(&first);
        if a[4] != -1
            && let Some((_, Task::Sheet { layer, by, delay, .. })) = self.animations.tasks.get_mut(&handle)
        {
            (*by, *delay) = ([a[5], a[6]], a[9].max(0) as u32);
            if let Some(layer) = self.stage.layers.get_mut(layer) {
                layer.at = [layer.at[0] + a[5], layer.at[1] + a[6]];
                layer.visible = *delay == 0;
            }
        }
        handle
    }
    pub fn play_sheet(&mut self, a: &Args) -> i32 {
        let (screen, id, sequence) = (a[0], a[1], a[2].max(0) as usize);
        let Some(sheet) = self.animations.sheets.get(&id) else { return 0 };
        let Some(step) = sheet.starts.get(sequence).map(|start| sheet.steps[*start]) else { return 0 };
        let Some(source) = sheet.pictures.get(step.picture as usize).copied() else { return 0 };
        let Some(surface) = self.stage.surfaces.get(&source) else { return 0 };
        let Some(layer) = Layer::picture(source, surface, None, step.at, i32::MIN) else { return 0 };
        let (priority, steady, close) = match a[4] {
            -1 => (0, true, true),
            priority => (priority as u32, a[5] != 0, a[6] != 0),
        };
        let layer_id = self.handle();
        self.stage.layers.insert(layer_id, Layer { visible: true, ..layer });
        let entry = Entry { layer: layer_id, priority, group: 0 };
        self.stage.add(Home::Own(screen), entry, true);
        let task = Task::Sheet {
            sheet: id,
            layer: layer_id,
            sequence,
            step: sheet_start(&self.animations.sheets[&id], sequence),
            since: None,
            loops: a[3],
            counted: a[3] > 0,
            steady,
            close,
            over: false,
            by: [0; 2],
            delay: 0,
            next: None,
        };
        let handle = self.handle();
        self.animations.tasks.insert(handle, (Clock::default(), task));
        handle
    }
    /// Whether a running thing with this handle exists.
    pub fn playing_task(&self, id: i32) -> bool {
        self.animations.tasks.contains_key(&id)
    }
    pub fn end_task(&mut self, id: i32) -> bool {
        let Some((_, task)) = self.animations.tasks.remove(&id) else { return false };
        match task {
            Task::Sheet { layer, .. } => {
                self.stage.detach(layer);
                self.stage.layers.remove(&layer);
            }
            Task::Strip { strip, .. } | Task::Meter { strip, .. } => self.rest_strip(strip),
        }
        true
    }
    pub fn end_tasks(&mut self, sort: i32, owner: Option<i32>) {
        let gone: Vec<i32> = (self.animations.tasks.iter())
            .filter(|(_, (_, task))| {
                (sort == -1 || task.sort() == sort) && owner.is_none_or(|owner| task.owner() == owner)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.end_task(id);
        }
    }
    /// Pauses or goes on with one, or with all of a sort.
    pub fn hold_tasks(&mut self, id: i32, sort: i32, pause: bool) -> bool {
        let mut any = false;
        for (own, (clock, task)) in &mut self.animations.tasks {
            if (id == -1 || *own == id) && (sort == -1 || task.sort() == sort) {
                any = true;
                if pause { clock.pause(self.now) } else { clock.resume(self.now) }
            }
        }
        any
    }

    pub fn tick_tasks(&mut self) {
        let now = self.now;
        let mut over = vec![];
        let mut draw = vec![];
        let system = &mut self.system;
        let mut chance = |n: i32| (system.fraction() * f64::from(n)) as i32;
        for (id, (clock, task)) in &mut self.animations.tasks {
            if !clock.running() {
                continue;
            }
            let time = clock.elapsed(now);
            match task {
                Task::Sheet { sheet, layer, sequence, step, since, loops, counted, steady, close, over: ended, by, delay, next } => {
                    let Some(sheet) = self.animations.sheets.get(sheet) else {
                        over.push(*id);
                        continue;
                    };
                    if *delay > 0 {
                        if time < u64::from(*delay) {
                            continue;
                        }
                        (*delay, *since) = (0, Some(time));
                        if let Some(layer) = self.stage.layers.get_mut(layer) {
                            layer.visible = true;
                        }
                    }
                    let mut start = sheet_start(sheet, *sequence);
                    let before = *step;
                    let from = since.get_or_insert(time);
                    while !*ended && time - *from >= u64::from(sheet.steps[*step].ms) {
                        *from = if *steady { *from + u64::from(sheet.steps[*step].ms) } else { time };
                        *step += 1;
                        if sheet.steps[*step].picture < 0 && let Some(again) = next.take() {
                            // Another sequence was asked for after this one.
                            *sequence += 1;
                            if *sequence >= sheet.starts.len() {
                                (*step, *ended, *counted) = (*step - 1, true, true);
                            } else {
                                start = sheet_start(sheet, *sequence);
                                (*step, *loops, *counted) = (start, again, again > 0);
                            }
                        } else if sheet.steps[*step].picture < 0 {
                            if *loops > 0 {
                                *loops -= 1;
                                *ended = *loops == 0;
                            } else {
                                *ended = *loops == 0;
                            }
                            *step = if *ended { *step - 1 } else { start };
                            // A sequence without any time would never end.
                            if sheet.steps[*step].ms == 0 {
                                break;
                            }
                        }
                        if !*steady {
                            break;
                        }
                    }
                    if *ended && (*close || *counted) {
                        over.push(*id);
                    } else if *step != before {
                        let step = sheet.steps[*step];
                        if let Some(source) = sheet.pictures.get(step.picture as usize)
                            && let Some(surface) = self.stage.surfaces.get(source)
                            && let Some(old) = self.stage.layers.get(layer)
                            && let Some(new) = Layer::picture(*source, surface, None, [step.at[0] + by[0], step.at[1] + by[1]], old.tag)
                        {
                            let new = Layer { visible: old.visible, home: old.home, mode: old.mode, opacity: old.opacity, ..new };
                            self.stage.layers.insert(*layer, new);
                        }
                    }
                }
                Task::Strip { strip, shown, chance: by_chance } => {
                    let Some(own) = self.animations.strips.get(strip) else { continue };
                    let step = (time / u64::from(own.ms.max(1))) as i32;
                    let cells = own.cells.max(1);
                    let cell = match own.order {
                        1 => {
                            let period = (2 * cells - 2).max(1);
                            let at = step % period;
                            if at >= cells { period - at } else { at }
                        }
                        2 => {
                            // Another cell each time the step changes.
                            let changed = step & 1 != i32::from(*by_chance) || *shown < 0;
                            *by_chance = step & 1 != 0;
                            if changed {
                                let next = chance(cells);
                                if next == *shown { (next + 1) % cells } else { next }
                            } else {
                                *shown
                            }
                        }
                        _ => step % cells,
                    };
                    if cell != *shown {
                        *shown = cell;
                        draw.push((*strip, cell));
                    }
                }
                Task::Meter { strip, sound, shown } => {
                    let Some(own) = self.animations.strips.get(strip) else { continue };
                    let Some(level) = self.sounds.level(*sound) else {
                        over.push(*id);
                        continue;
                    };
                    let cell = (level * own.cells as f32) as i32;
                    let cell = cell.clamp(0, own.cells - 1);
                    if cell != *shown {
                        *shown = cell;
                        draw.push((*strip, cell));
                    }
                }
            }
        }
        for (strip, cell) in draw {
            self.draw_cell(strip, cell);
        }
        for id in over {
            self.end_task(id);
        }
    }

    /// Lets the cells of a strip run; answers the running thing.
    pub fn play_strip(&mut self, strip: i32) -> i32 {
        if !self.animations.strips.contains_key(&strip) {
            return 0;
        }
        let handle = self.handle();
        let task = Task::Strip { strip, shown: -1, chance: false };
        self.animations.tasks.insert(handle, (Clock::default(), task));
        handle
    }
    /// Takes what lies under the cells from a picture of the same size.
    pub fn ground_strip(&mut self, strip: i32, from: &Surface) {
        let Some(strip) = self.animations.strips.get_mut(&strip) else { return };
        if let Some(ground) = &mut strip.ground {
            let [x, y] = strip.at;
            let part = Rect::new(x, y, x + ground.width, y + ground.height);
            ground.draw(from, Place { from: Some(part), ..Place::default() }, COPY);
        }
    }

    fn draw_cell(&mut self, strip: i32, cell: i32) {
        let Some(strip) = self.animations.strips.get(&strip) else { return };
        let Some(source) = self.stage.surfaces.get(&strip.source).cloned() else { return };
        let width = source.width / strip.cells.max(1);
        let from = Rect::new(cell * width, 0, (cell + 1) * width, source.height);
        let place = Place { at: strip.at, from: Some(from), ..Place::default() };
        let (at, blend) = (strip.at, strip.blend);
        let (targets, ground) = (strip.targets.clone(), strip.ground.clone());
        for target in targets {
            let Some(to) = self.stage.bitmap(target) else { continue };
            if let Some(ground) = &ground {
                to.draw(ground, Place { at, ..Place::default() }, COPY);
            }
            let kernel = match blend {
                0 => COPY,
                _ => Kernel::Mode { mode: 1, opacity: 255, hold_alpha: false },
            };
            to.draw(&source, place, kernel);
        }
    }
    /// What the target shows once nothing plays.
    fn rest_strip(&mut self, id: i32) {
        let Some(strip) = self.animations.strips.get(&id) else { return };
        match strip.rest {
            1 => {}
            0 | -1 => self.draw_cell(id, -strip.rest),
            _ => {
                let (Some(ground), at, targets) = (strip.ground.clone(), strip.at, strip.targets.clone()) else { return };
                for target in targets {
                    if let Some(to) = self.stage.bitmap(target) {
                        to.draw(&ground, Place { at, ..Place::default() }, COPY);
                    }
                }
            }
        }
    }

    /// `[file, cells, ms, target, bitmap, x, y, order, rest, [blend, 8 bit, colour]]`
    fn add_strip(&mut self, a: &Args) -> Answer {
        let Some(strip) = self.load_strip(a)? else { return Ok(0) };
        let id = self.handle();
        self.animations.strips.insert(id, strip);
        Ok(id)
    }
    fn load_strip(&mut self, a: &Args) -> Answer<Option<Strip>> {
        let name = self.text(a[0])?;
        let (cells, ms, order, rest) = (a[1].max(1), a[2].max(1) as u32, a[7] & 255, a[8]);
        let Some(picture) = self.files.picture(&name, 32)? else { return Ok(None) };
        let mut source = Surface::clone(&picture);
        let target = if a[3] != 0 { self.widget_surface(a[3]) } else { a[4] };
        let blend = match given(a[9]) {
            None | Some(0) => 0,
            Some(_) if a[11] == -1 => 1,
            Some(_) => 2,
        };
        if a[9] != 0xFFFF && a[11] != -1 {
            let [r, g, b, _] = crate::surface::rgba(a[11]);
            source.key = Some([r, g, b]);
        }
        let at = match given(a[5]) {
            Some(x) => [x, a[6]],
            None => source.origin,
        };
        let width = source.width / cells;
        let height = source.height;
        let source = self.add_surface(source);
        self.stage.tags.remove(&source);
        let ground = (blend != 0 || rest == 2)
            .then(|| {
                let mut ground = Surface::new(width, height, 32)?;
                let from = self.stage.bitmap(target)?;
                let part = Rect::new(at[0], at[1], at[0] + width, at[1] + height);
                ground.draw(from, Place { from: Some(part), ..Place::default() }, COPY);
                Some(ground)
            })
            .flatten();
        Ok(Some(Strip { source, cells, ms, targets: vec![target], at, rest, order, blend, ground }))
    }

    fn load_sheet(&mut self, name: &str) -> Answer<Option<Sheet>> {
        let Some(bytes) = self.files.bytes(name)? else { return Ok(None) };
        let (steps, starts, pictures) = parse(&bytes).with_context(|| name.to_owned())?;
        let mut own = vec![];
        for (bytes, key) in pictures {
            let mut surface = Surface::load(bytes, 32).with_context(|| name.to_owned())?;
            if key[0] >= 0 {
                // The colour of this pixel is left out.
                let [r, g, b, _] = surface.sample(key[0], key[1]).colour;
                surface.key = Some([r, g, b]);
            }
            let id = self.add_surface(surface);
            self.stage.tags.remove(&id);
            own.push(id);
        }
        Ok(Some(Sheet { pictures: own, steps, starts }))
    }
    /// `[screen, file, priority, stays out]`: a background and its layers.
    fn load_layout(&mut self, a: &Args) -> Answer {
        if !self.stage.screens.contains_key(&a[0]) {
            return Ok(-2);
        }
        let name = self.text(a[1])?;
        let Some(bytes) = self.files.bytes(&name)? else { return Ok(2) };
        let (background, parts) = parse_layout(&bytes).with_context(|| name.clone())?;
        let folder = name.rfind(['\\', '/']).map_or("", |at| &name[..=at]);
        // All files are read before anything changes.
        let mut pictures = vec![];
        for part in background.iter().chain(parts.iter().map(|part| &part.name)) {
            let file = format!("{folder}{part}");
            let Some(picture) = self.files.picture(&file, 32)? else {
                return Err(anyhow::anyhow!("{name}: no picture {file}").into());
            };
            pictures.push(picture);
        }
        let mut pictures = pictures.into_iter();
        if background.is_some() && let Some(picture) = pictures.next() {
            let id = self.add_surface(Surface::clone(&picture));
            if let Some(view) = self.view(a[0]) {
                (view.background, view.offset, view.bend) = (id, [0; 2], None);
            }
        }
        self.animations.layout.clear();
        for (part, picture) in parts.into_iter().zip(pictures) {
            let source = self.add_surface(Surface::clone(&picture));
            let tag = self.stage.layer_tag;
            let made = self.stage.surfaces.get(&source).and_then(|s| Layer::picture(source, s, None, part.at, tag));
            let Some(layer) = made else { continue };
            let handle = self.handle();
            self.stage.layers.insert(handle, Layer { opacity: part.opacity, visible: part.visible, ..layer });
            if a[3] == 0 {
                let entry = Entry { layer: handle, priority: a[2] as u32, group: 0 };
                self.stage.add(Home::Own(a[0]), entry, false);
            }
            let (size, kind) = part.cell.unwrap_or(([picture.width, picture.height], 1));
            self.animations.layout.push([source, handle, size[0], size[1], kind.into()]);
        }
        Ok(0)
    }

    /// Native functions 0x1F8 to 0x207 and 0x20D to 0x215.
    pub fn anime_call(&mut self, id: u32, a: Args) -> Answer {
        let one = a[0];
        match id {
            0x1F8 => {
                let name = self.text(one)?;
                let Some(sheet) = self.load_sheet(&name)? else { return Ok(0) };
                let handle = self.handle();
                self.animations.sheets.insert(handle, sheet);
                Ok(handle)
            }
            // Another file for a sheet or a strip that is there already.
            0x1FB => {
                if !self.animations.sheets.contains_key(&one) {
                    return Ok(-2);
                }
                let name = self.text(a[1])?;
                let Some(sheet) = self.load_sheet(&name)? else { return Ok(1) };
                self.end_tasks(13000, Some(one));
                if let Some(old) = self.animations.sheets.insert(one, sheet) {
                    self.drop_pictures(old);
                }
                Ok(0)
            }
            0x212 => {
                if !self.animations.strips.contains_key(&one) {
                    return Ok(-2);
                }
                let mut own: Args = [0; 24];
                own[..12].copy_from_slice(&a[1..13]);
                let Some(strip) = self.load_strip(&own)? else { return Ok(2) };
                self.end_tasks(-1, Some(one));
                if let Some(old) = self.animations.strips.insert(one, strip) {
                    self.stage.surfaces.remove(&old.source);
                }
                Ok(0)
            }
            0x203 => self.load_layout(&a),
            0x204 => {
                self.animations.layout.clear();
                Ok(0)
            }
            0x205 => Ok(self.animations.layout.len() as i32),
            0x206 => {
                let part = usize::try_from(one).ok().and_then(|n| self.animations.layout.get(n)).copied();
                let Some(part) = part else { return Ok(0) };
                for (at, value) in a[1..6].iter().zip(part).filter(|(at, _)| **at != 0) {
                    self.set(*at, value)?;
                }
                Ok(1)
            }
            0x207 => {
                let list = self.animations.layout.clone();
                let from = one.max(0) as usize;
                let count = if a[1] <= 0 { list.len() } else { a[1] as usize };
                for (row, part) in (0..).zip(list.iter().skip(from).take(count)) {
                    for (at, value) in a[2..7].iter().zip(part).filter(|(at, _)| **at != 0) {
                        self.set(at + row * 4, *value)?;
                    }
                }
                Ok(1)
            }
            0x1F9 => {
                let handle = self.machine.memory.get(one as u32)?;
                if handle == 0 {
                    return Ok(1);
                }
                self.end_tasks(13000, Some(handle));
                let Some(sheet) = self.animations.sheets.remove(&handle) else { return Ok(2) };
                self.drop_pictures(sheet);
                self.set(one, 0)?;
                Ok(0)
            }
            0x1FA => {
                self.end_tasks(13000, None);
                for sheet in std::mem::take(&mut self.animations.sheets).into_values() {
                    self.drop_pictures(sheet);
                }
                Ok(0)
            }
            0x1FC => Ok(self.play_sheet(&a)),
            0x11FF => Ok(self.play_later(&a)),
            0x1201 => Ok(match self.animations.tasks.get_mut(&one) {
                None => if one == 0 { -1 } else { -2 },
                Some((_, Task::Sheet { .. })) if a[1] != 0 => -4,
                Some((_, Task::Sheet { next, .. })) => {
                    *next = Some(a[2]);
                    0
                }
                Some(_) => -3,
            }),
            0x1FD | 0x1200 => Ok(match self.animations.tasks.get(&one) {
                Some((_, Task::Sheet { since, over, .. })) => {
                    if *over { 2 } else { since.is_some().into() }
                }
                _ => 0,
            }),
            0x20D => self.add_strip(&a),
            0x20E | 0x20F => {
                let target = self.widget_surface(a[1]);
                if let Some(strip) = self.animations.strips.get_mut(&one) {
                    if id == 0x20F {
                        strip.targets.retain(|own| *own != target);
                    } else if !strip.targets.contains(&target) {
                        strip.targets.push(target);
                    }
                }
                Ok(0)
            }
            0x210 => {
                let handle = self.machine.memory.get(one as u32)?;
                if handle == 0 {
                    return Ok(1);
                }
                self.end_tasks(-1, Some(handle));
                let Some(strip) = self.animations.strips.remove(&handle) else { return Ok(2) };
                self.stage.surfaces.remove(&strip.source);
                self.set(one, 0)?;
                Ok(0)
            }
            0x211 => {
                self.end_tasks(13001, None);
                self.end_tasks(13002, None);
                for strip in std::mem::take(&mut self.animations.strips).into_values() {
                    self.stage.surfaces.remove(&strip.source);
                }
                Ok(0)
            }
            0x213 | 0x214 => {
                if !self.animations.strips.contains_key(&one) {
                    return Ok(0);
                }
                if id == 0x213 {
                    return Ok(self.play_strip(one));
                }
                self.sounds.follow(a[1]);
                let task = Task::Meter { strip: one, sound: a[1], shown: -1 };
                let handle = self.handle();
                self.animations.tasks.insert(handle, (Clock::default(), task));
                Ok(handle)
            }
            // The picture of the cells.
            0x215 => Ok(self.animations.strips.get(&one).map_or(0, |strip| strip.source)),
            _ => Err(unhandled(id)),
        }
    }
    fn drop_pictures(&mut self, sheet: Sheet) {
        for picture in sheet.pictures {
            self.stage.surfaces.remove(&picture);
        }
    }
}
fn sheet_start(sheet: &Sheet, sequence: usize) -> usize {
    sheet.starts.get(sequence).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_list_their_layers() {
        let file = b"LGM\0\x01b\x02\0\x01x\0\x05\0\xff\xff\x80\x01\x01y\x01\0\0\0\0\xff\0\x10\0\x20\0\x04";
        let (background, parts) = parse_layout(file).unwrap();
        assert_eq!(background.as_deref(), Some("b"));
        let part = |name: &str, at, opacity, visible, cell| Part { name: name.into(), at, opacity, visible, cell };
        assert_eq!(parts, [part("x", [5, -1], 128, true, None), part("y", [0, 0], 255, false, Some(([16, 32], 4)))]);
    }
}
