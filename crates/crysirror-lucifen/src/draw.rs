// SPDX-License-Identifier: MPL-2.0
//! Native functions 0xC5 to 0x1CB: bitmaps, screens, layers and motions.
use crate::{
    compose::{NEW, OLD},
    layers::{Bend, Body, Entry, Home, Layer, Pick, Screen, View, reorder},
    memory::float_prefix,
    motion::{Motion, Track, waypoints},
    player::{Answer, Args, Player, Running, given, unhandled},
    surface::{Kernel, Mapping, Place, Rect, Surface},
    transition::Transition,
};
use anyhow::Result;
use crysirror_core::service::HostServices;

/// An optional rectangle that starts at an argument.
fn rect(a: &Args, at: usize) -> Option<Rect> {
    given(a[at]).map(|left| Rect::new(left, a[at + 1], a[at + 2], a[at + 3]))
}
/// `[x, y, [rectangle]]`.
fn placed(a: &Args, at: usize) -> Place {
    match given(a[at]) {
        None => Place::default(),
        Some(x) => Place { at: [x, a[at + 1]], from: rect(a, at + 2), ..Place::default() },
    }
}
/// `[x, y, width, height, [rectangle]]`; the whole target otherwise.
fn sized(a: &Args, at: usize, whole: [i32; 2]) -> Place {
    match given(a[at]) {
        None => Place { size: Some(whole), ..Place::default() },
        Some(x) => Place {
            at: [x, a[at + 1]],
            size: Some([a[at + 2], a[at + 3]]),
            from: rect(a, at + 4),
            ..Place::default()
        },
    }
}
fn bytes(a: &Args, at: usize) -> [u8; 3] {
    [a[at] as u8, a[at + 1] as u8, a[at + 2] as u8]
}
const fn mode(mode: u8, opacity: u8) -> Kernel {
    Kernel::Mode { mode, opacity, hold_alpha: false }
}

impl Player {
    /// The bitmap behind a handle: its own, or the one of a screen.
    fn bitmap(&mut self, id: i32) -> Option<&mut Surface> {
        self.stage.bitmap(id)
    }
    /// The same for reading. Only a screen that is shown and not frozen
    /// follows its view by itself; others keep what was drawn to them.
    pub(crate) fn source(&mut self, id: i32) -> Option<Surface> {
        if self.stage.live(id) {
            self.stage.refresh(id);
        }
        self.bitmap(id).cloned()
    }
    pub(crate) fn size_of(&mut self, id: i32) -> [i32; 2] {
        self.bitmap(id).map_or([0; 2], |s| [s.width, s.height])
    }
    pub fn add_surface(&mut self, surface: Surface) -> i32 {
        let id = self.handle();
        self.stage.surfaces.insert(id, surface);
        self.stage.tags.insert(id, self.stage.surface_tag);
        id
    }
    fn drop_surface(&mut self, id: i32) -> i32 {
        match id {
            0 => 1,
            _ if self.stage.surfaces.remove(&id).is_none() => 2,
            _ => {
                self.stage.tags.remove(&id);
                0
            }
        }
    }
    fn drop_layer(&mut self, id: i32) -> i32 {
        if id == 0 {
            return 1;
        }
        self.stage.detach(id);
        if self.stage.layers.remove(&id).is_none() { 2 } else { 0 }
    }
    fn add_layer(&mut self, layer: Layer) -> i32 {
        let id = self.handle();
        self.stage.layers.insert(id, layer);
        id
    }

    /// Draws one bitmap onto another; negative when one is missing.
    fn blit(&mut self, to: i32, from: i32, place: impl FnOnce([i32; 2]) -> Place, kernel: Kernel) -> i32 {
        let whole = self.size_of(to);
        let place = place(whole);
        if to == from || !self.stage.surfaces.contains_key(&from) {
            let Some(source) = self.source(from) else { return -1 };
            return self.bitmap(to).map_or(-1, |to| to.draw(&source, place, kernel));
        }
        let Some(source) = self.stage.surfaces.remove(&from) else { return -1 };
        let done = self.bitmap(to).map_or(-1, |to| to.draw(&source, place, kernel));
        self.stage.surfaces.insert(from, source);
        done
    }
    fn warp(&mut self, to: i32, from: i32, part: Option<Rect>, clip: Option<Rect>, map: Option<Mapping>, smooth: bool, kernel: Kernel) -> i32 {
        let Some(source) = self.source(from) else { return -1 };
        let Some(map) = map else { return 0 };
        self.bitmap(to).map_or(-1, |to| {
            let area = clip.unwrap_or(to.bounds());
            to.warp(&source, part.unwrap_or(source.bounds()), area, |x, y| Some(map.at(x, y)), smooth, kernel)
        })
    }

    pub fn view(&mut self, id: i32) -> Option<&mut View> {
        self.stage.screens.get_mut(&id)?.view.as_mut()
    }
    fn add_screen(&mut self, a: &Args, view: bool, overlay: bool) -> i32 {
        let Some(canvas) = Surface::new(a[0], a[1], a[2] & 255) else { return 0 };
        let id = self.handle();
        self.stage.screens.insert(id, Screen {
            canvas,
            view: view.then(View::default),
            overlay: overlay.then(Vec::new),
            back: 0,
            frozen: false,
        });
        id
    }

    /// Ends the running transition; `apply` lets the new picture stay.
    fn end_transition(&mut self, screen: i32, apply: bool) {
        if !self.running.as_ref().is_some_and(|running| running.screen == screen) {
            return;
        }
        let Some(running) = self.running.take() else { return };
        let back = self.stage.screens.get(&screen).map_or(0, |s| s.back);
        if apply && back != 0 {
            match running.transition.how {
                1 => self.stage.swap(screen, back),
                2 => self.stage.swap_backgrounds(screen, back),
                _ => {}
            }
        }
        if let Some(front) = self.stage.screens.get_mut(&screen) {
            front.canvas.version += 1;
        }
    }
    /// Ends a transition whose time is over.
    pub fn watch_transition(&mut self) {
        if let Some(running) = &mut self.running
            && running.transition.progress(self.now) >= 1.0
        {
            let (screen, finish) = (running.screen, running.transition.finish);
            self.end_transition(screen, finish);
        }
    }
    fn begin_transition(&mut self, a: &Args) -> Answer {
        let (id, how) = (a[0], a[2] & 255);
        if !self.stage.screens.contains_key(&id) {
            return Ok(-1);
        }
        let name = self.text(a[1])?;
        let made = Transition::new(&name, &a[4..], how, a[3] != 0, |at| self.text(at))?;
        let Some(transition) = made else { return Ok(-2) };
        if let Some(running) = &self.running {
            let (screen, finish) = (running.screen, running.transition.finish);
            self.end_transition(screen, finish);
        }
        let back = self.stage.screens[&id].back;
        let Some(behind) = self.stage.screens.get(&back) else { return Ok(2) };
        if how != 0 && behind.view.is_none() {
            return Ok(3);
        }
        let old = self.source(id);
        // A frozen screen changes between the two bitmaps as they are.
        let new = if self.stage.screens[&id].frozen {
            self.bitmap(back).cloned()
        } else if how == 2 {
            // Only the backgrounds change places; the layers stay.
            self.stage.swap_backgrounds(id, back);
            self.stage.refresh(id);
            let new = self.bitmap(id).cloned();
            self.stage.swap_backgrounds(id, back);
            new
        } else {
            self.stage.refresh(back);
            self.bitmap(back).cloned()
        };
        self.versions += 1;
        let version = self.versions;
        let mark = |picture: Option<Surface>| {
            picture.map(|mut picture| {
                picture.version = version;
                picture
            })
        };
        let _ = (OLD, NEW);
        self.running = Some(Running { screen: id, transition, old: mark(old), new: mark(new) });
        Ok(0)
    }

    /// Waypoints a script lists as three numbers each.
    pub(crate) fn listed_points(&self, count: i32, at: i32) -> Answer<Vec<[f64; 3]>> {
        let mut points = vec![];
        for n in 0..count.clamp(0, 4096) {
            let mut point = [0.0; 3];
            for (i, slot) in (0..).zip(&mut point) {
                *slot = f64::from(self.machine.memory.get((at + n * 12 + i * 4) as u32)?);
            }
            points.push(point);
        }
        Ok(points)
    }
    fn begin_motion(&mut self, a: &Args, id: u32) -> Answer {
        let listed = matches!(id, 0x1B9 | 0x1BB);
        let points = if listed {
            self.listed_points(a[2], a[3])?
        } else {
            match waypoints(&self.text(a[2])?) {
                Some(points) => points,
                None => return Ok(0),
            }
        };
        let rest = &a[if listed { 4 } else { 3 }..];
        let (delay, show, options) = (rest[0], rest[1] != 0, &rest[2..]);
        let plain = given(options[0]).is_none();
        let float = |at: i32| -> Result<f64> { Ok(if at == 0 { 0.0 } else { float_prefix(&self.text(at)?) }) };
        let (track, ease, looped, spline) = match id {
            0x1B8 | 0x1B9 if plain => (Track::Place, 0.0, false, false),
            0x1B8 | 0x1B9 => {
                let track = match options[0] & 255 {
                    0 => Track::Fade,
                    1 => Track::Place,
                    _ => Track::Shift,
                };
                (track, float(options[2])?, options[3] != 0, options[1] != 0)
            }
            0x1BA | 0x1BB => {
                let size = |anchor, opacity, fixed| Track::Size { anchor, opacity, fixed, from: [0; 2] };
                if plain {
                    (size([1, 1], true, true), 0.0, false, false)
                } else {
                    let anchor = [options[0] as u8, options[1] as u8];
                    let track = size(anchor, options[2] != 0, options[3] != 0);
                    (track, float(options[4])?, options[5] != 0, false)
                }
            }
            _ if plain => (Track::Turn { zoom: true, opacity: true }, 0.0, false, false),
            _ => {
                let track = Track::Turn { zoom: options[0] != 0, opacity: options[1] != 0 };
                (track, float(options[2])?, options[3] != 0, false)
            }
        };
        let mut motion = Motion::new(a[0], track, a[1], points, delay, show);
        (motion.ease, motion.looped, motion.spline) = (ease, looped, spline);
        let handle = self.handle();
        Ok(self.motions.start(handle, motion, &mut self.stage))
    }

    fn layer(&mut self, id: i32) -> Option<&mut Layer> {
        self.stage.layers.get_mut(&id)
    }

    pub fn draw_call(&mut self, _h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        let truth = |v: bool| Ok(i32::from(v));
        match id {
            0xC5 => Ok(std::mem::replace(&mut self.stage.surface_tag, one)),
            0xC6 => {
                if two & 1 != 0 {
                    let others = two & 2 != 0;
                    let gone: Vec<i32> = self
                        .stage
                        .tags
                        .iter()
                        .filter(|(_, tag)| (**tag == one) != others)
                        .map(|(id, _)| *id)
                        .collect();
                    for id in gone {
                        self.drop_surface(id);
                    }
                }
                Ok(0)
            }
            // Pictures stay decoded for a while without being asked to.
            0xC8 => {
                let name = self.text(one)?;
                Ok(if self.files.picture(&name, 32)?.is_some() { 0 } else { 2 })
            }
            // Room for decoded pictures; the shared cache has its own bounds.
            0xC7 | 0xCB => Ok(0),
            // Decoders of other companies: one library, or a folder of them.
            0xC9 | 0xCA => {
                let name = self.text(one)?;
                if id == 0xC9 {
                    let found = self.files.names.find(&name)?;
                    return if found.is_some() { Err(anyhow::anyhow!("Lucifen plug-in {name} is not supported").into()) } else { Ok(0) };
                }
                let own = self.files.names.members(&name)?;
                if let Some(file) = own.iter().find(|file| file.to_ascii_lowercase().ends_with(".sll")) {
                    return Err(anyhow::anyhow!("Lucifen plug-in {name}\\{file} is not supported").into());
                }
                Ok(if own.is_empty() { -1 } else { 0 })
            }
            // A function of such a library, by its number: there is none.
            0xCC => Ok(-2),
            // Whether the game fills a display of another size, and its place there;
            // the host scales the window.
            0xCD => Ok(0),
            0xCE => {
                let [w, h] = self.config.canvas.map(|n| n as i32);
                for (at, value) in a.into_iter().zip([0, 0, w, h]) {
                    self.set(at, value)?;
                }
                Ok(0)
            }
            0xCF => truth(self.motions.list.contains_key(&one) || self.wipes.contains_key(&one) || self.playing_task(one) || self.shows.list.contains_key(&one)),
            0xD0 => {
                let handle = self.machine.memory.get(one as u32)?;
                self.set(one, 0)?;
                let wipe = self.finish_wipe(handle);
                truth(wipe | self.motions.finish(handle, &mut self.stage) | self.end_task(handle) | self.end_effect(handle))
            }
            0xD1 => {
                self.motions.finish_sort(one, &mut self.stage);
                self.end_tasks(one, None);
                self.finish_wipes(one);
                self.end_effects(one);
                Ok(0)
            }
            0xD2 | 0xD4 => {
                let wipe = self.hold_wipes(one, id == 0xD2);
                truth(wipe | self.motions.hold(one, id == 0xD2, self.now) | self.hold_tasks(one, -1, id == 0xD2) | self.hold_effects(one, -1, id == 0xD2))
            }
            0xD3 | 0xD5 => {
                self.motions.hold_sort(one, id == 0xD3, self.now);
                self.hold_wipe_sort(one, id == 0xD3);
                self.hold_tasks(-1, one, id == 0xD3);
                self.hold_effects(-1, one, id == 0xD3);
                Ok(0)
            }
            0xDE => {
                self.stage.main = self.add_screen(&a, true, true);
                Ok(self.stage.main)
            }
            0xEA => Ok(self.add_screen(&a, true, true)),
            // The same on a texture, whose format comes first.
            0xE2 => {
                let mut own: Args = [0; 24];
                own[..4].copy_from_slice(&a[1..5]);
                Ok(if (4..=256).contains(&one) { self.add_screen(&own, true, true) } else { 0 })
            }
            0xEB => Ok(self.add_screen(&a, a[3] & 255 != 0, false)),
            0xEC => {
                if two == 0 {
                    self.stage.refresh(one);
                }
                if let Some(screen) = self.stage.screens.get_mut(&one) {
                    screen.frozen = two == 0;
                }
                Ok(1)
            }
            0xED => Ok(self.stage.main),
            0xEE => {
                let handle = self.machine.memory.get(one as u32)?;
                if self.stage.screens.remove(&handle).is_none() {
                    return Ok(2);
                }
                for layer in self.stage.layers.values_mut() {
                    if matches!(layer.home, Some(Home::Own(id) | Home::Overlay(id)) if id == handle) {
                        layer.home = None;
                    }
                }
                self.set(one, 0)?;
                Ok(0)
            }
            // Bitmaps the graphics card holds, in the format of the display.
            0xDA => Ok(match Surface::new(one, two, 32) {
                Some(surface) => self.add_surface(surface),
                None => 0,
            }),
            0xDB | 0xDD | 0xDF | 0xE1 => {
                // Textures name their format first.
                let texture = matches!(id, 0xDF | 0xE1);
                if texture && !(4..=256).contains(&one) {
                    return Ok(0);
                }
                let name = self.text(if texture { two } else { one })?;
                let picture = self.files.picture(&name, 32)?;
                Ok(picture.map_or(0, |picture| self.add_surface(Surface::clone(&picture))))
            }
            0xDC | 0xE0 => {
                let texture = id == 0xE0;
                let (at, size) = if texture { (two, a[2]) } else { (one, two) };
                if at == 0 || texture && !(4..=256).contains(&one) {
                    return Ok(0);
                }
                let data = self.machine.memory.read(at as u32, size.max(0) as usize)?;
                let surface = Surface::load(data, 32)?;
                Ok(self.add_surface(surface))
            }
            0xE3 => Ok(match Surface::new(one, two, a[2] & 255) {
                Some(surface) => self.add_surface(surface),
                None => 0,
            }),
            0xE4 | 0xE5 => {
                let name = self.text(one)?;
                let depth = if id == 0xE4 { 32 } else { 8 };
                let picture = self.files.picture(&name, depth)?;
                Ok(match picture {
                    Some(picture) => self.add_surface(Surface::clone(&picture)),
                    None => 0,
                })
            }
            0xE6 | 0xE7 => {
                let data = self.machine.memory.read(one as u32, two.max(0) as usize)?;
                let surface = Surface::load(data, if id == 0xE6 { 32 } else { 8 })?;
                Ok(self.add_surface(surface))
            }
            0xE9 => Ok(match self.source(one) {
                Some(surface) => self.add_surface(surface),
                None => 0,
            }),
            0xEF => {
                let handle = self.machine.memory.get(one as u32)?;
                let done = self.drop_surface(handle);
                if done == 0 {
                    self.set(one, 0)?;
                }
                Ok(done)
            }
            0xF0 => Ok(self.size_of(one)[0]),
            0xF1 => Ok(self.size_of(one)[1]),
            // The colour of a pixel is left out from now on.
            0xF2 => Ok(self.bitmap(one).map_or(-1, |s| {
                // Opaque white is the number that means no colour.
                let pixel = s.bounds().holds(two, a[2]).then(|| s.sample(two, a[2]).colour).filter(|c| *c != [255; 4]);
                s.key = pixel.map(|[r, g, b, _]| [r, g, b]);
                s.version += 1;
                i32::from(s.key.is_none())
            })),
            0x143 => Ok(self.source(one).map_or(-1, |s| {
                if !s.bounds().holds(two, a[2]) {
                    return -1;
                }
                let sample = s.sample(two, a[2]);
                let [r, g, b, alpha] = sample.colour;
                if s.depth() == 8 { sample.byte.into() } else { i32::from_le_bytes([b, g, r, alpha]) }
            })),
            0xF3 => Ok(self.bitmap(one).map_or(-1, |s| {
                s.key = Some(bytes(&a, 1));
                s.version += 1;
                0
            })),
            0xF4 => Ok(self.bitmap(one).map_or(-1, |s| {
                s.key = None;
                s.version += 1;
                0
            })),
            0xF5 | 0xF6 => Ok(self.bitmap(one).map_or(0, |s| s.origin[id as usize - 0xF5])),
            0xF7 => Ok(self.bitmap(one).map_or(-1, |s| i32::from(!s.fill_plain(bytes(&a, 1), None)))),
            // `[pattern, to, from, step, x, y, by alpha]`: one step of a wipe.
            0xF8 => {
                let Some(from) = self.source(a[2]) else { return Ok(-1) };
                let target = if two == 0 { self.stage.main } else { two };
                let random = &mut self.system;
                let to = self.stage.bitmap(target);
                Ok(to.map_or(-1, |to| {
                    let step = crate::wipes::step(one as u32, to, &from, a[3], [a[4], a[5]], a[6] != 0, &mut || random.random());
                    to.version += 1;
                    step
                }))
            }
            0xF9 => {
                let size = self.size_of(two);
                if size != self.size_of(one) || size == [0; 2] {
                    return Ok(1);
                }
                let Some(screen) = self.stage.screens.get_mut(&one) else { return Ok(-1) };
                screen.back = two;
                Ok(0)
            }
            0xFA => {
                let Some(back) = self.stage.screens.get(&one).map(|s| s.back) else { return Ok(0) };
                let how = two & 255;
                if how != 1 {
                    self.stage.swap(one, back);
                }
                if how == 1 || how == 2 {
                    self.stage.swap_backgrounds(one, back);
                }
                Ok(1)
            }
            0xFB => self.begin_transition(&a),
            0xFC => {
                let finish = self.running.as_ref().is_some_and(|running| running.transition.finish);
                self.end_transition(one, finish);
                truth(self.stage.screens.contains_key(&one))
            }
            // The bitmap the screen was last drawn to.
            0xFE => {
                if self.stage.live(one) {
                    self.stage.refresh(one);
                }
                Ok(if self.stage.screens.contains_key(&one) { one } else { 0 })
            }
            // `[to, first, second, level, mode, …]`, or by a rule after them.
            0x18B | 0x18C => {
                let (Some(first), Some(second)) = (self.bitmap(two).cloned(), self.bitmap(a[2]).cloned()) else { return Ok(-1) };
                let rule = if id == 0x18C { self.bitmap(a[3]).cloned() } else { None };
                if id == 0x18C && rule.is_none() {
                    return Ok(-1);
                }
                let (level, soft) = if id == 0x18C { (a[4], a[5]) } else { (a[3], 0) };
                let Some(to) = self.bitmap(one) else { return Ok(-1) };
                Ok(to.mix(&first, &second, rule.as_ref(), level & 255, soft))
            }
            // Changes the set a layer belongs to; answers the old one.
            0x11B5 => Ok(self.layer(one).map_or(0, |layer| std::mem::replace(&mut layer.tag, two))),
            0xFD => truth(self.running.as_ref().is_some_and(|running| running.screen == one)),
            0x13A => truth(self.bitmap(one).is_some_and(|s| s.alpha)),
            0x13B => {
                if self.bitmap(one).is_none() {
                    return Ok(-2);
                }
                let depth = self.bitmap(one).map_or(32, |s| s.depth()) as u8;
                let name = self.text(two)?;
                let Some(picture) = self.files.picture(&name, depth)? else { return Ok(2) };
                Ok(self.bitmap(one).map_or(-2, |to| {
                    to.draw(&picture, Place { at: [a[2], a[3]], ..Place::default() }, mode(0, 255))
                }))
            }
            0x13D => {
                let area = Some(Rect::new(two, a[2], a[3], a[4]));
                truth(self.bitmap(one).is_some_and(|s| s.fill_plain(bytes(&a, 5), area)))
            }
            0x13E => truth(self.bitmap(one).is_some_and(|s| s.fill(two, rect(&a, 2)))),
            0x13F => truth(self.bitmap(one).is_some_and(|s| s.fill_rgb(bytes(&a, 1), rect(&a, 4)))),
            0x140 => Ok(self.bitmap(one).map_or(-1, |s| i32::from(!s.fill_alpha(two as u8, rect(&a, 2))))),
            0x141 => Ok(self.bitmap(one).map_or(1, |s| if s.fill_alpha(two as u8, None) { 0 } else { 2 })),
            0x142 => {
                let area = Some(Rect::new(two, a[2], two + 1, a[2] + 1));
                truth(self.bitmap(one).is_some_and(|s| s.fill(a[3], area)))
            }
            0x139 => self.save_bitmap(one, two, a[3]),
            0x138 => Ok(self.stage.surfaces.get_mut(&one).map_or(-1, |s| s.convert(two & 255))),
            0x13C => {
                let Some(depth) = self.bitmap(one).map(|s| s.depth()) else { return Ok(-2) };
                if two == 0 || a[2] <= 0 {
                    return Ok(2);
                }
                let data = self.machine.memory.read(two as u32, a[2] as usize)?;
                let Ok(picture) = Surface::load(data, depth) else { return Ok(3) };
                let Some(to) = self.bitmap(one) else { return Ok(-2) };
                if a[5] & 255 != 0
                    && let crate::surface::Pixels::Plane { palette: own, .. } = &picture.pixels
                    && let Some(palette) = to.palette_mut()
                {
                    palette.clone_from(own);
                }
                Ok(to.draw(&picture, Place { at: [a[3], a[4]], ..Place::default() }, mode(0, 255)))
            }
            0x144 => {
                let colour = bytes(&a, 1);
                Ok(self.bitmap(one).map_or(-1, |s| match &s.pixels {
                    crate::surface::Pixels::Plane { palette, .. } => {
                        palette.iter().position(|c| c[..3] == colour).map_or(-1, |n| n as i32)
                    }
                    _ => -1,
                }))
            }
            0x145 => {
                let from = self.bitmap(two).and_then(|s| match &s.pixels {
                    crate::surface::Pixels::Plane { palette, .. } => Some(palette.clone()),
                    _ => None,
                });
                truth(from.is_some_and(|from| {
                    self.bitmap(one).and_then(|s| s.palette_mut()).map(|palette| *palette = from).is_some()
                }))
            }
            0x146 | 0x147 => {
                let all = id == 0x147;
                let [r, g, b] = bytes(&a, if all { 1 } else { 2 });
                truth(self.bitmap(one).and_then(|s| s.palette_mut()).is_some_and(|palette| {
                    if all {
                        palette.fill([r, g, b, 0]);
                    } else {
                        palette[(two & 255) as usize] = [r, g, b, 0];
                    }
                    true
                }))
            }
            0x148 => Ok(self.blit(one, two, |_| placed(&a, 2), mode(0, 255))),
            0x149 => Ok(self.blit(one, two, |whole| sized(&a, 2, whole), mode(0, 255))),
            0x14A | 0x14B | 0x14E | 0x14F | 0x152 | 0x153 => {
                let flip = match a[2] & 255 {
                    0 => [true, false],
                    1 => [false, true],
                    _ => [true, true],
                };
                let kernel = match id {
                    0x14A | 0x14B => mode(0, 255),
                    0x14E | 0x14F => mode(2, 255),
                    _ => Kernel::PlaneToAlpha,
                };
                Ok(self.blit(one, two, |whole| {
                    let place = if id & 1 == 0 { placed(&a, 3) } else { sized(&a, 3, whole) };
                    Place { flip, ..place }
                }, kernel))
            }
            0x14C | 0x14D | 0x150 | 0x151 | 0x154..=0x157 => {
                let kernel = match id {
                    0x14C | 0x14D => mode(2, 255),
                    0x150 | 0x151 => Kernel::PlaneToAlpha,
                    0x154 | 0x155 => Kernel::Rgb,
                    _ => Kernel::Alpha,
                };
                Ok(self.blit(one, two, |whole| if id & 1 == 0 { placed(&a, 2) } else { sized(&a, 2, whole) }, kernel))
            }
            0x158 => Ok(self.blit(one, two, |_| placed(&a, 2), mode(0, 255))),
            0x159 => Ok(self.blit(one, two, |whole| sized(&a, 2, whole), mode(0, 255))),
            0x15A => truth(self.bitmap(one).is_some_and(|s| s.brightness(i32::from(two as i16), rect(&a, 2)))),
            0x15B => Ok(self.bitmap(one).map_or(-1, |s| i32::from(!s.blend_colour(bytes(&a, 1), a[4] as u8, rect(&a, 5))))),
            0x15C | 0x15D => Ok(self.bitmap(one).map_or(-1, |s| i32::from(!s.shift(bytes(&a, 1), id == 0x15D, rect(&a, 4))))),
            0x15E => {
                let [r, g, b, _] = crate::surface::rgba(two);
                Ok(self.bitmap(one).map_or(-1, |s| s.glaze([r, g, b], a[2] as u8, a[3] != 0, rect(&a, 4))))
            }
            // `[kind, to, plane, opacity, r, g, b, [x, y, [rectangle]]]`.
            0x15F => {
                let kernel = match one & 255 {
                    kind @ 0..=2 => Kernel::Stencil { kind: kind as u8, colour: bytes(&a, 4), opacity: a[3] as u8 },
                    _ => return Ok(0),
                };
                if a[3] & 255 == 0 {
                    return Ok(0);
                }
                Ok(self.blit(two, a[2], |_| placed(&a, 7), kernel))
            }
            0x16C | 0x16D => {
                let (Some(source), plane) = (self.source(two), self.source(a[2])) else { return Ok(-1) };
                if id == 0x16D && plane.is_none() {
                    return Ok(2);
                }
                let (opacity, place) = (a[3] as u8, placed(&a, 6));
                Ok(self.bitmap(one).map_or(-1, |to| {
                    if a[4] == 256 && id == 0x16C {
                        // Without the step even a plane counts for nothing.
                        return to.dissolve(&source, None, opacity, 256, a[5], place);
                    }
                    to.dissolve(&source, plane.as_ref(), opacity, a[4], a[5], place)
                }))
            }
            0x16E | 0x16F => {
                let Some(source) = self.source(two) else { return Ok(-1) };
                let place = placed(&a, 4);
                Ok(self.bitmap(one).map_or(-1, |to| to.smear(&source, a[2] as u8, a[3] as u8, id == 0x16F, place)))
            }
            0x170 => {
                let Some(source) = self.source(two) else { return Ok(-1) };
                let place = sized(&a, 2, self.size_of(one));
                let from = place.from.unwrap_or(source.bounds()).cut(source.bounds());
                let ([w, h], own) = (place.size.unwrap_or_default(), [from.width(), from.height()]);
                // It smooths unless the picture stays or shrinks to a half.
                if [w, h] == own || own[0] <= 1 || own[1] <= 1 || w <= own[0] >> 1 || h <= own[1] >> 1 || source.depth() == 8 {
                    return Ok(self.blit(one, two, |_| place, mode(0, 255)));
                }
                let step = [((own[0] - 1) as i64) << 16, ((own[1] - 1) as i64) << 16];
                let map = Mapping {
                    origin: [
                        (i64::from(from.left) << 16) + 0x8000 - i64::from(place.at[0]) * step[0] / i64::from(w),
                        (i64::from(from.top) << 16) + 0x8000 - i64::from(place.at[1]) * step[1] / i64::from(h),
                    ],
                    right: [step[0] / i64::from(w), 0],
                    down: [0, step[1] / i64::from(h)],
                };
                let area = Rect::new(place.at[0], place.at[1], place.at[0] + w, place.at[1] + h);
                Ok(self.warp(one, two, Some(from), Some(area), Some(map), true, mode(0, 255)))
            }
            0x171 | 0x172 => {
                let Some(source) = self.source(two) else { return Ok(-1) };
                let corners = std::array::from_fn(|n| [a[2 + n * 2], a[3 + n * 2]]);
                let part = rect(&a, 10).unwrap_or(source.bounds());
                let clip = rect(&a, 10).and_then(|_| rect(&a, 14));
                let (area, map) = crate::surface::quad(corners, part);
                let area = clip.map_or(area, |clip| area.cut(clip));
                Ok(self.bitmap(one).map_or(-1, |to| to.warp(&source, part, area, map, id == 0x172, mode(0, 255))))
            }
            0x17D => self.begin_wipe(&a),
            0x17E | 0x17F => {
                if id == 0x17E {
                    self.finish_wipe(one);
                }
                self.wipes.remove(&one);
                Ok(0)
            }
            0x180 => truth(self.wipes.contains_key(&one)),
            // By three corners, or by a matrix of 16.16 numbers.
            0x183 | 0x184 => {
                let Some(source) = self.source(two) else { return Ok(-1) };
                if source.depth() != 32 || self.bitmap(one).is_none_or(|to| to.depth() != 32) {
                    return Ok(2);
                }
                let part = rect(&a, 14);
                let from = part.unwrap_or(source.bounds());
                if from.empty() || from != from.cut(source.bounds()) {
                    return Ok(3);
                }
                let m: [f64; 6] = std::array::from_fn(|n| f64::from(a[2 + n]));
                let points = if id == 0x183 {
                    [[m[0], m[1]], [m[2], m[3]], [m[4], m[5]]]
                } else {
                    let m = m.map(|n| n / 65536.0);
                    let put = |x: f64, y: f64| [x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5]];
                    let [w, h] = [from.width(), from.height()].map(f64::from);
                    [put(-0.5, -0.5), put(w - 0.5, -0.5), put(-0.5, h - 0.5)]
                };
                let clip = part.and_then(|_| rect(&a, 18));
                let kernel = Kernel::Mode { mode: a[8] as u8, opacity: a[10] as u8, hold_alpha: a[11] != 0 };
                let Some(to) = self.bitmap(one) else { return Ok(-1) };
                let area = Mapping::affine_area(points).cut(clip.unwrap_or(to.bounds()));
                if a[12] != 0 {
                    to.fill(a[13], Some(clip.unwrap_or(to.bounds())));
                }
                if area.cut(to.bounds()).empty() {
                    return Ok(3);
                }
                let Some(map) = Mapping::affine(points, from) else { return Ok(3) };
                Ok(to.warp(&source, from, area, |x, y| Some(map.at(x, y)), a[9] & 15 != 0, kernel))
            }
            0x160 | 0x161 => {
                let kernel = mode(0, a[2] as u8);
                Ok(self.blit(one, two, |whole| if id == 0x160 { placed(&a, 3) } else { sized(&a, 3, whole) }, kernel))
            }
            0x162 | 0x163 => {
                let kernel = Kernel::Factors(bytes(&a, 2), bytes(&a, 5));
                Ok(self.blit(one, two, |whole| if id == 0x162 { placed(&a, 8) } else { sized(&a, 8, whole) }, kernel))
            }
            0x164 | 0x165 => {
                let kernel = match one & 255 {
                    0 => Kernel::Mean,
                    1 => Kernel::Add,
                    2 => Kernel::Subtract,
                    _ => return Ok(-1),
                };
                Ok(self.blit(two, a[2], |whole| if id == 0x164 { placed(&a, 3) } else { sized(&a, 3, whole) }, kernel))
            }
            0x166 | 0x167 => {
                let kernel = Kernel::Fade { subtract: id == 0x167, opacity: a[2] as u8 };
                Ok(self.blit(one, two, |_| placed(&a, 3), kernel))
            }
            0x168 | 0x169 => {
                let opacity = a[3] as u8;
                let kernel = match one & 255 {
                    0 => mode(2, opacity),
                    1 | 2 => Kernel::Masked { subtract: one & 255 == 2, opacity },
                    _ => return Ok(-1),
                };
                Ok(self.blit(two, a[2], |whole| if id == 0x168 { placed(&a, 4) } else { sized(&a, 4, whole) }, kernel))
            }
            0x16A | 0x16B => {
                let kernel = mode(3, a[2] as u8);
                Ok(self.blit(one, two, |whole| if id == 0x16A { placed(&a, 3) } else { sized(&a, 3, whole) }, kernel))
            }
            0x173 | 0x174 => {
                let Some(source) = self.source(two) else { return Ok(-1) };
                let at = if id == 0x173 { 7 } else { 8 };
                let part = rect(&a, at);
                let from = part.unwrap_or(source.bounds());
                let [w, h] = [from.width(), from.height()];
                let pivot = match a[2] {
                    0 => [0, 0],
                    1 => [w, 0],
                    2 => [0, h],
                    3 => [w, h],
                    _ => [w >> 1, h >> 1],
                };
                let pivot = [f64::from(pivot[0] + from.left), f64::from(pivot[1] + from.top)];
                let to = [f64::from(a[3]), f64::from(a[4])];
                let map = Mapping::turned(to, pivot, a[5], f64::from(a[6]) / 65536.0);
                let clip = part.and_then(|_| rect(&a, at + 4));
                Ok(self.warp(one, two, part, clip, map, false, mode(0, 255)))
            }
            0x175 => Ok(self.bitmap(one).map_or(-1, |s| s.grey(rect(&a, 1)))),
            0x176 => Ok(self.bitmap(one).map_or(-1, |s| {
                s.slope([a[1], a[2], a[3]], [a[4], a[5], a[6]], rect(&a, 7))
            })),
            0x177 => Ok(self.bitmap(one).map_or(-1, |s| s.invert(two as u8, rect(&a, 2)))),
            0x178 => Ok(self.bitmap(one).map_or(-1, |s| s.soften(rect(&a, 2)))),
            0x179 => Ok(self.bitmap(one).map_or(-1, |s| s.mosaic(two, a[2], rect(&a, 3)))),
            0x17A => Ok(self.bitmap(one).map_or(-1, |s| {
                s.ramp(two != 0, bytes(&a, 2), bytes(&a, 5), rect(&a, 8))
            })),
            0x17B => truth(self.bitmap(one).is_some_and(|s| s.coverage(two, rect(&a, 2)))),
            0x17C => truth(self.bitmap(one).is_some_and(|s| s.coverage_line(two, a[2], rect(&a, 3)))),
            0x181 => {
                let kernel = Kernel::Mode { mode: a[2] as u8, opacity: a[3] as u8, hold_alpha: a[4] != 0 };
                Ok(self.blit(one, two, |_| placed(&a, 5), kernel))
            }
            0x182 => {
                let kernel = Kernel::Mode { mode: a[2] as u8, opacity: a[4] as u8, hold_alpha: a[5] != 0 };
                Ok(self.blit(one, two, |whole| sized(&a, 6, whole), kernel))
            }
            0x185 => Ok(self.bitmap(one).map_or(-1, |s| s.blur([two, a[2]], a[3] != 0, rect(&a, 4)))),
            0x186 | 0x187 => Ok(self.bitmap(one).map_or(-1, |s| i32::from(!s.mirror(id == 0x187, rect(&a, 1))))),
            0x188 => truth(self.bitmap(one).is_some_and(|s| s.premultiply(two != 0))),
            0x189 | 0x18A => {
                let [r, g, b, _] = crate::surface::rgba(two);
                truth(self.bitmap(one).is_some_and(|s| if id == 0x189 { s.back_with([r, g, b]) } else { s.cut_out([r, g, b]) }))
            }
            0x18D => {
                let part = rect(&a, 1);
                let at = if part.is_some() { [a[5], a[6]] } else { [0; 2] };
                let tag = self.stage.layer_tag;
                let made = self.bitmap(one).and_then(|s| Layer::picture(one, s, part, at, tag));
                Ok(made.map_or(0, |layer| self.add_layer(layer)))
            }
            0x18E => {
                let Some(layer) = self.stage.layers.get(&one) else { return Ok(0) };
                if !matches!(layer.body, Body::Picture(_)) {
                    return Ok(0);
                }
                let copy = Layer { home: None, tag: self.stage.layer_tag, ..layer.clone() };
                Ok(self.add_layer(copy))
            }
            0x18F => {
                let layer = Layer::solid([one, two], a[2], [a[3], a[4]], self.stage.layer_tag);
                Ok(self.add_layer(layer))
            }
            0x190 => {
                for id in self.stage.layers.keys().copied().collect::<Vec<_>>() {
                    self.drop_layer(id);
                }
                Ok(0)
            }
            0x191 => Ok(std::mem::replace(&mut self.stage.layer_tag, one)),
            0x192 => {
                let others = two & 255 != 0;
                let list = &self.stage.layers;
                let gone: Vec<i32> =
                    list.iter().filter(|(_, l)| (l.tag == one) != others).map(|(id, _)| *id).collect();
                for id in gone {
                    self.drop_layer(id);
                }
                Ok(0)
            }
            0x193 => {
                let handle = self.machine.memory.get(one as u32)?;
                let done = self.drop_layer(handle);
                if done == 0 {
                    self.set(one, 0)?;
                }
                Ok(done)
            }
            0x194 | 0x195 => {
                // The list -1 is the overlay that views share.
                let entry = Entry { layer: two, priority: a[2] as u32, group: a[3] };
                let home = if a[4] & 255 != 0 { Home::Overlay(one) } else { Home::Own(one) };
                Ok(self.stage.add(home, entry, id == 0x195))
            }
            0x196 => truth(self.stage.detach(two)),
            0x197 => {
                let invert = a[2] & 255 != 0;
                self.stage.drop_layers(one, |entry, _| (entry.priority == two as u32) != invert);
                Ok(0)
            }
            0x198 => {
                let (group, tag, invert) = (two, a[2], a[3] & 255 != 0);
                self.stage.drop_layers(one, |entry, own| {
                    (group == -1 || (entry.group == group) != invert) && (tag == -1 || (own == tag) != invert)
                });
                Ok(0)
            }
            0x199 | 0x19A => {
                let mut done = false;
                for home in [Home::Own(one), Home::Overlay(one)] {
                    done |= self
                        .stage
                        .list_mut(home)
                        .is_some_and(|list| reorder(list, two, a[2] as u32, a[3] != 0, id == 0x19A));
                }
                truth(done)
            }
            0x19B => {
                self.stage.drop_layers(one, |_, _| true);
                Ok(0)
            }
            0x19C => {
                let (visible, priority) = (two != 0, a[2]);
                let (group, tag, invert) = match given(a[3]) {
                    None => (-1, -1, false),
                    Some(group) => (group, a[4], a[5] & 255 != 0),
                };
                for home in [Home::Own(one), Home::Overlay(one)] {
                    for entry in self.stage.list(home).cloned().unwrap_or_default() {
                        let Some(layer) = self.stage.layers.get_mut(&entry.layer) else { continue };
                        let fits = |all: bool, same: bool| all || same != invert;
                        if fits(priority == -1, entry.priority == priority as u32)
                            && fits(group == -1, entry.group == group)
                            && fits(tag == -1, layer.tag == tag)
                        {
                            layer.visible = visible;
                        }
                    }
                }
                Ok(0)
            }
            0x19D => {
                let half = self.size_of(two).map(|n| n >> 1);
                let Some(view) = self.view(one) else { return Ok(0) };
                if two != 0 {
                    view.pivot = half;
                }
                (view.background, view.offset, view.bend) = (two, [a[2], a[3]], None);
                Ok(1)
            }
            0x19E => {
                let Some(view) = self.view(one) else { return Ok(0) };
                if a[2] & 255 < 2 {
                    (view.background, view.bend) = (0, None);
                }
                view.colour = two;
                Ok(1)
            }
            0x19F => {
                let Some(view) = self.view(one) else { return Ok(-1) };
                view.offset = [two, a[2]];
                Ok(0)
            }
            0x1A0 => {
                let Some(id) = self.view(one).map(|view| view.background) else { return Ok(-1) };
                let screen = self.size_of(one);
                let whole = self.size_of(id);
                if whole == [0; 2] {
                    return Ok(0);
                }
                let from = rect(&a, 5).unwrap_or(Rect::new(0, 0, whole[0], whole[1]));
                let size = [if a[3] > 0 { a[3] } else { screen[0] }, if a[4] > 0 { a[4] } else { screen[1] }];
                let plain = (a[3], a[4]) == (0, 0)
                    || ([two, a[2]], size, from) == ([0; 2], screen, Rect::new(0, 0, whole[0], whole[1]));
                if let Some(view) = self.view(one) {
                    view.bend = (!plain).then_some(Bend::Part { at: [two, a[2]], size, from });
                }
                Ok(1)
            }
            0x1A1 => {
                let Some(id) = self.view(one).map(|view| view.background) else { return Ok(-1) };
                let [w, h] = self.size_of(id);
                if let Some(view) = self.view(one) {
                    view.pivot = match two {
                        0 => [0, 0],
                        1 => [w, 0],
                        2 => [0, h],
                        3 => [w, h],
                        4 => [w >> 1, h >> 1],
                        _ => [a[2], a[3]],
                    };
                }
                Ok(1)
            }
            0x1A2 => {
                let Some(view) = self.view(one) else { return Ok(-1) };
                let zoom = f64::from(f32::from_bits(a[4] as u32));
                let plain = a[3] & 0x1ff == 0 && zoom == 1.0 && two == 0 && a[2] == 0;
                view.bend = (!plain && zoom > 0.0).then_some(Bend::Turn { at: [two, a[2]], angle: a[3], zoom });
                Ok(1)
            }
            0x1A3 => {
                let Some(view) = self.view(one) else { return Ok(0) };
                let view = view.clone();
                for (at, value) in a[1..].iter().zip([view.background, view.offset[0], view.offset[1]]) {
                    self.set(*at, value)?;
                }
                Ok(1)
            }
            0x1A4 => Ok(if self.view(one).is_some() { 0 } else { -1 }),
            0x1A5 => truth(self.view(one).is_some()),
            0x1A6 => {
                if two == 0 && self.stage.screens.get(&one).is_some_and(|s| !s.frozen) {
                    self.stage.refresh(one);
                }
                let Some(screen) = self.stage.screens.get_mut(&one) else { return Ok(0) };
                let before = std::mem::replace(&mut screen.frozen, two == 0);
                truth(!before)
            }
            0x1A7 => {
                self.stage.refresh(one);
                Ok(if self.view(one).is_some() { 0 } else { -1 })
            }
            0x1A8 => {
                if self.bitmap(two).is_none() {
                    return Ok(-2);
                }
                let pick = match a[2] & 255 {
                    0 => Pick::All,
                    1 => Pick::Tag(a[3]),
                    _ => Pick::NotTag(a[3]),
                };
                let Some(mut to) = self.bitmap(two).cloned() else { return Ok(-2) };
                let done = self.stage.compose(one, &mut to, pick, a[4] != 0);
                if let Some(slot) = self.bitmap(two) {
                    *slot = to;
                }
                Ok(done)
            }
            0x1A9 => {
                let Some(view) = self.view(one) else { return Ok(-1) };
                (view.hide_own, view.hide_overlay) = (two != 0, a[2] != 0);
                Ok(0)
            }
            0x1AA => {
                let Some(view) = self.view(one) else { return Ok(-1) };
                view.no_background = two != 0;
                Ok(0)
            }
            // Strips or whole pictures: how the CPU of the time drew.
            0x1AB => Ok(0),
            0x1AC => {
                if let Some(layer) = self.layer(one) {
                    layer.visible = two != 0;
                }
                Ok(0)
            }
            0x1AD => Ok(self.layer(one).filter(|l| l.home.is_some()).map_or(0, |layer| match layer.body {
                Body::Picture(_) => 1,
                Body::Solid { .. } => 2,
            })),
            0x1AE | 0x1AF => truth(self.layer(one).is_some()),
            0x1B0 => Ok(self.layer(one).map_or(-2, |layer| {
                layer.mode = two as u8;
                0
            })),
            0x1B1 => Ok(self.layer(one).map_or(-2, |layer| {
                layer.opacity = two as u8;
                0
            })),
            0x1B2 | 0x1B3 => truth(self.layer(one).is_some_and(|layer| {
                let from = if id == 0x1B3 { layer.at } else { [0; 2] };
                layer.at = [from[0] + two, from[1] + a[2]];
                true
            })),
            0x1B4 => {
                let surfaces = &self.stage.surfaces;
                truth(self.stage.layers.get(&one).is_some_and(|layer| {
                    layer.visible && layer.hit(two, a[2], a[3] & 255 != 0, surfaces)
                }))
            }
            0x1B5 => {
                let bounds = |id: i32| self.stage.layers.get(&id).map(Layer::bounds);
                truth(bounds(one).zip(bounds(two)).is_some_and(|(x, y)| !x.cut(y).empty()))
            }
            0x1B6 => {
                let Some(b) = self.layer(one).map(|layer| layer.bounds()) else { return Ok(0) };
                for (at, value) in a[1..].iter().zip([b.left, b.top, b.right, b.bottom]) {
                    self.set(*at, value)?;
                }
                Ok(1)
            }
            0x1B7 => {
                let Some(layer) = self.stage.layers.get(&two).cloned() else { return Ok(-2) };
                let Some(mut to) = self.bitmap(one).cloned() else { return Ok(-1) };
                layer.paint(&mut to, &self.stage.surfaces);
                if let Some(slot) = self.bitmap(one) {
                    *slot = to;
                }
                Ok(0)
            }
            0x1B8..=0x1BC => self.begin_motion(&a, id),
            0x1BD | 0x1BE | 0x1BF => truth(self.layer(one).is_some_and(|layer| {
                match &mut layer.body {
                    Body::Picture(p) => p.size = [two, a[2]],
                    Body::Solid { size, .. } => *size = [two, a[2]],
                }
                if id == 0x1BE {
                    layer.at = [a[3], a[4]];
                }
                true
            })),
            0x1C0 | 0x1C1 => Ok(self.layer(one).map_or(-1, |layer| {
                let Body::Picture(p) = &mut layer.body else { return -1 };
                if id == 0x1C0 {
                    p.part = Rect::new(two, a[2], a[3], a[4]);
                    p.pivot = [p.part.width() >> 1, p.part.height() >> 1];
                    p.shift = [0; 2];
                } else {
                    p.part = p.part.moved(two - p.shift[0], a[2] - p.shift[1]);
                    p.shift = [two, a[2]];
                }
                0
            })),
            0x1C2 => truth(self.layer(one).is_some_and(|layer| {
                let Body::Picture(p) = &mut layer.body else { return false };
                p.smooth = two & 255 != 0;
                true
            })),
            0x1C3 => truth(self.layer(one).is_some_and(|layer| {
                let Body::Picture(p) = &mut layer.body else { return false };
                let [w, h] = [p.part.width(), p.part.height()];
                p.pivot = match two {
                    0 => [0, 0],
                    1 => [w, 0],
                    2 => [0, h],
                    3 => [w, h],
                    4 => [w >> 1, h >> 1],
                    _ => [a[2], a[3]],
                };
                true
            })),
            0x1C4 => {
                let zoom = float_prefix(&self.text(a[2])?);
                truth(self.layer(one).is_some_and(|layer| {
                    let Body::Picture(p) = &mut layer.body else { return false };
                    (p.angle, p.zoom) = (two, zoom);
                    true
                }))
            }
            // Room for turned pictures: made when it is needed.
            0x1C5 => {
                let zoom = if two == 0 { 1.0 } else { float_prefix(&self.text(two)?) };
                Ok(match self.layer(one).map(|layer| &layer.body) {
                    Some(Body::Picture(_)) => if zoom == 0.0 { 2 } else { 0 },
                    _ => -2,
                })
            }
            0x1C6 => truth(matches!(self.layer(one).map(|layer| &layer.body), Some(Body::Picture(_)))),
            // Redraws what changed in the source; scenes always do.
            0x1C8 => truth(self.stage.layers.get(&one).is_some_and(|layer| {
                layer.home.is_some() && matches!(&layer.body, Body::Picture(p) if self.stage.surfaces.contains_key(&p.source))
            })),
            0x1CB => truth(self.layer(one).is_some_and(|layer| {
                let Body::Solid { size, .. } = &mut layer.body else { return false };
                *size = [two, a[2]];
                layer.at = [a[3], a[4]];
                true
            })),
            0x1C7 => {
                let Some(whole) = self.bitmap(two).map(|s| s.bounds()) else { return Ok(-2) };
                let part = if a[2] == -1 { None } else { Some(rect(&a, 2).unwrap_or(whole)) };
                let at = rect(&a, 2).map(|_| [a[6], a[7]]);
                Ok(self.layer(one).map_or(-1, |layer| {
                    let Body::Picture(p) = &mut layer.body else { return -1 };
                    p.source = two;
                    if let Some(part) = part {
                        p.part = part;
                        p.shift = [0; 2];
                        p.pivot = [part.width() >> 1, part.height() >> 1];
                        (p.size, p.angle, p.zoom) = ([0; 2], 0, 1.0);
                        if let (Some(at), true) = (at, a[2] != -1) {
                            layer.at = at;
                        }
                    }
                    0
                }))
            }
            0x1C9 => truth(self.layer(one).is_some_and(|layer| {
                let Body::Solid { colour, .. } = &mut layer.body else { return false };
                let [r, g, b, alpha] = crate::surface::rgba(two);
                (*colour, layer.opacity) = ([r, g, b], alpha);
                true
            })),
            0x1CA => truth(self.layer(one).is_some_and(|layer| {
                let Body::Solid { size, .. } = &mut layer.body else { return false };
                *size = [two, a[2]];
                true
            })),
            _ => Err(unhandled(id)),
        }
    }
}
