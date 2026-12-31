// SPDX-License-Identifier: MPL-2.0
//! Values of the third version and what is done with them.
use crate::{model::Object, vars::{Held, pairs}, world::World};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::BTreeMap};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum Cell {
    #[default]
    None,
    Number(i32),
    Float(f32),
    Text(String),
    /// The path of an object.
    Object(String),
}

impl Cell {
    pub fn number(&self) -> i32 {
        match self {
            Self::Number(n) => *n,
            Self::Float(n) => *n as i32,
            Self::Text(text) => Held::Text(text.clone()).number(),
            Self::None | Self::Object(_) => 0,
        }
    }
    pub fn float(&self) -> f32 {
        match self {
            Self::Float(n) => *n,
            other => other.number() as f32,
        }
    }
    pub fn text(&self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::Float(n) => n.to_string(),
            Self::Text(text) => text.clone(),
            Self::None | Self::Object(_) => String::new(),
        }
    }
    pub fn object(&self) -> Option<&String> {
        match self {
            Self::Object(key) => Some(key),
            _ => None,
        }
    }
    /// The value of a type of the program, from its bytes.
    pub fn typed(kind: &str, bytes: &[u8]) -> Self {
        let four = || bytes.try_into().unwrap_or([0; 4]);
        match kind {
            "_float" => Self::Float(f32::from_le_bytes(four())),
            "_double" => Self::Float(f64::from_le_bytes(bytes.try_into().unwrap_or([0; 8])) as f32),
            "_short" => Self::Number(i16::from_le_bytes(bytes.try_into().unwrap_or([0; 2])).into()),
            "_char" => Self::Number(bytes.first().map_or(0, |own| *own as i8).into()),
            _ => {
                let mut own = [0; 4];
                own.iter_mut().zip(bytes).for_each(|(to, from)| *to = *from);
                Self::Number(i32::from_le_bytes(own))
            }
        }
    }
    /// What a variable of a type holds before anything is put there.
    pub fn empty(kind: &str) -> Self {
        match kind {
            "_float" | "_double" => Self::Float(0.0),
            "_CString" => Self::Text(String::new()),
            "_int" | "_UINT" | "_BYTE" | "_WORD" | "_short" | "_char" | "_bool" | "_BOOL" | "_long" | "_DWORD"
            | "_VCOLOR" | "_CVmVar64" | "_CVmVar" | "_int64" | "___int64" => Self::Number(0),
            _ => Self::None,
        }
    }
    /// Takes a value and stays of the type it has.
    pub fn take(&mut self, value: Cell) {
        *self = match self {
            Self::Number(_) if !matches!(value, Self::Object(_) | Self::None) => Self::Number(value.number()),
            Self::Float(_) => Self::Float(value.float()),
            Self::Text(_) => Self::Text(value.text()),
            _ => value,
        }
    }
}

/// How two values compare, or nothing when the operation does not compare.
pub(crate) fn compare(operation: u16, own: &Cell, other: &Cell) -> Option<bool> {
    if matches!(operation, 0x51 | 0x52) {
        return Some((own.object() == other.object()) == (operation == 0x51));
    }
    let texts = matches!((own, other), (Cell::Text(_), _) | (_, Cell::Text(_)));
    let order = if texts {
        Some(own.text().cmp(&other.text()))
    } else if matches!((own, other), (Cell::Float(_), _) | (_, Cell::Float(_))) {
        own.float().partial_cmp(&other.float())
    } else {
        Some(own.number().cmp(&other.number()))
    };
    let is = |all: &[Ordering]| order.is_some_and(|own| all.contains(&own));
    use Ordering::{Equal, Greater, Less};
    Some(match operation {
        0x40 => own.float() != 0.0,
        0x41 => own.float() == 0.0,
        0x42 => is(&[Equal]),
        0x43 => !is(&[Equal]),
        0x44 if !texts => is(&[Greater]),
        0x45 if !texts => is(&[Greater, Equal]),
        0x46 if !texts => is(&[Less]),
        0x47 if !texts => is(&[Less, Equal]),
        0x44..=0x47 => false,
        _ => return None,
    })
}

/// The value after a calculation, or nothing where there is none.
pub(crate) fn compute(operation: u16, own: &Cell, other: &Cell) -> Option<Cell> {
    if matches!(operation, 0 | 6 | 0x50) {
        return Some(other.clone());
    }
    if operation == 7 {
        return Some(Cell::Text(other.text()));
    }
    if let Cell::Text(text) = own {
        return (operation == 1).then(|| Cell::Text(format!("{text}{}", other.text())));
    }
    if matches!((own, other), (Cell::Float(_), _) | (_, Cell::Float(_))) {
        let (a, b) = (own.float(), other.float());
        return Some(Cell::Float(match operation {
            1 => a + b,
            2 => a - b,
            3 => a * b,
            4 if b != 0.0 => a / b,
            5 if b != 0.0 => a % b,
            _ => return None,
        }));
    }
    crate::vars::compute(operation, own.number(), other.number()).map(Cell::Number)
}

/// Values that objects have taken.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Values {
    pub cells: BTreeMap<String, Cell>,
    pub tables: BTreeMap<String, BTreeMap<String, String>>,
}
impl Values {
    pub fn get(&self, world: &World, key: &str) -> Option<Cell> {
        if let Some(own) = self.cells.get(key) {
            return Some(own.clone());
        }
        match world.read(key).ok()? {
            Object::Number(n) => Some(Cell::Number(n)),
            Object::Switch(on) => Some(Cell::Number(on.into())),
            Object::Text(text) => Some(Cell::Text(text)),
            _ => None,
        }
    }
    pub fn entry(&self, world: &World, table: &str, name: &str) -> Option<String> {
        if let Some(own) = self.tables.get(table).and_then(|own| own.get(name)) {
            return Some(own.clone());
        }
        let Ok(Object::Table(text)) = world.read(table) else { return None };
        pairs(&text).into_iter().find(|(own, _)| own == name).map(|(_, value)| value)
    }
    pub fn enter(&mut self, table: &str, name: &str, value: String) {
        self.tables.entry(table.into()).or_default().insert(name.into(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_keep_the_type_of_the_first() {
        let (a, b) = (Cell::Float(1.5), Cell::Number(2));
        assert_eq!(compute(3, &a, &b), Some(Cell::Float(3.0)));
        assert_eq!(compute(4, &Cell::Number(7), &Cell::Number(0)), None);
        assert_eq!(compute(1, &Cell::Text("a".into()), &b), Some(Cell::Text("a2".into())));
        assert_eq!(compute(7, &b, &Cell::Number(1030)), Some(Cell::Text("1030".into())));
        let mut own = Cell::Number(0);
        own.take(Cell::Float(2.9));
        assert_eq!(own, Cell::Number(2));
        assert_eq!(Cell::typed("_float", &[171, 170, 170, 62]), Cell::Float(1.0 / 3.0));
        assert_eq!(Cell::typed("_short", &[255, 255]), Cell::Number(-1));
    }

    #[test]
    fn comparisons_cover_numbers_texts_and_objects() {
        let (a, b) = (Cell::Object("x".into()), Cell::Object("y".into()));
        assert_eq!((compare(0x51, &a, &a), compare(0x51, &a, &b), compare(0x52, &a, &Cell::None)), (Some(true), Some(false), Some(true)));
        assert_eq!(compare(0x47, &Cell::Float(0.5), &Cell::Number(1)), Some(true));
        assert_eq!(compare(0x42, &Cell::Text("1".into()), &Cell::Number(1)), Some(true));
        assert_eq!(compare(0x44, &Cell::Text("b".into()), &Cell::Text("a".into())), Some(false));
        assert_eq!(compare(1, &a, &b), None);
    }
}
