// SPDX-License-Identifier: MPL-2.0
//! Things on the screen that react to the pointer and keys: the entries of a
//! selection, system buttons and script shortcuts share these rules.
use crate::{
    keys as key,
    settings::{Area, Button, Keys, Settings},
    stage::{Content, Sprite, Stage},
};

pub(crate) const EVERYWHERE: [i32; 4] = [i32::MIN, i32::MIN, i32::MAX, i32::MAX];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Kind {
    #[default]
    Normal,
    /// A window message picks it.
    Message(i32),
    /// Only shows whether the pointer is inside.
    Indicate,
    /// Shows whether the entry before it is pointed at.
    Together,
    /// Keys that move the cursor to an entry.
    Selecting(i32),
    ByIndex,
    ByPlace,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum System {
    Button(Button),
    Shortcut(i32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum State {
    #[default]
    Fresh,
    Idle,
    Pointed,
    Disabled,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Zone {
    /// Position in the selection, or what the owner knows it by.
    pub number: i32,
    pub kind: Kind,
    /// Left, top, right and bottom, all inclusive.
    pub rect: Option<[i32; 4]>,
    /// Items shown while idle, pointed at and unavailable.
    pub sprites: [Option<(i32, u64)>; 3],
    pub disabled: bool,
    /// Neither the pointer nor the cursor keys find it.
    pub dead: bool,
    /// A button of the player, not of the script's own list.
    pub system: Option<System>,
    /// The cursor keys pass it over.
    pub unreachable: bool,
    /// Pointing alone picks it.
    pub hover_fires: bool,
    /// Clicks and keys do not pick it.
    pub inert: bool,
    /// Its sound lasts only while it is pointed at.
    pub hover_sound_only: bool,
    pub first: bool,
    pub last: bool,
    /// The tab key stops here.
    pub tab: bool,
    pub keys: key::Bits,
    /// A held key or button keeps picking it.
    pub repeats: bool,
    /// Pointer hover sound, click sound, sound of a click while disabled.
    pub sounds: [Option<i32>; 3],
    pub target: usize,
    pub state: State,
}
impl Zone {
    fn holds(&self, [x, y]: [i32; 2]) -> bool {
        self.rect
            .is_some_and(|[l, t, r, b]| (l..=r).contains(&x) && (t..=b).contains(&y))
    }
    /// It answers a mouse button and is never pointed at.
    fn by_button(&self) -> bool {
        self.keys & BUTTONS != 0
    }
    fn reachable(&self) -> bool {
        self.kind == Kind::Normal && !self.disabled && !self.dead && !self.unreachable
    }
    fn centre(&self) -> Option<[i64; 2]> {
        let [l, t, r, b] = self.rect?.map(i64::from);
        Some([(l + r) / 2, (t + b) / 2])
    }
}

/// What the zones want done after an input.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    pub fired: Option<usize>,
    pub sounds: Vec<i32>,
    pub hush: Vec<i32>,
}

#[derive(Debug, Default)]
pub(crate) struct Zones {
    pub list: Vec<Zone>,
    pub current: Option<usize>,
    pub by_index: bool,
    pub tabs: bool,
    /// Items to take off the stage at the end.
    pub items: Vec<(i32, u64)>,
    pub pointer: Option<[i32; 2]>,
    pub begun: bool,
}

/// One tick's input as the zones look at it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Touch {
    pub down: key::Bits,
    pub pressed: key::Bits,
    pub at: [i32; 2],
}

const BUTTONS: key::Bits = key::MOUSE_LEFT
    | key::MOUSE_RIGHT
    | key::MOUSE_MIDDLE
    | key::WHEEL_UP
    | key::WHEEL_DOWN;

impl Zones {
    /// Puts a sprite of `source`'s sheet on a layer for as long as this lives.
    pub fn sprite(
        &mut self,
        stage: &mut Stage,
        [layer, source]: [i32; 2],
        sequence: i32,
        at: [i32; 2],
        now: u64,
    ) -> Option<(i32, u64)> {
        if sequence < 0 {
            return None;
        }
        let image = stage.layer(source)?.image.clone()?;
        let sprite = Sprite::new(image, sequence, at, 0, now).hidden();
        self.item(stage, layer, Content::Owned(sprite))
    }
    pub fn item(&mut self, stage: &mut Stage, layer: i32, content: Content) -> Option<(i32, u64)> {
        let item = (layer, stage.add(layer, content)?);
        stage.show_item(item.0, item.1, false, 0);
        self.items.push(item);
        Some(item)
    }
    /// Adds a system button. It works while its layer is visible.
    pub fn button(&mut self, stage: &mut Stage, system: System, area: &Area, now: u64) -> &mut Zone {
        let layer = stage.layer(area.layer).filter(|layer| layer.visible);
        let rect = layer.map(|layer| {
            let [x, y] = layer.origin();
            let [l, t, r, b] = area.rect;
            [l + x, t + y, r + x, b + y]
        });
        let mut sprites = [None; 3];
        if rect.is_some() {
            for (slot, sequence) in sprites.iter_mut().zip(area.states) {
                *slot = self.sprite(stage, [area.layer, area.source], sequence, area.at, now);
            }
        }
        self.list.push(Zone {
            system: Some(system),
            rect,
            sprites,
            unreachable: true,
            sounds: [area.hover_sound, area.click_sound, area.third_sound],
            ..Zone::default()
        });
        self.list.last_mut().unwrap()
    }
    /// Drops the zones from `count` on with their items.
    pub fn truncate(&mut self, stage: &mut Stage, count: usize) {
        for zone in self.list.drain(count.min(self.list.len())..) {
            for (layer, serial) in zone.sprites.into_iter().flatten() {
                stage.drop_item(layer, serial);
                self.items.retain(|item| *item != (layer, serial));
            }
        }
        self.current = self.current.filter(|i| *i < self.list.len());
    }
    /// The first display, before any input counts.
    pub fn reveal(&mut self, stage: &mut Stage, at: [i32; 2], now: u64, answer: &mut Answer) {
        if self.current.is_none() {
            self.current = self.hit(at);
        }
        self.pointer = Some(at);
        self.show(stage, now, answer);
        self.begun = true;
    }
    pub fn clear(&mut self, stage: &mut Stage) {
        for (layer, serial) in self.items.drain(..) {
            stage.drop_item(layer, serial);
        }
    }
    fn hit(&self, at: [i32; 2]) -> Option<usize> {
        let mut found = None;
        for (i, zone) in self.list.iter().enumerate() {
            if zone.kind == Kind::Normal
                && !zone.by_button()
                && !zone.disabled
                && !zone.dead
                && zone.holds(at)
            {
                found = Some(i);
                if zone.hover_fires {
                    break;
                }
            }
        }
        found
    }
    fn show(&mut self, stage: &mut Stage, now: u64, answer: &mut Answer) {
        for i in 0..self.list.len() {
            let zone = &self.list[i];
            let state = match zone.kind {
                Kind::Indicate => match self.pointer {
                    Some(at) if zone.holds(at) => State::Pointed,
                    _ => State::Idle,
                },
                Kind::Together if i > 0 && self.current == Some(i - 1) => State::Pointed,
                _ if self.current == Some(i) => State::Pointed,
                Kind::Normal if zone.disabled => State::Disabled,
                _ => State::Idle,
            };
            if state == zone.state {
                continue;
            }
            let shown = match state {
                State::Pointed if zone.sprites[1].is_some() => 1,
                State::Disabled => 2,
                State::Pointed if zone.kind != Kind::Normal => 1,
                _ => 0,
            };
            for (slot, item) in zone.sprites.iter().enumerate() {
                if let Some((layer, serial)) = item {
                    stage.show_item(*layer, *serial, slot == shown, now);
                }
            }
            if let Some(sound) = zone.sounds[0] {
                if state == State::Pointed && self.begun {
                    answer.sounds.push(sound);
                } else if zone.state == State::Pointed && zone.hover_sound_only {
                    answer.hush.push(sound);
                }
            }
            self.list[i].state = state;
        }
    }
    /// The nearest reachable entry in the direction of an arrow.
    fn toward(&self, [dx, dy]: [i64; 2]) -> Option<usize> {
        let Some(from) = self.current.and_then(|i| self.list[i].centre()) else {
            return self.list.iter().position(Zone::reachable);
        };
        let cost = |zone: &Zone| {
            let [x, y] = zone.centre()?;
            let (x, y) = (x - from[0], y - from[1]);
            let along = x * dx + y * dy;
            let aside = (x * dy + y * dx).abs();
            (along > 0 && along >= aside / 4).then_some(along + aside * 2)
        };
        self.list
            .iter()
            .enumerate()
            .filter(|(i, zone)| Some(*i) != self.current && zone.reachable())
            .filter_map(|(i, zone)| Some((cost(zone)?, i)))
            .min()
            .map(|(_, i)| i)
    }
    /// The next reachable entry in list order; the marked ends stop there.
    fn beside(&self, forward: bool) -> Option<usize> {
        let count = self.list.len();
        let start = self.current;
        let order: Vec<usize> = match (start, forward) {
            (Some(i), true) => (i + 1..count).collect(),
            (None, true) => (0..count).collect(),
            (Some(i), false) => (0..i).rev().collect(),
            (None, false) => (0..count).rev().collect(),
        };
        order.into_iter().find(|i| self.list[*i].reachable())
    }
    fn navigate(&mut self, settings: &Settings, pressed: key::Bits) -> Option<usize> {
        let mut by_index = self.by_index;
        for zone in &self.list[..self.current.map_or(0, |i| i + 1)] {
            match zone.kind {
                Kind::ByIndex => by_index = true,
                Kind::ByPlace => by_index = false,
                _ => {}
            }
        }
        if self.tabs && pressed & key::TAB != 0 {
            let start = self.current.map_or(0, |i| i + 1);
            let next = (start..self.list.len())
                .chain(0..start)
                .find(|i| self.list[*i].tab)?;
            return (next..self.list.len()).find(|i| self.list[*i].reachable());
        }
        let next = if by_index {
            if pressed & settings.mask(Keys::Next) != 0 {
                self.beside(true)
            } else if pressed & settings.mask(Keys::Previous) != 0 {
                self.beside(false)
            } else {
                None
            }
        } else {
            let arrows = [
                (key::LEFT, [-1, 0]),
                (key::UP | settings.mask(Keys::Previous), [0, -1]),
                (key::RIGHT, [1, 0]),
                (key::DOWN | settings.mask(Keys::Next), [0, 1]),
            ];
            let (_, way) = arrows.iter().find(|(mask, _)| pressed & mask != 0)?;
            self.toward(*way)
        };
        next.filter(|i| Some(*i) != self.current)
    }
    pub fn poll(
        &mut self,
        stage: &mut Stage,
        settings: &Settings,
        touch: Touch,
        decide: bool,
        now: u64,
    ) -> Answer {
        let mut answer = Answer::default();
        let moved = self.pointer != Some(touch.at);
        self.pointer = Some(touch.at);
        if moved && (self.begun || self.current.is_none()) {
            if let Some(hit) = self.hit(touch.at) {
                self.current = Some(hit);
                if self.list[hit].hover_fires {
                    answer.fired = Some(hit);
                }
            }
        }
        let by_key = |zone: &Zone, bits: key::Bits, at: [i32; 2]| {
            let hits = zone.keys & bits;
            !zone.inert
                && !zone.disabled
                && (hits & !BUTTONS != 0
                    || hits & BUTTONS != 0
                        && (zone.rect.is_none_or(|rect| rect == [0; 4]) || zone.holds(at)))
        };
        if answer.fired.is_none() {
            for (i, zone) in self.list.iter().enumerate() {
                let bits = if zone.repeats {
                    touch.down | touch.pressed
                } else {
                    touch.pressed
                };
                if !by_key(zone, bits, touch.at) {
                    continue;
                }
                if let Kind::Selecting(number) = zone.kind {
                    self.current = self
                        .list
                        .iter()
                        .position(|zone| zone.number == number && zone.reachable());
                } else {
                    answer.fired = Some(i);
                }
                break;
            }
        }
        if answer.fired.is_none() && touch.pressed & !BUTTONS != 0 {
            if let Some(next) = self.navigate(settings, touch.pressed) {
                if self.list[next].first || self.list[next].last {
                    answer.fired = Some(next);
                }
                self.current = Some(next);
            } else if decide
                && touch.pressed & settings.mask(Keys::Decide) != 0
                && let Some(i) = self.current
                && !self.list[i].inert
            {
                answer.fired = Some(i);
            }
        }
        let left = key::MOUSE_LEFT;
        if answer.fired.is_none() && (touch.down | touch.pressed) & left != 0 {
            let clicked = touch.pressed & left != 0;
            if let Some(hit) = self.hit(touch.at) {
                let zone = &self.list[hit];
                if !zone.inert && (clicked || zone.repeats) {
                    self.current = Some(hit);
                    answer.fired = Some(hit);
                }
            } else if clicked
                && let Some(zone) = self
                    .list
                    .iter()
                    .find(|zone| zone.disabled && zone.kind == Kind::Normal && zone.holds(touch.at))
            {
                answer.sounds.extend(zone.sounds[2]);
            }
        }
        self.show(stage, now, &mut answer);
        self.begun = true;
        if let Some(i) = answer.fired {
            answer.sounds.extend(self.list[i].sounds[1]);
        }
        answer
    }
}
