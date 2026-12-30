// SPDX-License-Identifier: MPL-2.0
//! Pictures that were seen: three pages of small ones, and one in full.
use super::tables::{GALLERY, GALLERY_AT};
use crate::{
    button::{Event, State},
    files::Answer,
    stage::{CANVAS, Id},
    world::{Screen, World, key},
};

const PICTURE: Id = (1, 0);

#[derive(Default)]
pub(crate) struct Gallery {
    page: i32,
}

impl Gallery {
    fn fill(&self, w: &mut World) -> Answer {
        let page = self.page as usize;
        let back = w.picture(["cg_bg_riorea.cpb", "cg_bg_riorea.cpb", "cg_bg_etc.cpb"][page])?;
        let mut buttons = vec![];
        for (i, (name, first, count)) in GALLERY[page].iter().enumerate() {
            if (*first..first + count).any(|n| w.data.seen_picture(n)) {
                buttons.push((4 + i as i32, w.button(name, GALLERY_AT[i])?));
            }
        }
        for id in 4..32 {
            w.buttons.remove(&mut w.stage, id);
        }
        w.stage.add_picture(PICTURE, [0; 2], 2, &back);
        for (id, button) in buttons {
            w.buttons.add(&mut w.stage, id, button);
        }
        for i in 0..3 {
            let state = if i == self.page { State::Over } else { State::Normal };
            w.buttons.set(&mut w.stage, 1 + i, false, state);
        }
        Ok(())
    }
    fn enable(&self, w: &mut World) {
        for id in [0].into_iter().chain((1..4).filter(|id| id - 1 != self.page)).chain(4..32) {
            w.enable(id, true);
        }
    }
}

impl Screen for Gallery {
    fn create(&mut self, w: &mut World) -> Answer {
        self.page = w.pages[0];
        for (n, (name, y)) in [("cg_frame_upper.cpb", 0), ("cg_frame_lower.cpb", 458)].into_iter().enumerate() {
            let picture = w.picture(name)?;
            w.stage.add_picture((1, 1 + n as i32), [0, y], 8194, &picture);
        }
        for (id, name, at) in [(0, "cg_back", [592, 460]), (1, "cg_rio", [0, 64]), (2, "cg_rea", [0, 104]), (3, "cg_etc", [0, 144])] {
            let mut button = w.button(name, at)?;
            button.order = 8450;
            w.buttons.add(&mut w.stage, id, button);
        }
        self.fill(w)?;
        w.fade(33, if w.with[0] == 1 { 8 } else { 16 });
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        self.enable(w);
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (0, Event::Click) => w.leave(0, 0),
            (1..=3, Event::Click) => {
                let old = std::mem::replace(&mut self.page, id - 1);
                if let Err(halt) = self.fill(w) {
                    self.page = old;
                    return Err(halt);
                }
                self.enable(w);
                w.fade(33, 16);
            }
            (_, Event::Click) => {
                let (_, first, count) = GALLERY[self.page as usize][id as usize - 4];
                w.shown = (first..first + count).filter(|n| w.data.seen_picture(*n)).collect();
                w.leave(1, 0);
            }
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
    fn leave(&mut self, w: &mut World) {
        w.pages[0] = self.page;
    }
}

/// How a picture larger than the screen moves.
#[derive(Clone, Copy, Default, PartialEq)]
enum Pull {
    #[default]
    None,
    Fast(i32),
    Slow(i32),
}

#[derive(Default)]
pub(crate) struct Viewer {
    index: usize,
    fresh: bool,
    /// 0 along the width, 1 along the height.
    axis: Option<usize>,
    /// It shows itself from end to end before the user moves it.
    tours: bool,
    at: i32,
    low: i32,
    way: i32,
    left: i32,
    next: u64,
    pull: Pull,
}

impl Viewer {
    fn show(&mut self, w: &mut World) -> Answer {
        let number = w.shown.get(self.index).copied().unwrap_or(0);
        let picture = w.numbered(number)?;
        let size = picture.as_ref().map_or(CANVAS, |picture| picture.size);
        let axis = if size[1] > CANVAS[1] { Some(1) } else { (size[0] > CANVAS[0]).then_some(0) };
        *self = Self { index: self.index, axis, tours: axis.is_some(), ..Self::default() };
        let mut at = [0; 2];
        if let Some(axis) = axis {
            let far = size[axis] - CANVAS[axis];
            (self.low, self.left, self.way) = (-far, 2 * far, -1);
            // One tall picture begins at its lower end.
            if number == 6180 {
                (self.at, self.way) = (-far, 1);
            }
            if self.at == self.low {
                self.way = 1;
            }
            at[axis] = self.at;
        }
        w.stage.add_picture(PICTURE, at, 2, &picture);
        w.fade(33, 8);
        Ok(())
    }
    fn shift(&mut self, w: &mut World, by: i32) -> bool {
        let to = self.at + by;
        self.at = to.clamp(self.low, 0);
        let mut at = [0; 2];
        at[self.axis.unwrap_or(0)] = self.at;
        w.stage.place(PICTURE, at);
        to != self.at || self.at == 0 || self.at == self.low
    }
}

impl Screen for Viewer {
    fn create(&mut self, _: &mut World) -> Answer {
        self.fresh = true;
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        if self.fresh {
            return self.show(w);
        }
        if self.axis.is_none() || self.next > w.now {
            return Ok(());
        }
        self.next = w.now + 33;
        if self.tours {
            if self.shift(w, 2 * self.way) {
                self.way = if self.at == 0 { -1 } else { 1 };
            }
            self.left -= 2;
            self.tours = self.left > 0;
            return Ok(());
        }
        let by = match self.pull {
            Pull::None => return Ok(()),
            // Natively one or three dots a round, about sixty rounds a second.
            Pull::Slow(way) => 2 * way,
            Pull::Fast(way) => 6 * way,
        };
        self.shift(w, by);
        if self.left > 0 {
            self.left -= 2;
            if self.left <= 0 {
                self.pull = Pull::None;
            }
        }
        Ok(())
    }
    fn click(&mut self, w: &mut World) -> Answer {
        if self.tours {
            (self.tours, self.left) = (false, 0);
        } else if !self.fresh {
            if self.index + 1 < w.shown.len() {
                (self.index, self.fresh) = (self.index + 1, true);
            } else {
                w.leave(0, 0);
            }
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        w.leave(0, 0);
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        match code {
            key::ENTER => return self.click(w),
            key::SPACE => return self.back(w),
            key::LEFT | key::UP if !self.tours => self.pull = Pull::Slow(1),
            key::RIGHT | key::DOWN if !self.tours => self.pull = Pull::Slow(-1),
            _ => {}
        }
        Ok(())
    }
    fn key_up(&mut self, _: &mut World, code: i32) {
        if matches!(code, key::LEFT..=key::DOWN) {
            self.pull = Pull::None;
        }
    }
    fn moved(&mut self, _: &mut World, at: [i32; 2]) {
        let Some(axis) = self.axis.filter(|_| !self.tours) else { return };
        let (at, size) = (at[axis], CANVAS[axis]);
        self.left = 0;
        self.pull = match at {
            ..=50 => Pull::Fast(1),
            51..=100 => Pull::Slow(1),
            _ if at >= size - 50 => Pull::Fast(-1),
            _ if at >= size - 100 => Pull::Slow(-1),
            _ => Pull::None,
        };
    }
    fn wheel(&mut self, _: &mut World, turn: i32) -> Answer {
        if self.axis.is_some() && !self.tours {
            (self.left, self.pull) = (15, Pull::Fast(turn));
        }
        Ok(())
    }
}
