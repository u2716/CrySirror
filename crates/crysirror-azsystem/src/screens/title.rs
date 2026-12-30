// SPDX-License-Identifier: MPL-2.0
//! The title: a picture put together from the chapters that are done.
use crate::{
    button::{Event, State},
    data::at,
    files::Answer,
    sound::MUSIC,
    world::{Ask, Screen, World, key, screen},
};

pub(crate) struct Title;

const PIECES: [(&str, bool, i32, bool, [i32; 2]); 16] = [
    ("title_pzl_hak_1_1.cpb", false, 1, false, [0, 0]),
    ("title_pzl_hak_1_2.cpb", false, 1, true, [44, 60]),
    ("title_pzl_hak_2_1.cpb", false, 2, false, [0, 0]),
    ("title_pzl_hak_2_2.cpb", false, 2, true, [0, 124]),
    ("title_pzl_hak_3_1.cpb", false, 3, false, [44, 108]),
    ("title_pzl_hak_3_2.cpb", false, 3, true, [0, 0]),
    ("title_pzl_hak_4_1.cpb", false, 4, false, [56, 40]),
    ("title_pzl_hak_4_2.cpb", false, 4, true, [60, 0]),
    ("title_pzl_its_1_1.cpb", true, 1, false, [428, 0]),
    ("title_pzl_its_1_2.cpb", true, 1, true, [300, 44]),
    ("title_pzl_its_2_1.cpb", true, 2, false, [364, 0]),
    ("title_pzl_its_2_2.cpb", true, 2, true, [300, 108]),
    ("title_pzl_its_3_1.cpb", true, 3, false, [316, 124]),
    ("title_pzl_its_3_2.cpb", true, 3, true, [300, 0]),
    ("title_pzl_its_4_1.cpb", true, 4, false, [316, 60]),
    ("title_pzl_its_4_2.cpb", true, 4, true, [364, 0]),
];
const BUTTONS: [&str; 10] = [
    "title_start",
    "title_graphics",
    "title_event",
    "title_proepi",
    "title_extra",
    "title_load",
    "title_music",
    "title_diary",
    "title_fit",
    "title_end",
];

fn open(w: &World) -> [bool; 10] {
    let done = |list: &[i32]| list.iter().any(|n| w.data.chapter(*n));
    [
        true,
        w.data.on(at::CLEARED + 1) && done(&[1]),
        done(&[3]),
        done(&[17]),
        done(&[13, 5, 15]),
        true,
        w.data.on(at::CLEARED + 2) && done(&[11]),
        done(&[2, 4, 6, 8, 12, 14, 16, 18]),
        done(&[7]),
        true,
    ]
}

impl Screen for Title {
    fn create(&mut self, w: &mut World) -> Answer {
        let whole = w.all_done();
        let mut parts = vec![(if whole { "title_bg_comp.cpb" } else { "title_bg_sepia.cpb" }, [0, 0])];
        if !whole {
            let shown = PIECES.iter().filter(|(_, second, n, all, _)| w.done(*second, *n, [true; 2], *all));
            parts.extend(shown.map(|(name, .., at)| (*name, *at)));
        }
        parts.push(("title_logo.cpb", if whole { [184, 0] } else { [184, 32] }));
        parts.push(("title_frame.cpb", [0, 458]));
        w.need(&parts.iter().map(|(name, _)| *name).collect::<Vec<_>>())?;
        let mut art = vec![];
        for (name, at) in parts {
            if let Some(picture) = w.picture(name)? {
                art.push(crate::stage::Art::picture(&picture).moved(at));
            }
        }
        for (i, (name, open)) in BUTTONS.iter().zip(open(w)).enumerate() {
            let at = [180 + 160 * (i as i32 / 5), 278 + 36 * (i as i32 % 5)];
            w.put_button(i as i32, name, at)?;
            let state = if open { State::Normal } else { State::Off };
            w.buttons.set(&mut w.stage, i as i32, false, state);
        }
        w.save_options()?;
        let title = w.config.identity.title.clone();
        w.data.new_game(&title);
        w.stage.add((1, 0), [0; 2], 2, crate::stage::CANVAS, art);
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        w.play_theme();
        for (i, open) in open(w).into_iter().enumerate() {
            w.enable(i as i32, open);
        }
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        if event == Event::Click {
            match id {
                0 => w.leave(screen::STORY, 0),
                1 => w.leave(screen::GALLERY, 0),
                2 => w.leave(screen::EVENTS, 0),
                3 => w.leave(screen::TALES, 0),
                4 => w.leave(screen::EXTRA, 0),
                5 => w.leave(screen::LOAD, 0),
                6 => {
                    w.sounds.stop(MUSIC, true);
                    w.leave(screen::MUSIC, 0);
                }
                7 => w.leave(screen::DIARY, 0),
                8 => w.leave(screen::FIT, 0),
                _ => w.ask = Some(Ask::Quit),
            }
        }
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        if code == key::F3 {
            w.leave(screen::LOAD, 0);
        }
        Ok(())
    }
}
