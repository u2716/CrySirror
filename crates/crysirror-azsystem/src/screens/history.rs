// SPDX-License-Identifier: MPL-2.0
//! The log: what was said, with buttons that say it again.
use crate::{
    button::Event,
    data::at,
    files::Answer,
    script::{cut, decode},
    sound::VOICE,
    stage::Art,
    text::{Edge, Glyph, Piece, Reader, Sign, ruby},
    world::{Screen, World, key},
};

const TEXT: (u8, i32) = (1, 1);
const CORNER: [i32; 2] = [25, 66];
const ROWS: i32 = 17;
const PITCH: i32 = 24;
const SIZE: i32 = 20;
const VOICE_SIZE: usize = 56;

#[derive(Default)]
pub(crate) struct History {
    first: i32,
    last: i32,
    voices: Vec<Vec<u8>>,
}

impl History {
    /// Writes the lines from the first shown one on.
    fn write(&mut self, w: &mut World) -> Answer {
        let height = PITCH * (ROWS - 1) + SIZE - 1;
        let edge = Edge::of(w.data.byte(at::TEXT_STYLE));
        let (mut y, mut letters, mut drawings, mut voices) = (CORNER[1], vec![], vec![], vec![]);
        let mut number = self.first;
        while let Some(line) = w.log.line(number) {
            let tall = PITCH + if line.reading { SIZE / 2 } else { 0 };
            if y - CORNER[1] + tall >= height {
                break;
            }
            y += tall - PITCH;
            let mut x = CORNER[0] + line.indent;
            if let Some(names) = line.voices {
                voices.push(([x - SIZE, y], names));
            }
            let mut reader = Reader(&line.text);
            while let Some(piece) = reader.piece() {
                let mut put = |sign, x| letters.push(Glyph { at: [x, y], size: SIZE, sign });
                x += match piece {
                    Piece::Letter(c) => {
                        put(Sign::Letter(c), x);
                        if c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c) { SIZE / 2 } else { SIZE }
                    }
                    Piece::Ruby(base, reading) => ruby(&mut letters, &base, &reading, [x, y], SIZE) * SIZE / 2,
                    Piece::Drawing(n) => {
                        drawings.push((n, [x, y]));
                        SIZE
                    }
                    Piece::Break => 0,
                };
            }
            y += PITCH;
            number += 1;
        }
        let mut art = w.look.draw(&letters, crate::stage::CANVAS, [0xff_ffff, 0], edge);
        for (n, at) in drawings {
            if let Some(picture) = w.picture(&format!("extfnt{n:02}.cpb"))? {
                art.push(Art { size: [SIZE; 2], ..Art::picture(&picture) }.moved(at));
            }
        }
        let mut buttons = vec![];
        for (at, _) in &voices {
            buttons.push(w.button("log_voice", *at)?);
        }
        for id in 7..37 {
            w.buttons.remove(&mut w.stage, id);
            w.buttons.free(id);
        }
        for (i, button) in buttons.into_iter().enumerate() {
            let id = 7 + i as i32;
            w.buttons.add(&mut w.stage, id, button);
            w.buttons.cell(id, 0, id as usize);
        }
        self.voices = voices.into_iter().map(|(_, names)| names).collect();
        w.stage.redraw(TEXT, art);
        Ok(())
    }
    fn enable(&self, w: &mut World) {
        for id in 7..7 + self.voices.len() as i32 {
            w.enable(id, true);
        }
    }
    fn scroll(&mut self, w: &mut World, by: i32) -> Answer {
        let old = self.first;
        self.first = (old + by).clamp(w.log.first.min(self.last), self.last);
        if let Err(halt) = self.write(w) {
            self.first = old;
            return Err(halt);
        }
        self.enable(w);
        Ok(())
    }
    fn speak(&self, w: &mut World, i: usize) {
        w.sounds.stop_voices();
        let Some(voices) = self.voices.get(i).filter(|_| w.data.on(at::VOICE_ON)) else { return };
        for (n, voice) in voices.chunks_exact(VOICE_SIZE).enumerate() {
            let name = decode(cut(&voice[..48]));
            if !name.is_empty() {
                let volume = w.data.byte(at::VOICE_VOLUMES + n);
                w.sounds.play(VOICE + n, true, &name, false, 0, volume, false);
            }
        }
    }
}

impl Screen for History {
    fn create(&mut self, w: &mut World) -> Answer {
        self.last = (w.log.count - 3 * ROWS / 4).max(0);
        self.first = self.last;
        // The story stays behind the frame.
        w.stage.keep(w.composer.shown());
        for (name, at) in [("log_frame.cpb", [0, 0]), ("log_line.cpb", [604, 72])] {
            let picture = w.picture(name)?;
            w.stage.add_picture((1, 2 + at[0]), at, 2, &picture);
        }
        w.stage.add(TEXT, [0; 2], 258, crate::stage::CANVAS, vec![]);
        w.buttons.grid(32, 40);
        let buttons = [
            (1, "log_page_up", [588, 60]),
            (0, "log_line_up", [588, 232]),
            (3, "log_line_down", [588, 260]),
            (4, "log_page_down", [588, 404]),
            (6, "log_back", [592, 460]),
        ];
        for (row, (id, name, at)) in buttons.into_iter().enumerate() {
            w.put_button(id, name, at)?;
            w.buttons.cell(id, 1, row);
        }
        self.write(w)?;
        w.fade(33, 8);
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        [0, 1, 3, 4, 6].into_iter().for_each(|id| w.enable(id, true));
        self.enable(w);
        Ok(())
    }
    fn button(&mut self, w: &mut World, id: i32, event: Event) -> Answer {
        if event != Event::Click {
            return Ok(());
        }
        match id {
            0 => self.scroll(w, -1),
            1 => self.scroll(w, -ROWS / 2),
            2 => self.scroll(w, -2),
            3 => self.scroll(w, 1),
            4 => self.scroll(w, ROWS / 2),
            5 => self.scroll(w, 2),
            6 => {
                w.leave(w.before, 0);
                Ok(())
            }
            _ => {
                self.speak(w, id as usize - 7);
                Ok(())
            }
        }
    }
    fn key(&mut self, w: &mut World, code: i32) -> Answer {
        let id = match code {
            key::PAGE_UP => 1,
            key::PAGE_DOWN => 4,
            key::UP => 0,
            key::DOWN => 3,
            key::SPACE if !w.buttons.focused() => 6,
            _ => {
                match code {
                    key::LEFT => w.buttons.arrow(&mut w.stage, [0, -1]),
                    key::RIGHT => w.buttons.arrow(&mut w.stage, [0, 1]),
                    key::ENTER => w.buttons.enter(&mut w.stage),
                    key::ESCAPE | key::SPACE => w.buttons.unfocus(&mut w.stage),
                    _ => {}
                }
                return Ok(());
            }
        };
        self.button(w, id, Event::Click)
    }
    fn back(&mut self, w: &mut World) -> Answer {
        self.button(w, 6, Event::Click)
    }
    fn wheel(&mut self, w: &mut World, turn: i32) -> Answer {
        self.button(w, if turn > 0 { 2 } else { 5 }, Event::Click)
    }
    fn leave(&mut self, w: &mut World) {
        w.sounds.stop_voices();
    }
}

