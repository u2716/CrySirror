// SPDX-License-Identifier: MPL-2.0
//! ASB scripts and TBL name tables.
//!
//! A script is a list of records: opcode, record length, jump offset, then
//! operands from byte 12 on. The last record has length -1.
use anyhow::{Context, Result, ensure};
use encoding_rs::SHIFT_JIS;
use serde::{Deserialize, Serialize};
use std::{io::Read, sync::Arc};

/// Seed the native program starts its checksum chain and save files with.
pub(crate) const SEED: u32 = 0x2003_1128;

/// What the program says about itself; script keys are made from it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Identity {
    pub company: String,
    pub title: String,
    pub url: String,
}

pub(crate) fn crc(seed: u32, parts: &[&[u8]]) -> u32 {
    let mut value = !seed;
    for byte in parts.iter().flat_map(|part| part.iter()) {
        value ^= u32::from(*byte);
        for _ in 0..8 {
            value = value >> 1 ^ if value & 1 == 0 { 0 } else { 0xedb8_8320 };
        }
    }
    !value
}

/// First number of the Mersenne twister for a seed.
fn twist(seed: u32) -> u32 {
    let mut state = [seed; 398];
    for i in 1..state.len() {
        let last = state[i - 1];
        state[i] = 1_812_433_253u32.wrapping_mul(last ^ last >> 30).wrapping_add(i as u32);
    }
    let joined = state[0] & 0x8000_0000 | state[1] & 0x7fff_ffff;
    let mut value = state[397] ^ joined >> 1 ^ if state[1] & 1 == 0 { 0 } else { 0x9908_b0df };
    value ^= value >> 11;
    value ^= value << 7 & 0x9d2c_5680;
    value ^= value << 15 & 0xefc6_0000;
    value ^ value >> 18
}

impl Identity {
    pub fn key(&self) -> u32 {
        let text = |text: &str| [&SHIFT_JIS.encode(text).0[..], b"\0"].concat();
        let (company, title, url) = (text(&self.company), text(&self.title), text(&self.url));
        twist(crc(SEED, &[&company, &title, &url]))
    }
}

fn word(bytes: &[u8], at: usize) -> Result<u32> {
    let bytes = bytes.get(at..at + 4).context("truncated AZ System data")?;
    Ok(u32::from_le_bytes(bytes.try_into()?))
}

const LIMIT: usize = 16 << 20;

/// Inflates data that begins with its checksum to a known size.
fn inflate(data: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(size <= LIMIT, "AZ System data is larger than expected");
    let packed = data.get(4..).context("truncated AZ System data")?;
    ensure!(crc(0, &[packed]) == word(data, 0)?, "AZ System data does not match its checksum");
    let mut out = Vec::with_capacity(size);
    flate2::read::ZlibDecoder::new(packed).take(size as u64 + 1).read_to_end(&mut out)?;
    ensure!(out.len() == size, "AZ System data has another size than its header says");
    Ok(out)
}

pub(crate) struct Script {
    data: Vec<u8>,
    /// Where each record begins.
    starts: Vec<usize>,
}

impl Script {
    pub fn open(bytes: &[u8], key: u32) -> Result<Self> {
        ensure!(bytes.starts_with(b"ASB\x1a"), "not an ASB script");
        let (packed, size) = (word(bytes, 4)? as usize, word(bytes, 8)?);
        let data = bytes.get(12..).and_then(|b| b.get(..packed)).context("truncated ASB script")?;
        let mixed = key ^ size;
        let step = (mixed | mixed << 12) << 11 ^ mixed;
        let mut plain = data.to_vec();
        for word in plain.chunks_exact_mut(4) {
            let value = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            word.copy_from_slice(&value.wrapping_sub(step).to_le_bytes());
        }
        Self::parse(inflate(&plain, size as usize)?)
    }
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let mut starts = vec![];
        let mut at = 0;
        loop {
            let (code, length) = (word(&data, at)?, word(&data, at + 4)? as i32);
            ensure!(data.len() >= at + 12, "truncated ASB record");
            starts.push(at);
            if length == -1 {
                break;
            }
            ensure!(length >= 12, "ASB record {code} of length {length}");
            at += length as usize;
        }
        Ok(Self { data, starts })
    }
    pub fn record(self: &Arc<Self>, index: usize) -> Result<Record> {
        ensure!(index < self.starts.len(), "ASB record {index} does not exist");
        Ok(Record { script: self.clone(), at: self.starts[index], index })
    }
    pub fn len(&self) -> usize {
        self.starts.len()
    }
    /// First record at or after a byte offset.
    pub fn at_offset(&self, offset: u32) -> Result<usize> {
        let index = self.starts.partition_point(|at| *at < offset as usize);
        ensure!(index < self.starts.len(), "ASB jump to {offset:#x} leaves the script");
        Ok(index)
    }
    pub fn offset(&self, index: usize) -> u32 {
        self.starts.get(index).map_or(self.data.len(), |at| *at) as u32
    }
    /// The record of a named label.
    pub fn label(self: &Arc<Self>, name: &[u8]) -> Option<usize> {
        (0..self.len()).find(|index| {
            self.record(*index).is_ok_and(|record| record.code() == 16 && record.text(24) == name)
        })
    }
}

#[derive(Clone)]
pub(crate) struct Record {
    script: Arc<Script>,
    at: usize,
    pub index: usize,
}

impl Record {
    fn data(&self) -> &[u8] {
        let end = self.script.starts.get(self.index + 1).copied();
        &self.script.data[self.at..end.unwrap_or(self.script.data.len())]
    }
    pub fn code(&self) -> u32 {
        self.int(0) as u32
    }
    /// An operand; records are padded, so one past the end reads as zero.
    pub fn int(&self, at: usize) -> i32 {
        word(self.data(), at).unwrap_or(0) as i32
    }
    pub fn half(&self, at: usize) -> i32 {
        let data = self.data();
        let byte = |i: usize| i32::from(data.get(i).copied().unwrap_or(0));
        byte(at) | byte(at + 1) << 8
    }
    pub fn byte(&self, at: usize) -> u8 {
        self.data().get(at).copied().unwrap_or(0)
    }
    /// Zero-terminated CP932 bytes.
    pub fn text(&self, at: usize) -> &[u8] {
        cut(self.data().get(at..).unwrap_or_default())
    }
}

/// Bytes before the first zero.
pub(crate) fn cut(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}
pub(crate) fn decode(bytes: &[u8]) -> String {
    SHIFT_JIS.decode_without_bom_handling(cut(bytes)).0.into_owned()
}
pub(crate) fn encode(text: &str) -> Vec<u8> {
    SHIFT_JIS.encode(text).0.into_owned()
}

/// File names by number. Number 0 and empty entries name nothing.
#[derive(Clone, Debug, Default)]
pub(crate) struct Table(Vec<String>);

impl Table {
    /// Names without a dot get the extension of their kind.
    pub fn parse(bytes: &[u8], extension: &str) -> Result<Self> {
        ensure!(bytes.starts_with(b"TBL\x1a"), "not a TBL table");
        let (packed, size) = (word(bytes, 4)? as usize, word(bytes, 8)? as usize);
        let data = bytes.get(12..).and_then(|b| b.get(..packed)).context("truncated TBL table")?;
        let name = |entry: &[u8]| {
            let mut name = decode(entry);
            if !name.is_empty() && !name.contains('.') {
                name.push('.');
                name.push_str(extension);
            }
            name
        };
        Ok(Self(inflate(data, size)?.chunks_exact(48).map(name).collect()))
    }
    /// The names the program makes up when a game has no `track.tbl`.
    pub fn tracks() -> Self {
        Self((0..50).map(|n| format!("track_{n:02}.ogg")).collect())
    }
    pub fn name(&self, number: i32) -> Option<&str> {
        let name = self.0.get(usize::try_from(number).ok()?)?;
        (!name.is_empty()).then_some(name)
    }
}
