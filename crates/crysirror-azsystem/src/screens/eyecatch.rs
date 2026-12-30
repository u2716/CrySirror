// SPDX-License-Identifier: MPL-2.0
//! What a finished chapter has opened.
use super::tables::NEWS;
use crate::{
    data::at,
    files::Answer,
    sound::MUSIC,
    stage::{Art, CANVAS},
    transition::Request,
    world::{Screen, World, key},
};

#[derive(Default)]
pub(crate) struct Eyecatch {
    step: usize,
    back: &'static str,
    news: Vec<&'static str>,
    waits: bool,
}

impl Screen for Eyecatch {
    fn create(&mut self, w: &mut World) -> Answer {
        let (back, track) = match w.with[0] {
            1 | 7 | 13 | 17 => ("eye_bg_02.cpb", 29),
            2 | 4 | 6 | 12 | 14 | 16 => ("eye_bg_01.cpb", 28),
            3 => ("eye_bg_06.cpb", 28),
            5 | 15 => ("eye_bg_02.cpb", 28),
            8 => ("eye_bg_04.cpb", 28),
            11 => ("eye_bg_05.cpb", 28),
            18 => ("eye_bg_03.cpb", 28),
            _ => ("", 0),
        };
        self.back = back;
        self.news = NEWS
            .iter()
            .filter(|(flag, _)| w.data.flag(*flag) == 1 && !w.data.on(at::SHARED_FLAGS + *flag as usize - 1))
            .map(|(_, name)| *name)
            .take(3)
            .collect();
        w.stage.blit(Art::solid(CANVAS, [255; 3], 255));
        if back.is_empty() {
            self.step = 4;
            return Ok(());
        }
        w.need(&[back])?;
        w.play_track(MUSIC, track, true, false);
        w.fade(33, 16);
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        match self.step {
            0 => {
                let back = w.picture(self.back)?;
                w.stage.blit_picture(&back, [0; 2]);
                w.turn(Request::new(3, [33, 5, 0, 0]));
            }
            1..=3 => {
                if let Some(name) = self.news.get(self.step - 1) {
                    let picture = w.picture(&format!("sel_itm_{name}@s.cpb"))?;
                    w.stage.blit_picture(&picture, [76 * (self.step as i32 - 1) + 12, 388]);
                    w.fade(33, 16);
                }
            }
            4 if self.back.is_empty() => {}
            4 => {
                self.waits = true;
                return Ok(());
            }
            5 => {
                w.stage.blacken();
                w.fade(33, 32);
            }
            _ => {
                w.sounds.stop(MUSIC, true);
                w.leave(w.with[0], 0);
            }
        }
        self.step += 1;
        Ok(())
    }
    fn click(&mut self, _: &mut World) -> Answer {
        if std::mem::take(&mut self.waits) {
            self.step = 5;
        }
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        if code == key::ENTER { self.click(w) } else { Ok(()) }
    }
}
