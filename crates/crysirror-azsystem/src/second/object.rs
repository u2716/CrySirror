// SPDX-License-Identifier: MPL-2.0
//! Things scripts make: tables, drawings, sprites, buttons and sliders.
use super::{
    block::Table,
    scene::{Filter, Look},
    world::{World, event},
};
use crate::files::{Answer, Hits};
use crysirror_core::service::buttons as b;
use std::sync::Arc;

pub(crate) enum Object {
    Table(Option<Table>),
    Surface(Look),
    Sprite,
    Button(Button),
    Slider(Slider),
}

/// The five pictures a button may have, in the order of their states.
const STATES: [&str; 5] = ["", "-o", "-d", "-a", "-i"];
pub(crate) const INVALID: i32 = 4;

#[derive(Clone, Default)]
pub(crate) struct Button {
    pub images: [Option<Look>; 5],
    mask: Option<Arc<Hits>>,
    pub state: i32,
    pub lock: bool,
    pub enabled: bool,
    /// It stays in when it is clicked, until the next click.
    pub toggle: bool,
    pub focus: bool,
    /// Left and right button were down already when the pointer came.
    held: [bool; 2],
    pub tag: i32,
    pub text: String,
}

/// Where the pointer is to an object, and what its buttons did.
fn edges(world: &World) -> [[bool; 3]; 2] {
    let input = &world.input;
    [b::MOUSE_LEFT, b::MOUSE_RIGHT].map(|bit| [input.held(bit), input.pressed & bit != 0, input.up(bit)])
}

impl Button {
    pub fn load(world: &mut World, name: &str, toggle: bool) -> Answer<Option<(Self, Look)>> {
        if name.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> =
            STATES.iter().chain(&["-h"]).map(|part| super::block::named(&format!("{name}{part}"), "cpb")).collect();
        world.files.pictures(names.iter().map(String::as_str))?;
        let mask = world.mask(&names[5])?;
        let mut images: [Option<Look>; 5] = Default::default();
        for (image, name) in images.iter_mut().zip(&names) {
            *image = world.picture(name)?;
        }
        let Some(look) = images[0].clone() else {
            log::warn!("AZ System: no button {name}");
            return Ok(None);
        };
        Ok(Some((Self { images, mask, toggle, enabled: true, ..Self::default() }, look)))
    }
    /// A button that shows one drawing, and another under the pointer.
    pub fn of(normal: Look, over: Look, mask: Option<Arc<Hits>>) -> Self {
        Self { images: [Some(normal), Some(over), None, None, None], mask, enabled: true, ..Self::default() }
    }
    pub fn has(&self, state: i32) -> bool {
        usize::try_from(state).ok().and_then(|n| self.images.get(n)).is_some_and(Option::is_some)
    }
    fn hit(&self, [x, y]: [i32; 2]) -> bool {
        self.mask.as_ref().is_none_or(|mask| {
            let [w, h] = mask.size;
            (0..w).contains(&x) && (0..h).contains(&y) && mask.hit[(y * w + x) as usize]
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct Slider {
    images: [Option<Look>; 5],
    /// The way of the knob in pixels.
    length: i32,
    pub count: i32,
    pub tick: i32,
    vertical: bool,
    pub state: i32,
    pub lock: bool,
    pub enabled: bool,
    pub focus: bool,
    /// Where the knob was taken, from its corner.
    grab: Option<i32>,
    pub tag: i32,
    /// The corner of the way it slides on.
    pub at: [i32; 2],
}

impl Slider {
    pub fn load(world: &mut World, name: &str, length: i32, count: i32, vertical: bool) -> Answer<Option<(Self, Look)>> {
        let button = Button::load(world, name, false)?;
        Ok(button.map(|(button, look)| {
            let slider = Self { images: button.images, length, count: count.max(1), vertical, enabled: true, ..Self::default() };
            (slider, look)
        }))
    }
    pub fn set(&mut self, tick: i32) {
        self.tick = tick.clamp(0, self.count - 1);
    }
    fn offset(&self) -> i32 {
        if self.count < 2 { 0 } else { self.length * self.tick / (self.count - 1) }
    }
    fn nearest(&self, offset: i32) -> i32 {
        if self.count < 2 || self.length <= 0 {
            return 0;
        }
        let steps = self.count - 1;
        ((2 * offset * steps + self.length).div_euclid(2 * self.length)).clamp(0, steps)
    }
    pub fn has(&self, state: i32) -> bool {
        usize::try_from(state).ok().and_then(|n| self.images.get(n)).is_some_and(Option::is_some)
    }
    pub fn size(&self) -> [i32; 2] {
        let [w, h] = self.images[0].as_ref().map_or([0; 2], |look| look.size);
        if self.vertical { [w, h + self.length] } else { [w + self.length, h] }
    }
}

impl World {
    /// Shows a drawing the first way it has to be: as a button would.
    pub fn show_object(&mut self, id: u32, at: [i32; 2], z: i32) {
        self.stage.show(id, at, z);
        match self.objects.get_mut(&id) {
            Some(Object::Button(button)) => {
                let state = if !button.enabled && button.has(INVALID) { INVALID } else { button.state.max(0) };
                self.set_state(id, state);
            }
            Some(Object::Slider(slider)) => {
                slider.at = at;
                self.place_slider(id);
            }
            _ => {}
        }
    }
    pub fn hide_object(&mut self, id: u32) {
        self.stage.hide(id);
        if let Some(Object::Button(button)) = self.objects.get_mut(&id) {
            (button.lock, button.focus, button.held, button.state) = (false, false, [false; 2], -1);
        }
        if let Some(Object::Slider(slider)) = self.objects.get_mut(&id) {
            (slider.lock, slider.focus, slider.grab, slider.state) = (false, false, None, -1);
        }
    }
    /// Changes the picture of a button, unless it is locked or has none.
    pub fn set_state(&mut self, id: u32, state: i32) {
        let (images, own, lock) = match self.objects.get_mut(&id) {
            Some(Object::Button(button)) => (&button.images, &mut button.state, button.lock),
            Some(Object::Slider(slider)) => (&slider.images, &mut slider.state, slider.lock),
            _ => return,
        };
        let there = |state: i32| usize::try_from(state).ok().and_then(|n| images.get(n)?.as_ref());
        let state = if state == 2 && there(2).is_none() { 1 } else { state };
        if lock {
            return;
        }
        if let Some(look) = there(state) {
            *own = state;
            if let Some(node) = self.stage.nodes.get_mut(&id) {
                node.look = look.clone();
            }
        }
    }
    pub fn lock_state(&mut self, id: u32, state: i32) {
        self.set_state(id, state);
        self.set_lock(id, true);
    }
    pub fn set_lock(&mut self, id: u32, on: bool) {
        match self.objects.get_mut(&id) {
            Some(Object::Button(button)) => button.lock = on,
            Some(Object::Slider(slider)) => slider.lock = on,
            _ => {}
        }
    }
    pub fn enable(&mut self, id: u32, on: bool) {
        let (state, focus) = match self.objects.get_mut(&id) {
            Some(Object::Button(button)) => {
                button.enabled = on;
                let state = match on {
                    true if button.toggle => button.state.clamp(0, 1),
                    true => 0,
                    false if button.has(INVALID) => INVALID,
                    false if button.toggle => button.state.clamp(0, 1),
                    false => 0,
                };
                (state, std::mem::take(&mut button.focus))
            }
            Some(Object::Slider(slider)) => {
                slider.enabled = on;
                slider.grab = None;
                (if !on && slider.has(INVALID) { INVALID } else { 0 }, std::mem::take(&mut slider.focus))
            }
            _ => return,
        };
        self.set_state(id, state);
        if focus && !on {
            self.events.push_back((id, event::LEAVE, 0, 0));
        }
    }
    pub fn place_slider(&mut self, id: u32) {
        if let Some(Object::Slider(slider)) = self.objects.get(&id)
            && let Some(node) = self.stage.nodes.get_mut(&id)
        {
            let offset = slider.offset();
            let [x, y] = slider.at;
            node.at = if slider.vertical { [x, y + offset] } else { [x + offset, y] };
        }
    }

    /// One frame of every button and slider of the task in front.
    pub fn poll_objects(&mut self) {
        let top = self.top();
        let shown = |(id, node): (&u32, &super::scene::Node)| (node.task == top && node.registered).then_some(*id);
        let ids: Vec<u32> = self.stage.nodes.iter().filter_map(shown).collect();
        for id in ids {
            match self.objects.get(&id) {
                Some(Object::Button(_)) => self.poll_button(id),
                Some(Object::Slider(_)) => self.poll_slider(id),
                _ => {}
            }
        }
    }
    fn say(&mut self, id: u32, kind: i32, values: [i32; 2]) {
        self.heard = true;
        self.events.push_back((id, kind, values[0], values[1]));
    }
    fn poll_button(&mut self, id: u32) {
        let edges = edges(self);
        let at = self.input.at;
        let Some(node) = self.stage.nodes.get(&id) else { return };
        let Some(Object::Button(button)) = self.objects.get_mut(&id) else { return };
        let over = node.inside(at) && button.hit([at[0] - node.at[0], at[1] - node.at[1]]);
        if !button.enabled {
            if over {
                self.events.push_back((id, event::REFUSED, 0, 0));
            }
            return;
        }
        let mut said = vec![];
        if over && !button.focus {
            button.focus = true;
            button.held = edges.map(|[down, pressed, _]| down && !pressed);
            said.push(event::ENTER);
        } else if !over && button.focus {
            (button.focus, button.held) = (false, [false; 2]);
            said.push(event::LEAVE);
        }
        let mut state = if button.toggle { button.state.clamp(0, 1) } else { 0 };
        if over {
            for (i, [_, pressed, released]) in edges.into_iter().enumerate() {
                let base = if i == 0 { event::DOWN } else { event::RIGHT };
                if pressed {
                    said.push(base);
                    button.held[i] = false;
                }
                if released {
                    if !button.held[i] {
                        said.extend([base + 1, base + 2]);
                        if i == 0 && button.toggle {
                            state = 1 - state;
                        }
                    }
                    button.held[i] = false;
                }
            }
            if !button.toggle {
                state = if edges[0][0] && !button.held[0] { 2 } else { 1 };
            }
        }
        self.set_state(id, state);
        for kind in said {
            self.say(id, kind, [0; 2]);
        }
        debug_assert!(event::UP == event::DOWN + 1 && event::CLICK == event::DOWN + 2);
    }
    fn poll_slider(&mut self, id: u32) {
        let [[down, pressed, _], _] = edges(self);
        let at = self.input.at;
        let Some(node) = self.stage.nodes.get(&id) else { return };
        let Some(Object::Slider(slider)) = self.objects.get_mut(&id) else { return };
        if !slider.enabled {
            return;
        }
        let axis = usize::from(slider.vertical);
        let over = node.inside(at);
        if pressed && over {
            slider.grab = Some(at[axis] - node.at[axis]);
        }
        if !down && !pressed {
            slider.grab = None;
        }
        let focus = over || slider.grab.is_some();
        let turned = focus != slider.focus;
        slider.focus = focus;
        let old = slider.tick;
        if let Some(grab) = slider.grab {
            slider.tick = slider.nearest(at[axis] - grab - slider.at[axis]);
        }
        let new = slider.tick;
        let state = match (slider.grab.is_some(), focus) {
            (true, _) => 2,
            (_, true) => 1,
            _ => 0,
        };
        self.set_state(id, state);
        self.place_slider(id);
        if turned {
            self.say(id, if focus { event::ENTER } else { event::LEAVE }, [0; 2]);
        }
        if new != old {
            self.say(id, event::SCROLL, [new, old]);
        }
    }
    pub fn move_tick(&mut self, id: u32, tick: i32) {
        let Some(Object::Slider(slider)) = self.objects.get_mut(&id) else { return };
        let old = slider.tick;
        slider.set(tick);
        let new = slider.tick;
        self.place_slider(id);
        if old != new {
            self.events.push_back((id, event::SCROLL, new, old));
        }
    }
    /// A small picture that is pale until the pointer comes.
    pub fn thumbnail(&mut self, name: &str, saturation: i32) -> Answer<Option<(Button, Look)>> {
        let Some(over) = self.picture(name)? else { return Ok(None) };
        let mask = self.mask(&format!("{name}-h"))?;
        let filter = if saturation < 0 { Filter::Sepia } else { Filter::Saturation(saturation * 255 / 100) };
        let pale = over.filtered(filter.json());
        Ok(Some((Button::of(pale.clone(), over, mask), pale)))
    }
}
