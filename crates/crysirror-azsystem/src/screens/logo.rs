// SPDX-License-Identifier: MPL-2.0
//! The maker's logo with its jingle.
use crate::{
    files::Answer,
    sound::SOUND,
    stage::{Art, CANVAS},
    transition::Request,
    world::{Screen, World, key},
};

/// When a picture comes, in ms of the jingle, and how. 1 cuts, 2 fades.
const STEPS: [(u64, Show, [i32; 3]); 10] = [
    (700, Show::Picture(1), [1, 0, 0]),
    (1000, Show::Picture(2), [1, 0, 0]),
    (1800, Show::Picture(3), [1, 0, 0]),
    (2200, Show::Picture(4), [1, 0, 0]),
    (3000, Show::Picture(5), [2, 33, 15]),
    (3800, Show::Black, [2, 25, 15]),
    (0, Show::White, [1, 0, 0]),
    (0, Show::Picture(6), [2, 33, 60]),
    (8000, Show::White, [2, 33, 32]),
    (10000, Show::End, [0, 0, 0]),
];

#[derive(Clone, Copy)]
enum Show {
    Picture(i32),
    White,
    Black,
    End,
}

#[derive(Default)]
pub(crate) struct Logo {
    step: usize,
    began: u64,
}

fn file(n: i32) -> String {
    format!("al_logo{n:02}.cpb")
}

impl Screen for Logo {
    fn create(&mut self, w: &mut World) -> Answer {
        let names: Vec<_> = (1..=6).map(file).collect();
        w.need(&names.iter().map(String::as_str).collect::<Vec<_>>())?;
        w.stage.blit(Art::solid(CANVAS, [255; 3], 255));
        w.fade(33, 16);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        w.play_sound(SOUND, "al_jingle.ogg");
        self.began = w.now;
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        let Some((time, show, [kind, interval, steps])) = STEPS.get(self.step).copied() else { return Ok(()) };
        if w.now - self.began < time {
            return Ok(());
        }
        match show {
            Show::Picture(n) => {
                let picture = w.picture(&file(n))?;
                w.stage.blit_picture(&picture, [0; 2]);
            }
            Show::White => w.stage.blit(Art::solid(CANVAS, [255; 3], 255)),
            Show::Black => w.stage.blacken(),
            Show::End => w.leave(0, 0),
        }
        self.step += 1;
        if kind == 2 {
            w.turn(Request::new(2, [interval, steps, 0, 0]));
        }
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        if matches!(code, key::ENTER | key::ESCAPE | key::SPACE) {
            w.leave(0, 0);
        }
        Ok(())
    }
    fn click(&mut self, w: &mut World) -> Answer {
        w.leave(0, 0);
        Ok(())
    }
    fn leave(&mut self, w: &mut World) {
        w.sounds.stop_all();
    }
}
