// SPDX-License-Identifier: MPL-2.0 AND MIT
//! What the interpreter needs from the player around it. The interpreter
//! itself opens no file, window or device.

use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    /// Sunday is zero.
    pub weekday: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    pub millisecond: i32,
}

/// Joystick 0 as joyGetPosEx gives it: axes 0..=65535, bit 0 is button 1.
#[derive(Clone, Copy, Debug)]
pub struct Joystick {
    pub x: i32,
    pub y: i32,
    pub buttons: i32,
}

/// The fields of CreateFontA that the scripts can change.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontRequest {
    pub height: i32,
    pub width: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
    pub strike_out: bool,
    pub quality: i32,
    /// Shift-JIS name, decoded.
    pub face: String,
}

/// Coverage of one character, 0 to 64 a pixel, as GGO_GRAY8_BITMAP has it.
#[derive(Clone, Debug, Default)]
pub struct Glyph {
    pub width: i32,
    pub height: i32,
    pub origin_x: i32,
    /// Top row above the base line. None places the box at the text position.
    pub origin_y: Option<i32>,
    pub advance: i32,
    pub pitch: i32,
    pub bits: Vec<u8>,
}

/// State of a file that the loader reads while the scripts go on.
pub enum Load {
    Pending,
    Ready(Option<Arc<[u8]>>),
}

/// Movie picture handed to a surface: 24-bit BGR rows, top row first.
pub struct MovieFrame {
    pub width: i32,
    pub height: i32,
    pub bgr: Vec<u8>,
}

pub trait Host {
    /// A file by the engine's rules: the archives of the game.
    fn read_file(&mut self, name: &str) -> Option<Arc<[u8]>>;
    fn file_size(&mut self, name: &str) -> Option<u64>;
    /// Size of a member of one archive, for patch archives.
    fn member_size(&mut self, archive: &str, name: &str) -> Option<u64>;
    /// A file beside the archives.
    fn read_loose(&mut self, name: &str) -> Option<Arc<[u8]>>;
    fn loose_size(&mut self, name: &str) -> Option<u64>;
    /// Start reading an archive file on a worker. False reads it at once.
    fn begin_load(&mut self, name: &str) -> bool;
    fn poll_load(&mut self) -> Load;

    fn read_save(&mut self, name: &str) -> Option<Vec<u8>>;
    fn write_save(&mut self, name: &str, data: &[u8]) -> bool;
    fn delete_save(&mut self, name: &str) -> bool;
    fn save_time(&mut self, name: &str) -> Option<LocalTime>;

    /// Name of the game's program, which lies beside the archives.
    fn program(&self) -> Option<String>;

    fn milliseconds(&self) -> u32;
    fn local_time(&self) -> LocalTime;

    fn set_title(&mut self, title: &str);
    fn set_fullscreen(&mut self, on: bool);
    /// The button as Windows numbers it, or None until the player answers.
    fn message_box(&mut self, text: &str, caption: &str, kind: i32) -> Option<i32>;

    /// Whether a virtual key is held.
    fn key_down(&self, key: i32) -> bool;
    /// 1 left, 2 right, 4 middle.
    fn mouse_buttons(&self) -> i32;
    fn active(&self) -> bool;
    fn mouse(&self) -> (i32, i32);
    fn set_mouse(&mut self, x: i32, y: i32);
    fn joystick(&self) -> Option<Joystick>;
    /// Where an edit control takes characters, or None when none does.
    fn text_field(&mut self, area: Option<[i32; 4]>);
    /// Characters typed since the last call.
    fn typed(&mut self) -> String;

    /// Size of `text` with a font, or with the system font for None.
    fn text_extent(&mut self, font: Option<&FontRequest>, text: &[u8]) -> (i32, i32);
    fn ascent(&mut self, font: Option<&FontRequest>) -> i32;
    fn glyph(&mut self, font: Option<&FontRequest>, code: i32) -> Glyph;
    /// Names of the fixed pitch Japanese faces, in Shift-JIS.
    fn faces(&mut self) -> Vec<Vec<u8>>;

    fn sound(&mut self) -> &mut dyn super::sound::Output;
    fn movies(&mut self) -> &mut dyn super::movie::Player;
    /// An unusual thing worth a line in the log.
    fn note(&mut self, text: &str);
}
