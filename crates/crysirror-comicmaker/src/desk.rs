// SPDX-License-Identifier: MPL-2.0
//! What both script interpreters work with: files, sound, letters, saves,
//! variables, and questions to the player.
use crate::{
    files::{Answer, Files},
    fonts::Fonts,
    panel::{Entry, Panel},
    sheet::Sheet,
    sound::Sounds,
    store::Store,
    vars::Vars,
};
use serde_json::{Value as Json, json};
use std::collections::VecDeque;

/// What the player does in a frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Input {
    pub at: [i32; 2],
    pub moved: bool,
    /// The left button went down.
    pub click: bool,
    /// The right button went up.
    pub back: bool,
    /// Enter or space went down.
    pub key: bool,
    /// Any other key too.
    pub any: bool,
}

pub(crate) struct Desk {
    pub now: u64,
    pub files: Files,
    pub sounds: Sounds,
    pub fonts: Fonts,
    pub store: Store,
    pub vars: Vars,
    pub ui: Vec<Json>,
    /// Name in messages to the player.
    pub title: String,
    /// Asked one after another; the last one may want an answer.
    pub questions: VecDeque<Panel>,
    /// The last question and its button.
    pub answer: Option<(Panel, usize)>,
    /// Chosen in the menu of the right button.
    pub chosen: Option<u32>,
    /// Which of the cursors shows, and those that are pictures of the game.
    pub cursor: usize,
    pub cursors: [bool; 5],
}

/// Cursors in the numbers the program gives them.
pub(crate) mod cursor {
    pub const NORMAL: usize = 1;
    pub const KEY: usize = 2;
    pub const TIME: usize = 3;
    pub const AREA: usize = 4;
}

impl Desk {
    pub fn say(&mut self, message: &str) {
        log::warn!("Comic Maker: {}", message.replace('\n', " "));
        self.questions.push_back(Panel::message(&self.title, message));
    }
    pub fn ask(&mut self, panel: Panel) {
        self.answer = None;
        self.questions.push_back(panel);
    }
    pub fn open_menu(&mut self, entries: &[Entry], at: [i32; 2]) {
        self.ui.extend(crate::panel::open_menu(entries, at));
    }
    pub fn set_cursor(&mut self, cursor: usize) {
        if self.cursor != cursor {
            self.cursor = cursor;
            let select = if self.cursors[cursor] {
                json!({"kind": "custom", "id": cursor})
            } else {
                let shape = ["default", "default", "default", "progress", "pointer"][cursor];
                json!({"kind": "standard", "shape": shape})
            };
            self.ui.push(json!({"op": "set_cursor", "cursor": select}));
        }
    }
    /// Takes a cursor from a file of the game.
    pub fn define_cursor(&mut self, cursor: usize, name: &str) -> Answer {
        let Some(bytes) = self.files.bytes(name)? else { return Ok(()) };
        match crysirror_image::cursor::decode_cursor(&bytes) {
            Ok(image) => {
                let frames: Vec<Json> = image
                    .frames
                    .iter()
                    .map(|frame| {
                        json!({
                            "width": frame.image.width, "height": frame.image.height,
                            "hotspot": frame.hotspot, "rgba": frame.image.rgba.to_vec(),
                        })
                    })
                    .collect();
                let spec = json!({"frames": frames, "steps": image.steps});
                self.ui.push(json!({"op": "define_cursor", "id": cursor, "cursor": spec}));
                self.cursors[cursor] = true;
            }
            Err(error) => log::warn!("Comic Maker: cursor {name}: {error:#}"),
        }
        Ok(())
    }
}

/// An interpreter.
pub(crate) trait Machine {
    fn canvas(&self) -> [i32; 2];
    /// Goes on as far as it can in this frame.
    fn step(&mut self, desk: &mut Desk, input: &Input) -> Answer;
    /// A picture that a running effect needs before it can be drawn.
    fn effect(&mut self) -> Option<&mut crate::effect::Effect>;
    fn scene(&mut self, desk: &mut Desk) -> Sheet;
    fn finished(&self) -> bool;
    fn describe(&self) -> Json;
}
