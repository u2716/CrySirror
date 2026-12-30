// SPDX-License-Identifier: MPL-2.0
//! What scripts count and write with: numbers, and strings of CP932 bytes.
use anyhow::{Result, bail};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, PartialEq)]
pub(crate) enum Value {
    Number(f64),
    Text(Vec<u8>),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(text) => write!(f, "{:?}", decode(text)),
        }
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Self::Number(n.into())
    }
}
impl From<bool> for Value {
    fn from(n: bool) -> Self {
        i32::from(n).into()
    }
}
impl From<Vec<u8>> for Value {
    fn from(text: Vec<u8>) -> Self {
        Self::Text(text)
    }
}
impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::Text(encode(text))
    }
}

pub(crate) fn decode(bytes: &[u8]) -> String {
    encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes).0.into_owned()
}
pub(crate) fn encode(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}
/// Whether a byte begins a character of two.
pub(crate) fn lead(b: u8) -> bool {
    matches!(b, 0x81..=0x9f | 0xe0..=0xfc)
}

/// The number a text begins with, as `atoi` reads it, or after `0x`.
pub(crate) fn number(text: &[u8]) -> f64 {
    let text = text.trim_ascii_start();
    if let Some(digits) = text.strip_prefix(b"0x").or_else(|| text.strip_prefix(b"0X")) {
        let digits = digits.iter().map_while(|b| (*b as char).to_digit(16));
        return f64::from(digits.fold(0u32, |sum, digit| sum.wrapping_mul(16).wrapping_add(digit)) as i32);
    }
    let (minus, digits) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = digits.iter().map_while(|b| (*b as char).to_digit(10));
    let sum = digits.fold(0i32, |sum, digit| sum.wrapping_mul(10).wrapping_add(digit as i32));
    f64::from(if minus { sum.wrapping_neg() } else { sum })
}

/// A number as the native build keeps it in a word.
pub(crate) fn word(n: f64) -> i32 {
    if n.abs() < 9e18 { n as i64 as i32 } else { 0 }
}

impl Value {
    pub fn number(&self) -> f64 {
        match self {
            Self::Number(n) => *n,
            Self::Text(text) => number(text),
        }
    }
    pub fn int(&self) -> i32 {
        word(self.number())
    }
    pub fn text(&self) -> Vec<u8> {
        match self {
            Self::Number(n) => word(*n).to_string().into_bytes(),
            Self::Text(text) => text.clone(),
        }
    }
    pub fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

/// Variables of both kinds. `%` holds numbers and `$` strings; a name can be
/// a number itself.
#[derive(Clone, Default)]
pub(crate) struct Variables {
    pub numbers: BTreeMap<Vec<u8>, i32>,
    pub texts: BTreeMap<Vec<u8>, Vec<u8>>,
}

/// How many variables have numbers for names. These are always there.
const PLAIN: usize = 1000;

fn plain(name: &[u8]) -> bool {
    name.len() <= 4 && std::str::from_utf8(name).ok().and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n < PLAIN)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub text: bool,
    pub name: Vec<u8>,
}

impl Variables {
    pub fn exists(&self, place: &Place) -> bool {
        plain(&place.name)
            || if place.text { self.texts.contains_key(&place.name) } else { self.numbers.contains_key(&place.name) }
    }
    pub fn get(&self, place: &Place) -> Result<Value> {
        let found = if place.text {
            self.texts.get(&place.name).map(|text| Value::Text(text.clone()))
        } else {
            self.numbers.get(&place.name).map(|n| Value::from(*n))
        };
        match found {
            Some(value) => Ok(value),
            None if plain(&place.name) => Ok(if place.text { Value::Text(vec![]) } else { 0.into() }),
            None => bail!("no variable {}{}", if place.text { '$' } else { '%' }, decode(&place.name)),
        }
    }
    pub fn set(&mut self, place: &Place, value: Value) {
        if place.text {
            self.texts.insert(place.name.clone(), value.text());
        } else {
            self.numbers.insert(place.name.clone(), value.int());
        }
    }
    pub fn erase(&mut self, place: &Place) {
        if place.text {
            self.texts.remove(&place.name);
        } else {
            self.numbers.remove(&place.name);
        }
    }
}
