// SPDX-License-Identifier: MPL-2.0
//! The two blocks this generation keeps on disk: the state of a story and the
//! settings with everything seen so far. Both are the very bytes of the
//! native files, addressed by their offsets, so that saves are exchanged.
use crate::script::{crc, decode, encode};
use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};

#[derive(Clone)]
pub(crate) struct Block(Vec<u8>);

impl Block {
    pub fn byte(&self, at: usize) -> u8 {
        self.0[at]
    }
    pub fn on(&self, at: usize) -> bool {
        self.0[at] != 0
    }
    pub fn int(&self, at: usize) -> i32 {
        i32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }
    pub fn float(&self, at: usize) -> f32 {
        f32::from_bits(self.int(at) as u32)
    }
    pub fn ints<const N: usize>(&self, at: usize) -> [i32; N] {
        std::array::from_fn(|i| self.int(at + 4 * i))
    }
    pub fn set(&mut self, at: usize, on: bool) {
        self.0[at] = on.into();
    }
    pub fn set_int(&mut self, at: usize, value: i32) {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    pub fn set_float(&mut self, at: usize, value: f32) {
        self.set_int(at, value.to_bits() as i32);
    }
    pub fn set_ints(&mut self, at: usize, values: &[i32]) {
        values.iter().enumerate().for_each(|(i, value)| self.set_int(at + 4 * i, *value));
    }
    pub fn clear(&mut self, at: usize, size: usize) {
        self.0[at..at + size].fill(0);
    }
    pub fn text(&self, at: usize, size: usize) -> String {
        let field = &self.0[at..at + size];
        decode(&field[..field.iter().position(|b| *b == 0).unwrap_or(size)])
    }
    /// A text is cut to what fits before its closing zero.
    pub fn set_text(&mut self, at: usize, size: usize, text: &str) {
        self.clear(at, size);
        let mut used = 0;
        for c in text.chars() {
            let bytes = encode(c.encode_utf8(&mut [0; 4]));
            if used + bytes.len() >= size {
                break;
            }
            self.0[at + used..at + used + bytes.len()].copy_from_slice(&bytes);
            used += bytes.len();
        }
    }
    pub fn bit(&self, at: usize, bit: usize) -> bool {
        self.0[at + bit / 8] >> (bit % 8) & 1 != 0
    }
    pub fn set_bit(&mut self, at: usize, bit: usize, on: bool) {
        let mask = 1 << (bit % 8);
        self.0[at + bit / 8] = self.0[at + bit / 8] & !mask | if on { mask } else { 0 };
    }

    pub fn write(&self, magic: &[u8; 4]) -> Vec<u8> {
        let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        let done = packed.write_all(&self.0).and_then(|()| packed.finish());
        let body = done.expect("deflating into memory");
        [magic, &crc(0, &[&self.0]).to_le_bytes()[..], &body].concat()
    }
    pub fn read(bytes: &[u8], magic: &[u8; 4], size: usize) -> Result<Self> {
        ensure!(bytes.starts_with(magic), "the save file is of another kind");
        let sum = bytes.get(4..8).context("truncated save file")?;
        let mut data = Vec::with_capacity(size);
        flate2::read::ZlibDecoder::new(&bytes[8..]).take(size as u64 + 1).read_to_end(&mut data)?;
        ensure!(data.len() == size, "the save file has another size");
        ensure!(crc(0, &[&data]).to_le_bytes() == *sum, "the save file does not match its checksum");
        Ok(Self(data))
    }
}

/// The state of a story.
pub(crate) mod at {
    pub const SIZE: usize = 0x73ef;
    pub const MAGIC: &[u8; 4] = b"SAV\0";
    pub const TIME: usize = 0;
    pub const CAPTION: usize = 16;
    pub const MESSAGE: usize = 144;
    /// A filter over all pictures: kind and four numbers.
    pub const FILTER: usize = 272;
    pub const BACKS: usize = 292;
    pub const PEOPLE: usize = 964;
    pub const FRONTS: usize = 3652;
    pub const FACE: usize = 6340;
    pub const WINDOW: usize = 6508;
    pub const PANELS: usize = 6633;
    pub const FILMS: usize = 7513;
    pub const PANEL_SIZE: usize = 55;
    pub const MUSIC: usize = 7733;
    pub const SOUND: usize = 7901;
    pub const VSOUND: usize = 8237;
    pub const VOICE: usize = 8573;
    pub const SOUND_SIZE: usize = 42;
    pub const MOUSE: usize = 9917;
    pub const KEYS: usize = 9918;
    pub const QUICK_SAVE: usize = 9919;
    pub const QUICK_LOAD: usize = 9920;
    pub const SAVE: usize = 9921;
    pub const LOAD: usize = 9922;
    pub const SKIP: usize = 9923;
    pub const LOG: usize = 9924;
    pub const AUTO: usize = 9925;
    pub const LOGGED: usize = 9926;
    pub const FRAMES: usize = 9927;
    pub const FRAME_SIZE: usize = 41;
    pub const DEPTH: usize = 10583;
    pub const NEXT: usize = 10587;
    pub const NEXT_LABEL: usize = 10619;
    pub const SELECT: usize = 10747;
    pub const CHOICES: usize = 10759;
    pub const CHOICE_SIZE: usize = 169;
    pub const TEXT: usize = 16167;
    pub const TEXT_FACE: usize = 16183;
    pub const TEXT_SIZE: usize = 16199;
    pub const TEXT_PITCH: usize = 16203;
    pub const TEXT_SPEED: usize = 16207;
    pub const TEXT_COLOUR: usize = 16211;
    pub const TEXT_SHADOW: usize = 16215;
    pub const TEXT_READ: usize = 16219;
    pub const NAME: usize = 16223;
    pub const FLAGS: usize = 16251;
    pub const VARIABLES: usize = 16351;
    pub const TEXTS: usize = 16751;
}

/// Parts of the record of a picture.
pub(crate) mod layer {
    pub const SIZE: usize = 168;
    pub const SHOWN: usize = 0;
    pub const X: usize = 1;
    pub const Y: usize = 5;
    pub const Z: usize = 9;
    pub const METHOD: usize = 13;
    pub const ALPHA: usize = 17;
    pub const SCALE: usize = 21;
    pub const ROTATE: usize = 25;
    pub const NAME: usize = 29;
    pub const FILTER: usize = 61;
    pub const OBJECT: usize = 136;
}

/// Parts of the record of a sound.
pub(crate) mod audio {
    pub const ON: usize = 0;
    pub const LOOP: usize = 1;
    pub const VOLUME: usize = 2;
    pub const NAME: usize = 10;
}

/// The settings and what has been seen.
pub(crate) mod opt {
    pub const SIZE: usize = 546_322;
    pub const MAGIC: &[u8; 4] = b"OPT\0";
    pub const PAGE: usize = 8;
    pub const SLOT: usize = 12;
    pub const SCREEN: usize = 16;
    pub const VIRTUAL: usize = 17;
    pub const PASSIVE: usize = 18;
    pub const EFFECTS: usize = 19;
    pub const SKIP_UNREAD: usize = 20;
    pub const KEEP_SKIP: usize = 21;
    pub const KEEP_AUTO: usize = 22;
    pub const TEXT_FAST: usize = 23;
    pub const CHANGE_TEXT: usize = 24;
    pub const CHANGE_SELECT: usize = 25;
    pub const ASK_QUICK_SAVE: usize = 26;
    pub const ASK_QUICK_LOAD: usize = 27;
    pub const ASK_SAVE: usize = 28;
    pub const ASK_LOAD: usize = 29;
    pub const ASK_COPY: usize = 30;
    pub const ASK_DELETE: usize = 31;
    pub const ASK_OVERWRITE: usize = 32;
    pub const ASK_MENU: usize = 33;
    pub const ASK_QUIT: usize = 34;
    pub const SPEED_SKIP: usize = 35;
    pub const SPEED_AUTO: usize = 39;
    pub const SPEED_TEXT: usize = 43;
    pub const WINDOW_OPACITY: usize = 47;
    pub const LOG_OPACITY: usize = 51;
    pub const TEXT_SHADOW: usize = 55;
    pub const TEXT_EDGE: usize = 56;
    pub const FONT: usize = 57;
    pub const USE: usize = 185;
    pub const USE_PERSON: usize = 191;
    pub const VOLUME: usize = 223;
    pub const VOLUME_PERSON: usize = 247;
    pub const VOICE_ON_MUSIC: usize = 375;
    pub const VOICE_LOOP: usize = 379;
    pub const VOICE_NEXT: usize = 380;
    pub const VOICE_OFF_MAN: usize = 381;
    pub const PICTURES: usize = 382;
    pub const PICTURE_COUNT: usize = 0x2000;
    /// A byte for each of the 128 labels of a script; label 0 is all of it.
    pub const LABELS: usize = 0x217e;
    pub const SCRIPT_COUNT: usize = 0x800;
    pub const LABEL_COUNT: usize = 0x80;
    pub const SELECTED: usize = 0x4217e;
    pub const VARIABLE_COUNT: usize = 32;
    pub const ENDINGS: usize = 0x8217e;
    pub const FLAGS: usize = 0x8219e;
    pub const VARIABLES: usize = 0x82202;
    pub const TEXTS: usize = 0x82392;
}

pub(crate) const TEXT_SIZE: usize = 128;

pub(crate) fn story() -> Block {
    let mut block = Block(vec![0; at::SIZE]);
    for (from, count) in [(at::BACKS, 4), (at::PEOPLE, 16), (at::FRONTS, 16), (at::FACE, 1)] {
        (0..count).for_each(|n| clear_layer(&mut block, from + n * layer::SIZE));
    }
    for (from, count) in [(at::MUSIC, 4), (at::SOUND, 8), (at::VSOUND, 8), (at::VOICE, 32)] {
        (0..count).for_each(|n| clear_sound(&mut block, from + n * at::SOUND_SIZE));
    }
    (at::MOUSE..=at::LOGGED).for_each(|flag| block.set(flag, true));
    block.set_int(at::SELECT + 8, 400);
    block.set_int(at::TEXT_SPEED, -1);
    block.set_int(at::TEXT_COLOUR, 0xff_ffff);
    block
}

pub(crate) fn clear_layer(block: &mut Block, record: usize) {
    block.clear(record, layer::SIZE);
    block.set_float(record + layer::SCALE, 1.0);
    block.set_int(record + layer::ALPHA, 255);
}

pub(crate) fn clear_sound(block: &mut Block, record: usize) {
    block.clear(record, at::SOUND_SIZE);
    block.set_int(record + audio::VOLUME, 100);
}

/// Settings of a first start. What was seen and the save position stay.
pub(crate) fn reset(block: &mut Block) {
    for (flag, on) in [
        (opt::SCREEN, false),
        (opt::VIRTUAL, true),
        (opt::PASSIVE, true),
        (opt::EFFECTS, true),
        (opt::SKIP_UNREAD, false),
        (opt::KEEP_SKIP, true),
        (opt::KEEP_AUTO, true),
        (opt::TEXT_FAST, false),
        (opt::CHANGE_TEXT, false),
        (opt::CHANGE_SELECT, true),
        (opt::ASK_QUICK_SAVE, false),
        (opt::ASK_QUICK_LOAD, false),
        (opt::TEXT_SHADOW, true),
        (opt::TEXT_EDGE, true),
        (opt::VOICE_LOOP, false),
        (opt::VOICE_NEXT, false),
        (opt::VOICE_OFF_MAN, true),
        (opt::FLAGS + 1, true),
    ] {
        block.set(flag, on);
    }
    (opt::ASK_SAVE..=opt::ASK_QUIT).for_each(|flag| block.set(flag, true));
    (opt::USE..opt::USE_PERSON + 32).for_each(|flag| block.set(flag, true));
    block.set_ints(opt::SPEED_SKIP, &[0, 1000, 30, 70, 70]);
    block.set_text(opt::FONT, TEXT_SIZE, "ＭＳ ゴシック");
    block.set_ints(opt::VOLUME, &[100, 100, 50, 100, 100, 100]);
    block.set_ints(opt::VOLUME_PERSON, &[100; 32]);
    block.set_int(opt::VOICE_ON_MUSIC, 100);
}

pub(crate) fn options() -> Block {
    let mut block = Block(vec![0; opt::SIZE]);
    block.set_ints(0, &[-1; 2]);
    reset(&mut block);
    block
}

/// A `TBL` file: names in rows and columns.
pub(crate) struct Table {
    pub columns: usize,
    pub rows: usize,
    cells: Vec<String>,
}

fn word(bytes: &[u8], at: usize) -> Result<usize> {
    let bytes = bytes.get(at..at + 4).context("truncated table")?;
    Ok(u32::from_le_bytes(bytes.try_into()?) as usize)
}

impl Table {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        const CELL: usize = 160;
        ensure!(bytes.starts_with(b"TBL\0"), "not a table");
        let (packed, size) = (word(bytes, 4)?, word(bytes, 8)?);
        let (columns, rows) = (word(bytes, 12)?, word(bytes, 16)?);
        let count = columns.checked_mul(rows).filter(|n| *n <= 1 << 18).context("table is too large")?;
        ensure!(size == count * CELL, "table of another cell size");
        let body = bytes.get(20..20 + packed).context("truncated table")?;
        let mut data = Vec::with_capacity(size);
        flate2::read::ZlibDecoder::new(body).take(size as u64 + 1).read_to_end(&mut data)?;
        ensure!(data.len() == size, "table of another size");
        let cells = data.chunks_exact(CELL).map(|cell| {
            let text = &cell[4..];
            decode(&text[..text.iter().position(|b| *b == 0).unwrap_or(text.len())])
        });
        Ok(Self { columns, rows, cells: cells.collect() })
    }
    pub fn cell(&self, column: i64, row: i64) -> Option<&str> {
        let (column, row) = (usize::try_from(column).ok()?, usize::try_from(row).ok()?);
        (column < self.columns && row < self.rows).then(|| self.cells[row * self.columns + column].as_str())
    }
    /// The row that holds a name, whatever its extension.
    pub fn row(&self, name: &str) -> Option<usize> {
        let name = stem(name);
        let cell = self.cells.iter().position(|cell| cell.eq_ignore_ascii_case(name))?;
        Some(cell / self.columns)
    }
}

pub(crate) fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// A file name with the extension its kind has.
pub(crate) fn named(name: &str, extension: &str) -> String {
    if name.is_empty() || name.contains('.') { name.to_owned() } else { format!("{name}.{extension}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_comes_back_from_its_file() {
        let mut block = story();
        block.set_text(at::CAPTION, TEXT_SIZE, "第一章");
        block.set_bit(at::FLAGS, 9, true);
        let file = block.write(at::MAGIC);
        let read = Block::read(&file, at::MAGIC, at::SIZE).unwrap();
        assert_eq!(read.text(at::CAPTION, TEXT_SIZE), "第一章");
        assert!(read.bit(at::FLAGS, 9) && !read.bit(at::FLAGS, 8));
        assert!(Block::read(&file[..40], at::MAGIC, at::SIZE).is_err());
    }
    #[test]
    fn a_text_is_cut_between_characters() {
        let mut block = story();
        block.set_text(at::NEXT, 4, "あい");
        assert_eq!(block.text(at::NEXT, 4), "あ");
    }
}
