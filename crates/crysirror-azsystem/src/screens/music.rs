// SPDX-License-Identifier: MPL-2.0
//! The songs: four pages, and a player with its keys.
use super::tables::SONGS;
use crate::{
    button::{Event, State},
    data::at,
    files::Answer,
    sound::MUSIC,
    world::{Screen, World},
};

/// First song and number of songs of each page.
const PAGES: [(i32, i32); 4] = [(1, 8), (9, 8), (17, 8), (25, 9)];
const HINTS: std::ops::Range<i32> = 30..34;

#[derive(Default)]
pub(crate) struct Music {
    page: i32,
    /// The song that plays and the one the keys chose, from one; or 0.
    playing: i32,
    chosen: i32,
}

/// Whether a song of the list has been met in the game.
fn open(w: &World, song: i32) -> bool {
    let theme = |n: i32| {
        let done = (1..=8).chain(11..=18).filter(|n| w.data.chapter(*n)).count();
        n <= [0, 1, 4, 9, 16].iter().filter(|least| done >= **least).count() as i32
    };
    match song {
        25..=29 => theme(song - 24),
        31 => w.data.on(at::PROLOGUE_SEEN),
        32 => w.done(false, 4, [false, true], false),
        33 => w.done(true, 4, [false, true], false),
        _ => true,
    }
}

impl Music {
    fn span(&self) -> std::ops::Range<i32> {
        let (first, count) = PAGES[self.page as usize];
        first..first + count
    }
    fn hint(&self, w: &mut World, song: i32) -> Answer {
        HINTS.for_each(|id| w.stage.remove((1, id)));
        if song == 0 || !self.span().contains(&song) {
            return Ok(());
        }
        let name = SONGS[song as usize - 1].0;
        let mut pictures = vec![(format!("music_title_{name}.cpb"), [24, 64]), (format!("music_c_{name}.cpb"), [80, 144])];
        if song > 30 {
            let singer = if song == 31 { "marie" } else { "kiriko" };
            pictures.push(("music_c_miyazo.cpb".into(), [48, 176]));
            pictures.push((format!("music_c_{singer}.cpb"), [16, 208]));
        }
        for (i, (name, at)) in pictures.into_iter().enumerate() {
            let picture = w.picture(&name)?;
            w.stage.add_picture((1, HINTS.start + i as i32), at, 258, &picture);
        }
        Ok(())
    }
    fn fill(&mut self, w: &mut World) -> Answer {
        let mut buttons = vec![];
        for (i, song) in self.span().enumerate() {
            let i = i as i32;
            let top = if self.page == 3 { [384, 120] } else { [352, 144] };
            let name = if open(w, song) { SONGS[song as usize - 1].0 } else { "none" };
            let button = w.button(&format!("music_list_{name}"), [top[0] - 32 * i, top[1] + 32 * i])?;
            buttons.push((song + 6, button));
        }
        for id in 7..40 {
            w.buttons.remove(&mut w.stage, id);
        }
        for (id, button) in buttons {
            w.buttons.add(&mut w.stage, id, button);
        }
        self.chosen = 0;
        if self.playing != 0 {
            w.buttons.hold(&mut w.stage, self.playing + 6, Some(State::Over));
        }
        self.hint(w, self.playing)
    }
    fn enable(&self, w: &mut World) {
        (0..7).for_each(|id| w.enable(id, true));
        for song in self.span() {
            let on = open(w, song);
            w.enable(song + 6, on);
        }
    }
    /// The keys go to the next song that can play.
    fn choose(&mut self, w: &mut World, by: i32) -> Answer {
        let (first, count) = PAGES[self.page as usize];
        let mut song = self.chosen;
        for _ in 0..count {
            song = match song {
                0 if by > 0 => first,
                0 => first + count - 1,
                _ => first + (song + by - first).rem_euclid(count),
            };
            if song != self.playing && open(w, song) {
                self.hint(w, song)?;
                self.release(w);
                self.chosen = song;
                w.buttons.hold(&mut w.stage, song + 6, Some(State::Over));
                break;
            }
        }
        Ok(())
    }
    fn release(&mut self, w: &mut World) {
        if self.chosen != 0 && self.chosen != self.playing {
            w.buttons.hold(&mut w.stage, self.chosen + 6, None);
        }
        self.chosen = 0;
    }
    fn play(&mut self, w: &mut World, song: i32) -> Answer {
        self.release(w);
        if song == self.playing {
            return Ok(());
        }
        self.hint(w, song)?;
        if self.playing != 0 {
            w.buttons.hold(&mut w.stage, self.playing + 6, None);
            w.sounds.stop(MUSIC, true);
        }
        self.playing = song;
        w.buttons.hold(&mut w.stage, song + 6, Some(State::Over));
        w.play_track(MUSIC, SONGS[song as usize - 1].1, true, false);
        Ok(())
    }
}

impl Screen for Music {
    fn create(&mut self, w: &mut World) -> Answer {
        let back = w.picture("music_bg.cpb")?;
        w.stage.add_picture((1, 0), [0; 2], 2, &back);
        let buttons = [
            ("music_back", [592, 460]),
            ("music_b_stop", [76, 416]),
            ("music_b_play", [128, 416]),
            ("music_b_ff", [180, 416]),
            ("music_b_rew", [24, 416]),
            ("music_right", [576, 404]),
            ("music_left", [512, 404]),
        ];
        for (id, (name, at)) in buttons.into_iter().enumerate() {
            w.put_button(id as i32, name, at)?;
        }
        self.fill(w)?;
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        self.enable(w);
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        match (id, event) {
            (7.., Event::Enter) => {
                self.hint(w, id - 6)?;
                self.release(w);
            }
            (7.., Event::Leave) => self.hint(w, self.playing)?,
            (7.., Event::Click) => self.play(w, id - 6)?,
            (0, Event::Click) => {
                w.sounds.stop(MUSIC, true);
                w.leave(0, 0);
            }
            (1, Event::Click) => {
                if self.playing != 0 {
                    w.buttons.hold(&mut w.stage, self.playing + 6, None);
                    w.sounds.stop(MUSIC, true);
                    self.playing = 0;
                }
            }
            (2, Event::Click) => {
                if self.chosen != 0 {
                    self.play(w, self.chosen)?;
                }
            }
            (3, Event::Click) => self.choose(w, 1)?,
            (4, Event::Click) => self.choose(w, -1)?,
            (5 | 6, Event::Click) => {
                let old = self.page;
                self.page = (old + if id == 5 { 1 } else { -1 }).rem_euclid(4);
                if let Err(halt) = self.fill(w) {
                    self.page = old;
                    return Err(halt);
                }
                self.enable(w);
                w.fade(33, 16);
            }
            _ => {}
        }
        Ok(())
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 0, Event::Click)
    }
}
