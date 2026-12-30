// SPDX-License-Identifier: MPL-2.0
//! The program's one block of settings and game state.
//!
//! Both halves are the very bytes of the native save files, addressed by the
//! offsets the program uses, so that saves are exchanged with it unchanged.
use crate::script::{SEED, Table, crc, decode, encode};
use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};

/// Offset of the settings and of the game state in the native block.
const OPTIONS: usize = 1412;
const GAME: usize = 22960;
const OPTIONS_SIZE: usize = 21541 + 4;
const GAME_SIZE: usize = 11489 + 4;
const OPTIONS_MAGIC: i32 = 441_733_199;
const GAME_MAGIC: i32 = 441_860_435;

/// Settings, by offset.
pub(crate) mod at {
    pub const LAST_NAME: usize = 1424;
    pub const FIRST_NAME: usize = 1452;
    /// The first start has not asked for names yet.
    pub const PROLOGUE_SEEN: usize = 1481;
    pub const FULLSCREEN: usize = 1482;
    pub const FAST_READ_TEXT: usize = 1483;
    pub const NO_EFFECTS: usize = 1484;
    pub const MARK_CHOICES: usize = 1485;
    pub const SKIP_READ_ONLY: usize = 1486;
    pub const MUSIC_ON: usize = 1488;
    pub const SOUND_ON: usize = 1489;
    pub const VOICE_ON: usize = 1490;
    pub const VOICE_PAN: usize = 1491;
    pub const MUSIC_VOLUME: usize = 1492;
    pub const SOUND_VOLUME: usize = 1493;
    /// One byte per speaker, twenty of them.
    pub const VOICE_VOLUMES: usize = 1494;
    pub const SAVE_LOG: usize = 1518;
    pub const SKIP_WAIT: usize = 1527;
    pub const TEXT_SPEED: usize = 1531;
    pub const AUTO_WAIT: usize = 1535;
    pub const TEXT_STYLE: usize = 1539;
    pub const PANEL: usize = 1541;
    pub const FONT: usize = 1542;
    /// Page of the save and load screens.
    pub const PAGE: usize = 1931;
    pub const CHAPTERS: usize = 1939;
    pub const PICTURE_SEEN: usize = 1943;
    pub const SCENARIO_SEEN: usize = 11943;
    pub const CHOICES: usize = 12943;
    pub const TRACK_SEEN: usize = 20943;
    pub const SHARED_FLAGS: usize = 20994;
    pub const CLEARED: usize = 21003;
    pub const SHARED_VARIABLES: usize = 21097;
    pub const SHARED_NAMES: usize = 1412 + 19881;

    pub const CAPTION: usize = 22972;
    pub const SAVE_TIME: usize = 23068;
    pub const SAVE_TEXT: usize = 23100;
    pub const SCENARIO: usize = 23356;
    pub const RECORD: usize = 23358;
    pub const RETURN: usize = 23362;
    pub const CALL: usize = 23364;
    pub const FALLBACK: usize = 23366;
    pub const EPISODE: usize = 23368;
    /// Picture blocks of 24 bytes: number, x, y, priority, alpha, zoom.
    pub const CHARACTERS: usize = 23370;
    pub const BACKGROUND: usize = 23490;
    pub const EVENT: usize = 23514;
    pub const FRONTS: usize = 23538;
    pub const PANEL_AT: usize = 23614;
    pub const TEXT_AT: usize = 23638;
    pub const ANIMATIONS: usize = 23778;
    pub const WINDOW_SHOWN: usize = 24034;
    pub const KEEP_TEXT: usize = 24035;
    pub const TRANSITION: usize = 24036;
    pub const MUSIC: usize = 24052;
    pub const SOUNDS: usize = 24054;
    pub const VOICES: usize = 24150;
    pub const SPEAKER: usize = 26490;
    /// Text shown when the game was saved: count, then flags and text.
    pub const TEXTS: usize = 26520;
    pub const SPEED: usize = 26516;
    pub const PENDING: usize = 25370;
    pub const MOVIE: usize = 25110;
    pub const LAYOUT: usize = 30649;
    pub const DEPTH: usize = 30681;
    pub const STACK: usize = 30685;
    pub const FLAGS: usize = 30749;
    pub const VARIABLES: usize = 31749;
    pub const NAMES: usize = 32149;
}

/// Where the five characters stand when nothing else was said.
pub(crate) const CHARACTER_X: [i32; 5] = [120, 320, 520, 200, 440];
pub(crate) const CHARACTER_ORDER: [i32; 5] = [4, 2, 3, 1, 0];

const FACE: &str = "ＭＳ ゴシック";

pub(crate) struct Data {
    options: Vec<u8>,
    pub game: Vec<u8>,
    pub pictures: Table,
    pub scenarios: Table,
    pub tracks: Table,
}

fn sum(block: &[u8]) -> u32 {
    crc(0, &[&block[4..8], &SEED.to_le_bytes(), &block[12..]])
}

/// The bytes of a save file: eight plain ones, then the rest deflated.
fn pack(block: &mut [u8]) -> Result<Vec<u8>> {
    let total = sum(block);
    block[8..12].copy_from_slice(&total.to_le_bytes());
    let mut packer = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::best());
    packer.write_all(&block[12..])?;
    let packed = packer.finish()?;
    Ok([&block[4..12], &crc(0, &[&packed]).to_le_bytes(), &packed].concat())
}

fn unpack(file: &[u8], size: usize, magic: i32) -> Result<Vec<u8>> {
    let head = file.get(..12).context("truncated AZ System save")?;
    ensure!(head[..4] == magic.to_le_bytes(), "not an AZ System save of this kind");
    ensure!(crc(0, &[&file[12..]]).to_le_bytes() == head[8..12], "damaged AZ System save");
    let mut block = [&[0; 4], &head[..8]].concat();
    flate2::read::ZlibDecoder::new(&file[12..]).take(size as u64).read_to_end(&mut block)?;
    ensure!(block.len() == size, "AZ System save has another size");
    ensure!(sum(&block).to_le_bytes() == block[8..12], "AZ System save has a wrong checksum");
    Ok(block)
}

impl Data {
    pub fn new(pictures: Table, scenarios: Table, tracks: Table) -> Self {
        let mut data = Self {
            options: vec![0; OPTIONS_SIZE],
            game: vec![0; GAME_SIZE],
            pictures,
            scenarios,
            tracks,
        };
        data.reset_options();
        data.reset_game("");
        data
    }
    fn part(&self, at: usize) -> &[u8] {
        if at < GAME { &self.options[at - OPTIONS..] } else { &self.game[at - GAME..] }
    }
    fn part_mut(&mut self, at: usize) -> &mut [u8] {
        if at < GAME { &mut self.options[at - OPTIONS..] } else { &mut self.game[at - GAME..] }
    }
    pub fn byte(&self, at: usize) -> i32 {
        i32::from(self.part(at)[0])
    }
    pub fn on(&self, at: usize) -> bool {
        self.byte(at) != 0
    }
    pub fn half(&self, at: usize) -> i32 {
        self.byte(at) | self.byte(at + 1) << 8
    }
    pub fn int(&self, at: usize) -> i32 {
        let b = self.part(at);
        i32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    pub fn set_byte(&mut self, at: usize, value: i32) {
        self.part_mut(at)[0] = value as u8;
    }
    pub fn set_half(&mut self, at: usize, value: i32) {
        self.part_mut(at)[..2].copy_from_slice(&(value as u16).to_le_bytes());
    }
    pub fn set_int(&mut self, at: usize, value: i32) {
        self.part_mut(at)[..4].copy_from_slice(&value.to_le_bytes());
    }
    pub fn ints<const N: usize>(&self, at: usize) -> [i32; N] {
        std::array::from_fn(|i| self.int(at + 4 * i))
    }
    pub fn set_ints(&mut self, at: usize, values: &[i32]) {
        for (i, value) in values.iter().enumerate() {
            self.set_int(at + 4 * i, *value);
        }
    }
    /// CP932 text up to the first zero.
    pub fn raw(&self, at: usize, size: usize) -> &[u8] {
        crate::script::cut(&self.part(at)[..size])
    }
    pub fn text(&self, at: usize, size: usize) -> String {
        decode(self.raw(at, size))
    }
    pub fn set_raw(&mut self, at: usize, size: usize, text: &[u8]) {
        let length = clip(text, size - 1);
        let place = &mut self.part_mut(at)[..size];
        place.fill(0);
        place[..length].copy_from_slice(&text[..length]);
    }

    pub fn reset_options(&mut self) {
        self.options.fill(0);
        self.set_int(OPTIONS + 4, OPTIONS_MAGIC);
        self.set_int(OPTIONS + 107, -1);
        self.set_int(OPTIONS + 111, -1);
        self.set_raw(at::LAST_NAME, 28, &encode("名字"));
        self.set_raw(at::FIRST_NAME, 28, &encode("名前"));
        for offset in [68, 73, 74, 75, 76, 77, 78, 79, 103, 105] {
            self.set_byte(OPTIONS + offset, 1);
        }
        self.set_byte(at::MUSIC_VOLUME, 45);
        for i in 0..21 {
            self.set_byte(at::SOUND_VOLUME + i, 60);
        }
        self.set_int(at::TEXT_SPEED, 33);
        self.set_int(at::AUTO_WAIT, 1000);
        self.set_byte(at::TEXT_STYLE, 8);
        self.set_raw(at::FONT, 128, &encode(FACE));
        self.set_int(OPTIONS + 259, -1);
    }
    /// The usual places of the pictures.
    pub fn reset_places(&mut self) {
        for i in 0..5 {
            let block = [0, CHARACTER_X[i], 0, CHARACTER_ORDER[i], 255, 0];
            self.set_ints(at::CHARACTERS + 24 * i, &block);
        }
        self.set_ints(at::BACKGROUND, &[0, 0, 0, 2, 255, 0]);
        self.set_ints(at::EVENT, &[0, 0, 0, 2, 255, 0]);
        self.set_ints(at::FRONTS, &[0, 8, 8, 1026, 255, 0]);
        self.set_ints(at::FRONTS + 24, &[0, 19, 128, 1026, 255, 0]);
        self.set_ints(at::FRONTS + 48, &[0, 22, 372, 4100, 255, 0]);
    }
    fn reset_game(&mut self, title: &str) {
        self.game.fill(0);
        self.set_int(GAME + 4, GAME_MAGIC);
        self.set_raw(at::CAPTION, 96, &encode(title));
        self.set_half(at::SCENARIO, 1);
        self.reset_places();
        let mut place = at::PANEL_AT - 4;
        for (x, y, order) in [
            (18, 350, 4098),
            (18, 350, 4354),
            (28, 313, 4099),
            (382, 460, 4866),
            (444, 460, 4866),
            (568, 460, 4866),
            (506, 460, 4866),
        ] {
            self.set_ints(place, &[0, x, y, order, 255, 0]);
            place += 24;
        }
        self.set_ints(at::TRANSITION, &[33, 16, 16, 16]);
    }
    /// A new game starts with what all games share.
    pub fn new_game(&mut self, title: &str) {
        self.reset_game(title);
        for i in 0..99 {
            self.set_byte(at::FLAGS + 1 + i, self.byte(at::SHARED_FLAGS + i));
        }
        for i in 0..49 {
            self.set_int(at::VARIABLES + 4 + 4 * i, self.int(at::SHARED_VARIABLES + 4 * i));
        }
        for i in 1..10 {
            let name = self.raw(at::SHARED_NAMES + 64 * i, 64).to_vec();
            if !name.is_empty() {
                self.set_name(i as i32, &name);
            }
        }
    }
    /// Keeps the shared part of a finished game.
    pub fn end_game(&mut self) {
        for i in 0..99 {
            let flag = self.byte(at::SHARED_FLAGS + i) | self.byte(at::FLAGS + 1 + i);
            self.set_byte(at::SHARED_FLAGS + i, flag);
        }
        for i in 0..49 {
            self.set_int(at::SHARED_VARIABLES + 4 * i, self.int(at::VARIABLES + 4 + 4 * i));
        }
        for i in 1..10 {
            let name = self.raw(at::NAMES + 64 * i, 64).to_vec();
            if !name.is_empty() {
                self.set_raw(at::SHARED_NAMES + 64 * i, 64, &name);
            }
        }
    }

    pub fn flag(&self, number: i32) -> i32 {
        if (0..1000).contains(&number) { self.byte(at::FLAGS + number as usize) } else { 0 }
    }
    pub fn set_flag(&mut self, number: i32, value: i32) {
        if (0..1000).contains(&number) {
            self.set_byte(at::FLAGS + number as usize, value);
        }
        if number == 10 {
            self.set_byte(at::CLEARED, value);
        }
    }
    pub fn variable(&self, number: i32) -> i32 {
        if (0..100).contains(&number) { self.int(at::VARIABLES + 4 * number as usize) } else { 0 }
    }
    pub fn set_variable(&mut self, number: i32, value: i32) {
        if (0..100).contains(&number) {
            self.set_int(at::VARIABLES + 4 * number as usize, value);
        }
    }
    /// One of the twenty named strings.
    pub fn name(&self, number: i32) -> Option<&[u8]> {
        let name = (0..20).contains(&number).then(|| self.raw(at::NAMES + 64 * number as usize, 64))?;
        (!name.is_empty()).then_some(name)
    }
    pub fn set_name(&mut self, number: i32, text: &[u8]) {
        if (0..20).contains(&number) {
            self.set_raw(at::NAMES + 64 * number as usize, 64, text);
        }
    }
    pub fn chapter(&self, number: i32) -> bool {
        (0..32).contains(&number) && self.int(at::CHAPTERS) >> number & 1 != 0
    }
    pub fn picture_seen(&mut self, number: i32) {
        if (0..10000).contains(&number) {
            self.set_byte(at::PICTURE_SEEN + number as usize, 1);
        }
    }
    pub fn seen_picture(&self, number: i32) -> bool {
        (0..10000).contains(&number) && self.on(at::PICTURE_SEEN + number as usize)
    }
    pub fn seen_scenario(&self, number: i32) -> bool {
        (0..1000).contains(&number) && self.on(at::SCENARIO_SEEN + number as usize)
    }

    pub fn options_file(&mut self) -> Result<Vec<u8>> {
        self.set_byte(OPTIONS + 68, 0);
        pack(&mut self.options)
    }
    pub fn read_options(&mut self, file: &[u8]) -> Result<()> {
        self.options = unpack(file, OPTIONS_SIZE, OPTIONS_MAGIC)?;
        Ok(())
    }
    pub fn game_file(&mut self) -> Result<Vec<u8>> {
        pack(&mut self.game)
    }
    pub fn read_game(&mut self, file: &[u8]) -> Result<()> {
        self.game = unpack(file, GAME_SIZE, GAME_MAGIC)?;
        Ok(())
    }
}

/// Caption, time and text line of a saved game.
pub(crate) fn describe(file: &[u8]) -> Result<[String; 3]> {
    let game = unpack(file, GAME_SIZE, GAME_MAGIC)?;
    let text = |at: usize, size: usize| decode(&game[at - GAME..at - GAME + size]);
    Ok([text(at::CAPTION, 96), text(at::SAVE_TIME, 32), text(at::SAVE_TEXT, 256)])
}

/// How much of a CP932 text fits without cutting a character in two.
fn clip(text: &[u8], limit: usize) -> usize {
    let mut at = 0;
    while at < text.len() {
        let step = if lead(text[at]) { 2 } else { 1 };
        if at + step > limit.min(text.len()) {
            break;
        }
        at += step;
    }
    at
}

/// Whether a byte begins a two-byte character.
pub(crate) fn lead(byte: u8) -> bool {
    (0xa1..=0xdc).contains(&(byte ^ 0x20))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_come_back_and_damage_shows() {
        let mut data = Data::new(Table::default(), Table::default(), Table::default());
        data.new_game("caption");
        data.set_raw(at::SAVE_TEXT, 176, "本文".as_bytes());
        data.set_int(at::RECORD, 77);
        let file = data.game_file().unwrap();
        data.set_int(at::RECORD, 0);
        data.read_game(&file).unwrap();
        assert_eq!(data.int(at::RECORD), 77);
        let last = file.len() - 1;
        let mut broken = file.clone();
        broken[last] ^= 1;
        assert!(data.read_game(&broken).is_err());
        assert!(data.read_options(&file).is_err());
        let options = data.options_file().unwrap();
        data.read_options(&options).unwrap();
    }

    #[test]
    fn the_text_of_a_save_ends_before_the_background() {
        let mut data = Data::new(Table::default(), Table::default(), Table::default());
        data.set_int(at::BACKGROUND, 4961);
        data.set_raw(at::SAVE_TEXT, at::BACKGROUND - at::SAVE_TEXT, &[b'a'; 400]);
        assert_eq!(data.int(at::BACKGROUND), 4961);
    }
}
