// SPDX-License-Identifier: MPL-2.0
//! Everything that was said, as the 2048 lines of the native log.
use crate::{
    data::{Data, lead},
    script::{cut, encode},
    text::{Piece, Reader, expand, flag},
};
use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};

const LINES: usize = 2048;
/// A line: voices, text, indent, whether it has a voice, whether readings.
const LINE: usize = 1644;
const VOICES: usize = 0x460;
const INDENT: usize = 1632;
const VOICED: usize = 1636;
const READING: usize = 1640;
const MAGIC: u32 = 440_880_972;

pub(crate) const COLUMNS: i32 = 54;
const SIZE: i32 = 20;

pub(crate) struct Log {
    /// The lines and, in front of them, one unused number.
    lines: Vec<u8>,
    line: usize,
    column: i32,
    flags: i32,
    indent: i32,
    /// Lines begun so far and the first one that is still kept.
    pub count: i32,
    pub first: i32,
    quoted: bool,
    inside: bool,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            lines: vec![0; LINES * LINE],
            line: 0,
            column: 0,
            flags: 0,
            indent: 0,
            count: 0,
            first: 0,
            quoted: false,
            inside: false,
        }
    }
}

/// One line as the log screen shows it.
pub(crate) struct Line {
    pub text: Vec<u8>,
    pub indent: i32,
    pub voices: Option<Vec<u8>>,
    pub reading: bool,
}

impl Log {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    fn part(&mut self, at: usize, size: usize) -> &mut [u8] {
        let at = self.line * LINE + at;
        &mut self.lines[at..at + size]
    }
    fn set(&mut self, at: usize, value: i32) {
        self.part(at, 4).copy_from_slice(&value.to_le_bytes());
    }
    fn next(&mut self) {
        self.count += 1;
        self.line = (self.count as usize - 1) % LINES;
        self.part(0, LINE).fill(0);
    }
    fn write(&mut self, bytes: &[u8]) {
        let line = self.part(VOICES, INDENT - VOICES);
        let used = cut(line).len();
        if used + bytes.len() < line.len() {
            line[used..used + bytes.len()].copy_from_slice(bytes);
        }
    }

    pub fn add(&mut self, data: &Data, speaker: &[u8], text: &[u8], flags: i32, voices: Option<&[u8]>) {
        let before = self.flags;
        self.next();
        if before & (flag::NEW_LINE | flag::APPEND) != 0 {
            if before & flag::NEW_LINE != 0 {
                self.column = 0;
            }
            self.set(INDENT, self.indent);
        } else {
            (self.column, self.indent, self.quoted) = (0, 0, false);
            if !speaker.is_empty() {
                self.write(&[&encode("＜"), speaker, &encode("＞")].concat());
                self.next();
                self.indent = SIZE;
                self.set(INDENT, SIZE);
            }
            if let Some(voices) = voices {
                self.set(VOICED, 1);
                let size = voices.len().min(VOICES);
                self.part(0, size).copy_from_slice(&voices[..size]);
            }
        }
        let text = expand(data, text, flags & !flag::STRING);
        if self.quoted && ["「", "（", "『"].iter().any(|open| text.starts_with(&encode(open))) {
            self.quoted = false;
        }
        self.flags = flags;
        self.wrap(&text);
        self.first = (self.count - 2047).max(0);
    }

    fn finish(&mut self) {
        let text = cut(self.part(VOICES, INDENT - VOICES)).to_vec();
        let mut reader = Reader(&text);
        let mut reading = false;
        while let Some(piece) = reader.piece() {
            reading |= matches!(piece, Piece::Ruby(..));
        }
        self.set(READING, i32::from(reading));
    }
    fn wrap(&mut self, text: &[u8]) {
        const SPACE: char = '\u{3000}';
        let space = encode("\u{3000}");
        let start = self.count;
        if !self.inside && text.starts_with(&encode("「")) {
            (self.inside, self.quoted) = (true, true);
        }
        let mut reader = Reader(text);
        while !reader.0.is_empty() {
            let rest = reader.0;
            let wide = lead(rest[0]);
            let begins = self.quoted && self.column == 0 && self.count > start;
            let mut broken = false;
            let mut ahead = Reader(rest);
            match ahead.piece() {
                _ if self.column >= COLUMNS && !(wide && crate::text::hangs(rest)) => broken = true,
                Some(Piece::Letter(c)) if begins && c != SPACE => {
                    self.write(&space);
                    self.column = 2;
                    continue;
                }
                Some(Piece::Break) => {
                    reader = ahead;
                    broken = true;
                }
                Some(piece) => {
                    self.write(&rest[..rest.len() - ahead.0.len()]);
                    self.column += match piece {
                        Piece::Letter('」') if self.inside => {
                            (self.inside, self.quoted) = (false, false);
                            2
                        }
                        Piece::Letter(_) => 1 + i32::from(wide),
                        Piece::Ruby(base, reading) if 2 * base.len() < reading.len() => {
                            (reading.len() as i32 + 1) / 2
                        }
                        Piece::Ruby(base, _) => base.len() as i32,
                        Piece::Drawing(_) | Piece::Break => 2,
                    };
                    reader = ahead;
                }
                None => break,
            }
            if broken {
                self.finish();
                self.next();
                self.set(INDENT, self.indent);
                self.column = 0;
            }
        }
        self.finish();
    }

    pub fn line(&self, number: i32) -> Option<Line> {
        if !(self.first..self.count).contains(&number) {
            return None;
        }
        let at = number as usize % LINES * LINE;
        let line = &self.lines[at..at + LINE];
        let int = |at: usize| i32::from_le_bytes([line[at], line[at + 1], line[at + 2], line[at + 3]]);
        Some(Line {
            text: cut(&line[VOICES..INDENT]).to_vec(),
            indent: int(INDENT),
            voices: (int(VOICED) == 1).then(|| line[..VOICES].to_vec()),
            reading: int(READING) != 0,
        })
    }

    fn head(&self) -> [u32; 8] {
        let words = [self.line as i32, self.column, self.flags, self.indent, self.first, self.count];
        let mut head = [MAGIC, 0, 0, 0, 0, 0, 0, 0];
        head[2..].copy_from_slice(&words.map(|n| n as u32));
        head
    }
    fn sum(head: [u32; 8], lines: &[u8]) -> u32 {
        let head: Vec<u8> = head.iter().flat_map(|word| word.to_le_bytes()).collect();
        let mut crc = flate2::Crc::new();
        crc.update(&head);
        crc.update(lines);
        crc.sum()
    }
    pub fn file(&self) -> Result<Vec<u8>> {
        let mut head = self.head();
        head[1] = Self::sum(head, &self.lines);
        let mut packer = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        packer.write_all(&self.lines)?;
        let packed = packer.finish()?;
        let mut crc = flate2::Crc::new();
        crc.update(&packed);
        let mut file: Vec<u8> = head.iter().flat_map(|word| word.to_le_bytes()).collect();
        file.extend(crc.sum().to_le_bytes());
        file.extend(packed);
        Ok(file)
    }
    pub fn read(file: &[u8]) -> Result<Self> {
        let start = file.get(..36).context("truncated AZ System log")?;
        let word = |i: usize| u32::from_le_bytes([start[i * 4], start[i * 4 + 1], start[i * 4 + 2], start[i * 4 + 3]]);
        ensure!(word(0) == MAGIC, "not an AZ System log");
        let mut head: [u32; 8] = std::array::from_fn(word);
        let mut lines = vec![];
        flate2::read::ZlibDecoder::new(&file[36..]).take((LINES * LINE) as u64 + 1).read_to_end(&mut lines)?;
        ensure!(lines.len() == LINES * LINE, "AZ System log has another size");
        let sum = std::mem::take(&mut head[1]);
        ensure!(sum == Self::sum(head, &lines), "AZ System log has a wrong checksum");
        let int = |i: usize| head[i] as i32;
        ensure!(head[2] < LINES as u32 && int(7) >= 0, "AZ System log has wrong places");
        Ok(Self {
            lines,
            line: head[2] as usize,
            column: int(3),
            flags: int(4),
            indent: int(5),
            first: int(6),
            count: int(7),
            quoted: false,
            inside: false,
        })
    }
    /// Takes back the line begun last; the text is said once more.
    pub fn unsay(&mut self) {
        self.count = (self.count - 1).max(0);
    }
}

/// The name of the log of a saved game.
pub(crate) fn name(slot: i32) -> String {
    format!("log_{slot:04}.sav")
}

