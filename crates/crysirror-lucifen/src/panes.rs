// SPDX-License-Identifier: MPL-2.0
//! What the window itself shows: screens at places, one over another.
use crate::{
    layers::{Entry, Stage, insert, reorder},
    motion::{Motion, Track, waypoints},
    player::{Answer, Args, Player, given, unhandled},
    shapes::{PRIMITIVES, Shape},
    surface::{Rect, Surface, rgba},
    wipes,
};
use anyhow::Result;
use crysirror_core::service::HostServices;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// What a pane draws; the numbers scripts know them by are in `Pane::kind`.
#[derive(Clone, Debug)]
pub(crate) enum Form {
    Screen,
    /// A figure, with the pane's screen as its texture or plain.
    Shape { shape: Shape, textured: bool },
    /// A bitmap entering another one, or the window when there is none.
    Wipe { source: i32, effect: u32, step: i32, place: [i32; 2] },
    /// Device settings for the panes after it; those a script can make
    /// leave every setting alone.
    State,
}

#[derive(Clone, Debug)]
pub(crate) struct Pane {
    pub screen: i32,
    kind: i32,
    pub form: Form,
    /// Shown part of the screen; the whole of it when absent.
    part: Option<Rect>,
    /// Where the part starts, from its own corner.
    shift: [i32; 2],
    /// Drawn size; zeros keep the part's.
    size: [i32; 2],
    pub at: [i32; 2],
    pub visible: bool,
}

impl Pane {
    fn new(kind: i32, screen: i32, form: Form, at: [i32; 2]) -> Self {
        Self { screen, kind, form, part: None, shift: [0; 2], size: [0; 2], at, visible: true }
    }
    fn source(&self, whole: Rect) -> Rect {
        self.part.map_or(whole, |part| part.cut(whole))
    }
    fn extent(&self, whole: Rect) -> [i32; 2] {
        let part = self.source(whole);
        let own = [part.width(), part.height()];
        [0, 1].map(|n| if self.size[n] != 0 { self.size[n] } else { own[n] })
    }
    /// Lays the figure out again after a change of place or size.
    fn lay(&mut self, whole: Rect) {
        let extent = self.extent(whole);
        let (at, size) = (self.at, self.size);
        if let Form::Shape { shape, textured } = &mut self.form {
            if *textured {
                shape.base = Shape::corners(extent);
            } else if self.kind == 6 {
                let own = shape.base[3];
                let base = std::mem::replace(
                    &mut shape.base,
                    Shape::corners([0, 1].map(|n| if size[n] != 0 { size[n] } else { own[n] })),
                );
                shape.place(at);
                shape.base = base;
                return;
            }
            shape.place(at);
        }
    }
    pub fn fade(&mut self, alpha: i32) {
        if let Form::Shape { shape, .. } = &mut self.form {
            shape.fade(None, alpha);
        }
    }
    pub fn opacity(&self) -> Option<u8> {
        match &self.form {
            Form::Shape { shape, .. } => shape.colours.first().map(|c| c[3]),
            _ => None,
        }
    }
    pub fn bounds(&self, whole: Rect) -> Rect {
        let [x, y] = self.at;
        match &self.form {
            Form::Shape { shape, textured: false } if self.kind != 6 => shape.bounds(self.at),
            Form::Shape { shape, textured: false } => {
                let [w, h] = [0, 1].map(|n| if self.size[n] != 0 { self.size[n] } else { shape.base[3][n] });
                Rect::new(x, y, x + w, y + h)
            }
            _ => {
                let [w, h] = self.extent(whole);
                Rect::new(x, y, x + w, y + h)
            }
        }
    }
    /// Adds the layers of its screen; a pane smaller than the window cuts them.
    pub fn put(&self, whole: Rect, window: Rect, layers: Vec<Json>, out: &mut Vec<Json>) {
        let part = self.source(whole).moved(self.shift[0], self.shift[1]).cut(whole);
        if part == whole && part == window && self.at == [0; 2] {
            out.extend(layers);
            return;
        }
        if part.empty() {
            return;
        }
        let size = [part.width(), part.height()];
        out.push(json!({
            "rect": [self.at[0], self.at[1], size[0], size[1]], "clip": [0, 0, size[0], size[1]],
            "paint": {"kind": "group"},
        }));
        // Numbers of layers follow their order.
        let parent = out.len();
        for mut layer in layers {
            for (n, by) in [part.left, part.top].into_iter().enumerate() {
                if let Some(at) = layer["rect"].get(n).and_then(Json::as_f64) {
                    layer["rect"][n] = json!(at - f64::from(by));
                }
            }
            layer["parent"] = json!(parent);
            out.push(layer);
        }
    }
}

#[derive(Default)]
pub(crate) struct Panes {
    pub all: BTreeMap<i32, Pane>,
    /// Ascending; the highest is furthest back.
    order: Vec<Entry>,
}

impl Panes {
    /// Visible panes from the back to the front.
    pub fn shown(&self) -> Vec<(i32, Pane)> {
        let panes = self.order.iter().rev().filter_map(|entry| Some((entry.layer, self.all.get(&entry.layer)?)));
        panes.filter(|(_, pane)| pane.visible).map(|(id, pane)| (id, pane.clone())).collect()
    }
}

impl Stage {
    pub fn move_pane(&mut self, id: i32, at: [i32; 2]) {
        let Some(mut pane) = self.panes.all.get(&id).cloned() else { return };
        pane.at = at;
        let whole = self.bitmap(pane.screen).map_or(Rect::new(0, 0, 0, 0), |s| s.bounds());
        pane.lay(whole);
        self.panes.all.insert(id, pane);
    }
}

impl Player {
    /// Adds what a pane shows to the scene.
    pub fn pane_scene(&mut self, h: &mut dyn HostServices, id: i32, pane: &Pane, scene: &mut Vec<Json>) -> Result<()> {
        let canvas = self.config.canvas.map(|n| n as i32);
        let window = Rect::new(0, 0, canvas[0], canvas[1]);
        match &pane.form {
            Form::State => {}
            Form::Screen if pane.size == [0; 2] => {
                let layers = self.screen_layers(h, pane.screen)?;
                let Some(whole) = self.stage.bitmap(pane.screen).map(|s| s.bounds()) else { return Ok(()) };
                pane.put(whole, window, layers, scene);
            }
            Form::Screen | Form::Shape { textured: true, .. } => {
                if self.stage.live(pane.screen) {
                    self.stage.refresh(pane.screen);
                }
                let Some(surface) = self.stage.bitmap(pane.screen).cloned() else { return Ok(()) };
                let asset = self.composer.asset(h, self.client, pane.screen, &surface, true)?;
                let part = pane.source(surface.bounds()).moved(pane.shift[0], pane.shift[1]);
                let [w, height] = [surface.width as f32, surface.height as f32];
                let part = [part.left as f32 / w, part.top as f32 / height, part.right as f32 / w, part.bottom as f32 / height];
                let stretched;
                let shape = match &pane.form {
                    Form::Shape { shape, .. } => shape,
                    _ => {
                        let mut shape = Shape::new(5, Shape::corners(pane.extent(surface.bounds())), [255; 4]);
                        shape.place(pane.at);
                        stretched = shape;
                        &stretched
                    }
                };
                scene.extend(shape.layer(canvas, Some((&asset, part)))?);
            }
            Form::Shape { shape, .. } => scene.extend(shape.layer(canvas, None)?),
            Form::Wipe { source, effect, step, .. } if pane.screen == 0 => {
                let Some(mut from) = self.source(*source) else { return Ok(()) };
                let Some(mut to) = Surface::new(canvas[0], canvas[1], 32) else { return Ok(()) };
                // Alpha marks what the effect has drawn.
                from.fill_alpha(255, None);
                let random = &mut self.system;
                let done = if *effect == 53 && (1..256).contains(step) {
                    // Drawn over the window itself, a crossfade is an opacity.
                    let code = wipes::step(*effect, &mut to, &from, 256, pane.at, false, &mut || random.random());
                    to.fill_alpha((*step - 1) as u8, None);
                    code
                } else {
                    wipes::step(*effect, &mut to, &from, *step, pane.at, false, &mut || random.random())
                };
                anyhow::ensure!(done >= 0, "unknown pattern {effect} of a pane");
                self.versions += 1;
                to.version = self.versions;
                let asset = self.composer.asset(h, self.client, -1000 - id, &to, false)?;
                scene.push(json!({
                    "rect": [0, 0, canvas[0], canvas[1]], "paint": {"kind": "image", "asset": asset},
                }));
            }
            Form::Wipe { .. } => {
                let screen = Pane { form: Form::Screen, ..pane.clone() };
                self.pane_scene(h, id, &screen, scene)?;
            }
        }
        Ok(())
    }

    fn whole(&mut self, id: i32) -> Rect {
        self.stage.bitmap(id).map_or(Rect::new(0, 0, 0, 0), |s| s.bounds())
    }
    fn add_pane(&mut self, mut pane: Pane) -> Answer {
        let whole = self.whole(pane.screen);
        pane.lay(whole);
        let id = self.handle();
        self.stage.panes.all.insert(id, pane);
        Ok(id)
    }
    /// Draws the pattern of a pane into its bitmap.
    fn step_pane(&mut self, id: i32, to_step: i32) -> i32 {
        let Some(Pane { screen, form: Form::Wipe { source, effect, place, .. }, .. }) = self.stage.panes.all.get(&id).cloned() else {
            return -1;
        };
        if source == 0 {
            return 1;
        }
        if screen != 0 {
            let Some(from) = self.source(source) else { return 1 };
            let random = &mut self.system;
            let Some(to) = self.stage.bitmap(screen) else { return 1 };
            if let Some(key) = to.key {
                to.fill_plain(key, None);
            }
            let done = wipes::step(effect, to, &from, to_step, place, false, &mut || random.random());
            if done != 0 {
                return done + 1;
            }
        }
        if let Some(Form::Wipe { step, .. }) = self.stage.panes.all.get_mut(&id).map(|pane| &mut pane.form) {
            *step = to_step;
        }
        0
    }
    fn begin_pane_motion(&mut self, a: &Args, listed: bool) -> Answer {
        let points = if listed { self.listed_points(a[2], a[3])? } else {
            match waypoints(&self.text(a[2])?) {
                Some(points) => points,
                None => return Ok(0),
            }
        };
        let rest = &a[if listed { 4 } else { 3 }..];
        let (track, spline, ease, looped) = match given(rest[2]) {
            None => (Track::Place, false, 0.0, false),
            Some(mode) => {
                let ease = if rest[4] == 0 { 0.0 } else { crate::memory::float_prefix(&self.text(rest[4])?) };
                (if mode & 255 == 0 { Track::Fade } else { Track::Place }, rest[3] != 0, ease, rest[5] != 0)
            }
        };
        let mut motion = Motion::new(a[0], track, a[1], points, rest[0], rest[1] != 0);
        (motion.ease, motion.looped, motion.spline) = (ease, looped, spline);
        let handle = self.handle();
        Ok(self.motions.start(handle, motion, &mut self.stage))
    }

    /// Native functions 0xFF to 0x139.
    pub fn pane_call(&mut self, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        let truth = |v: bool| Ok(i32::from(v));
        match id {
            0xFF | 0x100 | 0x106 | 0x107 => {
                let (part, at) = match given(two) {
                    None => (None, [0; 2]),
                    Some(left) => (Some(Rect::new(left, a[2], a[3], a[4])), [a[5], a[6]]),
                };
                let kind = match id {
                    0xFF => 0,
                    0x100 => 4,
                    0x106 => 1,
                    _ => 5,
                };
                let form = if kind < 4 {
                    Form::Screen
                } else {
                    Form::Shape { shape: Shape::new(5, vec![[0; 2]; 4], [255; 4]), textured: true }
                };
                self.add_pane(Pane { part, ..Pane::new(kind, one, form, at) })
            }
            0x101 => {
                let data = self.machine.memory.read(one as u32, 12)?;
                let kind = usize::from(data[0]);
                let word = |n: usize| i32::from_le_bytes([data[n], data[n + 1], data[n + 2], data[n + 3]]);
                let (colour, count) = (word(4), word(8));
                let Some(&primitive) = PRIMITIVES.get(kind) else { return Ok(0) };
                let mut base = vec![];
                for n in 0..count.clamp(0, 65536) as u32 {
                    let at = one as u32 + 12 + n * 8;
                    base.push([self.machine.memory.get(at)?, self.machine.memory.get(at + 4)?]);
                }
                let shape = Shape::new(primitive, base, rgba(colour));
                self.add_pane(Pane::new(7, 0, Form::Shape { shape, textured: false }, [0; 2]))
            }
            0x102 => {
                let shape = Shape::new(5, Shape::corners([one, two]), rgba(a[2]));
                self.add_pane(Pane::new(6, 0, Form::Shape { shape, textured: false }, [a[3], a[4]]))
            }
            0x103 => {
                let base = vec![[one, two], [a[2], a[3]], [a[4], a[5]]];
                let shape = Shape::new(4, base, rgba(a[6]));
                self.add_pane(Pane::new(8, 0, Form::Shape { shape, textured: false }, [a[7], a[8]]))
            }
            0x104 | 0x105 => self.add_pane(Pane::new(if id == 0x104 { 9 } else { 10 }, 0, Form::State, [0; 2])),
            0x108 => {
                let missing = |player: &mut Self, id: i32| player.stage.bitmap(id).is_none();
                if missing(self, two) || one != 0 && missing(self, one) {
                    return Ok(0);
                }
                let (at, step) = given(a[3]).map_or(([0; 2], 0), |x| ([x, a[4]], a[5]));
                let form = Form::Wipe { source: two, effect: a[2] as u32, step, place: [0; 2] };
                let id = self.add_pane(Pane::new(2, one, form, at))?;
                if one != 0 && self.step_pane(id, step) != 0 {
                    self.stage.panes.all.remove(&id);
                    return Ok(0);
                }
                Ok(id)
            }
            0x109 => {
                let handle = self.machine.memory.get(one as u32)?;
                self.stage.panes.order.retain(|entry| entry.layer != handle);
                if self.stage.panes.all.remove(&handle).is_none() {
                    return Ok(1);
                }
                self.set(one, 0)?;
                Ok(0)
            }
            0x10A | 0x10B => {
                if !self.stage.panes.all.contains_key(&one) {
                    return Ok(1);
                }
                if self.stage.panes.order.iter().any(|entry| entry.layer == one) {
                    return Ok(2);
                }
                let (priority, group) = if two == -1 { (0, 0) } else { (two as u32, a[2] & 255) };
                insert(&mut self.stage.panes.order, Entry { layer: one, priority, group }, id == 0x10B);
                Ok(0)
            }
            0x10C => {
                self.stage.panes.order.retain(|entry| entry.layer != one);
                Ok(0)
            }
            0x10D => {
                self.stage.panes.order.retain(|entry| entry.priority != one as u32);
                Ok(0)
            }
            0x10E => {
                self.stage.panes.order.retain(|entry| entry.group != one & 255);
                Ok(0)
            }
            0x10F => truth(self.stage.panes.all.get_mut(&one).map(|pane| pane.visible = two & 1 != 0).is_some()),
            0x110 => truth(self.stage.panes.all.get(&one).is_some_and(|pane| pane.visible)),
            0x111 => {
                let (priority, group) = if two == 0xFFFF { (-1, -1) } else { (two, a[2]) };
                for entry in &self.stage.panes.order {
                    if (priority == -1 || entry.priority == priority as u32)
                        && (group == -1 || entry.group == group & 255)
                        && let Some(pane) = self.stage.panes.all.get_mut(&entry.layer)
                    {
                        pane.visible = one & 1 != 0;
                    }
                }
                Ok(0)
            }
            0x112 | 0x113 => {
                let keep = a[2] & 1 != 0;
                truth(reorder(&mut self.stage.panes.order, one, two as u32, keep, id == 0x113))
            }
            0x114 => Ok(match self.stage.panes.all.get_mut(&one) {
                Some(pane) => std::mem::replace(&mut pane.screen, two),
                None => -1,
            }),
            0x136 | 0x137 => self.begin_pane_motion(&a, id == 0x137),
            0x130 => Ok(self.step_pane(one, two)),
            0x115..=0x135 => self.change_pane(id, &a),
            _ => Err(unhandled(id)),
        }
    }
    fn change_pane(&mut self, id: u32, a: &Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        let Some(mut pane) = self.stage.panes.all.get(&one).cloned() else {
            return Ok(if id == 0x132 { -1 } else { 0 });
        };
        let whole = self.whole(pane.screen);
        match id {
            0x115 => {
                if !matches!(pane.kind, 0 | 1 | 2 | 4 | 5) || pane.screen == 0 {
                    return Ok(0);
                }
                pane.shift = [two, a[2]];
                if let Some(left) = given(a[3]) {
                    pane.part = Some(Rect::new(left, a[4], a[5], a[6]));
                    pane.lay(whole);
                }
            }
            0x116 | 0x119 => {
                let from = if id == 0x119 { pane.at } else { [0; 2] };
                pane.at = [from[0] + two, from[1] + a[2]];
                pane.lay(whole);
            }
            // Free figures take one number, their zoom.
            0x117 | 0x118 => {
                match &mut pane.form {
                    Form::Shape { shape, textured: false } if pane.kind != 6 => shape.zoom = two,
                    _ => pane.size = [two, a[2]],
                }
                if id == 0x118 {
                    pane.at = [a[3], a[4]];
                }
                pane.lay(whole);
            }
            0x11A => {
                let bounds = pane.bounds(whole);
                if pane.kind > 8 || !bounds.holds(two, a[2]) {
                    return Ok(0);
                }
                if a[3] & 255 == 0 || !matches!(pane.kind, 0 | 2 | 4) || pane.screen == 0 {
                    return Ok(1);
                }
                let (part, extent) = (pane.source(whole), pane.extent(whole));
                let at = [two - bounds.left, a[2] - bounds.top];
                let own = [part.width(), part.height()];
                let at = [0, 1].map(|n| if pane.size[n] != 0 { at[n] * own[n] / extent[n] } else { at[n] } + pane.shift[n]);
                let Some(surface) = self.stage.bitmap(pane.screen) else { return Ok(0) };
                return Ok(i32::from(surface.key.is_none_or(|key| {
                    surface.bounds().holds(at[0], at[1]) && surface.sample(at[0], at[1]).colour[..3] != key
                })));
            }
            0x11B => {
                let Some(other) = self.stage.panes.all.get(&two).cloned() else { return Ok(0) };
                if pane.kind > 8 || other.kind > 8 {
                    return Ok(0);
                }
                let second = other.bounds(self.whole(other.screen));
                return Ok(i32::from(!pane.bounds(whole).cut(second).empty()));
            }
            0x135 => {
                if pane.kind > 8 {
                    return Ok(0);
                }
                let mut bounds = pane.bounds(whole);
                if let Form::Wipe { source, .. } = pane.form
                    && pane.screen == 0
                {
                    let [w, h] = self.size_of(source);
                    bounds = Rect::new(pane.at[0], pane.at[1], pane.at[0] + w, pane.at[1] + h);
                }
                for (at, value) in a[1..].iter().zip([bounds.left, bounds.top, bounds.right, bounds.bottom]) {
                    if *at != 0 {
                        self.set(*at, value)?;
                    }
                }
                return Ok(1);
            }
            0x131..=0x134 => {
                let screen = &mut pane.screen;
                let Form::Wipe { source, effect, place, .. } = &mut pane.form else {
                    return Ok(if id == 0x132 { -1 } else { 0 });
                };
                match id {
                    0x131 => *effect = two as u32,
                    0x132 => {
                        if *source == 0 || two != 0 && self.stage.bitmap(two).is_none() {
                            return Ok(1);
                        }
                        *screen = two;
                        self.stage.panes.all.insert(one, pane);
                        return Ok(0);
                    }
                    0x133 => *place = [two, a[2]],
                    _ => *place = [place[0] + two, place[1] + a[2]],
                }
            }
            _ => {
                let (kind, at) = (pane.kind, pane.at);
                let Form::Shape { shape, textured } = &mut pane.form else { return Ok(0) };
                let alpha = |shape: &mut Shape, values: &[i32]| {
                    values.iter().enumerate().for_each(|(n, value)| shape.fade(Some(n), *value));
                };
                let tint = |shape: &mut Shape, values: &[i32]| {
                    values.iter().enumerate().for_each(|(n, value)| shape.tint(Some(n), *value));
                };
                let four = kind <= 6;
                match id {
                    0x11C => {
                        let base = shape.base.clone();
                        if kind == 6 {
                            let size = [0, 1].map(|n| if pane.size[n] != 0 { pane.size[n] } else { base[3][n] });
                            shape.base = Shape::corners(size);
                        }
                        shape.turn(at, two, a[2] as u8);
                        shape.base = base;
                    }
                    0x11D => shape.blend = (two & 1 != 0).then_some([a[2] as u8, a[3] as u8]),
                    0x11E => {
                        shape.blend = Some([5, if two & 255 != 0 { 2 } else { 6 }]);
                        shape.fade(None, a[2] & 255);
                        if *textured {
                            shape.alpha = [4, 2, 0];
                            // Below 255 it darkens, above it brightens.
                            let (op, level) = if a[3] < 255 { (10, 255 - a[3]) } else { (7, a[3] - 255) };
                            shape.colour = [op, 2, 1];
                            shape.tint(None, level | level << 8 | level << 16);
                        }
                    }
                    0x11F => shape.tint(None, two),
                    0x120 => shape.tint(Some(two as usize), a[2]),
                    0x121 if four => tint(shape, &a[1..5]),
                    0x122 if kind == 8 => tint(shape, &a[1..4]),
                    0x123 => shape.fade(None, two),
                    0x124 => shape.fade(Some(two as usize), a[2]),
                    0x125 if four => alpha(shape, &a[1..5]),
                    0x126 if kind == 8 => alpha(shape, &a[1..4]),
                    0x127 if *textured => shape.colour = [two as u8, a[2] as u8, a[3] as u8],
                    0x128 if *textured => shape.alpha = [two as u8, a[2] as u8, a[3] as u8],
                    0x129 if *textured => {
                        shape.points = a[1..9].chunks_exact(2).map(|p| [p[0] as f32, p[1] as f32]).collect();
                    }
                    0x12A | 0x12B if kind == 6 => {
                        shape.base = Shape::corners([two, a[2]]);
                        if id == 0x12B {
                            pane.at = [a[3], a[4]];
                        }
                        pane.lay(whole);
                    }
                    0x12C if kind == 7 => match PRIMITIVES.get(two as usize) {
                        Some(primitive) => shape.primitive = *primitive,
                        None => return Err(anyhow::anyhow!("primitive {two} of a polygon").into()),
                    },
                    0x12D if kind >= 7 => {
                        let Some(point) = usize::try_from(two).ok().and_then(|n| shape.base.get_mut(n)) else { return Ok(0) };
                        *point = [a[2], a[3]];
                        shape.place(at);
                    }
                    0x12E if kind == 7 && shape.base.len() >= 2 => {
                        (shape.base[0], shape.base[1]) = ([two, a[2]], [a[3], a[4]]);
                        shape.place(at);
                    }
                    0x12F if kind == 8 => {
                        shape.base = a[1..7].chunks_exact(2).map(|p| [p[0], p[1]]).collect();
                        shape.place(at);
                    }
                    _ => return Ok(0),
                }
            }
        }
        self.stage.panes.all.insert(one, pane);
        Ok(1)
    }
}
