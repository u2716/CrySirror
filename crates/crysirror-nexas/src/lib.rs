// SPDX-License-Identifier: MPL-2.0
//! NeXAS Windows BIN layout with a counted code array and two string pools.
//! The record widths match NXSBinEditor cfc37d4312cf13baf39bb85a02895bcf3a359d49
//! (NXSBinEditor/Bin.cs, BINv1Struct). The native operand is kept unsigned so
//! signed immediates, packed fields and indices round-trip without coercion.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};

#[cfg(feature = "runtime")]
mod adapter;
pub mod config;
pub mod vm;
#[cfg(feature = "runtime")]
pub use adapter::register;
#[cfg(any(feature = "runtime", test))]
mod spm;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Instruction {
    pub opcode: u32,
    pub operand: u32,
}

impl Instruction {
    fn read(record: &[u8; 8]) -> Self {
        let (op, arg) = record.split_at(4);
        Self {
            opcode: u32::from_le_bytes(op.try_into().unwrap()),
            operand: u32::from_le_bytes(arg.try_into().unwrap()),
        }
    }
}

/// A checked view over one decoded script. Keep its owning archive reader or
/// byte buffer alive while consuming this view. String indices include blanks.
#[derive(Debug)]
pub struct Script<'a> {
    code: &'a [[u8; 8]],
    pub strings: &'a [u8],
    pub auxiliary: &'a [u8],
    pub records: &'a [[u8; 68]],
}

fn count(data: &mut &[u8]) -> Result<usize> {
    let bytes = data.split_off(..4).context("missing BIN count")?;
    Ok(u32::from_le_bytes(bytes.try_into()?) as usize)
}

fn array<'a, const N: usize>(data: &mut &'a [u8]) -> Result<&'a [[u8; N]]> {
    let n = count(data)?;
    let size = n.checked_mul(N).context("BIN array size overflow")?;
    Ok(data
        .split_off(..size)
        .context("truncated BIN array")?
        .as_chunks()
        .0)
}

fn pool<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = count(data)?;
    if n == 0 {
        return Ok(&[]);
    }
    let len = data
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == 0)
        .nth(n - 1)
        .context("unterminated BIN string pool")?
        .0
        + 1;
    Ok(data.split_off(..len).unwrap())
}

/// Enumerate raw native strings, including empty entries, without guessing the
/// edition's code page.
pub fn strings(pool: &[u8]) -> impl Iterator<Item = &[u8]> {
    pool.split_inclusive(|b| *b == 0)
        .map(|s| s.strip_suffix(&[0]).unwrap_or(s))
}

impl<'a> Script<'a> {
    pub fn parse(mut bytes: &'a [u8]) -> Result<Self> {
        let code = array(&mut bytes).context("BIN instructions")?;
        ensure!(
            !code.is_empty(),
            "unsupported empty or multi-block NeXAS BIN"
        );
        let strings = pool(&mut bytes).context("BIN primary strings")?;
        let auxiliary = pool(&mut bytes).context("BIN auxiliary strings")?;
        let records = array(&mut bytes).context("BIN trailing records")?;
        ensure!(bytes.is_empty(), "unexpected trailing BIN data");
        Ok(Self {
            code,
            strings,
            auxiliary,
            records,
        })
    }

    pub fn instructions(&self) -> impl ExactSizeIterator<Item = Instruction> + '_ {
        self.code.iter().map(Instruction::read)
    }

    pub fn instruction(&self, index: usize) -> Option<Instruction> {
        self.code.get(index).map(Instruction::read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let mut data = Vec::new();
        for n in [2u32, 0, u32::MAX, 0xdeadbeef, 0x12345678, 3] {
            data.extend(n.to_le_bytes());
        }
        data.extend(b"one\0\0\x82\xa0\0");
        data.extend(1u32.to_le_bytes());
        data.extend(b"two\0");
        data.extend(1u32.to_le_bytes());
        data.extend([0xff; 68]);
        data
    }

    #[test]
    fn preserves_native_words_and_empty_string_indices() {
        let bytes = fixture();
        let bin = Script::parse(&bytes).unwrap();
        assert_eq!(bin.instructions().len(), 2);
        assert_eq!(bin.instruction(0).unwrap().operand, u32::MAX);
        assert_eq!(
            bin.instruction(1),
            Some(Instruction {
                opcode: 0xdeadbeef,
                operand: 0x12345678
            })
        );
        assert_eq!(bin.instruction(2), None);
        assert_eq!(
            strings(bin.strings).collect::<Vec<_>>(),
            [b"one".as_slice(), b"", b"\x82\xa0"]
        );
        assert_eq!(strings(bin.auxiliary).next(), Some(b"two".as_slice()));
        assert_eq!(bin.records, &[[0xff; 68]]);
    }

    #[test]
    fn rejects_partial_wrong_profile_and_oversized_sections() {
        let mut bytes = fixture();
        for n in 0..bytes.len() {
            assert!(Script::parse(&bytes[..n]).is_err());
        }
        for offset in [0, 20, 32, 40] {
            let mut corrupt = bytes.clone();
            corrupt[offset..offset + 4].fill(255);
            assert!(Script::parse(&corrupt).is_err());
        }
        bytes.push(0);
        assert!(Script::parse(&bytes).is_err());
        assert!(Script::parse(&[0; 16]).is_err());
    }
}
