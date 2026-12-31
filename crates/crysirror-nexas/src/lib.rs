// SPDX-License-Identifier: MPL-2.0
//! NeXAS Windows BIN scripts. Two counted layouts exist.
//!
//! The older one has a code block, two string pools and 68-byte label records.
//! The record widths match NXSBinEditor cfc37d4312cf13baf39bb85a02895bcf3a359d49
//! (NXSBinEditor/Bin.cs, BINv1Struct). The newer one (seen from 2011 on) starts
//! with a block that sets the variables, adds a pool with the names of the string
//! variables and ends with script functions, each with its own code and pools.
//! The native operand is kept unsigned so signed immediates, packed fields and
//! indices round-trip without coercion.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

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

/// NUL-terminated strings with their ends, so that an index costs no scan.
/// String indices include blanks. The code page is not guessed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pool {
    data: Box<[u8]>,
    ends: Box<[u32]>,
}

impl Pool {
    fn read(data: &mut &[u8]) -> Result<Self> {
        let n = count(data)?;
        ensure!(n <= data.len(), "unterminated BIN string pool");
        let mut ends = Vec::with_capacity(n);
        ends.extend(
            data.iter()
                .enumerate()
                .filter(|(_, b)| **b == 0)
                .take(n)
                .map(|(i, _)| i as u32),
        );
        ensure!(ends.len() == n, "unterminated BIN string pool");
        let size = ends.last().map_or(0, |end| *end as usize + 1);
        Ok(Self {
            data: data.split_off(..size).unwrap().into(),
            ends: ends.into(),
        })
    }
    pub fn len(&self) -> usize {
        self.ends.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<&[u8]> {
        let end = *self.ends.get(index)? as usize;
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1] as usize + 1
        };
        Some(&self.data[start..end])
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        (0..self.len()).map(|i| self.get(i).unwrap())
    }
}

/// Which of the two layouts a file has. It also selects the behaviour of the VM.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One code block. Labels are searched, calls go only to the program.
    #[default]
    Single,
    /// A block for the variables, the main code and script functions.
    Split,
}

/// One label record: the label, eight variable slots and their defaults.
pub type Record = [i32; 17];

/// Code with the pools it refers to: a whole file or one script function.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Block {
    code: Box<[Instruction]>,
    pub strings: Pool,
    /// Names of the integer variables. Their count is the size of the bank.
    pub integers: Pool,
    /// Names of the string variables.
    pub texts: Pool,
}

impl Block {
    pub fn instructions(&self) -> impl ExactSizeIterator<Item = Instruction> + '_ {
        self.code.iter().copied()
    }
    pub fn instruction(&self, index: usize) -> Option<Instruction> {
        self.code.get(index).copied()
    }
    fn split(data: &mut &[u8]) -> Result<Self> {
        Ok(Self {
            code: code(data)?,
            strings: Pool::read(data).context("BIN primary strings")?,
            integers: Pool::read(data).context("BIN integer names")?,
            texts: Pool::read(data).context("BIN string names")?,
        })
    }
}

/// One decoded script file. The layout is found from the exact length.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Script {
    pub layout: Layout,
    /// From a "VER-1.00" file, whose host functions have other numbers.
    pub renumbered: bool,
    /// Runs once when the file is loaded and sets the variables.
    pub start: Block,
    pub main: Block,
    pub records: Box<[Record]>,
    pub functions: BTreeMap<u32, Block>,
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

fn code(data: &mut &[u8]) -> Result<Box<[Instruction]>> {
    let code = array(data).context("BIN instructions")?;
    Ok(code.iter().map(Instruction::read).collect())
}

fn records(data: &mut &[u8]) -> Result<Box<[Record]>> {
    let rows = array::<68>(data).context("BIN trailing records")?;
    Ok(rows
        .iter()
        .map(|row| {
            let words = row.as_chunks::<4>().0;
            std::array::from_fn(|i| i32::from_le_bytes(words[i]))
        })
        .collect())
}

/// Rewrites the text of newer releases (2020 on: "VER-1.00", UTF-8) to the
/// CP932 text of the older ones. Scripts keep a header, because it also stands
/// for other host functions. Other files come back unchanged.
pub fn normalize(name: &str, bytes: Vec<u8>) -> Vec<u8> {
    let name = name.to_ascii_lowercase();
    if name.ends_with(".bin") {
        script_1_00(&bytes).unwrap_or(bytes)
    } else if name.ends_with(".dat") {
        config::utf8_table(&bytes).unwrap_or(bytes)
    } else {
        bytes
    }
}

/// CP932 bytes of a UTF-8 field; characters outside CP932 become "?".
pub(crate) fn cp932(field: &[u8]) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(field) else {
        return field.to_vec();
    };
    let mut out = Vec::with_capacity(field.len());
    let mut one = [0; 4];
    for c in text.chars() {
        let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(c.encode_utf8(&mut one));
        if bad {
            out.push(b'?')
        } else {
            out.extend_from_slice(&bytes)
        }
    }
    out
}

const HEADER: &[u8] = b"VER-1.00\0";
/// The header after the text became CP932. It differs, so that a second pass
/// leaves the file alone.
const REWRITTEN: &[u8] = b"VER-1.00\x01";

// Behind its header this release has the layout with script functions.
fn script_1_00(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut data = bytes.strip_prefix(HEADER)?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(REWRITTEN);
    fn copy<const N: usize>(data: &mut &[u8], out: &mut Vec<u8>) -> Option<()> {
        let rows = array::<N>(data).ok()?;
        out.extend((rows.len() as u32).to_le_bytes());
        out.extend_from_slice(rows.as_flattened());
        Some(())
    }
    fn pools(data: &mut &[u8], out: &mut Vec<u8>) -> Option<()> {
        for _ in 0..3 {
            let pool = Pool::read(data).ok()?;
            out.extend((pool.len() as u32).to_le_bytes());
            for field in pool.iter() {
                out.extend(cp932(field));
                out.push(0);
            }
        }
        Some(())
    }
    copy::<8>(&mut data, &mut out)?;
    copy::<8>(&mut data, &mut out)?;
    pools(&mut data, &mut out)?;
    copy::<68>(&mut data, &mut out)?;
    while !data.is_empty() {
        out.extend_from_slice(data.split_off(..4)?);
        copy::<8>(&mut data, &mut out)?;
        copy::<8>(&mut data, &mut out)?;
        pools(&mut data, &mut out)?;
        copy::<68>(&mut data, &mut out)?;
    }
    Some(out)
}

impl Script {
    /// Reads a script file. A layout counts only if it uses every byte.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if let Some(bytes) = bytes.strip_prefix(REWRITTEN) {
            return Ok(Self {
                renumbered: true,
                ..Self::split(bytes)?
            });
        }
        match (Self::single(bytes), Self::split(bytes)) {
            (Ok(script), Err(_)) | (Err(_), Ok(script)) => Ok(script),
            (Ok(_), Ok(_)) => bail!("ambiguous NeXAS BIN layout"),
            (Err(single), Err(split)) => bail!(
                "unsupported NeXAS BIN: {single:#} (one code block), {split:#} (with functions)"
            ),
        }
    }

    fn single(mut bytes: &[u8]) -> Result<Self> {
        let main = Block {
            code: code(&mut bytes)?,
            strings: Pool::read(&mut bytes).context("BIN primary strings")?,
            integers: Pool::read(&mut bytes).context("BIN auxiliary strings")?,
            texts: Pool::default(),
        };
        ensure!(!main.code.is_empty(), "empty BIN code");
        let records = records(&mut bytes)?;
        ensure!(bytes.is_empty(), "unexpected trailing BIN data");
        Ok(Self {
            layout: Layout::Single,
            main,
            records,
            ..Default::default()
        })
    }

    fn split(mut bytes: &[u8]) -> Result<Self> {
        let start = Block {
            code: code(&mut bytes)?,
            ..Default::default()
        };
        let main = Block::split(&mut bytes)?;
        let records = records(&mut bytes)?;
        let mut functions = BTreeMap::new();
        while !bytes.is_empty() {
            let id = count(&mut bytes)? as u32;
            // The program reads and drops the start code and the label records
            // of a function.
            array::<8>(&mut bytes).context("BIN function start")?;
            let block = Block::split(&mut bytes)?;
            array::<68>(&mut bytes).context("BIN function records")?;
            ensure!(
                functions.insert(id, block).is_none(),
                "duplicate BIN function {id}"
            );
        }
        ensure!(
            !main.code.is_empty() || !functions.is_empty(),
            "empty BIN code"
        );
        Ok(Self {
            layout: Layout::Split,
            renumbered: false,
            start,
            main,
            records,
            functions,
        })
    }

    pub fn instructions(&self) -> impl ExactSizeIterator<Item = Instruction> + '_ {
        self.main.instructions()
    }

    pub fn instruction(&self, index: usize) -> Option<Instruction> {
        self.main.instruction(index)
    }

    /// `__GLOBAL.bin`: the names of the variables that all files share.
    pub fn globals(mut bytes: &[u8]) -> Result<vm::Bank> {
        let integers = Pool::read(&mut bytes).context("BIN shared integer names")?;
        let texts = Pool::read(&mut bytes).context("BIN shared string names")?;
        Pool::read(&mut bytes).context("BIN shared strings")?;
        let start = code(&mut bytes)?;
        ensure!(
            start.is_empty() && bytes.is_empty(),
            "unsupported start values of shared NeXAS variables"
        );
        Ok(vm::Bank {
            integers: vec![0; integers.len()],
            texts: vec![Vec::new(); texts.len()],
        })
    }

    /// Position of the entry (opcode 27) with this label.
    pub fn entry(&self, label: u32) -> Option<usize> {
        self.main.code.iter().position(|i| {
            *i == Instruction {
                opcode: 27,
                operand: label,
            }
        })
    }
}

/// Builds files of the layout with script functions for the tests.
#[cfg(test)]
pub(crate) mod build {
    pub type Code<'a> = &'a [(u32, u32)];
    pub type Pools<'a> = [&'a [&'a [u8]]; 3];

    fn code(out: &mut Vec<u8>, rows: Code<'_>) {
        out.extend((rows.len() as u32).to_le_bytes());
        for (op, operand) in rows {
            out.extend(op.to_le_bytes());
            out.extend(operand.to_le_bytes());
        }
    }
    fn block(out: &mut Vec<u8>, start: Code<'_>, rows: Code<'_>, pools: Pools<'_>, records: u32) {
        code(out, start);
        code(out, rows);
        for pool in pools {
            out.extend((pool.len() as u32).to_le_bytes());
            for text in pool {
                out.extend_from_slice(text);
                out.push(0);
            }
        }
        out.extend(records.to_le_bytes());
        out.extend(std::iter::repeat_n(7, records as usize * 68));
    }
    pub fn split(
        start: Code<'_>,
        main: (Code<'_>, Pools<'_>),
        functions: &[(u32, Code<'_>, Pools<'_>)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        block(&mut out, start, main.0, main.1, 1);
        for (id, rows, pools) in functions {
            out.extend(id.to_le_bytes());
            block(&mut out, &[(9, 9)], rows, *pools, 2);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_layout_with_functions_to_the_last_byte() -> Result<()> {
        let names: build::Pools = [&[b"text", b""], &[b"count"], &[b"title", b"name"]];
        let bytes = build::split(
            &[(0, 5), (14, 0)],
            (&[(27, 100), (62, 0)], names),
            &[(3, &[(62, 1)], [&[b"own"], &[], &[]]), (9, &[], [&[]; 3])],
        );
        let bin = Script::parse(&bytes)?;
        assert_eq!(bin.layout, Layout::Split);
        assert_eq!(bin.start.instructions().len(), 2);
        assert_eq!(bin.entry(100), Some(0));
        assert_eq!(bin.main.integers.get(0), Some(b"count".as_slice()));
        assert_eq!(bin.main.texts.len(), 2);
        assert_eq!(*bin.records, [[0x0707_0707; 17]]);
        assert_eq!(bin.functions.keys().copied().collect::<Vec<_>>(), [3, 9]);
        assert_eq!(bin.functions[&3].strings.get(0), Some(b"own".as_slice()));
        assert_eq!(bin.functions[&3].instructions().len(), 1);
        // The file may end behind the main block or behind a function only.
        let ends: Vec<_> = (0..bytes.len())
            .filter(|n| Script::parse(&bytes[..*n]).is_ok())
            .collect();
        assert_eq!(ends.len(), 2);
        let twice = build::split(
            &[],
            (&[(62, 0)], names),
            &[(3, &[], names), (3, &[], names)],
        );
        assert!(Script::parse(&twice).is_err());
        Ok(())
    }

    #[test]
    fn utf8_scripts_become_the_layout_with_functions() -> Result<()> {
        let file = |text: &[u8]| {
            let names: build::Pools = [&[b"", text], &[], &[text]];
            build::split(&[(0, 1)], (&[(62, 0)], names), &[(1, &[(62, 0)], names)])
        };
        let mut release = HEADER.to_vec();
        release.extend(file("あ".as_bytes()));
        let mut expected = REWRITTEN.to_vec();
        expected.extend(file(b"\x82\xa0"));
        assert_eq!(normalize("A.BIN", release.clone()), expected);
        assert_eq!(normalize("a.bin", expected.clone()), expected);
        let bin = Script::parse(&expected)?;
        assert!(bin.renumbered && bin.layout == Layout::Split);
        assert_eq!(bin.functions[&1].texts.get(0), Some(b"\x82\xa0".as_slice()));
        assert_eq!(normalize("a.txt", release.clone()), release);
        release.pop();
        assert_eq!(normalize("a.bin", release.clone()), release);
        Ok(())
    }

    #[test]
    fn shared_variables_take_their_count_from_the_names() -> Result<()> {
        let mut bytes = Vec::new();
        for pool in [b"a\0b\0".as_slice(), b"c\0", b""] {
            bytes.extend((pool.len() as u32 / 2).to_le_bytes());
            bytes.extend_from_slice(pool);
        }
        bytes.extend([0; 4]);
        let bank = Script::globals(&bytes)?;
        assert_eq!(bank.integers, [0, 0]);
        assert_eq!(bank.texts, [Vec::<u8>::new()]);
        assert!(Script::globals(&bytes[1..]).is_err());
        assert_eq!(Script::globals(&[0; 16])?, vm::Bank::default());
        Ok(())
    }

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
        assert_eq!(bin.layout, Layout::Single);
        assert_eq!(
            bin.main.strings.iter().collect::<Vec<_>>(),
            [b"one".as_slice(), b"", b"\x82\xa0"]
        );
        assert_eq!(bin.main.strings.get(3), None);
        assert_eq!(bin.main.integers.get(0), Some(b"two".as_slice()));
        assert_eq!(*bin.records, [[-1; 17]]);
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
