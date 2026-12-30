// SPDX-License-Identifier: MPL-2.0
//! Two poems and the diaries: a voice, and its text scrolling in a panel with
//! soft edges.
use crate::{
    files::Answer,
    sound::MUSIC,
    stage::{Art, CANVAS, Id},
    world::{Screen, World, key},
};

const BACK: Id = (1, 0);
const TEXT: Id = (1, 1);
const COVER: Id = (1, 2);

struct Sheet {
    back: &'static str,
    fade: &'static str,
    text: String,
    at: [i32; 2],
    song: String,
    /// Time of one row, in ms.
    row: u64,
}

pub(crate) struct Reader {
    sheet: Sheet,
    step: usize,
    top: i32,
    next: u64,
    end: [i32; 2],
}

impl Reader {
    pub fn poem(first: bool, end: [i32; 2]) -> Self {
        let sheet = |back, fade, text: &str, at, song: &str| Sheet {
            back,
            fade,
            text: text.into(),
            at,
            song: song.into(),
            row: 50,
        };
        Self::new(
            if first {
                sheet("poem_mad_bg.cpb", "poem_mad_fade.cpb", "poem_mad_text.cpb", [22, 126], "track_07.ogg")
            } else {
                sheet("poem_chi_bg.cpb", "poem_chi_fade.cpb", "poem_chi_text.cpb", [35, 29], "track_02.ogg")
            },
            end,
        )
    }
    /// A diary, one of four of each sister.
    pub fn diary(n: i32, second: bool, end: [i32; 2]) -> Self {
        let who = if second { "rio" } else { "rea" };
        let rows = if second { [172, 164, 115, 133] } else { [155, 165, 155, 160] };
        Self::new(
            Sheet {
                back: "diary_cv_bg.cpb",
                fade: "diary_cv_fade.cpb",
                text: format!("diary_cv_{who}{n}.cpb"),
                at: [40, 110],
                song: format!("diary_{who}_d{n:02}.ogg"),
                row: rows[(n - 1).clamp(0, 3) as usize],
            },
            end,
        )
    }
    fn new(sheet: Sheet, end: [i32; 2]) -> Self {
        Self { sheet, step: 0, top: 0, next: 0, end }
    }

    fn show(&mut self, w: &mut World) -> Answer {
        let back = w.picture(self.sheet.back)?;
        let picture = w.files.surface(self.sheet.back)?;
        let fade = w.files.surface(self.sheet.fade)?;
        w.picture(&self.sheet.text)?;
        let (Some(picture), Some(fade)) = (picture, fade) else {
            self.step = 2;
            return Ok(());
        };
        w.stage.add_picture(BACK, [0; 2], 258, &back);
        // The background again where the panel is clear, over the text.
        let [x, y] = self.sheet.at;
        let cover = w.made(&format!("cover {}", self.sheet.fade), fade.size, || {
            let mut pixels = vec![0; fade.rgba.len()];
            for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
                let (px, py) = (x + i as i32 % fade.size[0], y + i as i32 / fade.size[0]);
                if px < picture.size[0] && py < picture.size[1] {
                    let from = 4 * (py * picture.size[0] + px) as usize;
                    pixel[..3].copy_from_slice(&picture.rgba[from..from + 3]);
                    pixel[3] = 255 - fade.rgba[4 * i + 3];
                }
            }
            pixels
        });
        w.stage.add(COVER, self.sheet.at, 1027, fade.size, vec![cover]);
        w.play_song(&self.sheet.song);
        w.fade(33, 16);
        self.step = 1;
        Ok(())
    }
    fn scroll(&mut self, w: &mut World) -> Answer {
        if self.next > w.now {
            return Ok(());
        }
        self.next = w.now + self.sheet.row;
        self.top += 1;
        let Some(text) = w.picture(&self.sheet.text)? else {
            self.step = 2;
            return Ok(());
        };
        let Some([width, height]) = w.files.surface(self.sheet.fade)?.map(|fade| fade.size) else { return Ok(()) };
        // The text comes in from below the panel.
        let from = (self.top - height).max(0);
        let down = (height - self.top).max(0);
        let rows = (height - down).min(text.size[1] - from);
        if rows > 0 {
            let part = Art::part(&text, [0, from, width.min(text.size[0]), rows], [0, down]);
            w.stage.add(TEXT, self.sheet.at, 1026, [width, height], vec![part]);
        } else {
            w.stage.remove(TEXT);
        }
        if self.top >= text.size[1] + height {
            self.step = 2;
        }
        Ok(())
    }
}

impl Screen for Reader {
    fn create(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        match self.step {
            0 => self.show(w)?,
            1 => self.scroll(w)?,
            2 => {
                w.sounds.stop(MUSIC, true);
                [BACK, TEXT, COVER].into_iter().for_each(|id| w.stage.remove(id));
                w.stage.blit(Art::solid(CANVAS, [255; 3], 255));
                w.fade(33, 32);
                self.step = 3;
            }
            _ => w.leave(self.end[0], self.end[1]),
        }
        Ok(())
    }
    fn click(&mut self, _: &mut World) -> Answer {
        self.step = self.step.max(2);
        Ok(())
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        if matches!(code, key::ENTER | key::ESCAPE | key::SPACE) {
            return self.click(w);
        }
        Ok(())
    }
}
