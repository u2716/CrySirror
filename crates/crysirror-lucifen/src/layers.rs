// SPDX-License-Identifier: MPL-2.0
//! Screens, their views, and the layers sorted into them.
use crate::surface::{Kernel, Mapping, Place, Rect, Surface, rgba, turned_bounds};
use std::collections::BTreeMap;

/// A view's order list holds ascending numbers; the highest is furthest back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Entry {
    pub layer: i32,
    pub priority: u32,
    pub group: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Picture {
    pub source: i32,
    pub part: Rect,
    /// Offset of the part since it was set.
    pub shift: [i32; 2],
    /// Scaled size, or zero.
    pub size: [i32; 2],
    pub angle: i32,
    pub zoom: f64,
    pub pivot: [i32; 2],
    pub smooth: bool,
}
impl Picture {
    pub fn turned(&self) -> bool {
        self.angle & 0x1ff != 0 || self.zoom != 1.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Body {
    Picture(Picture),
    /// Opacity comes from the colour's high byte.
    Solid { size: [i32; 2], colour: [u8; 3] },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layer {
    /// Set of the layer, for releasing many at once.
    pub tag: i32,
    pub visible: bool,
    pub at: [i32; 2],
    pub mode: u8,
    pub opacity: u8,
    /// The list it stands in.
    pub home: Option<Home>,
    pub body: Body,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Home {
    Own(i32),
    Overlay(i32),
}

impl Layer {
    pub fn picture(source: i32, surface: &Surface, part: Option<Rect>, at: [i32; 2], tag: i32) -> Option<Self> {
        let part = part.unwrap_or(surface.bounds()).cut(surface.bounds());
        (!part.empty()).then(|| Self {
            tag,
            visible: false,
            at,
            mode: if surface.alpha { 2 } else { 0 },
            opacity: 255,
            home: None,
            body: Body::Picture(Picture {
                source,
                part,
                shift: [0; 2],
                size: [0; 2],
                angle: 0,
                zoom: 1.0,
                pivot: [part.width() >> 1, part.height() >> 1],
                smooth: false,
            }),
        })
    }
    pub fn solid(size: [i32; 2], colour: i32, at: [i32; 2], tag: i32) -> Self {
        let [r, g, b, a] = rgba(colour);
        Self {
            tag,
            visible: false,
            at,
            mode: 0,
            opacity: a,
            home: None,
            body: Body::Solid { size, colour: [r, g, b] },
        }
    }
    /// Size as the size calls report it.
    pub fn size(&self) -> [i32; 2] {
        match &self.body {
            Body::Picture(p) if p.size != [0; 2] => p.size,
            Body::Picture(p) => [p.part.width(), p.part.height()],
            Body::Solid { size, .. } => *size,
        }
    }
    /// What it covers on its screen.
    pub fn bounds(&self) -> Rect {
        let [x, y] = self.at;
        if let Body::Picture(p) = &self.body
            && p.turned()
        {
            let pivot = p.pivot.map(f64::from);
            let at = [f64::from(x) + pivot[0], f64::from(y) + pivot[1]];
            return turned_bounds([p.part.width(), p.part.height()], at, pivot, p.angle, p.zoom);
        }
        let [w, h] = self.size();
        Rect::new(x, y, x.saturating_add(w), y.saturating_add(h))
    }
    /// Whether a point falls on it; `solid` asks for a visible pixel.
    pub fn hit(&self, x: i32, y: i32, solid: bool, surfaces: &BTreeMap<i32, Surface>) -> bool {
        let bounds = self.bounds();
        if !bounds.holds(x, y) {
            return false;
        }
        let Body::Picture(p) = &self.body else { return true };
        if !solid {
            return true;
        }
        let Some(surface) = surfaces.get(&p.source) else { return false };
        let [u, v] = if p.turned() {
            let pivot = p.pivot.map(f64::from);
            let at = [f64::from(self.at[0]) + pivot[0], f64::from(self.at[1]) + pivot[1]];
            let Some(map) = Mapping::turned(at, pivot, p.angle, p.zoom) else { return false };
            map.at(x, y).map(|n| (n >> 16) as i32)
        } else {
            let [w, h] = self.size();
            [(x - bounds.left) * p.part.width() / w.max(1), (y - bounds.top) * p.part.height() / h.max(1)]
        };
        let (u, v) = (u + p.part.left, v + p.part.top);
        p.part.cut(surface.bounds()).holds(u, v) && {
            let pixel = surface.sample(u, v);
            surface.key.is_none_or(|key| pixel.colour[..3] != key)
                && (self.mode == 0 || surface.depth() == 8 || pixel.colour[3] != 0)
        }
    }

    /// Draws onto a bitmap the way the view would.
    pub fn paint(&self, to: &mut Surface, surfaces: &BTreeMap<i32, Surface>) {
        let kernel = Kernel::Mode { mode: self.mode, opacity: self.opacity, hold_alpha: false };
        match &self.body {
            Body::Picture(p) => {
                let Some(source) = surfaces.get(&p.source) else { return };
                if p.turned() {
                    let half = [f64::from(p.pivot[0]), f64::from(p.pivot[1])];
                    let at = [f64::from(self.at[0]) + half[0], f64::from(self.at[1]) + half[1]];
                    let pivot = [half[0] + f64::from(p.part.left), half[1] + f64::from(p.part.top)];
                    if let Some(map) = Mapping::turned(at, pivot, p.angle, p.zoom) {
                        to.warp(source, p.part, self.bounds(), |x, y| Some(map.at(x, y)), p.smooth, kernel);
                    }
                } else {
                    let size = (p.size != [0; 2]).then_some(p.size);
                    to.draw(source, Place { at: self.at, size, from: Some(p.part), ..Place::default() }, kernel);
                }
            }
            Body::Solid { colour, .. } => {
                let bounds = self.bounds();
                if self.opacity == 0 || bounds.cut(to.bounds()).empty() {
                    return;
                }
                match self.mode {
                    2 | 3 => {
                        let shade = colour.map(|c| crate::surface::scale(self.opacity, c));
                        to.shift(shade, self.mode == 3, Some(bounds));
                    }
                    _ => {
                        to.blend_colour(*colour, self.opacity, Some(bounds));
                    }
                }
            }
        }
    }
}

/// How a view shows its background when it is zoomed or turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Bend {
    Part { at: [i32; 2], size: [i32; 2], from: Rect },
    Turn { at: [i32; 2], angle: i32, zoom: f64 },
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct View {
    /// Bitmap of an effect that hides the background.
    pub cover: i32,
    pub layers: Vec<Entry>,
    pub background: i32,
    pub offset: [i32; 2],
    pub colour: i32,
    pub bend: Option<Bend>,
    pub pivot: [i32; 2],
    pub no_background: bool,
    pub hide_own: bool,
    pub hide_overlay: bool,
}

pub(crate) struct Screen {
    pub canvas: Surface,
    pub view: Option<View>,
    pub overlay: Option<Vec<Entry>>,
    /// The screen whose picture a transition reveals.
    pub back: i32,
    /// Updates are held back.
    pub frozen: bool,
}

pub(crate) fn insert(list: &mut Vec<Entry>, entry: Entry, after: bool) {
    let at = if after {
        list.partition_point(|e| e.priority <= entry.priority)
    } else {
        list.partition_point(|e| e.priority < entry.priority)
    };
    list.insert(at, entry);
}
/// Moves an entry to another place; false when it is not in the list.
pub(crate) fn reorder(list: &mut Vec<Entry>, layer: i32, priority: u32, keep: bool, after: bool) -> bool {
    let Some(at) = list.iter().position(|e| e.layer == layer) else { return false };
    if !(keep && list[at].priority == priority) {
        let entry = list.remove(at);
        insert(list, Entry { priority, ..entry }, after);
    }
    true
}

/// Which layers a composition takes: all, one tag, or all but one.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Pick {
    All,
    Tag(i32),
    NotTag(i32),
}
impl Pick {
    fn takes(self, tag: i32) -> bool {
        match self {
            Self::All => true,
            Self::Tag(n) => tag == n,
            Self::NotTag(n) => tag != n,
        }
    }
}

/// Everything drawable, by the handles scripts hold.
#[derive(Default)]
pub(crate) struct Stage {
    pub surfaces: BTreeMap<i32, Surface>,
    pub layers: BTreeMap<i32, Layer>,
    pub screens: BTreeMap<i32, Screen>,
    pub panes: crate::panes::Panes,
    /// Tags of the surfaces.
    pub tags: BTreeMap<i32, i32>,
    pub main: i32,
    pub layer_tag: i32,
    pub surface_tag: i32,
}

impl Stage {
    /// The bitmap behind a handle: its own, or the one of a screen.
    pub fn bitmap(&mut self, id: i32) -> Option<&mut Surface> {
        match self.surfaces.get_mut(&id) {
            Some(surface) => Some(surface),
            None => self.screens.get_mut(&id).map(|screen| &mut screen.canvas),
        }
    }
    pub fn list(&self, home: Home) -> Option<&Vec<Entry>> {
        match home {
            Home::Own(id) => self.screens.get(&id)?.view.as_ref().map(|v| &v.layers),
            Home::Overlay(id) => self.screens.get(&id)?.overlay.as_ref(),
        }
    }
    pub fn list_mut(&mut self, home: Home) -> Option<&mut Vec<Entry>> {
        match home {
            Home::Own(id) => self.screens.get_mut(&id)?.view.as_mut().map(|v| &mut v.layers),
            Home::Overlay(id) => self.screens.get_mut(&id)?.overlay.as_mut(),
        }
    }
    /// Takes a layer out of its list.
    pub fn detach(&mut self, layer: i32) -> bool {
        let Some(home) = self.layers.get_mut(&layer).and_then(|l| l.home.take()) else { return false };
        if let Some(list) = self.list_mut(home) {
            list.retain(|e| e.layer != layer);
        }
        true
    }
    pub fn add(&mut self, home: Home, entry: Entry, after: bool) -> i32 {
        match self.layers.get(&entry.layer) {
            None => return 1,
            Some(layer) if layer.home.is_some() => return 2,
            Some(_) => {}
        }
        let Some(list) = self.list_mut(home) else { return 4 };
        insert(list, entry, after);
        if let Some(layer) = self.layers.get_mut(&entry.layer) {
            layer.home = Some(home);
        }
        0
    }
    /// Drops the entries a test selects from both lists of a screen.
    pub fn drop_layers(&mut self, screen: i32, test: impl Fn(&Entry, i32) -> bool) {
        for home in [Home::Own(screen), Home::Overlay(screen)] {
            let gone: Vec<i32> = self
                .list(home)
                .into_iter()
                .flatten()
                .filter(|e| test(e, self.layers.get(&e.layer).map_or(-1, |l| l.tag)))
                .map(|e| e.layer)
                .collect();
            for layer in gone {
                self.detach(layer);
            }
        }
    }
    /// Swaps the views of two screens; overlays stay.
    pub fn swap(&mut self, one: i32, two: i32) {
        let Some(mut first) = self.screens.remove(&one) else { return };
        if let Some(second) = self.screens.get_mut(&two)
            && first.view.is_some()
            && second.view.is_some()
        {
            std::mem::swap(&mut first.view, &mut second.view);
        }
        self.screens.insert(one, first);
        for id in [one, two] {
            let list = self.list(Home::Own(id)).cloned().unwrap_or_default();
            for entry in list {
                if let Some(layer) = self.layers.get_mut(&entry.layer) {
                    layer.home = Some(Home::Own(id));
                }
            }
        }
    }
    /// Swaps what two views show behind their layers.
    pub fn swap_backgrounds(&mut self, one: i32, two: i32) {
        let Some(mut first) = self.screens.remove(&one) else { return };
        if let (Some(a), Some(b)) =
            (first.view.as_mut(), self.screens.get_mut(&two).and_then(|s| s.view.as_mut()))
        {
            std::mem::swap(&mut a.background, &mut b.background);
            std::mem::swap(&mut a.offset, &mut b.offset);
            std::mem::swap(&mut a.colour, &mut b.colour);
            std::mem::swap(&mut a.bend, &mut b.bend);
        }
        self.screens.insert(one, first);
    }

    /// Draws a view into a bitmap of the same size.
    pub fn compose(&self, screen: i32, to: &mut Surface, pick: Pick, overlay: bool) -> i32 {
        let Some(from) = self.screens.get(&screen) else { return 1 };
        let Some(view) = &from.view else { return 1 };
        if to.width != from.canvas.width || to.height != from.canvas.height {
            return 2;
        }
        if !view.no_background {
            self.background(view, to);
        }
        let own = (!view.hide_own).then_some(&view.layers);
        let shared = from.overlay.as_ref().filter(|_| overlay && !view.hide_overlay);
        for entry in [own, shared].into_iter().flatten().flat_map(|list| list.iter().rev()) {
            if let Some(layer) = self.layers.get(&entry.layer)
                && layer.visible
                && pick.takes(layer.tag)
            {
                layer.paint(to, &self.surfaces);
            }
        }
        0
    }

    fn background(&self, view: &View, to: &mut Surface) {
        let covered = View { background: view.cover, offset: [0; 2], bend: None, ..view.clone() };
        let view = if self.surfaces.contains_key(&view.cover) { &covered } else { view };
        let source = self.surfaces.get(&view.background);
        let plain = Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false };
        let whole = to.bounds();
        match (source, view.bend) {
            (Some(source), None) => {
                let from = Rect::new(
                    view.offset[0],
                    view.offset[1],
                    view.offset[0].saturating_add(whole.right),
                    view.offset[1].saturating_add(whole.bottom),
                );
                to.draw(source, Place { from: Some(from), ..Place::default() }, plain);
            }
            (Some(source), Some(Bend::Part { at, size, from })) => {
                to.fill(view.colour, None);
                to.draw(source, Place { at, size: Some(size), from: Some(from), ..Place::default() }, plain);
            }
            (Some(source), Some(Bend::Turn { at, angle, zoom })) => {
                to.fill(view.colour, None);
                let pivot = view.pivot.map(f64::from);
                let to_at = [f64::from(at[0]) + pivot[0], f64::from(at[1]) + pivot[1]];
                if let Some(map) = Mapping::turned(to_at, pivot, angle, zoom) {
                    to.warp(source, source.bounds(), whole, |x, y| Some(map.at(x, y)), true, plain);
                }
            }
            (None, _) => {
                to.fill(view.colour, None);
            }
        }
    }

    /// Whether a screen follows its view without being asked.
    pub fn live(&self, screen: i32) -> bool {
        self.screens.get(&screen).is_some_and(|s| !s.frozen)
            && (screen == self.main || self.panes.all.values().any(|pane| pane.screen == screen))
    }

    /// Brings the bitmap of a screen up to date with its view.
    pub fn refresh(&mut self, screen: i32) {
        let Some(from) = self.screens.get(&screen) else { return };
        if from.view.is_none() {
            return;
        }
        let mut canvas = from.canvas.clone();
        self.compose(screen, &mut canvas, Pick::All, true);
        if let Some(to) = self.screens.get_mut(&screen) {
            to.canvas = canvas;
        }
    }
}
