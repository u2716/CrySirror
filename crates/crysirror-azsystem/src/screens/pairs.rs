// SPDX-License-Identifier: MPL-2.0
//! Two stories side by side: the choice of a chapter and that of a diary.
//! One is open and slides away when the other one is asked for.
use crate::{
    button::{Event, State},
    files::{Answer, Picture},
    sound::MUSIC,
    stage::{CANVAS, Id},
    world::{Screen, World},
};
use std::sync::Arc;

const SLIDE: [i32; 16] = [1, 1, 2, 3, 4, 5, 6, 7, 9, 10, 12, 14, 16, 18, 20, 22];
const PALE: [i32; 16] = [1, 2, 5, 9, 15, 22, 31, 43, 57, 74, 94, 118, 145, 176, 211, 250];
/// Entries of the four chapters and where their frames are.
const ENTRIES: [i32; 4] = [4, 3, 3, 2];
const FRAMES: [[i32; 4]; 2] = [[0, 96, 160, 256], [0, 64, 128, 192]];

const BACK: i32 = 22;
const CHANGE: i32 = 23;
const fn chapter(i: i32) -> i32 {
    2 + i
}
const fn entry(i: i32, j: i32) -> i32 {
    6 + 4 * i + j
}
const fn piece(n: i32) -> Id {
    (1, 10 + n)
}
const fn frame(i: i32) -> Id {
    (1, 20 + i)
}
const HINTS: [Id; 2] = [(1, 30), (1, 31)];

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    In,
    Out,
    Still,
}

pub(crate) struct Pairs {
    diary: bool,
    second: bool,
    motion: Motion,
    step: usize,
    away: i32,
    next: u64,
}

impl Pairs {
    pub fn new(diary: bool) -> Self {
        Self { diary, second: false, motion: Motion::In, step: 0, away: 150, next: 0 }
    }
    fn people(&self) -> [&'static str; 2] {
        // The diaries go by the sisters who write them.
        let people = if self.diary { ["rea", "rio"] } else { ["hak", "its"] };
        if self.second { [people[1], people[0]] } else { people }
    }
    fn who(&self) -> &'static str {
        self.people()[0]
    }
    fn chapter_open(&self, w: &World, i: i32) -> bool {
        let base = 10 * i32::from(self.second);
        if self.diary { w.data.chapter(base + 2 * i + 2) } else { i == 0 || w.data.chapter(base + 2 * i) }
    }
    fn entry_open(&self, w: &World, i: i32, j: i32) -> bool {
        let base = 10 * i32::from(self.second);
        let half = |n: i32| w.data.chapter(base + 2 * i + n);
        match (i, j) {
            (0, 0) => w.data.on(crate::data::at::CLEARED + 1 + i32::from(self.second) as usize),
            (0, 1) | (1..=3, 0) => half(1),
            _ => half(2),
        }
    }
    fn entries(&self) -> impl Iterator<Item = (i32, i32)> + use<> {
        let count = if self.diary { 0 } else { 4 };
        (0..count).flat_map(|i| (0..ENTRIES[i as usize]).map(move |j| (i, j)))
    }
    fn stem(&self) -> &'static str {
        if self.diary { "diary" } else { "sel" }
    }

    /// Pictures of the open story: the other one in gray, a veil, and itself.
    fn pieces(&self, w: &mut World) -> Answer<[Option<Arc<Picture>>; 3]> {
        let [own, other] = self.people();
        let names = [
            format!("{}_bg_{other}_n.cpb", self.stem()),
            format!("{}_filter_{own}.cpb", self.stem()),
            format!("{}_bg_{own}_s.cpb", self.stem()),
        ];
        w.need(&names.each_ref().map(String::as_str))?;
        Ok([w.picture(&names[0])?, w.picture(&names[1])?, w.picture(&names[2])?])
    }
    fn enter(&mut self, w: &mut World) -> Answer {
        let (stem, who) = (self.stem(), self.who());
        let pieces = self.pieces(w)?;
        let mut frames = vec![];
        let mut buttons = vec![(CHANGE, w.button(&format!("{stem}_chg_{who}"), [0; 2])?, State::Normal)];
        for i in 0..4 {
            let name = if self.diary { format!("diary_{}", i + 1) } else { format!("sel_chap_{}", i + 1) };
            let state = if self.chapter_open(w, i) { State::Normal } else { State::Off };
            let mut button = w.button(&name, [0; 2])?;
            button.order = if self.second != self.diary { 4866 + i } else { 4870 - i };
            buttons.push((chapter(i), button, state));
            if !self.diary {
                frames.push(w.picture(&format!("sel_itm_frame_{who}{}.cpb", i + 1))?);
            }
        }
        for (i, j) in self.entries() {
            if self.entry_open(w, i, j) {
                let button = w.button(&format!("sel_itm_{who}{}_{}", i + 1, j + 1), [0; 2])?;
                buttons.push((entry(i, j), button, State::Normal));
            }
        }
        for (n, picture) in pieces.iter().enumerate() {
            w.stage.add_picture(piece(n as i32), [0; 2], 258 + n as i32, picture);
        }
        for (i, picture) in frames.iter().enumerate() {
            w.stage.add_picture(frame(i as i32), [0; 2], 1026, picture);
        }
        for (id, button, state) in buttons {
            w.buttons.add(&mut w.stage, id, button);
            w.buttons.set(&mut w.stage, id, false, state);
        }
        (self.away, self.motion) = (150, Motion::In);
        self.arrange(w, 0);
        Ok(())
    }
    /// Puts everything `away` steps off its place.
    fn arrange(&self, w: &mut World, alpha: i32) {
        let (away, side) = (self.away, i32::from(self.second));
        // The diary has its stories the other way round.
        let left = self.second != self.diary;
        let gap = if self.diary { 280 } else { 270 };
        let xs = if left { [-away, 0, gap + away] } else { [gap + away, 165, -away] };
        for (n, x) in xs.into_iter().enumerate() {
            w.stage.place(piece(n as i32), [x, 60]);
            w.stage.fade(piece(n as i32), alpha);
        }
        let mut places = vec![(CHANGE, [if left { 41 - away } else { 532 + away }, 404])];
        // Frames go on in the direction they came from.
        let way = if self.motion == Motion::Out { -away } else { away };
        let sway = |i: i32| (2 * (i & 1) - 1) * way;
        for i in 0..4 {
            let x = 156 * i + 8 + if left { (4 - i) * away } else { -(i + 1) * away };
            places.push((chapter(i), [x, 72]));
            let down = if self.second { sway(i) } else { -sway(i) };
            let x = FRAMES[side as usize][i as usize] - 229 * side + 248 + sway(i);
            w.stage.place(frame(i), [x, 266 + down]);
            w.stage.fade(frame(i), alpha);
        }
        for (i, j) in self.entries() {
            let down = if self.second { sway(i) } else { -sway(i) };
            let x = 32 * (2 * i - j * (1 - 2 * side)) - 292 * side + 344 + sway(i);
            places.push((entry(i, j), [x, 32 * j + 296 + down]));
        }
        for (id, at) in places {
            w.buttons.place(&mut w.stage, id, at);
            w.buttons.fade(&mut w.stage, id, alpha);
        }
    }
    fn enable(&self, w: &mut World, on: bool) {
        w.enable(BACK, on);
        w.enable(CHANGE, on);
        for i in 0..4 {
            let open = self.chapter_open(w, i);
            w.enable(chapter(i), on && open);
        }
        for (i, j) in self.entries() {
            w.enable(entry(i, j), on);
        }
    }
    fn clear(&self, w: &mut World) {
        for n in 0..3 {
            w.stage.remove(piece(n));
        }
        for i in 0..4 {
            w.stage.remove(frame(i));
        }
        for id in (2..22).chain([CHANGE]) {
            w.buttons.remove(&mut w.stage, id);
        }
    }
    fn hint(&self, w: &mut World, id: i32) -> Answer {
        let (stem, who, side) = (self.stem(), self.who(), i32::from(self.second));
        let (over, text) = match id {
            CHANGE => (None, format!("{stem}_txt_chg.cpb")),
            2..=5 if self.diary => {
                (Some(format!("diary_{who}{}.cpb", id - 1)), format!("diary_txt_{who}{}.cpb", id - 1))
            }
            2..=5 => (None, format!("sel_txt_chap_{who}{}.cpb", id - 1)),
            6..=21 => {
                let part = format!("{who}{}_{}.cpb", (id - 6) / 4 + 1, (id - 6) % 4 + 1);
                (Some(format!("sel_itm_grp_{part}")), format!("sel_txt_itm_{part}"))
            }
            _ => return Ok(()),
        };
        let over = over.map(|name| w.picture(&name)).transpose()?.flatten();
        let text = w.picture(&text)?;
        let at = if self.diary {
            [[24 + 368 * side, 144], [24 + 368 * side, 264]]
        } else {
            [[416 - 332 * side, 128], [392 - 368 * side, 216]]
        };
        w.stage.add_picture(HINTS[0], at[0], 1026, &over);
        w.stage.add_picture(HINTS[1], at[1], 1026, &text);
        Ok(())
    }
}

impl Screen for Pairs {
    fn create(&mut self, w: &mut World) -> Answer {
        self.second = w.with[0] == 1;
        let back = w.picture(&format!("{}_bg.cpb", self.stem()))?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        if !self.diary {
            let lower = w.picture("sel_frame_lower.cpb")?;
            w.stage.add_picture((1, 1), [0, CANVAS[1] - 22], 8194, &lower);
        }
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        w.put_button(BACK, &format!("{}_back", self.stem()), [592, 460])?;
        if self.diary {
            w.play_theme();
        }
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        if self.motion == Motion::Still || self.next > w.now {
            return Ok(());
        }
        match (self.motion, self.step) {
            (Motion::In, 0) => self.enter(w)?,
            (Motion::In, step @ 1..=16) => {
                self.away -= SLIDE[16 - step];
                self.arrange(w, PALE[step - 1]);
            }
            (Motion::In, _) => {
                self.arrange(w, 255);
                self.enable(w, true);
                (self.motion, self.step) = (Motion::Still, 0);
                return Ok(());
            }
            (_, 0) => self.away = 0,
            (_, step @ 1..=16) => {
                self.away += SLIDE[step - 1];
                self.arrange(w, PALE[16 - step]);
            }
            _ => {
                self.clear(w);
                self.second = !self.second;
                (self.motion, self.step) = (Motion::In, 0);
                return Ok(());
            }
        }
        self.step += 1;
        self.next = w.now + 31;
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match event {
            Event::Enter => return self.hint(w, id),
            Event::Leave => HINTS.into_iter().for_each(|hint| w.stage.remove(hint)),
            Event::Click => match id {
                BACK => w.leave(0, 0),
                CHANGE => {
                    HINTS.into_iter().for_each(|hint| w.stage.remove(hint));
                    self.enable(w, false);
                    (self.motion, self.step) = (Motion::Out, 0);
                }
                2..=5 => {
                    w.sounds.stop(MUSIC, true);
                    w.sounds.stop_all();
                    w.leave(id - 1, i32::from(self.second));
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, BACK, Event::Click)
    }
}
