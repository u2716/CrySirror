// SPDX-License-Identifier: MPL-2.0
//! Buttons of a screen, their messages, and the grid the arrow keys walk.
use crate::{
    files::{Answer, Files, Hits, Picture},
    stage::{Art, Stage},
};
use std::{collections::BTreeMap, sync::Arc};

/// What a button tells its screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Enter,
    Leave,
    Down,
    Click,
    Menu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Off,
    Normal,
    Over,
    Pressed,
}

pub(crate) struct Button {
    pub at: [i32; 2],
    pub size: [i32; 2],
    faces: [Option<Vec<Art>>; 4],
    hits: Option<Arc<Hits>>,
    pub enabled: bool,
    /// Its picture is fixed and the keys pass over it.
    pub held: bool,
    within: bool,
    state: State,
    shown: State,
    pub alpha: i32,
    pub order: i32,
}

pub(crate) const GROUP: u8 = 200;

/// Pictures of a button file, `name.cpb` or its parts `name@n.cpb` and on.
pub(crate) struct Faces {
    pictures: [Option<Arc<Picture>>; 4],
    hits: Option<Arc<Hits>>,
}

impl Faces {
    pub fn load(files: &mut Files, name: &str) -> Answer<Self> {
        let stem = name.strip_suffix(".cpb").unwrap_or(name);
        if let Some(whole) = files.picture(&format!("{stem}.cpb"))? {
            return Ok(Self { pictures: [None, Some(whole), None, None], hits: None });
        }
        let parts = ["i", "n", "s", "p"].map(|part| format!("{stem}@{part}.cpb"));
        files.pictures(parts.iter().map(String::as_str))?;
        let [off, normal, over, pressed] = &parts;
        let hits = files.hits(&format!("{stem}@m.cpb"))?;
        let normal = files.picture(normal)?;
        if normal.is_none() {
            log::warn!("AZ System: no button {name}");
        }
        let pictures = [files.picture(off)?, normal, files.picture(over)?, files.picture(pressed)?];
        Ok(Self { pictures, hits })
    }
    fn size(&self) -> [i32; 2] {
        self.pictures[1].as_ref().map_or([0; 2], |picture| picture.size)
    }
}

impl Button {
    pub fn new(faces: Faces, at: [i32; 2]) -> Self {
        let size = faces.size();
        let art = faces.pictures.map(|picture| picture.map(|picture| vec![Art::picture(&picture)]));
        Self::drawn(art, size, faces.hits, at)
    }
    /// A button of text or other drawings: normal and under the pointer.
    pub fn made(normal: Vec<Art>, over: Vec<Art>, size: [i32; 2], at: [i32; 2]) -> Self {
        Self::drawn([None, Some(normal), Some(over), None], size, None, at)
    }
    fn drawn(faces: [Option<Vec<Art>>; 4], size: [i32; 2], hits: Option<Arc<Hits>>, at: [i32; 2]) -> Self {
        Self {
            at,
            size,
            faces,
            hits,
            enabled: false,
            held: false,
            within: false,
            state: State::Normal,
            shown: State::Normal,
            alpha: 255,
            order: 4866,
        }
    }
    pub fn face(&mut self, state: State) -> Option<&mut Vec<Art>> {
        self.faces[state as usize].as_mut()
    }
    fn covers(&self, [x, y]: [i32; 2]) -> bool {
        let [x, y] = [x - self.at[0], y - self.at[1]];
        x >= 0 && y >= 0 && x < self.size[0] && y < self.size[1]
    }
    fn hit(&self, [x, y]: [i32; 2]) -> bool {
        let Some(hits) = &self.hits else { return true };
        let [x, y] = [x - self.at[0], y - self.at[1]];
        let within = x >= 0 && y >= 0 && x < hits.size[0] && y < hits.size[1];
        within && hits.hit.get((y * hits.size[0] + x) as usize).copied().unwrap_or(false)
    }
}

/// The buttons of the present screen by number.
#[derive(Default)]
pub(crate) struct Buttons {
    pub list: BTreeMap<i32, Button>,
    columns: usize,
    rows: usize,
    cells: BTreeMap<(usize, usize), i32>,
    focus: Option<(usize, usize)>,
    pub events: Vec<(i32, Event)>,
    pub pointer: [i32; 2],
}

impl Buttons {
    pub fn clear(&mut self) {
        *self = Self { pointer: self.pointer, ..Self::default() };
    }
    pub fn grid(&mut self, columns: usize, rows: usize) {
        self.cells.clear();
        (self.columns, self.rows, self.focus) = (columns, rows, None);
    }
    /// The keys reach button `id` at a column and row.
    pub fn cell(&mut self, id: i32, column: usize, row: usize) {
        if column < self.columns && row < self.rows {
            self.cells.entry((column, row)).or_insert(id);
        }
    }
    pub fn free(&mut self, id: i32) {
        self.cells.retain(|_, one| *one != id);
        if self.cells.is_empty() {
            self.focus = None;
        }
    }
    /// Shows a button. One that is there already stays.
    pub fn add(&mut self, stage: &mut Stage, id: i32, button: Button) {
        if self.list.contains_key(&id) {
            return;
        }
        let art = button.faces[button.state as usize].clone().or_else(|| button.faces[1].clone());
        stage.add((GROUP, id), button.at, button.order, button.size, art.unwrap_or_default());
        stage.fade((GROUP, id), button.alpha);
        self.list.insert(id, button);
    }
    pub fn remove(&mut self, stage: &mut Stage, id: i32) {
        if self.list.remove(&id).is_some() {
            stage.remove((GROUP, id));
        }
    }
    pub fn enable(&mut self, id: i32, enabled: bool) {
        if let Some(button) = self.list.get_mut(&id) {
            button.enabled = enabled;
            button.within = false;
        }
    }
    pub fn fade(&mut self, stage: &mut Stage, id: i32, alpha: i32) {
        if let Some(button) = self.list.get_mut(&id) {
            button.alpha = alpha;
            stage.fade((GROUP, id), alpha);
        }
    }
    pub fn place(&mut self, stage: &mut Stage, id: i32, at: [i32; 2]) {
        if let Some(button) = self.list.get_mut(&id) {
            button.at = at;
            stage.place((GROUP, id), at);
        }
    }
    fn paint(&mut self, stage: &mut Stage, id: i32, state: State) {
        if let Some(button) = self.list.get_mut(&id)
            && !button.held
            && button.shown != state
            && let Some(art) = &button.faces[state as usize]
        {
            stage.redraw((GROUP, id), art.clone());
            button.shown = state;
        }
    }
    /// Sets whether it works and how it looks.
    pub fn set(&mut self, stage: &mut Stage, id: i32, enabled: bool, state: State) {
        if let Some(button) = self.list.get_mut(&id) {
            (button.enabled, button.state) = (enabled, state);
            self.paint(stage, id, state);
        }
    }
    /// Shows a state and keeps it whatever the pointer does.
    pub fn hold(&mut self, stage: &mut Stage, id: i32, state: Option<State>) {
        if let Some(button) = self.list.get_mut(&id) {
            button.held = false;
            let look = state.unwrap_or(State::Normal);
            if state.is_none() {
                button.state = State::Normal;
            }
            self.paint(stage, id, look);
            if let Some(button) = self.list.get_mut(&id) {
                button.held = state.is_some();
            }
        }
    }

    fn change(&mut self, stage: &mut Stage, id: i32, state: State, event: Option<Event>) {
        if let Some(button) = self.list.get_mut(&id) {
            button.state = state;
            self.events.extend(event.map(|event| (id, event)));
            self.paint(stage, id, state);
        }
    }
    fn ids(&self) -> Vec<i32> {
        self.list.iter().rev().filter(|(_, button)| button.enabled).map(|(id, _)| *id).collect()
    }
    pub fn moved(&mut self, stage: &mut Stage, at: [i32; 2]) {
        self.pointer = at;
        for id in self.ids() {
            let Some(button) = self.list.get_mut(&id) else { continue };
            let within = button.covers(at);
            let was = std::mem::replace(&mut button.within, within);
            let state = button.state;
            if button.hits.is_some() {
                let over = within && button.hit(at);
                match (over, state) {
                    (true, State::Normal) => self.change(stage, id, State::Over, Some(Event::Enter)),
                    (false, State::Over) => self.change(stage, id, State::Normal, Some(Event::Leave)),
                    (false, State::Pressed) => self.change(stage, id, State::Normal, None),
                    _ => {}
                }
            } else if within && !was {
                self.change(stage, id, State::Over, Some(Event::Enter));
            } else if !within && was {
                self.change(stage, id, State::Normal, Some(Event::Leave));
            }
        }
    }
    pub fn left(&mut self, stage: &mut Stage, at: [i32; 2], down: bool) {
        for id in self.ids() {
            let Some(button) = self.list.get(&id) else { continue };
            match (button.covers(at), down, button.state) {
                (true, true, State::Over) => self.change(stage, id, State::Pressed, Some(Event::Down)),
                (true, false, State::Pressed) => self.change(stage, id, State::Over, Some(Event::Click)),
                _ => {}
            }
        }
    }
    pub fn right(&mut self, at: [i32; 2]) {
        for id in self.ids() {
            if self.list.get(&id).is_some_and(|button| button.covers(at) && button.state == State::Over) {
                self.events.push((id, Event::Menu));
            }
        }
    }

    /// What the keys make of a button, with the messages of the pointer.
    fn press(&mut self, stage: &mut Stage, id: i32, state: State) {
        let Some(button) = self.list.get(&id).filter(|button| button.enabled) else { return };
        let (state, event) = match (state, button.state) {
            (State::Normal, State::Over) => (State::Normal, Some(Event::Leave)),
            (State::Pressed, State::Over) => (State::Over, Some(Event::Click)),
            (State::Over, State::Normal) => (State::Over, Some(Event::Enter)),
            (state, _) => (state, None),
        };
        self.change(stage, id, state, event);
    }
    pub fn focused(&self) -> bool {
        self.focus.is_some()
    }
    pub fn enter(&mut self, stage: &mut Stage) {
        if let Some(id) = self.focus.and_then(|cell| self.cells.get(&cell).copied()) {
            self.press(stage, id, State::Pressed);
        }
    }
    pub fn unfocus(&mut self, stage: &mut Stage) {
        if let Some(id) = self.focus.take().and_then(|cell| self.cells.get(&cell).copied()) {
            self.press(stage, id, State::Normal);
        }
    }
    fn open(&self, cell: (usize, usize)) -> Option<i32> {
        let id = *self.cells.get(&cell)?;
        self.list.get(&id).filter(|button| button.enabled && !button.held).map(|_| id)
    }
    fn turn(&mut self, stage: &mut Stage, cell: (usize, usize)) -> bool {
        let Some(id) = self.open(cell) else { return false };
        if let Some(old) = self.focus.and_then(|cell| self.cells.get(&cell).copied()) {
            self.press(stage, old, State::Normal);
        }
        self.focus = Some(cell);
        self.press(stage, id, State::Over);
        true
    }
    /// An arrow key: along its line first, then the nearest other line.
    pub fn arrow(&mut self, stage: &mut Stage, [dx, dy]: [i32; 2]) {
        let (columns, rows) = (self.columns, self.rows);
        let Some((column, row)) = self.focus else {
            for id in self.ids() {
                self.set(stage, id, true, State::Normal);
            }
            let cells: Vec<_> = (0..rows).flat_map(|y| (0..columns).map(move |x| (x, y))).collect();
            let _ = cells.into_iter().any(|cell| self.turn(stage, cell));
            return;
        };
        let walk = |at: usize, by: i32, n: usize| (1..n).map(move |i| (at as i32 + by * i as i32).rem_euclid(n as i32) as usize);
        let by = dx + dy;
        let along_row = |this: &mut Self, stage: &mut Stage| {
            walk(column, by, columns).any(|x| this.turn(stage, (x, row)))
        };
        let along_column = |this: &mut Self, stage: &mut Stage| {
            walk(row, by, rows).any(|y| this.turn(stage, (column, y)))
        };
        let columns_near = |this: &mut Self, stage: &mut Stage| {
            walk(column, by, columns).any(|x| (0..rows).any(|i| this.turn(stage, (x, (row + i) % rows))))
        };
        let rows_near = |this: &mut Self, stage: &mut Stage| {
            walk(row, by, rows).any(|y| (0..columns).any(|i| this.turn(stage, ((column + i) % columns, y))))
        };
        let _ = if dx != 0 {
            along_row(self, stage) || columns_near(self, stage) || rows_near(self, stage)
        } else {
            along_column(self, stage) || rows_near(self, stage) || columns_near(self, stage)
        };
    }
}

/// Frames of a picture strip that take turns.
pub(crate) struct Strip {
    pub picture: Arc<Picture>,
    pub size: [i32; 2],
    pub interval: u64,
    pub looping: bool,
    pub frame: i32,
    next: u64,
    pub running: bool,
}

impl Strip {
    pub fn new(picture: Arc<Picture>, width: i32, height: i32, interval: u64, looping: bool) -> Self {
        let width = if width == -1 { picture.size[0] } else { width };
        let height = if height == -1 { width } else { height };
        Self { picture, size: [width, height.max(1)], interval, looping, frame: 0, next: 0, running: true }
    }
    pub fn art(&self) -> Vec<Art> {
        let [w, h] = self.size;
        vec![Art::part(&self.picture, [0, self.frame * h, w, h], [0; 2])]
    }
    /// True when another frame shows.
    pub fn tick(&mut self, now: u64) -> bool {
        if !self.running || now < self.next {
            return false;
        }
        let first = self.next == 0;
        self.next = now + self.interval;
        if first {
            return false;
        }
        let count = (self.picture.size[1] / self.size[1]).max(1);
        self.frame = (self.frame + 1) % count;
        if self.frame == 0 && !self.looping {
            (self.running, self.frame) = (false, count - 1);
            return false;
        }
        true
    }
}
