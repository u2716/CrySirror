// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Operand layouts. Numbers keep their meaning between engine versions, but
//! some operands differ, so every generation has its own table.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// A typed operand.
    Value,
    Raw(u8),
    /// A count and that many operands.
    Counted,
    Switch,
    Case,
    /// Operands up to an FF byte.
    UntilEnd,
    /// Operands up to a constant -1.
    UntilMinusOne,
    /// 04BD of 2.34: the flags say which operands follow.
    Sprite234,
    /// 009C of 2.50: size and pixels follow only for a text.
    Glyph250,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Generation {
    V234,
    V247,
    V249,
    V250,
}

impl Generation {
    pub const ALL: [Self; 4] = [Self::V234, Self::V247, Self::V249, Self::V250];
    /// The table of an engine version such as 247 for "2.47".
    pub fn of(version: i32) -> Self {
        match version {
            ..=235 => Self::V234,
            236..=248 => Self::V247,
            249 => Self::V249,
            _ => Self::V250,
        }
    }
    fn table(self) -> &'static str {
        match self {
            Self::V234 => include_str!("../ops/v234.tsv"),
            Self::V247 => include_str!("../ops/v247.tsv"),
            Self::V249 => include_str!("../ops/v249.tsv"),
            Self::V250 => include_str!("../ops/v250.tsv"),
        }
    }
}

pub struct Opcodes(HashMap<u16, Box<[Item]>>);

impl Opcodes {
    pub fn new(generation: Generation) -> Self {
        use Item::*;
        let mut map = HashMap::new();
        for line in generation.table().lines().skip(1) {
            let mut fields = line.split('\t');
            let (Some(op), Some(sig)) = (fields.next(), fields.next()) else { continue };
            let Ok(op) = u16::from_str_radix(op, 16) else { continue };
            // Runs of b8 belong to a file loader that walks its own records.
            let walker = sig.split(' ').filter(|x| *x == "b8").count() >= 3;
            let items = sig
                .split(' ')
                .filter_map(|x| match x {
                    "V" => Some(Value),
                    "b1" => Some(Raw(1)),
                    "b2" => Some(Raw(2)),
                    "b4" => Some(Raw(4)),
                    "b8" if !walker => Some(Raw(8)),
                    _ => None,
                })
                .collect();
            map.insert(op, items);
        }
        let special: [(u16, &[Item]); 17] = [
            (0x03cf, &[Counted]),
            (0x03ce, &[Counted]),
            (0x0283, &[Value, Value, Counted]),
            (0x0281, &[Value, Value, Counted]),
            (0x0280, &[Counted]),
            (0x0259, &[Switch]),
            (0x0209, &[Case]),
            (0x02db, &[UntilEnd]),
            (0x01a4, &[Value, Value, Value, UntilEnd, Value]),
            (0x05d2, &[UntilMinusOne]),
            (0x05be, &[UntilMinusOne]),
            // The table counts both renderers' copies of the operands.
            (0x04e7, &[Value; 4]),
            (0x0001, &[Value, Value]),
            (0x0002, &[Value, Value]),
            (0x0213, &[Raw(4), Raw(4)]),
            (0x039c, &[Value, Value]),
            (0x039d, &[Value, Value]),
        ];
        for (op, items) in special {
            if let Some(layout) = map.get_mut(&op) {
                *layout = items.into();
            }
        }
        match generation {
            Generation::V234 => drop(map.insert(0x04bd, [Sprite234].into())),
            Generation::V250 => drop(map.insert(0x009c, [Glyph250].into())),
            _ => {}
        }
        Self(map)
    }
    pub fn layout(&self, op: u16) -> Option<&[Item]> {
        self.0.get(&op).map(|x| &**x)
    }
    pub fn numbers(&self) -> Vec<u16> {
        let mut all: Vec<_> = self.0.keys().copied().collect();
        all.sort_unstable();
        all
    }
}
