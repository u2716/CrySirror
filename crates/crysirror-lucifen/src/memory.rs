// SPDX-License-Identifier: MPL-2.0
//! The 32-bit address space the native scripts keep their pointers in.
//!
//! Native code is patched in place and addresses are ordinary integers, so
//! every block lives in one checked arena. Address zero is never mapped.
use anyhow::{Context, Result, bail, ensure};
use std::{borrow::Cow, collections::BTreeMap};

const BASE: u32 = 0x1_0000;
const LIMIT: usize = 64 << 20;
const ALIGN: u32 = 16;

#[derive(Default)]
pub(crate) struct Memory {
    bytes: Vec<u8>,
    /// Live blocks: address to length.
    blocks: BTreeMap<u32, u32>,
}

impl Memory {
    /// A zeroed block. Freed space is used again, lowest address first.
    pub fn allocate(&mut self, length: usize) -> Result<u32> {
        ensure!(length <= LIMIT, "Lucifen block of {length} bytes");
        let length = (length as u32).max(1);
        let mut at = BASE;
        for (start, size) in &self.blocks {
            if start - at >= length {
                break;
            }
            at = (start + size).next_multiple_of(ALIGN);
        }
        let end = (at - BASE) as usize + length as usize;
        ensure!(end <= LIMIT, "Lucifen memory limit");
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[(at - BASE) as usize..end].fill(0);
        self.blocks.insert(at, length);
        Ok(at)
    }

    pub fn store(&mut self, bytes: &[u8]) -> Result<u32> {
        let at = self.allocate(bytes.len())?;
        self.write(at, bytes)?;
        Ok(at)
    }

    pub fn free(&mut self, at: u32) -> Result<()> {
        self.blocks
            .remove(&at)
            .with_context(|| format!("no Lucifen block at {at:#x}"))?;
        Ok(())
    }

    fn range(&self, at: u32, length: usize) -> Result<std::ops::Range<usize>> {
        let start = at
            .checked_sub(BASE)
            .with_context(|| format!("null Lucifen address {at:#x}"))? as usize;
        let end = start + length;
        ensure!(end <= self.bytes.len(), "Lucifen address {at:#x} is not mapped");
        Ok(start..end)
    }

    pub fn read(&self, at: u32, length: usize) -> Result<&[u8]> {
        Ok(&self.bytes[self.range(at, length)?])
    }

    pub fn write(&mut self, at: u32, bytes: &[u8]) -> Result<()> {
        let range = self.range(at, bytes.len())?;
        self.bytes[range].copy_from_slice(bytes);
        Ok(())
    }

    pub fn get(&self, at: u32) -> Result<i32> {
        let bytes = self.read(at, 4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn set(&mut self, at: u32, value: i32) -> Result<()> {
        self.write(at, &value.to_le_bytes())
    }

    /// Writes through a pointer a script may leave null.
    pub fn answer(&mut self, at: i32, value: i32) -> Result<()> {
        if at == 0 { Ok(()) } else { self.set(at as u32, value) }
    }

    /// The bytes of a zero-terminated string; a null pointer is empty.
    pub fn raw(&self, at: i32) -> Result<&[u8]> {
        if at == 0 {
            return Ok(&[]);
        }
        let start = self.range(at as u32, 1)?.start;
        let rest = &self.bytes[start..];
        match rest.iter().position(|byte| *byte == 0) {
            Some(length) => Ok(&rest[..length]),
            None => bail!("unterminated Lucifen string at {at:#x}"),
        }
    }

    pub fn text(&self, at: i32) -> Result<String> {
        Ok(decode(self.raw(at)?).into_owned())
    }

    /// Writes a string and its terminator.
    pub fn set_raw(&mut self, at: i32, text: &[u8]) -> Result<()> {
        let range = self.range(at as u32, text.len() + 1)?;
        self.bytes[range.start..range.end - 1].copy_from_slice(text);
        self.bytes[range.end - 1] = 0;
        Ok(())
    }

    pub fn set_text(&mut self, at: i32, text: &str) -> Result<()> {
        self.set_raw(at, &encode(text))
    }

    /// `memmove`.
    pub fn copy(&mut self, from: u32, to: u32, length: usize) -> Result<()> {
        let source = self.range(from, length)?;
        let target = self.range(to, length)?.start;
        self.bytes.copy_within(source, target);
        Ok(())
    }

    pub fn fill(&mut self, at: u32, length: usize, value: u8) -> Result<()> {
        let range = self.range(at, length)?;
        self.bytes[range].fill(value);
        Ok(())
    }
}

/// The number a text starts with, as `atof` reads it.
pub(crate) fn float_prefix(text: &str) -> f64 {
    let text = text.trim_start();
    let end = |keep: &dyn Fn(char) -> bool| text.find(|c| !keep(c)).unwrap_or(text.len());
    let mut stop = end(&|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    while stop > 0 {
        if let Ok(value) = text[..stop].parse() {
            return value;
        }
        stop -= 1;
    }
    0.0
}
/// The number a text starts with, as `atoi` reads it.
pub(crate) fn int_prefix(text: &str) -> i32 {
    let text = text.trim_start();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let value = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i32, |n, c| n.wrapping_mul(10).wrapping_add(i32::from(c - b'0')));
    if text.starts_with('-') { value.wrapping_neg() } else { value }
}

pub(crate) fn decode(bytes: &[u8]) -> Cow<'_, str> {
    encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes).0
}

pub(crate) fn encode(text: &str) -> Cow<'_, [u8]> {
    encoding_rs::SHIFT_JIS.encode(text).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freed_space_is_used_again_and_cleared() {
        let mut memory = Memory::default();
        let first = memory.store(&[7; 40]).unwrap();
        let second = memory.store(b"abc\0").unwrap();
        assert_eq!(memory.text(second as i32).unwrap(), "abc");
        memory.free(first).unwrap();
        let third = memory.allocate(20).unwrap();
        assert_eq!(third, first);
        assert_eq!(memory.read(third, 20).unwrap(), [0; 20]);
        assert!(memory.free(0).is_err());
    }

    #[test]
    fn null_and_unmapped_addresses_fail() {
        let mut memory = Memory::default();
        let at = memory.allocate(4).unwrap();
        assert!(memory.get(0).is_err());
        assert!(memory.get(at + 4).is_err());
        assert!(memory.answer(0, 1).is_ok());
        assert_eq!(memory.raw(0).unwrap(), b"");
    }
}
