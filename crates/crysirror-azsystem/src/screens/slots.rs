// SPDX-License-Identifier: MPL-2.0
//! Five pages of twenty places for saved games.
use crate::{
    button::{Button, Event, State},
    data::{at, describe},
    files::Answer,
    log::{self as history, Log},
    script::encode,
    sound::MUSIC,
    stage::Art,
    text::{Edge, spread},
    world::{Screen, World, key},
};

pub(crate) struct Slots {
    saves: bool,
    used: [bool; 20],
}

const EMPTY: &str = "セーブされていません";
const SIZE: i32 = 16;

fn file(slot: i32) -> String {
    format!("sav_{slot:04}.sav")
}

impl Slots {
    pub fn new(saves: bool) -> Self {
        Self { saves, used: [false; 20] }
    }
    fn slot(w: &World, i: i32) -> i32 {
        100 * w.data.byte(at::PAGE) + i + 101
    }
    /// The twenty places of the page at hand.
    fn fill(&mut self, w: &mut World) -> Answer {
        let page = w.data.byte(at::PAGE);
        let mut numbers = vec![];
        for i in 1..=20 {
            for part in ["n", "s"] {
                numbers.push(format!("sl_{:03}{part}.cpb", 20 * page + i));
            }
        }
        w.need(&numbers.iter().map(String::as_str).collect::<Vec<_>>())?;
        let mut buttons = vec![];
        for i in 0..20 {
            let slot = Self::slot(w, i);
            let known = w.store.get(&file(slot)).map(|entry| describe(entry));
            self.used[i as usize] = matches!(known, Some(Ok(_)));
            let [caption, time, _] = match known {
                Some(Ok(known)) => known,
                Some(Err(error)) => {
                    ::log::warn!("AZ System save {slot}: {error:#}");
                    Default::default()
                }
                None => Default::default(),
            };
            let mut button = w.button("sl_area", [268 * (i / 10) + 53, 34 * (i % 10 + 3)])?;
            let time = encode(if self.used[i as usize] { &time } else { EMPTY });
            let caption = encode(&caption);
            let mut letters = vec![];
            spread(&mut letters, &time, [39, 1], 13, 0, false);
            let x = 265 - SIZE * caption.len() as i32 / 2;
            spread(&mut letters, &caption, [x, 16], SIZE, 0, false);
            let words = w.look.draw(&letters, button.size, [0xff_ffff, 0x44_661b], Edge::Plain);
            for (state, part) in [(State::Normal, "n"), (State::Over, "s")] {
                let name = format!("sl_{:03}{part}.cpb", 20 * page + i + 1);
                let number = w.picture(&name)?.map(|picture| Art::picture(&picture));
                button.write(state, number.into_iter().chain(words.iter().cloned()));
            }
            buttons.push(button);
        }
        for (i, button) in buttons.into_iter().enumerate() {
            let id = i as i32 + 1;
            w.buttons.remove(&mut w.stage, id);
            w.buttons.add(&mut w.stage, id, button);
            w.buttons.cell(id, 1 + i / 10, 1 + i % 10);
        }
        for i in 0..5 {
            let state = (i == page).then_some(State::Over);
            w.buttons.hold(&mut w.stage, 21 + i, state);
        }
        Ok(())
    }
    fn enable(w: &mut World) {
        (0..26).for_each(|id| w.enable(id, true));
    }
    fn save(w: &mut World, slot: i32) -> anyhow::Result<()> {
        let date = encode(&w.date());
        w.data.set_raw(at::SAVE_TIME, 32, &date);
        let game = w.data.game_file()?;
        w.store.put(&file(slot), game);
        if w.data.on(at::SAVE_LOG) {
            w.store.put(&history::name(slot), w.log.file()?);
        }
        Ok(())
    }
    fn load(w: &mut World, slot: i32) -> bool {
        let Some(game) = w.store.get(&file(slot)).cloned() else { return false };
        if let Err(error) = w.data.read_game(&game) {
            ::log::warn!("AZ System save {slot}: {error:#}");
            return false;
        }
        let log = w.store.get(&history::name(slot)).filter(|_| w.data.on(at::SAVE_LOG));
        w.log = match log.map(|entry| Log::read(entry)) {
            Some(Ok(log)) => log,
            Some(Err(error)) => {
                ::log::warn!("AZ System log {slot}: {error:#}");
                Log::default()
            }
            None => Log::default(),
        };
        true
    }
}

impl Button {
    fn write(&mut self, state: State, art: impl Iterator<Item = Art>) {
        if let Some(face) = self.face(state) {
            face.extend(art);
        }
    }
}

impl Screen for Slots {
    fn create(&mut self, w: &mut World) -> Answer {
        let back = w.picture(if self.saves { "sl_bg_save.cpb" } else { "sl_bg_load.cpb" })?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        w.buttons.grid(32, 32);
        w.put_button(0, "sl_back", [592, 460])?;
        for i in 0..5 {
            w.put_button(21 + i, &format!("sl_page{}", i + 1), [40 + 112 * i, 64])?;
        }
        self.fill(w)?;
        w.buttons.cell(0, 2, 25);
        for i in 0..5 {
            w.buttons.cell(21 + i, i as usize, 0);
        }
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        Self::enable(w);
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        if event != Event::Click {
            return Ok(());
        }
        match id {
            0 => w.leave(0, if self.saves { 0 } else { w.with[0] }),
            1..=20 if self.saves => {
                Self::save(w, Self::slot(w, id - 1))?;
                self.fill(w)?;
                Self::enable(w);
                w.fade(33, 8);
            }
            1..=20 => {
                if self.used[id as usize - 1] && Self::load(w, Self::slot(w, id - 1)) {
                    w.sounds.stop(MUSIC, true);
                    w.sounds.stop_all();
                    w.leave(1, w.with[0]);
                }
            }
            _ => {
                let page = w.data.byte(at::PAGE);
                w.data.set_byte(at::PAGE, id - 21);
                if let Err(halt) = self.fill(w) {
                    w.data.set_byte(at::PAGE, page);
                    return Err(halt);
                }
                Self::enable(w);
                w.fade(33, 8);
            }
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        walk(w, code);
        if code == key::SPACE && !w.buttons.focused() {
            return self.back(w);
        }
        Ok(())
    }
    fn moved(&mut self, _: &mut World, _: [i32; 2]) {}
}

/// Keys that walk over the buttons, as on most screens.
pub(crate) fn walk(w: &mut World, code: i32) {
    match code {
        key::ENTER => w.buttons.enter(&mut w.stage),
        key::ESCAPE => w.buttons.unfocus(&mut w.stage),
        key::LEFT => w.buttons.arrow(&mut w.stage, [-1, 0]),
        key::UP => w.buttons.arrow(&mut w.stage, [0, -1]),
        key::RIGHT => w.buttons.arrow(&mut w.stage, [1, 0]),
        key::DOWN => w.buttons.arrow(&mut w.stage, [0, 1]),
        _ => {}
    }
}

