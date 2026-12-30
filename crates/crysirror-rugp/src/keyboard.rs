// SPDX-License-Identifier: MPL-2.0
//! The keyboard on the screen with which names are entered: a picture with
//! kana, and a dictionary of the characters that a kana can become.
use crate::{files::Answer, machine::Machine, model::Object};
use crysirror_core::service::{EngineQuery, HostServices};
use crysirror_runtime::classic::{
    fonts::{Letter, Style},
    sheet::{Art, Sheet},
};
use serde_json::json;

const CELL: i32 = 32;
const ROW: usize = 20;
/// Cells with characters, before those of the dictionary.
const FIXED: usize = 120;
const CELLS: &str = "あいうえお　かきくけこ　ＡＢＣＤＥＦＧＨさしすせそ　たちつてと　ＩＪＫＬＭＮＯＰ\
なにぬねの　はひふへほ　ＱＲＳＴＵＶＷＸまみむめも　や　ゆ　よ　ＹＺ０１２３４５\
らりるれろ　わをんー々　６７８９０，．！　　　　　　　　　　　　";
/// Codes of the keys at the end: left, right, back, two for one that deletes,
/// none, and two for one that enters.
const KEYS: [i32; 8] = [37, 39, 8, 46, 46, 0, 13, 13];
const UP: usize = 139;
const DOWN: usize = 219;
/// A field out of sight that takes what is typed.
const FIELD: u32 = 700;

#[derive(Clone, Debug, Default)]
pub(crate) struct Keyboard {
    pub picture: String,
    pub words: String,
    hover: Option<usize>,
    /// The kana whose characters are shown.
    held: Option<usize>,
    row: usize,
    /// The field is there.
    typing: bool,
    open: bool,
}

pub(crate) fn code(c: char) -> i32 {
    let mut buffer = [0; 4];
    let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(c.encode_utf8(&mut buffer));
    if bad { 0 } else { bytes.iter().fold(0, |all, byte| all << 8 | i32::from(*byte)) }
}
pub(crate) fn letter(code: i32) -> Option<char> {
    let bytes = [(code >> 8) as u8, code as u8];
    let bytes = if code < 256 { &bytes[1..] } else { &bytes[..] };
    let (text, _, bad) = encoding_rs::SHIFT_JIS.decode(bytes);
    text.chars().next().filter(|c| !bad && !c.is_control())
}
/// The characters that a kana can become: a table of codes and places, each
/// with codes up to a zero.
fn words(data: &[u8], c: char) -> Vec<char> {
    let head = data.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let want = code(c) as u16;
    let table = data.get(4..head).unwrap_or(&[]);
    let Some(own) = table.chunks_exact(4).find(|own| u16::from_be_bytes([own[0], own[1]]) == want) else {
        return vec![];
    };
    let at = head + usize::from(u16::from_le_bytes([own[2], own[3]]));
    let all = data.get(at..).unwrap_or(&[]).chunks_exact(2);
    all.take_while(|own| own[0] != 0).filter_map(|own| letter(i32::from(own[0]) << 8 | i32::from(own[1]))).collect()
}

impl Machine {
    pub fn open_keyboard(&mut self, picture: Option<String>, words: Option<String>) {
        let typing = self.keyboard.as_ref().is_some_and(|own| own.typing);
        if !self.keyboard.as_ref().is_some_and(|own| own.open) {
            let (picture, words) = (picture.unwrap_or_default(), words.unwrap_or_default());
            self.keyboard = Some(Keyboard { picture, words, open: true, typing, ..Keyboard::default() });
        }
    }
    pub fn close_keyboard(&mut self) {
        if self.keyboard.take().is_some_and(|own| own.typing) {
            self.ui.push(json!({"op": "remove", "id": FIELD}));
        }
    }
    fn choices(&self) -> Vec<char> {
        let Some(own) = self.keyboard.as_ref() else { return vec![] };
        let kana = own.held.or(own.hover).filter(|i| *i < FIXED).and_then(|i| CELLS.chars().nth(i));
        match (self.world.object(&own.words), kana) {
            (Some(Object::Bytes(data)), Some(kana)) => words(data, kana),
            _ => vec![],
        }
    }
    fn keyboard_top(&self) -> i32 {
        self.stage.size[1] - 11 * CELL
    }
    /// Takes what was typed. True when the pointer belongs to the keyboard.
    pub fn type_keys(&mut self, h: &mut dyn HostServices) -> Answer<bool> {
        let own = self.keyboard.get_or_insert_default();
        if !own.typing {
            own.typing = true;
            let widget = json!({
                "id": FIELD, "kind": "text_field", "rect": [0, 0, 1, 1], "text": "", "font": "default",
                "text_size": 8, "text_color": [0, 0, 0, 0], "color": [0, 0, 0, 0], "max_length": 32,
            });
            self.ui.extend([json!({"op": "put", "widget": widget}), json!({"op": "focus", "id": FIELD})]);
        } else if let Ok(bytes) = h.query_engine(self.client, EngineQuery::UiWidget(FIELD)) {
            let widget: serde_json::Value = serde_json::from_slice(&bytes)?;
            let text = widget["text"].as_str().or_else(|| widget["spec"]["text"].as_str()).unwrap_or_default();
            if !text.is_empty() {
                self.keys.extend(text.chars().map(|c| [0, code(c)]).filter(|own| own[1] != 0));
                own.typing = false;
            }
        }
        if !own.open {
            return Ok(false);
        }
        let top = self.stage.size[1] - 11 * CELL;
        let [x, y] = [self.input.at[0], self.input.at[1] - top];
        if y < 0 || x < 0 || x >= ROW as i32 * CELL || y >= 11 * CELL {
            return Ok(false);
        }
        let cell = (x / CELL) as usize + ROW * (y / CELL) as usize;
        own.hover = Some(cell);
        let (press, wheel) = (self.input.press, self.input.wheel);
        (self.input.press, self.input.release, self.input.wheel) = (false, false, 0);
        let choices = self.choices();
        let Some(own) = &mut self.keyboard else { return Ok(true) };
        let more = choices.len() > (own.row + 5) * 18;
        if wheel > 0 || press && cell == UP {
            own.row = own.row.saturating_sub(1);
        } else if (wheel < 0 || press && cell == DOWN) && more {
            own.row += 1;
        } else if press && cell >= FIXED {
            let column = (cell - FIXED) % ROW;
            let i = (cell - FIXED) / ROW * 18 + own.row * 18 + column.wrapping_sub(1);
            if own.held.is_some() && (1..19).contains(&column)
                && let Some(c) = choices.get(i)
            {
                self.keys.push_back([0, code(*c)]);
                (own.held, own.row) = (None, 0);
            }
        } else if press && cell >= FIXED - KEYS.len() {
            match KEYS[cell + KEYS.len() - FIXED] {
                0 => {}
                key => self.keys.push_back([key, 0]),
            }
        } else if press {
            (own.held, own.row) = (Some(cell), 0);
            if self.choices().is_empty() {
                if let Some(own) = &mut self.keyboard {
                    own.held = None;
                }
                self.keys.extend(CELLS.chars().nth(cell).map(|c| [0, code(c)]));
            }
        }
        Ok(true)
    }
    /// Draws it over the screen.
    pub fn draw_keyboard(&mut self, scene: &mut Sheet) -> Answer {
        let Some(own) = self.keyboard.clone().filter(|own| own.open) else { return Ok(()) };
        let top = self.keyboard_top();
        if let Some(image) = self.files.image(&own.picture)? {
            scene.draw(Art::picture(&image.picture, [0, top]));
        }
        let style = Style { points: 28, dpi: 72, ..Style::default() };
        let choices = self.choices();
        let shown = choices.iter().skip(own.row * 18).take(5 * 18).enumerate();
        let mut letters: Vec<Letter> = shown
            .map(|(i, c)| Letter { c: *c, x: 34 + i as i32 % 18 * CELL, y: top + 193 + i as i32 / 18 * CELL, style })
            .collect();
        if own.row > 0 {
            letters.push(Letter { c: '▲', x: 610, y: top + 193, style });
        }
        if choices.len() > (own.row + 5) * 18 {
            letters.push(Letter { c: '▼', x: 610, y: top + 321, style });
        }
        let area = [0, top, ROW as i32 * CELL, 11 * CELL];
        if let Some(art) = self.fonts.draw("ＭＳ ゴシック", &letters, area, None) {
            scene.draw(art);
        }
        // Two cells make up the wide keys.
        let rect = |cell: usize| {
            let wide = |i: i32| [i * CELL, 2 * CELL];
            let (x, y) = ((cell % ROW) as i32, top + (cell / ROW) as i32 * CELL);
            let [left, wide] = match cell {
                115 | 116 => wide(15),
                118 | 119 => wide(18),
                _ => [x * CELL, CELL],
            };
            [left, y, wide, CELL]
        };
        if let Some(cell) = own.hover {
            scene.draw(Art::solid(rect(cell), [255; 3], 255).with("blend", json!("inverse_destination")));
        }
        if let Some(cell) = own.held {
            let [x, y, w, h] = rect(cell);
            for side in [[x, y, w, 2], [x, y + h - 2, w, 2], [x, y, 2, h], [x + w - 2, y, 2, h]] {
                scene.draw(Art::solid(side, [0, 0xA0, 0xFF], 255));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cells_and_the_dictionary_are_read() {
        assert_eq!(CELLS.chars().count(), FIXED - KEYS.len());
        assert_eq!((code('あ'), code('A'), letter(0x82A0), letter(0x41)), (0x82A0, 0x41, Some('あ'), Some('A')));
        // Two kana: the first with one character, the second with two.
        let mut data = vec![12, 0, 0, 0, 0x82, 0xA0, 0, 0, 0x82, 0xA2, 3, 0];
        data.extend([0x88, 0x9F, 0, 0x88, 0xA0, 0x88, 0xA1, 0]);
        assert_eq!(words(&data, 'あ').len(), 1);
        assert_eq!(words(&data, 'い').len(), 2);
        assert!(words(&data, 'う').is_empty());
    }
}
