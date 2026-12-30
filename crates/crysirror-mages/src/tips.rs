// SPDX-License-Identifier: MPL-2.0
//! The encyclopedia that a script describes.

use crate::{bytes::u16, script::Script, vm::Location};
use anyhow::{Result, ensure};

/// More would not fit the save file.
const LIMIT: usize = 200;
const END: u16 = 255;
/// Marks a tip without a picture.
const NO_PICTURE: u16 = 0xFFFF;

#[derive(Clone, Debug, PartialEq)]
pub struct Tip {
    /// The character it is sorted under, by number in the script's sort string.
    pub category: usize,
    pub picture: Option<u16>,
    pub name: Location,
    pub reading: Location,
    pub kind: Location,
    pub pages: Vec<Location>,
}

/// Reads the records of a label.
pub fn read(script: &Script, buffer: usize, label: usize) -> Result<Vec<Tip>> {
    let mut at = script.label(label)?;
    let mut word = || {
        at += 2;
        u16(&script.data, at - 2)
    };
    let mut tips = Vec::new();
    loop {
        let code = word()?;
        if code == END {
            return Ok(tips);
        }
        ensure!(tips.len() < LIMIT, "too many tips");
        let code = i32::from(code);
        let picture = word()?;
        let pages = word()?;
        let mut string = || {
            Ok(Location {
                buffer,
                address: script.string(word()?.into())?,
            })
        };
        tips.push(Tip {
            category: (code - 5 * ((code + 1) / 10) - 6).max(0) as usize,
            picture: (picture != NO_PICTURE).then_some(picture),
            name: string()?,
            reading: string()?,
            kind: string()?,
            pages: (0..pages).map(|_| string()).collect::<Result<_>>()?,
        });
    }
}

pub(crate) fn external(
    vm: &crate::vm::Machine,
    buffer: usize,
    label: usize,
    order: usize,
) -> Result<Vec<Tip>> {
    let script = vm.script(buffer as i32)?;
    let mut at = script.label(label)?;
    let mut tips = vec![];
    let sort = vm.message(buffer, script.i32(order)? as u32)?;
    let alphabet = vm.at(sort)?;
    let mut categories = std::collections::BTreeMap::new();
    for i in 0..256 {
        let p = sort.address + 2 * i;
        if alphabet.u8(p)? == 255 {
            break;
        }
        categories.insert(alphabet.u16(p)?, i);
    }
    loop {
        let count = script.u16(at)?;
        if count == END {
            return Ok(tips);
        }
        ensure!(count < END && tips.len() < LIMIT, "invalid MES tip table");
        let picture = script.u16(at + 2)?;
        at += 4;
        let mut next = || {
            let key = script.i32(at)?;
            at += 4;
            vm.message(buffer, key as u32)
        };
        let kind = next()?;
        let name = next()?;
        let reading = next()?;
        let sort_key = next()?;
        let key = vm.at(sort_key)?.u16(sort_key.address)?;
        tips.push(Tip {
            category: categories.get(&key).copied().unwrap_or(0),
            picture: (picture != NO_PICTURE).then_some(picture),
            kind,
            name,
            reading,
            pages: (0..count).map(|_| next()).collect::<Result<_>>()?,
        });
    }
}
