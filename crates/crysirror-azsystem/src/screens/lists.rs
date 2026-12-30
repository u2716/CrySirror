// SPDX-License-Identifier: MPL-2.0
//! Scenes and stories that can be read again.
use super::tables::{EVENT_PLAYS, EVENTS, TALES};
use crate::{
    button::{Event, State},
    data::at,
    files::Answer,
    sound::MUSIC,
    world::{Screen, World},
};

fn start(w: &mut World, scenario: i32) {
    w.sounds.stop(MUSIC, true);
    w.sounds.stop_all();
    w.leave(1, scenario);
}

/// Prologues and epilogues.
#[derive(Default)]
pub(crate) struct Tales {
    open: [bool; 30],
}

impl Screen for Tales {
    fn create(&mut self, w: &mut World) -> Answer {
        let back = w.picture("proepi_bg.cpb")?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        w.put_button(0, "proepi_back", [592, 460])?;
        for (i, (name, _, before, at)) in TALES.into_iter().enumerate() {
            self.open[i] = if i == 0 { w.data.on(at::PROLOGUE_SEEN) } else { w.data.seen_scenario(before) };
            w.put_button(1 + i as i32, if self.open[i] { name } else { "proepi_none" }, at)?;
        }
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        w.enable(0, true);
        for (i, open) in self.open.into_iter().enumerate() {
            w.enable(1 + i as i32, open);
        }
        w.play_theme();
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (0, Event::Click) => w.leave(0, 0),
            (_, Event::Click) => start(w, TALES[id as usize - 1].1),
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
}

/// Scenes of the four heroines, with a still of the one under the pointer.
#[derive(Default)]
pub(crate) struct Events {
    page: i32,
}

const PEOPLE: [(&str, &str); 4] = [("rio", "event_rio"), ("rea", "event_rea"), ("mad", "event_madoka"), ("chi", "event_chimari")];
const STILL: (u8, i32) = (1, 2);

impl Events {
    fn open(&self, w: &World, i: i32) -> bool {
        w.data.seen_scenario(EVENTS[self.page as usize][i as usize])
    }
    fn count(&self) -> i32 {
        [7, 7, 5, 2][self.page as usize]
    }
    fn fill(&self, w: &mut World) -> Answer {
        let who = PEOPLE[self.page as usize].0;
        let mut buttons = vec![];
        for i in 0..self.count() {
            let name = if self.open(w, i) { format!("event_scene_{who}_{}", i + 1) } else { "event_scene_none".into() };
            let mut button = w.button(&name, [248 - 40 * i, 128 + 40 * i])?;
            button.order = 8450;
            buttons.push(button);
        }
        for id in 5..12 {
            w.buttons.remove(&mut w.stage, id);
        }
        for (i, button) in buttons.into_iter().enumerate() {
            w.buttons.add(&mut w.stage, 5 + i as i32, button);
        }
        for i in 0..4 {
            let state = if i == self.page { State::Over } else { State::Normal };
            w.buttons.set(&mut w.stage, 1 + i, false, state);
        }
        w.stage.remove(STILL);
        Ok(())
    }
    fn enable(&self, w: &mut World) {
        w.enable(0, true);
        (0..4).filter(|i| *i != self.page).for_each(|i| w.enable(1 + i, true));
        for i in 0..self.count() {
            let open = self.open(w, i);
            w.enable(5 + i, open);
        }
    }
}

impl Screen for Events {
    fn create(&mut self, w: &mut World) -> Answer {
        self.page = w.pages[1];
        for (n, (name, y, order)) in [("event_bg.cpb", 0, 2), ("event_frame_lower.cpb", 458, 8194)].into_iter().enumerate() {
            let picture = w.picture(name)?;
            w.stage.add_picture((1, n as i32), [0, y], order, &picture);
        }
        let mut back = w.button("event_back", [592, 460])?;
        back.order = 8450;
        w.buttons.add(&mut w.stage, 0, back);
        for (i, (_, name)) in PEOPLE.into_iter().enumerate() {
            let mut tab = w.button(name, [112 * i as i32, 64])?;
            tab.order = 8450;
            w.buttons.add(&mut w.stage, 1 + i as i32, tab);
        }
        self.fill(w)?;
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        self.enable(w);
        w.play_theme();
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (5.., Event::Enter) => {
                let name = format!("event_movie_{}_{}.cpb", PEOPLE[self.page as usize].0, id - 4);
                let still = w.picture(&name)?;
                w.stage.add_picture(STILL, [312, 96], 258, &still);
            }
            (5.., Event::Leave) => w.stage.remove(STILL),
            (0, Event::Click) => w.leave(0, 0),
            (1..=4, Event::Click) => {
                let old = std::mem::replace(&mut self.page, id - 1);
                if let Err(halt) = self.fill(w) {
                    self.page = old;
                    return Err(halt);
                }
                self.enable(w);
                w.fade(33, 16);
            }
            (_, Event::Click) => start(w, EVENT_PLAYS[self.page as usize][id as usize - 5]),
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
    fn leave(&mut self, w: &mut World) {
        w.pages[1] = self.page;
    }
}

/// Three more stories.
pub(crate) struct Extra;

/// A name, the chapter that opens it and its scenario.
const EXTRAS: [(&str, i32, i32); 3] = [("rin", 13, 2), ("kuo", 5, 3), ("rob", 15, 4)];

impl Screen for Extra {
    fn create(&mut self, w: &mut World) -> Answer {
        let back = w.picture("extra_bg.cpb")?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        w.put_button(0, "extra_back", [592, 460])?;
        for (i, (name, chapter, _)) in EXTRAS.into_iter().enumerate() {
            if !w.data.chapter(chapter) {
                continue;
            }
            let i = i as i32;
            let lean = 4 * ((i >> 1 & 1) - 16 * i);
            let scene = w.picture(&format!("extra_scene_{name}.cpb"))?;
            w.stage.add_picture((1, 1 + i), [lean + 396, 140 + 112 * i], 258, &scene);
            w.stage.show((1, 1 + i), false);
            w.put_button(1 + i, &format!("extra_face_{name}"), [lean + 184, 64 + 112 * i])?;
            w.put_button(4 + i, &format!("extra_{name}"), [lean + 332, 108 + 112 * i])?;
        }
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        [0, 4, 5, 6].into_iter().for_each(|id| w.enable(id, true));
        w.play_theme();
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (4..=6, Event::Enter | Event::Leave) => {
                let over = event == Event::Enter;
                w.stage.show((1, id - 3), over);
                let state = if over { State::Over } else { State::Normal };
                w.buttons.set(&mut w.stage, id - 3, false, state);
            }
            (4..=6, Event::Click) => start(w, EXTRAS[id as usize - 4].2),
            (0, Event::Click) => w.leave(0, 0),
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
}
