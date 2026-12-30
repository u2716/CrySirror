// SPDX-License-Identifier: MPL-2.0
//! Buttons, check boxes, sliders and click areas, and the order in which
//! keys and the mouse reach them. What they show are ordinary layers.
use crate::{
    layers::{Body, Entry, Home, Layer},
    player::{Answer, Args, Player, given, unhandled},
    surface::{Kernel, Place, Rect, Surface},
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

/// Cells of a check box in each of its states, and how many there are.
const fn cells(kind: u8) -> ([usize; 8], i32) {
    match kind {
        1 => ([0, 1, 1, 2, 3, 3, 4, 5], 4),
        2 => ([0, 1, 2, 3, 3, 3, 4, 5], 4),
        3 => ([0, 1, 1, 2, 2, 2, 3, 4], 3),
        _ => ([0, 1, 2, 3, 4, 5, 6, 7], 6),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Slider {
    pub down: bool,
    /// Cells of the grip along the other direction.
    pub cell: i32,
    /// Bitmap and layer of the rail, and the arrow buttons.
    pub rail: Option<(i32, i32)>,
    /// Ends of the grip that keep their size when it is stretched.
    pub caps: [i32; 2],
    pub rail_caps: [i32; 2],
    pub grip_source: Option<i32>,
    pub rail_source: Option<i32>,
    pub arrows: [i32; 2],
    /// Offset of the grip from the rail.
    pub inset: [i32; 2],
    pub far: i32,
    /// Highest value, present value, and the way the grip can go.
    pub range: i32,
    pub value: i32,
    pub way: i32,
    pub offset: i32,
    pub grip: i32,
    pub length: i32,
    pub breadth: i32,
    pub page: i32,
    /// Where the grip was taken.
    pub held: Option<i32>,
    /// Clicks beside the grip bring it there.
    pub jump: bool,
    pub repeat: u64,
    /// The list that scrolls with it.
    pub list: i32,
}

#[derive(Clone, Debug)]
pub(crate) enum Sort {
    Button { disabled: bool, pressed: bool },
    Check { kind: u8, disabled: bool, peers: Vec<i32>, leader: i32, held: bool },
    Slider(Box<Slider>),
    /// A place without a picture.
    Area { size: [i32; 2], aim: [i32; 2], hover: bool, click: bool },
    /// An arrow of a slider: which one, and its slider.
    Arrow { slider: i32, forward: bool, pressed: bool, disabled: bool },
    Other(Box<crate::panels::Panel>),
    /// Areas a bitmap numbers by its bytes: whether each can be chosen, and
    /// the variable a choice sets.
    Map { surface: i32, areas: Vec<(bool, i32)>, reports: bool, over: i32, held: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct Widget {
    pub sort: Sort,
    /// 0 plain, 1 under the mouse or chosen by keys, 2 pressed, 3 disabled;
    /// check boxes add 3 when checked, 6 and 7 are their disabled states.
    pub state: u8,
    pub enabled: bool,
    pub visible: bool,
    /// The picture; scripts treat its layer as one of their own.
    pub layer: i32,
    pub surface: i32,
    pub cell: [i32; 2],
    pub at: [i32; 2],
    /// The whole rectangle takes clicks, not only solid pixels.
    pub whole: bool,
    pub tag: i32,
    pub result: i32,
    pub tip: String,
    /// Where arrow keys go: up, down, left, right.
    pub near: [i32; 4],
    /// When a press by a key ends.
    pub until: u64,
    pub screen: i32,
    pub overlay: bool,
    pub priority: i32,
}

#[derive(Default)]
pub(crate) struct Widgets {
    pub list: BTreeMap<i32, Widget>,
    /// Those that take part, in the order of the tab key.
    pub order: Vec<i32>,
    stack: Vec<(Vec<i32>, i32)>,
    /// Screen new widgets are put on.
    pub screen: i32,
    pub tag: i32,
    pub overlay: bool,
    pub over: i32,
    pub focus: i32,
    /// What the last look at the mouse and the keys answered.
    pub polled: i32,
    seen: [i32; 2],
    fresh: bool,
    result: i32,
    grabbed: i32,
    /// Items of the last description file that was read.
    items: Vec<(i32, [i32; 3])>,
    pub font: i32,
    /// How long the mouse rests before a tip, and how long that stays.
    pub tips: Option<[i32; 2]>,
    /// The widget whose tip is on the screen, and the layer of the tip.
    pub shown: Option<(i32, i32)>,
    pub since: u64,
}

impl Widgets {
    pub fn new() -> Self {
        Self { result: -1, ..Self::default() }
    }
}

impl Widget {
    pub fn size(&self) -> [i32; 2] {
        match &self.sort {
            Sort::Area { size, .. } => *size,
            Sort::Map { .. } => self.cell,
            Sort::Slider(s) if s.down => [s.breadth, s.length],
            Sort::Slider(s) => [s.length, s.breadth],
            _ => self.cell,
        }
    }
    fn cell_of(&self, state: u8) -> i32 {
        let state = usize::from(state);
        match &self.sort {
            Sort::Check { kind, disabled, .. } => {
                let state = match state {
                    6 if !disabled => 0,
                    7 if !disabled => 3,
                    state => state,
                };
                cells(*kind).0[state.min(7)] as i32
            }
            Sort::Button { disabled, pressed } | Sort::Arrow { disabled, pressed, .. } => match state {
                0 | 1 => state as i32,
                3 if !disabled => 0,
                state => state as i32 - i32::from(!pressed),
            },
            _ => 0,
        }
    }
    pub fn checked(&self) -> bool {
        self.state >= 3 && self.state != 6
    }
}

/// Options most kinds share.
pub(crate) struct Look {
    pub mode: i32,
    pub opacity: i32,
    /// Pixel whose colour is left out, or a colour with a negative second.
    pub key: [i32; 2],
    pub priority: i32,
}
impl Look {
    pub fn new(mode: i32, key: [i32; 2], priority: i32) -> Self {
        Self { mode, opacity: 255, key, priority }
    }
}

impl Player {
    /// The bitmap an object draws from or into.
    pub fn widget_surface(&self, id: i32) -> i32 {
        self.widgets.list.get(&id).map_or(id, |widget| widget.surface)
    }

    pub fn add_widget(&mut self, sort: Sort, at: [i32; 2], look: &Look) -> i32 {
        let id = self.handle();
        let widget = Widget {
            sort,
            state: 0,
            enabled: true,
            visible: true,
            layer: 0,
            surface: 0,
            cell: [0; 2],
            at,
            whole: false,
            tag: self.widgets.tag,
            result: -1,
            tip: String::new(),
            near: [0; 4],
            until: 0,
            screen: self.widgets.screen,
            overlay: self.widgets.overlay,
            priority: look.priority,
        };
        self.widgets.list.insert(id, widget);
        id
    }
    /// Puts one cell of a bitmap on the screen of the widget.
    pub fn widget_layer(&mut self, surface: i32, cell: [i32; 2], at: [i32; 2], look: &Look) -> i32 {
        let Some(bitmap) = self.stage.surfaces.get_mut(&surface) else { return 0 };
        if look.key[1] >= 0 && look.key[0] >= 0 {
            let pixel = bitmap.sample(look.key[0].min(bitmap.width - 1), look.key[1].min(bitmap.height - 1));
            let [r, g, b, _] = pixel.colour;
            bitmap.key = Some([r, g, b]);
        } else if look.key[0] != -1 {
            let [r, g, b, _] = crate::surface::rgba(look.key[0]);
            bitmap.key = Some([r, g, b]);
        }
        let part = Rect::new(0, 0, cell[0], cell[1]);
        let Some(mut layer) = Layer::picture(surface, bitmap, Some(part), at, i32::MIN) else { return 0 };
        layer.at = at;
        layer.visible = true;
        layer.opacity = look.opacity.clamp(0, 255) as u8;
        if look.mode == 0 {
            layer.mode = 0;
        }
        let id = self.handle();
        self.stage.layers.insert(id, layer);
        let screen = self.widgets.screen;
        let home = if self.widgets.overlay { Home::Overlay(screen) } else { Home::Own(screen) };
        self.stage.add(home, Entry { layer: id, priority: look.priority as u32, group: 0 }, true);
        id
    }
    /// A button or check box from a bitmap with its states side by side.
    pub fn add_cells(&mut self, surface: i32, at: [i32; 2], sort: Sort, look: &Look, whole: bool) -> i32 {
        let count = match &sort {
            Sort::Check { kind, disabled, .. } => cells(*kind).1 + 2 * i32::from(*disabled),
            Sort::Button { disabled, pressed } | Sort::Arrow { disabled, pressed, .. } => {
                2 + i32::from(*disabled) + i32::from(*pressed)
            }
            _ => 1,
        };
        let Some(bitmap) = self.stage.surfaces.get(&surface) else { return 0 };
        let cell = [bitmap.width / count, bitmap.height];
        let solid = !bitmap.alpha && look.key[0] == -1 && look.mode == 0;
        let layer = self.widget_layer(surface, cell, at, look);
        let id = self.add_widget(sort, at, look);
        if let Some(widget) = self.widgets.list.get_mut(&id) {
            (widget.layer, widget.surface, widget.cell) = (layer, surface, cell);
            widget.whole = whole || solid;
        }
        id
    }
    pub fn widget_picture(&mut self, name: &str) -> Answer {
        let Some(picture) = self.files.picture(name, 32)? else { return Ok(0) };
        let id = self.add_surface(Surface::clone(&picture));
        self.stage.tags.remove(&id);
        Ok(id)
    }
    fn check(&mut self, kind: i32, disabled: bool, leader: i32) -> Sort {
        Sort::Check { kind: (kind & 3) as u8, disabled, peers: vec![], leader, held: false }
    }
    /// Lets a check box join the group another one leads.
    fn join(&mut self, id: i32, leader: i32) {
        let own = match self.widgets.list.get(&id).map(|w| &w.sort) {
            Some(Sort::Check { kind, .. }) if *kind >= 2 => id,
            _ => return,
        };
        if leader == 0 {
            // A group starts with its first member checked.
            if let Some(Sort::Check { peers, .. }) = self.widgets.list.get_mut(&id).map(|w| &mut w.sort) {
                peers.push(own);
            }
            self.set_state(id, 3);
        } else if let Some(Sort::Check { peers, .. }) = self.widgets.list.get_mut(&leader).map(|w| &mut w.sort)
            && !peers.contains(&own)
        {
            peers.push(own);
        }
    }

    pub fn set_state(&mut self, id: i32, state: u8) {
        let Some(widget) = self.widgets.list.get_mut(&id) else { return };
        if widget.state == state {
            return;
        }
        widget.state = state;
        let [w, h] = widget.cell;
        let left = widget.cell_of(state) * w;
        let part = match &widget.sort {
            Sort::Slider(s) => {
                let row = i32::from(if state == 3 { 0 } else { state }) * s.cell;
                let (grip, down) = (s.grip, s.down);
                if down { Rect::new(row, 0, row + s.cell, grip) } else { Rect::new(0, row, grip, row + s.cell) }
            }
            Sort::Button { .. } | Sort::Check { .. } | Sort::Arrow { .. } => Rect::new(left, 0, left + w, h),
            _ => return,
        };
        let layer = widget.layer;
        if let Some(Layer { body: Body::Picture(picture), .. }) = self.stage.layers.get_mut(&layer) {
            picture.part = part;
        }
    }
    fn group(&self, id: i32) -> (i32, Vec<i32>) {
        match self.widgets.list.get(&id).map(|w| &w.sort) {
            Some(Sort::Check { peers, leader: 0, .. }) => (id, peers.clone()),
            Some(Sort::Check { leader, .. }) => match self.widgets.list.get(leader).map(|w| &w.sort) {
                Some(Sort::Check { peers, .. }) => (*leader, peers.clone()),
                _ => (id, vec![]),
            },
            _ => (id, vec![]),
        }
    }
    /// Checks one of a group by its place from 1, or none with 0.
    /// Checks one member of a group; the leader is number zero.
    fn choose(&mut self, id: i32, place: i32) -> i32 {
        let (_, peers) = self.group(id);
        if peers.is_empty() {
            return 1;
        }
        if place >= peers.len() as i32 {
            return 2;
        }
        for (at, peer) in (0..).zip(peers) {
            let enabled = self.widgets.list.get(&peer).is_some_and(|w| w.enabled);
            let state = if enabled { 0 } else { 6 };
            self.set_state(peer, if at == place { if enabled { 3 } else { 7 } } else { state });
        }
        0
    }
    pub fn set_checked(&mut self, id: i32, on: bool) -> i32 {
        let Some(widget) = self.widgets.list.get(&id) else { return 0 };
        if widget.checked() == on {
            return 0;
        }
        let enabled = widget.enabled;
        let (_, peers) = self.group(id);
        if peers.is_empty() {
            let state = if enabled { 3 * u8::from(on) } else { 6 + u8::from(on) };
            self.set_state(id, state);
        } else {
            // Another member takes over from one that is cleared.
            let mut place = peers.iter().position(|peer| *peer == id).unwrap_or(0);
            if !on {
                place = (place + 1) % peers.len();
            }
            self.choose(id, place as i32);
        }
        1
    }

    pub fn show_widget(&mut self, id: i32, visible: bool) {
        let Some(widget) = self.widgets.list.get_mut(&id) else { return };
        widget.visible = visible;
        let mut layers = vec![widget.layer];
        let mut others = vec![];
        match &widget.sort {
            Sort::Slider(s) => {
                layers.extend(s.rail.map(|(_, layer)| layer));
                others.extend(s.arrows);
                if s.offset < 0 {
                    layers.remove(0);
                }
            }
            Sort::Other(panel) => {
                layers.extend(panel.layers());
                others.extend(panel.follows().filter(|(_, shown)| *shown || !visible).map(|(id, _)| id));
            }
            _ => {}
        }
        for layer in layers {
            if let Some(layer) = self.stage.layers.get_mut(&layer) {
                layer.visible = visible;
            }
        }
        for other in others.into_iter().filter(|other| *other != 0) {
            self.show_widget(other, visible);
        }
        if !visible {
            self.lose(id);
        }
    }
    /// Takes the choice and the mouse away from a widget.
    fn lose(&mut self, id: i32) {
        if self.widgets.focus == id {
            self.set_focus(0);
        }
        if self.widgets.over == id {
            self.leave();
        }
    }
    pub fn enable_widget(&mut self, id: i32, on: bool) -> bool {
        let Some(widget) = self.widgets.list.get_mut(&id) else { return false };
        let mut others = vec![];
        match &widget.sort {
            Sort::Check { peers, held, .. } => {
                if *held {
                    return false;
                }
                others = peers.iter().copied().filter(|peer| *peer != id).collect();
            }
            Sort::Slider(s) => {
                others = s.arrows.to_vec();
            }
            _ => {}
        }
        let changed = widget.enabled != on;
        widget.enabled = on;
        let state = match (&widget.sort, on) {
            (Sort::Check { .. }, true) => 3 * u8::from(widget.state == 7),
            (Sort::Check { .. }, false) => 6 + u8::from(widget.state > 2),
            (_, on) => 3 * u8::from(!on),
        };
        for other in others {
            self.enable_widget(other, on);
        }
        if changed {
            if !on {
                self.lose(id);
            }
            self.set_state(id, state);
        }
        changed
    }
    pub fn move_widget(&mut self, id: i32, at: [i32; 2]) {
        let Some(widget) = self.widgets.list.get_mut(&id) else { return };
        let by = [at[0] - widget.at[0], at[1] - widget.at[1]];
        widget.at = at;
        let mut layers = vec![widget.layer];
        let mut others = vec![];
        match &mut widget.sort {
            Sort::Slider(s) => {
                layers.extend(s.rail.map(|(_, layer)| layer));
                others.extend(s.arrows);
            }
            Sort::Area { aim, .. } => {
                aim[0] += by[0];
                aim[1] += by[1];
            }
            Sort::Check { peers, leader: 0, .. } => others.extend(peers.iter().filter(|peer| **peer != id)),
            Sort::Other(panel) => {
                layers.extend(panel.layers());
                others.extend(panel.follows().map(|(id, _)| id));
            }
            _ => {}
        }
        for layer in layers {
            if let Some(layer) = self.stage.layers.get_mut(&layer) {
                layer.at[0] += by[0];
                layer.at[1] += by[1];
            }
        }
        for other in others.into_iter().filter(|other| *other != 0) {
            if let Some(at) = self.widgets.list.get(&other).map(|w| w.at) {
                self.move_widget(other, [at[0] + by[0], at[1] + by[1]]);
            }
        }
    }
    pub fn drop_widget(&mut self, id: i32) -> i32 {
        if id == 0 {
            return 1;
        }
        self.leave_order(id);
        let Some(widget) = self.widgets.list.remove(&id) else { return 2 };
        let mut layers = vec![widget.layer];
        let mut surfaces = vec![widget.surface];
        let mut others = vec![];
        match widget.sort {
            Sort::Slider(s) => {
                if let Some((surface, layer)) = s.rail {
                    layers.push(layer);
                    surfaces.push(surface);
                }
                surfaces.extend(s.grip_source);
                surfaces.extend(s.rail_source);
                others.extend(s.arrows);
            }
            Sort::Check { leader, .. } => {
                if let Some(Sort::Check { peers, .. }) = self.widgets.list.get_mut(&leader).map(|w| &mut w.sort) {
                    peers.retain(|peer| *peer != id);
                }
            }
            Sort::Other(panel) => {
                layers.extend(panel.layers());
                surfaces.extend(panel.surfaces());
                others.extend(panel.owns());
            }
            _ => {}
        }
        for layer in layers {
            self.stage.detach(layer);
            self.stage.layers.remove(&layer);
        }
        for surface in surfaces {
            // Bitmaps scripts made themselves keep their tag and stay.
            if !self.stage.tags.contains_key(&surface) {
                self.stage.surfaces.remove(&surface);
            }
        }
        for other in others {
            self.drop_widget(other);
        }
        0
    }

    pub fn enter_order(&mut self, id: i32, place: i32) -> i32 {
        if !self.widgets.list.contains_key(&id) {
            return -1;
        }
        let mut ids = vec![id];
        if let Some(Sort::Slider(s)) = self.widgets.list.get(&id).map(|w| &w.sort) {
            if s.arrows[0] != 0 {
                ids.insert(0, s.arrows[0]);
            }
            if s.arrows[1] != 0 {
                ids.push(s.arrows[1]);
            }
        }
        if let Some(Sort::Other(panel)) = self.widgets.list.get(&id).map(|w| &w.sort) {
            ids.extend(panel.owns());
        }
        if self.widgets.order.contains(&id) {
            return 2;
        }
        let end = self.widgets.order.len();
        let mut at = usize::try_from(place).map_or(end, |place| place.min(end));
        for id in ids {
            self.widgets.order.insert(at, id);
            at += 1;
        }
        0
    }
    fn leave_order(&mut self, id: i32) {
        self.lose(id);
        self.widgets.order.retain(|own| *own != id);
        for (order, focus) in &mut self.widgets.stack {
            order.retain(|own| *own != id);
            if *focus == id {
                *focus = 0;
            }
        }
    }

    /// Whether a point of the screen is on a widget.
    pub fn hits(&self, id: i32, [x, y]: [i32; 2]) -> bool {
        let Some(widget) = self.widgets.list.get(&id) else { return false };
        if !widget.enabled || !widget.visible && !matches!(widget.sort, Sort::Area { .. }) {
            return false;
        }
        let [w, h] = widget.size();
        // Scripts and motions move the layer of a button on their own.
        let at = match (&widget.sort, self.stage.layers.get(&widget.layer)) {
            (Sort::Button { .. } | Sort::Check { .. } | Sort::Arrow { .. }, Some(layer)) => layer.at,
            _ => widget.at,
        };
        let inside = Rect::new(at[0], at[1], at[0] + w, at[1] + h).holds(x, y);
        match &widget.sort {
            Sort::Area { hover, .. } => inside && *hover,
            Sort::Check { held, kind, .. } => {
                if *held || *kind >= 2 && widget.checked() {
                    return false;
                }
                inside && (widget.whole || self.solid(widget.layer, x, y))
            }
            Sort::Slider(s) => inside && s.offset >= 0,
            Sort::Map { .. } => inside && self.map_area(widget, [x, y]) >= 0,
            Sort::Other(panel) => panel.hits(widget, [x, y]),
            _ => inside && (widget.whole || self.solid(widget.layer, x, y)),
        }
    }
    /// The area of a map at a point that can be chosen, or -1.
    fn map_area(&self, widget: &Widget, [x, y]: [i32; 2]) -> i32 {
        let Sort::Map { surface, areas, .. } = &widget.sort else { return -1 };
        let [x, y] = [x - widget.at[0], y - widget.at[1]];
        let Some(map) = self.stage.surfaces.get(surface).filter(|map| map.bounds().holds(x, y)) else { return -1 };
        let area = map.sample(x, y).byte;
        if areas.get(usize::from(area)).is_some_and(|area| area.0) { area.into() } else { -1 }
    }
    fn solid(&self, layer: i32, x: i32, y: i32) -> bool {
        self.stage.layers.get(&layer).is_some_and(|layer| layer.hit(x, y, true, &self.stage.surfaces))
    }

    fn leave(&mut self) {
        let id = std::mem::take(&mut self.widgets.over);
        self.plain(id);
    }
    /// Back from being pointed at or chosen.
    fn plain(&mut self, id: i32) {
        let Some(widget) = self.widgets.list.get_mut(&id) else { return };
        let state = match (&mut widget.sort, widget.state) {
            (Sort::Check { .. }, 1 | 2) => 0,
            (Sort::Check { .. }, 4 | 5) => 3,
            (Sort::Slider(s), 1 | 2) => {
                s.held = None;
                0
            }
            (Sort::Button { .. } | Sort::Arrow { .. }, 1 | 2) => 0,
            (Sort::Other(_), _) => {
                self.panel_out(id);
                return;
            }
            (Sort::Map { over, held, .. }, state) => {
                (*over, *held) = (-1, false);
                state
            }
            (_, state) => state,
        };
        self.set_state(id, state);
    }
    fn mark(&mut self, id: i32) {
        let Some(widget) = self.widgets.list.get(&id) else { return };
        let state = match (&widget.sort, widget.state) {
            (Sort::Check { .. }, 3) => 4,
            (Sort::Check { .. } | Sort::Button { .. } | Sort::Arrow { .. } | Sort::Slider(_), 0) => 1,
            (Sort::Other(_), _) => {
                self.panel_in(id);
                return;
            }
            (_, state) => state,
        };
        self.set_state(id, state);
    }
    pub fn set_focus(&mut self, id: i32) {
        if self.widgets.focus == id {
            return;
        }
        let old = std::mem::replace(&mut self.widgets.focus, id);
        self.leave();
        self.plain(old);
        self.mark(id);
    }
    fn takes_focus(&self, id: i32) -> bool {
        self.widgets.list.get(&id).is_some_and(|widget| {
            let checked = matches!(widget.sort, Sort::Check { kind, .. } if kind >= 2) && widget.checked();
            widget.enabled && (widget.visible || matches!(widget.sort, Sort::Area { .. })) && !checked
        })
    }
    /// Moves the choice to the next widget or the one before.
    fn step_focus(&mut self, forward: bool) -> bool {
        let count = self.widgets.order.len();
        let from = self.widgets.order.iter().position(|id| *id == self.widgets.focus);
        for step in 1..=count {
            let at = match (from, forward) {
                (Some(from), true) => (from + step) % count,
                (Some(from), false) => (from + count - step) % count,
                (None, true) => step - 1,
                (None, false) => count - step,
            };
            let id = self.widgets.order[at];
            if id != self.widgets.focus && self.takes_focus(id) {
                self.set_focus(id);
                return true;
            }
        }
        false
    }

    /// What choosing a widget does.
    pub fn fire(&mut self, id: i32) {
        let Some(widget) = self.widgets.list.get(&id) else { return };
        let result = widget.result;
        match &widget.sort {
            Sort::Check { kind, .. } => {
                let state = widget.state;
                if *kind >= 2 {
                    let (_, peers) = self.group(id);
                    for peer in peers.into_iter().filter(|peer| *peer != id) {
                        if self.widgets.list.get(&peer).is_some_and(|w| w.checked() && w.state != 7) {
                            self.set_state(peer, 0);
                        }
                    }
                    self.set_state(id, 3);
                } else {
                    self.set_state(id, if state < 3 { 4 } else { 1 });
                }
            }
            Sort::Arrow { slider, forward, .. } => {
                let (slider, by) = (*slider, if *forward { 1 } else { -1 });
                self.slide_by(slider, by);
                return;
            }
            Sort::Area { click: false, .. } => return,
            Sort::Map { areas, reports, over, .. } => {
                let (over, variable) = (*over, usize::try_from(*over).ok().and_then(|n| areas.get(n)).map_or(0, |area| area.1));
                if *reports && over >= 0 {
                    if result >= 0 {
                        self.widgets.result = result + over;
                    }
                    if let Err(error) = self.set(variable, 1) {
                        log::error!("Lucifen: {error:#}");
                    }
                }
                return;
            }
            _ => {}
        }
        if result >= 0 {
            self.widgets.result = result;
        }
    }

    fn slider(&mut self, id: i32) -> Option<&mut Slider> {
        match &mut self.widgets.list.get_mut(&id)?.sort {
            Sort::Slider(slider) => Some(slider),
            _ => None,
        }
    }
    fn slide_by(&mut self, id: i32, by: i32) {
        if let Some(value) = self.slider(id).map(|s| s.value) {
            self.slide_to(id, value + by);
        }
    }
    /// Sets the value: 0, 1 when it cannot move, -1 when it stays.
    pub fn slide_to(&mut self, id: i32, value: i32) -> i32 {
        let Some(slider) = self.slider(id).filter(|s| s.value >= 0 && s.range > 0) else { return 1 };
        let value = value.clamp(0, slider.range);
        if value == slider.value {
            return -1;
        }
        slider.value = value;
        slider.offset = value * slider.way / slider.range;
        self.place_grip(id);
        0
    }
    fn drag_to(&mut self, id: i32, offset: i32) -> bool {
        let Some(slider) = self.slider(id).filter(|s| s.value >= 0 && s.way > 0) else { return false };
        let offset = offset.clamp(0, slider.way);
        if offset == slider.offset {
            return false;
        }
        slider.offset = offset;
        slider.value = offset * slider.range / slider.way;
        self.place_grip(id);
        true
    }
    fn place_grip(&mut self, id: i32) {
        let Some(widget) = self.widgets.list.get(&id) else { return };
        let Sort::Slider(s) = &widget.sort else { return };
        let along = usize::from(s.down);
        let mut at = [widget.at[0] + s.inset[0], widget.at[1] + s.inset[1]];
        at[along] += s.offset;
        let (layer, arrows, value, range, list) = (widget.layer, s.arrows, s.value, s.range, s.list);
        if let Some(layer) = self.stage.layers.get_mut(&layer) {
            layer.at = at;
        }
        for (arrow, on) in [(arrows[0], value > 0), (arrows[1], value < range)] {
            if arrow != 0 {
                self.enable_widget(arrow, on);
            }
        }
        if list != 0 {
            self.scroll_panel(list, value);
        } else if let Some(result) = self.widgets.list.get(&id).map(|w| w.result).filter(|r| *r >= 0) {
            self.widgets.result = result;
        }
    }

    /// A slider from pictures of a grip, a rail and two arrows.
    pub fn add_slider(&mut self, a: &Args2) -> Answer {
        let grip = self.widget_picture(&a.grip)?;
        if grip == 0 {
            return Ok(0);
        }
        let rail = if a.rail.is_empty() { 0 } else { self.widget_picture(&a.rail)? };
        let arrows = [
            if a.arrows[0].is_empty() { 0 } else { self.widget_picture(&a.arrows[0])? },
            if a.arrows[1].is_empty() { 0 } else { self.widget_picture(&a.arrows[1])? },
        ];
        Ok(self.build_slider(a, grip, rail, arrows, a.disabled))
    }
    /// Puts a slider together from the bitmaps of its parts.
    pub fn build_slider(&mut self, a: &Args2, grip: i32, rail: i32, arrows: [i32; 2], arrows_off: bool) -> i32 {
        let look = &a.look;
        let cells = 3 + i32::from(a.disabled);
        let size = self.stage.surfaces.get(&grip).map_or([1, 1], |s| [s.width, s.height]);
        let (cell, grip_long) = if a.down { (size[0] / cells, size[1]) } else { (size[1] / cells, size[0]) };
        let mut own_rail = None;
        if rail != 0 {
            let size = self.stage.surfaces.get(&rail).map_or([0; 2], |s| [s.width, s.height]);
            let layer = self.widget_layer(rail, size, a.at, look);
            own_rail = Some((rail, layer));
        }
        let part = if a.down { [cell, grip_long] } else { [grip_long, cell] };
        let layer = self.widget_layer(grip, part, a.at, look);
        let mut inset = a.inset;
        let slider = Slider {
            down: a.down,
            cell,
            rail: own_rail,
            caps: a.caps,
            rail_caps: a.rail_caps,
            grip_source: None,
            rail_source: None,
            arrows: [0; 2],
            inset,
            far: if a.down { a.inset[1] } else { a.inset[0] },
            range: 0,
            value: -1,
            way: 0,
            offset: -1,
            grip: grip_long,
            length: 0,
            breadth: 0,
            page: 0,
            held: None,
            jump: false,
            repeat: 0,
            list: 0,
        };
        let id = self.add_widget(Sort::Slider(Box::new(slider)), a.at, look);
        let mut own = [0; 2];
        for (n, picture) in arrows.into_iter().enumerate().filter(|(_, picture)| *picture != 0) {
            let sort = Sort::Arrow { slider: id, forward: n == 1, pressed: true, disabled: arrows_off };
            own[n] = self.add_cells(picture, a.at, sort, look, false);
        }
        if let Some(first) = self.widgets.list.get(&own[0]) {
            inset[usize::from(a.down)] += first.cell[usize::from(a.down)];
        }
        if let Some(widget) = self.widgets.list.get_mut(&id) {
            (widget.layer, widget.surface, widget.cell) = (layer, grip, part);
            widget.whole = true;
            if let Sort::Slider(s) = &mut widget.sort {
                (s.arrows, s.inset) = (own, inset);
            }
        }
        id
    }
    /// `length, all, shown, value, minimum grip, step`: lays a slider out.
    pub fn lay_slider(&mut self, id: i32, length: i32, all: i32, shown: i32, value: i32, spare: i32, least: i32) -> i32 {
        let Some(widget) = self.widgets.list.get(&id) else { return 1 };
        let Sort::Slider(slider) = &widget.sort else { return 1 };
        if all == 0 {
            return 1;
        }
        let (s, at, grip_surface) = (Slider::clone(slider), widget.at, widget.surface);
        let along = usize::from(s.down);
        let extent = |id: i32| self.widgets.list.get(&id).map_or([0; 2], |w| w.cell);
        let ends = s.arrows.map(extent);
        let body = length - ends[0][along] - ends[1][along];
        let way = body - (spare + s.far);
        let mut grip = (i64::from(shown) * i64::from(way) / i64::from(all)) as i32;
        grip = grip.max(s.caps[0] + s.caps[1] + least.max(1));
        let stretched = s.caps != [0; 2];
        let hidden = grip <= 0 || grip >= way;
        let mut new = s.clone();
        new.length = length;
        // A rail with fixed ends is stretched to the length.
        if let Some((surface, layer)) = s.rail {
            if s.rail_caps != [0; 2] {
                let source = s.rail_source.unwrap_or(surface);
                let bitmap = self.stretch(source, s.down, s.rail_caps, body);
                let surface = self.add_surface(bitmap);
                self.stage.tags.remove(&surface);
                self.replace_picture(layer, surface);
                (new.rail, new.rail_source) = (Some((surface, layer)), Some(source));
            }
            if let Some(size) = new.rail.and_then(|(id, _)| self.stage.surfaces.get(&id)).map(|s| [s.width, s.height]) {
                new.breadth = size[1 - along];
            }
            let mut to = at;
            to[along] += ends[0][along];
            if let Some(layer) = self.stage.layers.get_mut(&layer) {
                layer.at = to;
            }
        } else {
            new.breadth = match ends[0][1 - along].max(ends[1][1 - along]) {
                0 => s.cell + 2 * s.inset[1 - along],
                breadth => breadth,
            };
        }
        let mut to = at;
        to[along] += length - ends[1][along];
        self.move_widget(s.arrows[1], to);
        self.move_widget(s.arrows[0], at);
        new.range = (all - shown).max(0);
        new.page = shown.max(1);
        if hidden {
            (new.value, new.offset) = (-1, -1);
        } else if stretched {
            let source = s.grip_source.unwrap_or(grip_surface);
            let bitmap = self.stretch(source, s.down, s.caps, grip);
            let surface = self.add_surface(bitmap);
            self.stage.tags.remove(&surface);
            new.grip_source = Some(source);
            new.grip = grip;
            if let Some(widget) = self.widgets.list.get_mut(&id) {
                if widget.surface != source {
                    self.stage.surfaces.remove(&widget.surface);
                }
                widget.surface = surface;
                let layer = widget.layer;
                self.replace_picture(layer, surface);
            }
        }
        if !hidden {
            new.way = way - new.grip;
            new.value = value.clamp(0, new.range);
            new.offset = if new.range > 0 { new.value * new.way / new.range } else { 0 };
        }
        let visible = self.widgets.list.get(&id).is_some_and(|w| w.visible);
        let list = std::mem::take(&mut new.list);
        if let Some(widget) = self.widgets.list.get_mut(&id) {
            widget.state = 9;
            widget.sort = Sort::Slider(Box::new(new));
        }
        self.enable_widget(id, !hidden);
        self.set_state(id, if hidden { 3 } else { 0 });
        let result = self.widgets.result;
        self.place_grip(id);
        self.widgets.result = result;
        if let Some(slider) = self.slider(id) {
            slider.list = list;
        }
        if visible {
            self.show_widget(id, true);
        }
        if hidden { -1 } else { 0 }
    }
    fn replace_picture(&mut self, layer: i32, surface: i32) {
        let bounds = self.stage.surfaces.get(&surface).map(Surface::bounds);
        if let (Some(bounds), Some(Layer { body: Body::Picture(picture), .. })) = (bounds, self.stage.layers.get_mut(&layer)) {
            (picture.source, picture.part) = (surface, bounds);
        }
    }
    /// Repeats the middle of a picture between its two ends.
    fn stretch(&self, source: i32, down: bool, caps: [i32; 2], long: i32) -> Surface {
        let blank = Surface::new(1, 1, 32).unwrap_or_else(|| unreachable!("a pixel fits"));
        let Some(source) = self.stage.surfaces.get(&source) else { return blank };
        let (width, height) = if down { (source.width, long) } else { (long, source.height) };
        let Some(mut out) = Surface::new(width.max(1), height.max(1), 32) else { return blank };
        (out.alpha, out.key) = (source.alpha, source.key);
        let whole = if down { source.height } else { source.width };
        let middle = (whole - caps[0] - caps[1]).max(1);
        let mut put = |to: i32, from: i32, size: i32| {
            let part = if down {
                Rect::new(0, from, source.width, from + size)
            } else {
                Rect::new(from, 0, from + size, source.height)
            };
            let at = if down { [0, to] } else { [to, 0] };
            out.draw(source, Place { at, from: Some(part), ..Place::default() }, Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false });
        };
        put(0, 0, caps[0]);
        let mut at = caps[0];
        while at < long - caps[1] {
            let size = middle.min(long - caps[1] - at);
            put(at, caps[0], size);
            at += size;
        }
        put(long - caps[1], whole - caps[1], caps[1]);
        out
    }

    /// Mouse buttons on the widget under the pointer. True when it acts.
    fn click(&mut self, id: i32) -> bool {
        let (pressed, down) = (self.input.button_pressed(0), self.input.button_down(0));
        let now = self.now;
        let pointer = self.input.at;
        let Some(widget) = self.widgets.list.get_mut(&id) else { return false };
        let at = widget.at;
        match (&mut widget.sort, widget.state) {
            (Sort::Button { .. } | Sort::Check { .. } | Sort::Arrow { .. }, 1) if pressed => {
                widget.until = 0;
                self.set_state(id, 2);
                true
            }
            (Sort::Check { .. }, 4) if pressed => {
                widget.until = 0;
                self.set_state(id, 5);
                true
            }
            (Sort::Button { .. } | Sort::Arrow { .. }, 2) if widget.until == 0 && !down => {
                self.set_state(id, 1);
                self.fire(id);
                true
            }
            (Sort::Check { .. }, 2 | 5) if widget.until == 0 && !down => {
                self.fire(id);
                true
            }
            (Sort::Area { .. }, _) if pressed => {
                self.fire(id);
                true
            }
            (Sort::Slider(s), 1) if pressed => {
                let along = usize::from(s.down);
                let grip = at[along] + s.inset[along] + s.offset;
                let place = pointer[along];
                s.held = Some(place - s.offset);
                if (grip..grip + s.grip).contains(&place) {
                    self.set_state(id, 2);
                } else if s.jump {
                    let offset = place - at[along] - s.inset[along] - (s.grip >> 1);
                    self.drag_to(id, offset);
                    let offset = self.slider(id).map_or(0, |s| s.offset);
                    if let Some(s) = self.slider(id) {
                        s.held = Some(place - offset);
                    }
                    self.set_state(id, 2);
                } else {
                    // One page toward the pointer, again while it is held.
                    let by = if place < grip { -s.grip } else { s.grip };
                    let to = s.offset + by;
                    (s.held, s.repeat) = (None, now + 500);
                    self.drag_to(id, to);
                    self.set_state(id, 2);
                }
                true
            }
            (Sort::Slider(s), 2) => {
                let along = usize::from(s.down);
                let place = pointer[along];
                if !down {
                    s.held = None;
                    self.set_state(id, 1);
                } else if let Some(from) = s.held {
                    self.drag_to(id, place - from);
                } else if now >= s.repeat {
                    let grip = at[along] + s.inset[along] + s.offset;
                    s.repeat = now + 50;
                    let by = match place {
                        place if place < grip => -s.grip,
                        place if place >= grip + s.grip => s.grip,
                        _ => 0,
                    };
                    let to = s.offset + by;
                    self.drag_to(id, to);
                }
                true
            }
            (Sort::Slider(s), 1) => {
                let wheel = self.input.wheel;
                let step = s.page.max(1);
                if wheel != 0 {
                    self.slide_by(id, -wheel * step);
                }
                wheel != 0
            }
            (Sort::Other(_), _) => self.panel_click(id),
            (Sort::Map { .. }, _) => {
                let area = self.widgets.list.get(&id).map_or(-1, |widget| self.map_area(widget, pointer));
                let Some(Sort::Map { over, held, .. }) = self.widgets.list.get_mut(&id).map(|w| &mut w.sort) else { return false };
                *over = area;
                if pressed && area >= 0 {
                    *held = true;
                    return true;
                }
                if down || !std::mem::take(held) {
                    return false;
                }
                self.fire(id);
                true
            }
            _ => false,
        }
    }
    /// Keys on the chosen widget. True when it acts.
    fn press(&mut self, id: i32) -> bool {
        let confirm = self.input.action(4, false);
        let now = self.now;
        let Some(widget) = self.widgets.list.get_mut(&id) else { return false };
        match (&mut widget.sort, widget.state) {
            (Sort::Button { pressed, .. } | Sort::Arrow { pressed, .. }, 1) => {
                if !confirm {
                    return false;
                }
                if *pressed {
                    widget.until = now + 100;
                    self.set_state(id, 2);
                } else {
                    self.fire(id);
                }
                true
            }
            (Sort::Check { kind, .. }, 1 | 4) => {
                if !confirm {
                    return false;
                }
                if *kind & 1 != 0 {
                    self.fire(id);
                } else {
                    widget.until = now + 100;
                    let state = if widget.state < 3 { 2 } else { 5 };
                    self.set_state(id, state);
                }
                true
            }
            (Sort::Button { .. } | Sort::Arrow { .. } | Sort::Check { .. }, 2 | 5) => {
                if widget.until != 0 && now > widget.until {
                    let check = matches!(widget.sort, Sort::Check { .. });
                    widget.until = 0;
                    if !check {
                        self.set_state(id, 1);
                    }
                    self.fire(id);
                }
                true
            }
            (Sort::Slider(s), _) => {
                let down = s.down;
                let by = [0, 1, 2, 3].map(|n| self.input.action(n, false));
                let (back, on) = if down { (by[0], by[1]) } else { (by[2], by[3]) };
                if back || on {
                    self.slide_by(id, i32::from(on) - i32::from(back));
                }
                back || on
            }
            (Sort::Area { .. }, _) if confirm => {
                self.fire(id);
                true
            }
            (Sort::Other(_), _) => self.panel_key(id),
            (Sort::Map { areas, over, .. }, _) => {
                let by = [0, 1, 2, 3].map(|n| self.input.action(n, false));
                let open = |n: &usize| areas[*n].0;
                let next = if *over < 0 || by[1] || by[3] {
                    ((*over + 1).max(0) as usize..areas.len()).find(open)
                } else if by[0] || by[2] {
                    (0..*over as usize).rev().find(open)
                } else {
                    if confirm {
                        self.fire(id);
                    }
                    return confirm;
                };
                let Some(next) = next else { return false };
                *over = next as i32;
                true
            }
            _ => false,
        }
    }
    /// One look at the mouse and the keys: 1 the mouse did something, 2 a
    /// key, 4 the choice moved, 0 nothing, -1 the pointer is outside.
    pub fn poll_widgets(&mut self) -> i32 {
        let at = self.input.at;
        let [w, h] = self.config.canvas.map(|n| n as i32);
        let grabbed = self.widgets.list.get(&self.widgets.over).is_some_and(|widget| {
            matches!(&widget.sort, Sort::Slider(_)) && widget.state == 2
        });
        let moved = std::mem::replace(&mut self.widgets.seen, at) != at || std::mem::take(&mut self.widgets.fresh);
        if moved {
            self.widgets.since = self.now;
            if !grabbed {
                let inside = Rect::new(0, 0, w, h).holds(at[0], at[1]);
                let over = self.widgets.order.clone().into_iter().find(|id| inside && self.hits(*id, at)).unwrap_or(0);
                if over != self.widgets.over {
                    self.leave();
                    let focus = self.widgets.focus;
                    if focus != 0 && focus != over {
                        self.plain(focus);
                    }
                    self.widgets.over = over;
                    self.mark(over);
                }
            }
        }
        if self.widgets.over != 0 && self.click(self.widgets.over) {
            return 1;
        }
        let focus = self.widgets.focus;
        if focus != 0 && self.press(focus) {
            return 2;
        }
        if focus != 0 {
            let near = self.widgets.list.get(&focus).map_or([0; 4], |w| w.near);
            for (action, id) in (0..).zip(near) {
                if id != 0 && self.input.action(action, false) && self.takes_focus(id) {
                    self.set_focus(id);
                    return 4;
                }
            }
        }
        let back = self.input.action(0, false) || self.input.action(2, false);
        let on = self.input.action(1, false) || self.input.action(3, false);
        let tab = self.input.key_pressed(15);
        let shift = self.input.key_down(42);
        if (back || on || tab) && self.step_focus(on || tab && !shift) {
            return 4;
        }
        0
    }

    /// Reads a description of a screen: its background and its widgets.
    fn describe(&mut self, a: &Args) -> Answer {
        let name = self.text(a[0])?;
        let Some(bytes) = self.files.bytes(&name)? else { return Ok(2) };
        let (background, items) = parse(&bytes).with_context(|| name.clone())?;
        let folder = name.rfind(['\\', '/']).map_or("", |at| &name[..=at]);
        // All pictures are read before the first widget is made.
        let mut waits = false;
        let mut pictures = vec![];
        for item in [&background].into_iter().chain(items.iter().map(|item| &item.name)).filter(|n| !n.is_empty()) {
            match self.files.picture(&format!("{folder}{item}"), 32) {
                Err(crate::player::Halt::Wait) => waits = true,
                other => pictures.push(other?),
            }
        }
        if waits {
            return Err(crate::player::Halt::Wait);
        }
        let mut pictures = pictures.into_iter();
        if !background.is_empty() {
            let Some(picture) = pictures.next().flatten() else { return Ok(4) };
            let surface = self.add_surface(Surface::clone(&picture));
            let screen = self.widgets.screen;
            if let Some(view) = self.stage.screens.get_mut(&screen).and_then(|s| s.view.as_mut()) {
                (view.background, view.offset) = (surface, [0; 2]);
            }
        }
        self.widgets.items.clear();
        let (mut last, mut leader, mut result) = (0, 0, a[1]);
        for (item, picture) in items.into_iter().zip(pictures) {
            let picture = picture.with_context(|| format!("no picture {}", item.name))?;
            let surface = self.add_surface(Surface::clone(&picture));
            self.stage.tags.remove(&surface);
            let look = Look {
                mode: if a[3] != 0 { 0 } else { 2 },
                opacity: item.opacity,
                key: [if a[3] != 0 { 0xFF00 } else { -1 }, -1],
                priority: a[2],
            };
            let sort = match item.kind {
                1 | 2 => Sort::Button { disabled: item.states == 4, pressed: true },
                3 => Sort::Button { disabled: item.states == 3, pressed: false },
                4 | 5 => self.check(i32::from(item.kind) - 4, item.states == 8, 0),
                kind => {
                    if last != kind {
                        leader = 0;
                    }
                    let disabled = item.states == if kind & 1 == 0 { 6 } else { 5 };
                    self.check(2 + i32::from(kind & 1), disabled, leader)
                }
            };
            let grouped = matches!(item.kind, 6..=9);
            let id = self.add_cells(surface, item.at, sort, &look, false);
            if grouped {
                self.join(id, leader);
                if leader == 0 {
                    leader = id;
                }
            }
            last = item.kind;
            self.show_widget(id, item.visible);
            self.enter_order(id, -1);
            if result >= 0
                && let Some(widget) = self.widgets.list.get_mut(&id)
            {
                widget.result = result;
                result += 1;
            }
            self.widgets.items.push((id, [item.size[0], item.size[1], item.states]));
        }
        Ok(0)
    }

    fn key(a: &Args, at: usize) -> [i32; 2] {
        [a[at], a[at + 1]]
    }

    /// Native functions 0x208 to 0x20C and 0x2A6 to 0x310.
    pub fn widget_call(&mut self, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        let at = [one, two];
        let truth = |v: bool| Ok(i32::from(v));
        match id {
            0x208 => self.describe(&a),
            0x209 => {
                self.widgets.items.clear();
                Ok(0)
            }
            0x20A => Ok(self.widgets.items.len() as i32),
            0x20B => {
                let Some((id, [w, h, states])) = usize::try_from(one).ok().and_then(|n| self.widgets.items.get(n)).copied() else { return Ok(0) };
                for (to, value) in [(two, id), (a[2], w), (a[3], h), (a[4], states)] {
                    self.set(to, value)?;
                }
                Ok(1)
            }
            0x20C => {
                let from = one.max(0) as usize;
                let all = self.widgets.items.len();
                let count = if two == 0 { all } else { two.max(0) as usize };
                let items: Vec<_> = self.widgets.items.iter().skip(from).take(count).copied().collect();
                if items.is_empty() {
                    return Ok(0);
                }
                for (n, (id, more)) in (0..).zip(items) {
                    for (to, value) in [(a[2], id), (a[3], more[0]), (a[4], more[1]), (a[5], more[2])] {
                        if to != 0 {
                            self.set(to + n * 4, value)?;
                        }
                    }
                }
                Ok(1)
            }
            0x2A7 => {
                let name = self.text(a[2])?;
                let surface = self.widget_picture(&name)?;
                if surface == 0 {
                    return Ok(0);
                }
                let (sort, look) = match given(a[3]) {
                    None => (Sort::Button { disabled: false, pressed: true }, Look::new(2, [-1; 2], 0)),
                    Some(disabled) => (
                        Sort::Button { disabled: disabled != 0, pressed: a[4] != 0 },
                        Look::new(a[5] & 255, Self::key(&a, 6), a[8]),
                    ),
                };
                Ok(self.add_cells(surface, at, sort, &look, false))
            }
            0x2A8 => {
                let surface = self.widget_surface(a[2]);
                let (sort, look) = match given(a[3]) {
                    None => (Sort::Button { disabled: false, pressed: true }, Look::new(2, [-1; 2], 0)),
                    Some(disabled) => (
                        Sort::Button { disabled: disabled != 0, pressed: a[4] != 0 },
                        Look::new(a[5] & 255, [-1; 2], a[6]),
                    ),
                };
                Ok(if surface == 0 { -1 } else { self.add_cells(surface, at, sort, &look, false) })
            }
            0x2A9 | 0x2AA => {
                let surface = if id == 0x2A9 {
                    let name = self.text(a[2])?;
                    self.widget_picture(&name)?
                } else {
                    self.widget_surface(a[2])
                };
                if surface == 0 {
                    return Ok(if id == 0x2A9 { 0 } else { -1 });
                }
                let (disabled, leader, look) = match given(a[4]) {
                    None => (false, 0, Look::new(2, [-1; 2], 0)),
                    Some(disabled) => {
                        let (key, priority) = if id == 0x2A9 { (Self::key(&a, 7), a[9]) } else { ([-1; 2], a[7]) };
                        (disabled != 0, a[5], Look::new(a[6] & 255, key, priority))
                    }
                };
                let sort = self.check(a[3], disabled, leader);
                let id = self.add_cells(surface, at, sort, &look, false);
                self.join(id, leader);
                Ok(id)
            }
            0x2AF => {
                let mut slider = Args2::default();
                slider.at = at;
                slider.inset = [a[2], a[3]];
                slider.grip = self.text(a[4])?;
                slider.look = Look::new(2, [-1; 2], 0);
                if a[5] != 0xFFFF {
                    slider.caps = [a[5], a[6]];
                    slider.rail = self.optional(a[7])?;
                    slider.rail_caps = [a[8], a[9]];
                    slider.arrows = [self.optional(a[10])?, self.optional(a[11])?];
                    slider.down = true;
                    if a[12] != 0xFFFF {
                        (slider.disabled, slider.down) = (a[12] != 0, a[13] != 0);
                        slider.look = Look::new(a[14] & 255, Self::key(&a, 15), a[17]);
                    }
                }
                self.add_slider(&slider)
            }
            0x2B0 => Ok(self.lay_slider(one, two, a[2], a[3], a[4], a[5], a[6])),
            0x2B4 => {
                let size = [a[2], a[3]];
                if size[0] <= 0 || size[1] <= 0 {
                    return Ok(0);
                }
                let (mut aim, mut hover, mut click) = ([-1; 2], false, false);
                if a[4] != -1 {
                    (aim, hover, click) = ([a[4], a[5]], a[6] != 0, a[7] != 0);
                }
                for n in 0..2 {
                    if aim[n] < 0 {
                        aim[n] = at[n] + (size[n] >> 1);
                    }
                }
                Ok(self.add_widget(Sort::Area { size, aim, hover, click }, at, &Look::new(0, [-1; 2], 0)))
            }
            0x2B6 => {
                if !self.stage.screens.contains_key(&one) {
                    return Ok(1);
                }
                self.widgets.screen = one;
                Ok(0)
            }
            0x2B7 => {
                self.widgets.tips = (one != 0).then_some([two, a[2]]);
                self.widgets.font = a[3];
                Ok(0)
            }
            // Shapes of the mouse pointer.
            0x2B8 => truth((0..=6).contains(&one)),
            0x2B9 => {
                self.widgets.result = -1;
                self.set_focus(0);
                self.leave();
                self.widgets.fresh = true;
                Ok(0)
            }
            0x2BA => {
                self.widgets.polled = self.poll_widgets();
                Ok(self.widgets.polled)
            }
            0x2BB => Ok(std::mem::replace(&mut self.widgets.result, -1)),
            0x2BC => {
                if self.widgets.order.is_empty() {
                    return Ok(1);
                }
                if one != 0 && !self.widgets.order.contains(&one) {
                    return Ok(2);
                }
                if one != 0 && !self.takes_focus(one) {
                    return Ok(3);
                }
                self.set_focus(one);
                Ok(0)
            }
            0x2BD => Ok(self.widgets.focus),
            0x2BE => Ok(self.widgets.over),
            0x2BF => {
                for id in self.widgets.list.keys().copied().collect::<Vec<_>>() {
                    self.drop_widget(id);
                }
                Ok(0)
            }
            0x2C0 => truth(std::mem::replace(&mut self.widgets.overlay, one != 0)),
            0x2C1 => Ok(std::mem::replace(&mut self.widgets.tag, one)),
            0x2C2 => {
                let gone: Vec<i32> = (self.widgets.list.iter())
                    .filter(|(_, widget)| (widget.tag == one) != (two & 255 != 0))
                    .map(|(id, _)| *id)
                    .collect();
                for id in gone {
                    self.drop_widget(id);
                }
                Ok(0)
            }
            0x2C3 => {
                let handle = self.machine.memory.get(one as u32)?;
                let done = self.drop_widget(handle);
                if done == 0 {
                    self.set(one, 0)?;
                }
                Ok(done)
            }
            0x2C4 => Ok(self.enter_order(one, two)),
            0x2C5 => {
                self.leave_order(one);
                Ok(0)
            }
            0x2C6 => {
                self.set_focus(0);
                self.leave();
                self.widgets.order.clear();
                Ok(0)
            }
            0x2C7 => {
                self.widgets.grabbed = one;
                Ok(0)
            }
            // Puts the order away for one of its own, and brings it back.
            0x2C9 => {
                if self.widgets.order.is_empty() {
                    return Ok(1);
                }
                let focus = self.widgets.focus;
                self.set_focus(0);
                self.leave();
                let order = std::mem::take(&mut self.widgets.order);
                self.widgets.stack.push((order, focus));
                Ok(0)
            }
            0x2CA => {
                let Some((order, _)) = self.widgets.stack.pop() else { return Ok(1) };
                self.set_focus(0);
                self.leave();
                self.widgets.order = order;
                self.widgets.fresh = true;
                Ok(0)
            }
            0x2CF => truth(self.enable_widget(one, two != 0)),
            0x2D0 => truth(self.widgets.list.get(&one).is_some_and(|w| w.enabled)),
            0x2D1 => {
                self.show_widget(one, two != 0);
                truth(self.widgets.list.contains_key(&one))
            }
            0x2D2 => truth(self.widgets.list.get(&one).is_some_and(|w| w.visible)),
            0x2D3 => {
                self.move_widget(one, [two, a[2]]);
                Ok(0)
            }
            0x2D5 | 0x2D6 => Ok(self.widgets.list.get(&one).map_or(0, |w| w.size()[(id - 0x2D5) as usize])),
            // Its layer and its bitmap.
            0x2D7 | 0x2D8 => {
                let Some(widget) = self.widgets.list.get(&one) else { return Ok(-1) };
                if let Sort::Other(panel) = &widget.sort {
                    return Ok(panel.part(widget, two, id == 0x2D8));
                }
                Ok(if id == 0x2D7 { widget.layer } else { widget.surface })
            }
            0x2D9 => match self.widgets.list.get(&one).map(|w| &w.sort) {
                None => Ok(-1),
                Some(Sort::Check { .. }) => Ok(self.set_checked(one, two != 0)),
                Some(Sort::Slider(_)) => {
                    let result = self.widgets.result;
                    let done = self.slide_to(one, two);
                    self.widgets.result = result;
                    Ok(done)
                }
                Some(Sort::Other(_)) => self.panel_set(one, two),
                _ => Ok(-1),
            },
            0x2DA => Ok(match self.widgets.list.get(&one) {
                Some(Widget { sort: Sort::Slider(s), .. }) => s.value,
                Some(widget @ Widget { sort: Sort::Check { .. }, .. }) => widget.checked().into(),
                Some(Widget { sort: Sort::Other(panel), .. }) => panel.value(),
                _ => -1,
            }),
            0x2DB => match self.widgets.list.get_mut(&one) {
                Some(Widget { sort: Sort::Slider(s), .. }) => {
                    s.jump = two != 0;
                    Ok(0)
                }
                Some(widget @ Widget { sort: Sort::Check { .. } | Sort::Button { .. }, .. }) => {
                    widget.whole = two != 0;
                    Ok(0)
                }
                _ => Ok(-1),
            },
            0x2DC => match self.widgets.list.get(&one).map(|w| &w.sort) {
                Some(Sort::Check { .. }) => {
                    self.hold_group(one, two != 0);
                    Ok(0)
                }
                Some(Sort::Other(_)) => {
                    self.hold_panel(one, two != 0);
                    Ok(0)
                }
                _ => Ok(-1),
            },
            0x2DD => Ok(0),
            0x2DE => Ok(match self.widgets.list.get(&one).map(|w| &w.sort) {
                Some(Sort::Check { .. }) => self.choose(one, two),
                _ => -1,
            }),
            0x2DF => {
                let (_, peers) = self.group(one);
                let place = peers.iter().position(|peer| self.widgets.list.get(peer).is_some_and(Widget::checked));
                Ok(place.unwrap_or(0) as i32)
            }
            0x2CB => {
                let Some(widget) = self.widgets.list.get_mut(&one) else { return Ok(0) };
                widget.result = two;
                Ok(1)
            }
            0x2CC => {
                let tip = self.optional(two)?;
                let Some(widget) = self.widgets.list.get_mut(&one) else { return Ok(0) };
                widget.tip = tip;
                Ok(1)
            }
            0x2CD => {
                let Some(widget) = self.widgets.list.get_mut(&one) else { return Ok(0) };
                // Given as left, right, up, down.
                widget.near = [a[3], a[4], two, a[2]];
                Ok(1)
            }
            0x2E5 => match self.widgets.list.get_mut(&one).map(|w| &mut w.sort) {
                Some(Sort::Area { aim, .. }) => {
                    *aim = [two, a[2]];
                    Ok(1)
                }
                _ => Ok(0),
            },
            // `[map, areas, x, y, reports]`: areas of a picture to click on.
            0x12BA => {
                let name = self.text(one)?;
                let count = two & 255;
                let Some(picture) = self.files.picture(&name, 8)?.filter(|_| count > 0) else { return Ok(0) };
                let cell = [picture.width, picture.height];
                let surface = self.keep(Surface::clone(&picture));
                let areas = vec![(true, 0); count as usize];
                let sort = Sort::Map { surface, areas, reports: a[4] != 0, over: -1, held: false };
                let id = self.add_widget(sort, [a[2], a[3]], &Look::new(0, [-1; 2], 0));
                if let Some(widget) = self.widgets.list.get_mut(&id) {
                    (widget.surface, widget.cell) = (surface, cell);
                }
                Ok(id)
            }
            // `[widget, area, open or -1, variable]`
            0x12F6 => {
                let Some(Sort::Map { areas, .. }) = self.widgets.list.get_mut(&one).map(|w| &mut w.sort) else { return Ok(1) };
                let area = areas.get_mut((two & 255) as usize);
                Ok(match area {
                    None if a[3] != 0 => 3,
                    None if a[2] >= 0 => 2,
                    None => 0,
                    Some(area) => {
                        if a[2] >= 0 {
                            area.0 = a[2] != 0;
                        }
                        if a[3] != 0 {
                            area.1 = a[3];
                        }
                        0
                    }
                })
            }
            0x2A6 => self.add_made_button(&a),
            0x2AE => self.add_made_slider(&a),
            // Where the input method shows its text; the host draws that.
            0x2C8 => Ok(0),
            // Sounds of one widget. The original never turns them on.
            0x2CE => Ok(if one == 0 { -1 } else { 0 }),
            // Moves a widget to the front of another screen.
            0x2D4 => {
                let Some(widget) = self.widgets.list.get_mut(&one) else { return Ok(0) };
                (widget.screen, widget.priority) = (two, 0);
                let (home, layer) = (if widget.overlay { Home::Overlay(two) } else { Home::Own(two) }, widget.layer);
                let mut layers = vec![layer];
                if let Sort::Slider(s) = &widget.sort {
                    layers.extend(s.rail.map(|(_, layer)| layer));
                    let arrows = s.arrows;
                    layers.extend(arrows.iter().filter_map(|id| self.widgets.list.get(id)).map(|w| w.layer));
                }
                for layer in layers {
                    self.stage.detach(layer);
                    self.stage.add(home, Entry { layer, priority: 0, group: 0 }, true);
                }
                Ok(1)
            }
            0x2AB..=0x2AD | 0x2B1..=0x2B3 | 0x2B5 | 0x2E0..=0x2E4 | 0x2E6..=0x310 => self.panel_call(id, a),
            _ => Err(unhandled(id)),
        }
    }
    /// A held group stays as it is and takes no clicks.
    fn hold_group(&mut self, id: i32, on: bool) {
        let (leader, mut peers) = self.group(id);
        peers.push(leader);
        for peer in peers {
            if on {
                self.lose(peer);
            }
            if let Some(widget) = self.widgets.list.get_mut(&peer) {
                widget.enabled = !on && widget.state < 6;
                if let Sort::Check { held, .. } = &mut widget.sort {
                    *held = on;
                }
            }
        }
    }
    pub fn optional(&self, at: i32) -> Result<String> {
        if at == 0 { Ok(String::new()) } else { self.text(at) }
    }
    pub fn give_result(&mut self, result: i32) {
        self.widgets.result = result;
    }
}

/// What a slider is made of.
#[derive(Default)]
pub(crate) struct Args2 {
    pub at: [i32; 2],
    pub inset: [i32; 2],
    pub grip: String,
    pub rail: String,
    pub arrows: [String; 2],
    pub caps: [i32; 2],
    pub rail_caps: [i32; 2],
    pub down: bool,
    pub disabled: bool,
    pub look: Look,
}
impl Default for Look {
    fn default() -> Self {
        Self::new(2, [-1; 2], 0)
    }
}

/// One widget of a description file.
#[derive(Debug, PartialEq)]
struct Item {
    name: String,
    kind: u8,
    at: [i32; 2],
    opacity: i32,
    visible: bool,
    size: [i32; 2],
    states: i32,
}

fn parse(bytes: &[u8]) -> Result<(String, Vec<Item>)> {
    let mut rest = bytes.strip_prefix(b"LGM\0").context("not a Lucifen screen description")?;
    let mut take = |n: usize| -> Result<&[u8]> {
        let (head, tail) = rest.split_at_checked(n).context("truncated screen description")?;
        rest = tail;
        Ok(head)
    };
    let text = |b: &[u8]| {
        crate::memory::decode(b.split(|c| *c == 0).next().unwrap_or(b)).into_owned()
    };
    let half = |b: &[u8]| i32::from(i16::from_le_bytes([b[0], b[1]]));
    let n = usize::from(take(1)?[0]);
    let background = text(take(n)?);
    let count = half(take(2)?);
    let mut items = vec![];
    for _ in 0..count {
        let n = usize::from(take(1)?[0]);
        let name = text(take(n)?);
        let b = take(12)?;
        ensure!((1..=9).contains(&b[0]), "unknown kind {} in a screen description", b[0]);
        items.push(Item {
            name,
            kind: b[0],
            at: [half(&b[1..]), half(&b[3..])],
            opacity: i32::from(b[5]),
            visible: b[6] != 0,
            size: [half(&b[7..]), half(&b[9..])],
            states: i32::from(b[11]),
        });
    }
    Ok((background, items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_list_their_widgets() {
        let bytes = b"LGM\0\x04BG.E\x01\0\x03A.E\x01\xa9\x02K\x01\xff\x01a\0\x19\0\x03";
        let (background, items) = parse(bytes).unwrap();
        assert_eq!(background, "BG.E");
        assert_eq!(items[0].name, "A.E");
        assert_eq!((items[0].at, items[0].size, items[0].states), ([681, 331], [97, 25], 3));
        assert!(parse(&bytes[..20]).is_err());
    }
    #[test]
    fn check_boxes_keep_their_state_order() {
        assert_eq!(cells(1).0[4], 3);
        assert_eq!(cells(3).1, 3);
    }
}
