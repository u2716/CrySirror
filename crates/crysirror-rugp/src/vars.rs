// SPDX-License-Identifier: MPL-2.0
//! What has changed of the objects that hold values.
use crate::{model::Object, world::World};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Held {
    Number(i32),
    Switch(bool),
    Text(String),
    Table(BTreeMap<String, String>),
}

/// What a command works with, once it is known what stands for what.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum Slot {
    #[default]
    None,
    Number(i32),
    Text(String),
    /// The path of an object.
    Object(String),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Vars(pub BTreeMap<String, Held>);

/// Reads `name="value";` and `name={value};`, one after the other.
pub(crate) fn pairs(text: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut rest = text;
    while let Some((name, after)) = rest.split_once('=') {
        let mut chars = after.trim_start().chars();
        let end = match chars.next() {
            Some('"') => '"',
            Some('{') => '}',
            _ => break,
        };
        let after = chars.as_str();
        // A value may hold its own end; the true one is before a semicolon.
        let mut stop = None;
        for (at, _) in after.match_indices(end) {
            let behind = after[at + 1..].trim_start();
            if behind.is_empty() || behind.starts_with(';') {
                stop = Some(at);
                break;
            }
        }
        let Some(stop) = stop else { break };
        out.push((name.trim().to_owned(), after[..stop].to_owned()));
        rest = after[stop + 1..].trim_start().trim_start_matches(';');
    }
    out
}

fn number(text: &str) -> i32 {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).unwrap_or(0) as i32;
    }
    let end = text.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *i == 0 && matches!(c, '-' | '+')));
    text[..end.map_or(text.len(), |(i, _)| i)].parse::<i64>().unwrap_or(0) as i32
}

impl Held {
    pub fn number(&self) -> i32 {
        match self {
            Self::Number(n) => *n,
            Self::Switch(on) => (*on).into(),
            Self::Text(text) => number(text),
            Self::Table(_) => 0,
        }
    }
    pub fn text(&self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::Switch(on) => i32::from(*on).to_string(),
            Self::Text(text) => text.clone(),
            Self::Table(_) => String::new(),
        }
    }
    /// Changes the value and stays what it is.
    pub fn set(&mut self, value: &Held) {
        match self {
            Self::Number(n) => *n = value.number(),
            Self::Switch(on) => *on = value.number() != 0,
            Self::Text(text) => *text = value.text(),
            Self::Table(_) => {}
        }
    }
}

impl Vars {
    fn first(world: &World, key: &str) -> Option<Held> {
        Some(match world.object(key)? {
            Object::Number(n) => Held::Number(*n),
            Object::Switch(on) => Held::Switch(*on),
            Object::Text(text) => Held::Text(text.clone()),
            Object::Table(text) => Held::Table(pairs(text).into_iter().collect()),
            _ => return None,
        })
    }
    pub fn get(&self, world: &World, key: &str) -> Option<Held> {
        self.0.get(key).cloned().or_else(|| Self::first(world, key))
    }
    /// The value to be changed. It is remembered from then on.
    pub fn change(&mut self, world: &World, key: &str) -> Option<&mut Held> {
        if !self.0.contains_key(key) {
            self.0.insert(key.to_owned(), Self::first(world, key)?);
        }
        self.0.get_mut(key)
    }
    pub fn value(&self, world: &World, slot: &Slot) -> Option<Held> {
        match slot {
            Slot::None => None,
            Slot::Number(n) => Some(Held::Number(*n)),
            Slot::Text(text) => Some(Held::Text(text.clone())),
            Slot::Object(key) => self.get(world, key),
        }
    }
    pub fn entry(&self, world: &World, table: &str, name: &str) -> Option<String> {
        match self.get(world, table)? {
            Held::Table(all) => all.get(name).cloned(),
            _ => None,
        }
    }
    pub fn enter(&mut self, world: &World, table: &str, name: &str, value: &str) {
        if let Some(Held::Table(all)) = self.change(world, table) {
            all.insert(name.to_owned(), value.to_owned());
        }
    }
}

/// How two values are compared.
pub(crate) fn compare(operation: u16, own: i32, other: i32) -> Option<bool> {
    Some(match operation {
        0x40 => own != 0,
        0x41 => own == 0,
        0x42 => own == other,
        0x43 => own != other,
        0x44 => own > other,
        0x45 => own >= other,
        0x46 => own < other,
        0x47 => own <= other,
        _ => return None,
    })
}
/// The value after a calculation, or nothing where there is none.
pub(crate) fn compute(operation: u16, own: i32, other: i32) -> Option<i32> {
    Some(match operation {
        0 => other,
        1 => own.wrapping_add(other),
        2 => own.wrapping_sub(other),
        3 => own.wrapping_mul(other),
        4 => own.checked_div(other)?,
        5 => own.checked_rem(other)?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_in_both_forms() {
        let all = pairs("キー=\"a\\\\b\";値=\"say \"x\"\"; 数={-3};名={};");
        let all: Vec<_> = all.iter().map(|(a, b)| (&**a, &**b)).collect();
        assert_eq!(all, [("キー", "a\\\\b"), ("値", "say \"x\""), ("数", "-3"), ("名", "")]);
        assert_eq!((number("-12px"), number("0x1F"), number("")), (-12, 31, 0));
    }

    #[test]
    fn divisions_by_nothing_change_nothing() {
        assert_eq!((compute(4, 9, 0), compute(5, 9, 4), compute(2, 1, 1)), (None, Some(1), Some(0)));
        assert_eq!((compare(0x40, 5, 0), compare(0x47, 5, 5), compare(1, 0, 0)), (Some(true), Some(true), None));
        let mut switch = Held::Switch(true);
        switch.set(&Held::Number(0));
        assert_eq!(switch, Held::Switch(false));
    }
}
