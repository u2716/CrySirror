// SPDX-License-Identifier: MPL-2.0
//! Compiled scripts (`SC3\0`): code labels and strings by number.
//!
//! The header holds the offset of the string table at 4 and of the return table at 8;
//! the label table starts at 12. Tables are little-endian offsets into the file.

use crate::bytes::{self, u32};
use anyhow::{Context, Result, ensure};

const LABELS: usize = 12;

pub(crate) fn label_table_count(header: &[u8], len: u64) -> Result<usize> {
    let first = u32(header, LABELS)?;
    let strings = u32(header, 4)?;
    ensure!(
        first >= 16 && first.is_multiple_of(4) && first <= strings && u64::from(strings) <= len,
        "invalid SC3 label table ending at {first}"
    );
    Ok((first as usize - LABELS) / 4)
}

pub(crate) fn string_table_count(header: &[u8], len: u64) -> Result<usize> {
    ensure!(header.starts_with(b"SC3\0"), "expected an SC3 header");
    let start = u32(header, 4)?;
    let end = u32(header, 8)?;
    ensure!(
        start >= LABELS as u32
            && start <= end
            && u64::from(end) <= len
            && (end - start).is_multiple_of(4),
        "invalid SC3 string table {start}..{end} in {len} bytes"
    );
    Ok(((end - start) / 4) as usize)
}

#[derive(Clone, Debug, Default)]
pub struct Script {
    /// The number of its file.
    pub id: u32,
    pub data: Vec<u8>,
}

impl Script {
    pub fn new(id: u32, data: Vec<u8>) -> Result<Self> {
        ensure!(data.starts_with(b"SC3\0"), "script {id} is not SC3");
        ensure!(data.len() >= LABELS + 4, "script {id} is cut off");
        Ok(Self { id, data })
    }

    fn entry(&self, table: usize, index: usize) -> Result<usize> {
        let at = index.checked_mul(4).and_then(|at| at.checked_add(table));
        let at = at.context("script table index")?;
        Ok(u32(&self.data, at)? as usize)
    }

    pub fn label(&self, index: usize) -> Result<usize> {
        let count = self.label_count()?;
        ensure!(index < count, "label {index} of script {}", self.id);
        let address = self.entry(LABELS, index)?;
        ensure!(
            (LABELS + count * 4..self.data.len()).contains(&address),
            "label {index} of script {}",
            self.id
        );
        Ok(address)
    }

    pub fn label_count(&self) -> Result<usize> {
        // Some SC3 files place labelled data before the entry point.
        // Stop at the earliest target, without ever scanning the payload.
        let mut count = label_table_count(&self.data, self.data.len() as u64)?;
        let mut index = 1;
        while index < count {
            let address = self.entry(LABELS, index)?;
            if address >= LABELS + 4 * (index + 1) && address < LABELS + 4 * count {
                count = (address - LABELS) / 4;
            }
            index += 1;
        }
        Ok(count)
    }

    fn strings(&self) -> Result<usize> {
        Ok(u32(&self.data, 4)? as usize)
    }

    pub fn string_count(&self) -> Result<usize> {
        string_table_count(&self.data, self.data.len() as u64)
    }

    pub fn string(&self, index: usize) -> Result<usize> {
        ensure!(
            index < self.string_count()?,
            "string {index} of script {}",
            self.id
        );
        let address = self.entry(self.strings()?, index)?;
        ensure!(
            address < self.data.len(),
            "string {index} of script {}",
            self.id
        );
        Ok(address)
    }

    pub fn u8(&self, at: usize) -> Result<u8> {
        bytes::u8(&self.data, at).with_context(|| format!("script {}", self.id))
    }

    pub fn u16(&self, at: usize) -> Result<u16> {
        bytes::u16(&self.data, at).with_context(|| format!("script {}", self.id))
    }

    pub fn i32(&self, at: usize) -> Result<i32> {
        bytes::i32(&self.data, at).with_context(|| format!("script {}", self.id))
    }
}

/// SC3 titles with external text keep an MSB per script buffer. Message
/// numbers are sparse IDs, not ordinal indices in the record array.
#[derive(Debug)]
pub(crate) struct Messages {
    pub script: Script,
    index: std::collections::BTreeMap<u32, usize>,
}
impl Messages {
    pub fn parse(id: u32, data: Vec<u8>) -> Result<Self> {
        ensure!(
            data.starts_with(b"MES\0"),
            "expected MES header for script {id}"
        );
        let languages = u32(&data, 4)? as usize;
        let count = u32(&data, 8)? as usize;
        let start = u32(&data, 12)? as usize;
        ensure!(
            (1..=32).contains(&languages) && count <= 1_000_000,
            "invalid MES dimensions"
        );
        let stride = (languages + 1) * 4;
        ensure!(
            start >= 16 + count * stride && start <= data.len(),
            "invalid MES table"
        );
        let mut index = std::collections::BTreeMap::new();
        for i in 0..count {
            let p = 16 + stride * i;
            let key = u32(&data, p)?;
            let pos = start
                .checked_add(u32(&data, p + 4)? as usize)
                .context("MES offset overflow")?;
            ensure!(pos < data.len(), "MES string {key} outside bank");
            ensure!(
                index.insert(key, pos).is_none(),
                "duplicate MES string {key}"
            );
        }
        Ok(Self {
            script: Script { id, data },
            index,
        })
    }
    pub fn address(&self, key: u32) -> Result<usize> {
        self.index
            .get(&key)
            .copied()
            .with_context(|| format!("missing MES string {key} for script {}", self.script.id))
    }
}
impl Script {
    pub(crate) fn return_pc(&self, index: u16) -> Result<usize> {
        let start = u32(&self.data, 8)? as usize;
        let pc = self.entry(start, index.into())?;
        ensure!(
            pc >= 16 && pc < self.strings()?,
            "invalid return ID {index} in script {}",
            self.id
        );
        Ok(pc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{self, Token};

    #[test]
    fn external_glyphs_and_sparse_ids() -> Result<()> {
        let mut bytes = b"MES\0".to_vec();
        for n in [1u32, 2, 32, 100_000, 0, 42, 5] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend([0x80, 0, 0x12, 0x34, 0xff, 0x80, 0, 1, 2, 0xff]);
        let bank = Messages::parse(9, bytes.clone())?;
        assert_eq!(
            text::tokens(&bank.script, bank.address(100_000)?)?,
            [Token::Glyph(0x1234)]
        );
        assert_eq!(
            text::tokens(&bank.script, bank.address(42)?)?,
            [Token::Glyph(258)]
        );
        assert!(bank.address(1).is_err());
        bytes[28..32].copy_from_slice(&10u32.to_le_bytes());
        assert!(Messages::parse(9, bytes.clone()).is_err());
        bytes[28..32].fill(0);
        bytes[16..20].copy_from_slice(&42u32.to_le_bytes());
        assert!(Messages::parse(9, bytes).is_err());
        Ok(())
    }
    #[test]
    fn data_label_before_entry_and_return_table() -> Result<()> {
        let mut data = b"SC3\0".to_vec();
        for n in [28u32, 28, 24, 20, 1, 0, 26] {
            data.extend(n.to_le_bytes());
        }
        let script = Script::new(7, data)?;
        assert_eq!(script.label_count()?, 2);
        assert_eq!(script.label(1)?, 20);
        assert_eq!(script.return_pc(0)?, 26);
        assert!(script.label(2).is_err());
        assert!(script.return_pc(1).is_err());
        Ok(())
    }
}
