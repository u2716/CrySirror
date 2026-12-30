// SPDX-License-Identifier: MPL-2.0
//! The fitting room: people in all their clothes and faces.
use super::tables::FIT;
use crate::{
    button::{Event, State},
    files::Answer,
    stage::{CANVAS, Id},
    world::{Screen, World},
};

const PERSON: Id = (1, 1);
const SLIDE: [i32; 16] = [1, 1, 2, 3, 4, 5, 6, 7, 9, 10, 12, 14, 16, 18, 20, 22];
const PALE: [i32; 16] = [1, 2, 5, 9, 15, 22, 31, 43, 57, 74, 94, 118, 145, 176, 211, 250];

#[derive(Default)]
pub(crate) struct Fit {
    who: usize,
    clothes: i32,
    face: i32,
    at: [i32; 2],
    /// A person goes and the next one comes.
    motion: Option<Motion>,
    step: usize,
    away: i32,
    next: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Out,
    In,
}

impl Fit {
    fn dress(&mut self, w: &mut World) -> Answer {
        let (first, _) = FIT[self.who].1[self.clothes as usize];
        let picture = w.numbered(first + self.face)?;
        if let Some(picture) = &picture {
            self.at = [(CANVAS[0] - picture.size[0]) / 2 + 30, CANVAS[1] - picture.size[1]];
        }
        w.stage.add_picture(PERSON, self.at, 258, &picture);
        Ok(())
    }
    fn enable(&self, w: &mut World, on: bool) {
        (0..17).for_each(|id| w.enable(id, on && id != 5 + self.who as i32));
    }
    fn turn(&mut self, id: i32) {
        let clothes = FIT[self.who].1;
        match id {
            1 | 2 => {
                let by = if id == 1 { -1 } else { 1 };
                self.clothes = (self.clothes + by).rem_euclid(clothes.len() as i32);
                self.face = self.face.min(clothes[self.clothes as usize].1 - 1);
            }
            _ => {
                let by = if id == 3 { -1 } else { 1 };
                self.face = (self.face + by).rem_euclid(clothes[self.clothes as usize].1);
            }
        }
    }
}

impl Screen for Fit {
    fn create(&mut self, w: &mut World) -> Answer {
        let back = w.picture("fit_bg.cpb")?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        let buttons = [
            ("fit_back", [592, 460]),
            ("fit_up", [564, 64]),
            ("fit_down", [564, 112]),
            ("fit_left", [540, 88]),
            ("fit_right", [588, 88]),
        ];
        for (id, (name, at)) in buttons.into_iter().enumerate() {
            w.put_button(id as i32, name, at)?;
        }
        for (i, (name, _)) in FIT.iter().enumerate() {
            let i = i as i32;
            w.put_button(5 + i, &format!("fit_{name}"), [8 * (i % 4), 132 * (i / 4) + 30 * (i % 4) + 64])?;
        }
        w.buttons.set(&mut w.stage, 5, false, State::Over);
        self.dress(w)?;
        // The first person comes in like all others.
        w.stage.fade(PERSON, 0);
        (self.motion, self.step) = (Some(Motion::In), 0);
        w.fade(33, 16);
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        let Some(motion) = self.motion.filter(|_| self.next <= w.now) else { return Ok(()) };
        self.next = w.now + 31;
        match (motion, self.step) {
            (_, 0) => {
                self.away = if motion == Motion::In { 150 } else { 0 };
                let alpha = if motion == Motion::In { 0 } else { 255 };
                w.stage.fade(PERSON, alpha);
            }
            (Motion::In, step @ 1..=16) => {
                self.away -= SLIDE[16 - step];
                w.stage.fade(PERSON, PALE[step - 1]);
            }
            (Motion::Out, step @ 1..=16) => {
                self.away += SLIDE[step - 1];
                w.stage.fade(PERSON, PALE[16 - step]);
            }
            (Motion::In, _) => {
                w.stage.fade(PERSON, 255);
                self.motion = None;
                self.enable(w, true);
                return Ok(());
            }
            (Motion::Out, _) => {
                self.dress(w)?;
                w.stage.fade(PERSON, 0);
                (self.motion, self.step) = (Some(Motion::In), 0);
                return Ok(());
            }
        }
        w.stage.place(PERSON, [self.at[0] + self.away, self.at[1]]);
        self.step += 1;
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (0, Event::Click) => w.leave(0, 0),
            (1..=4, Event::Click) => {
                let old = (self.clothes, self.face);
                self.turn(id);
                if let Err(halt) = self.dress(w) {
                    (self.clothes, self.face) = old;
                    return Err(halt);
                }
                self.enable(w, true);
                w.fade(33, 16);
            }
            (_, Event::Click) => {
                w.buttons.set(&mut w.stage, 5 + self.who as i32, true, State::Normal);
                (self.who, self.clothes, self.face) = (id as usize - 5, 0, 0);
                w.buttons.set(&mut w.stage, id, false, State::Over);
                self.enable(w, false);
                (self.motion, self.step) = (Some(Motion::Out), 0);
            }
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        if self.motion.is_none() { self.button(w, 0, Event::Click) } else { Ok(()) }
    }
}
