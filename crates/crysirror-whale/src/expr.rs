// SPDX-License-Identifier: MPL-2.0
//! Expressions. All operators work from the left, on four levels.
use crate::value::{Place, Value, Variables, lead, number, word};
use anyhow::{Context, Result, bail, ensure};

/// What may be in a bare word.
fn wordy(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'@' | b'_') || b >= 0x80
}

pub(crate) struct Expression<'a> {
    text: &'a [u8],
    at: usize,
    variables: &'a Variables,
    depth: usize,
}

/// The value of an argument.
pub(crate) fn evaluate(text: &[u8], variables: &Variables) -> Result<Value> {
    let mut expression = Expression::new(text, variables);
    let value = expression.level(0)?;
    if let Err(error) = expression.end() {
        // The native reader does not look at what follows.
        log::warn!("Whale: {}: {error:#}", crate::value::decode(text));
    }
    Ok(value)
}

/// The variable an argument names.
pub(crate) fn place(text: &[u8], variables: &Variables) -> Result<Place> {
    let mut expression = Expression::new(text, variables);
    let place = expression.place()?;
    expression.end()?;
    Ok(place)
}

const LEVELS: [&[&[u8]]; 4] = [
    &[b"&&", b"||", b"&", b"|", b"^"],
    &[b"<<", b"<=", b">>", b">=", b"==", b"!=", b"<", b">"],
    &[b"+", b"-"],
    &[b"*", b"/", b"\\", b"%"],
];

impl<'a> Expression<'a> {
    pub fn new(text: &'a [u8], variables: &'a Variables) -> Self {
        Self { text, at: 0, variables, depth: 0 }
    }
    fn skip(&mut self) {
        while self.peek().is_some_and(|b| b == b' ' || b == b'\t') {
            self.at += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }
    fn end(&mut self) -> Result<()> {
        self.skip();
        ensure!(self.at >= self.text.len(), "{:?} is left over", crate::value::decode(&self.text[self.at..]));
        Ok(())
    }
    fn operator(&mut self, level: usize) -> Option<&'static [u8]> {
        self.skip();
        let rest = &self.text[self.at.min(self.text.len())..];
        let found = LEVELS[level].iter().find(|sign| rest.starts_with(sign))?;
        self.at += found.len();
        Some(found)
    }
    pub fn level(&mut self, level: usize) -> Result<Value> {
        if level == LEVELS.len() {
            return self.factor();
        }
        self.depth += 1;
        ensure!(self.depth < 256, "the expression is too deep");
        let mut left = self.level(level + 1)?;
        while let Some(sign) = self.operator(level) {
            self.skip();
            if self.peek().is_none() {
                break; // A sign with nothing after it does nothing.
            }
            let right = self.level(level + 1)?;
            left = apply(sign, left, right)?;
        }
        self.depth -= 1;
        Ok(left)
    }
    fn group(&mut self) -> Result<Value> {
        self.at += 1;
        let value = self.level(0)?;
        self.skip();
        ensure!(self.peek() == Some(b')'), "a bracket is not closed");
        self.at += 1;
        Ok(value)
    }
    fn digits(&mut self) -> &'a [u8] {
        let from = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        &self.text[from..self.at]
    }
    fn bare(&mut self) -> &'a [u8] {
        let from = self.at;
        while let Some(b) = self.peek().filter(|b| wordy(*b)) {
            self.at += if lead(b) { 2 } else { 1 };
        }
        self.at = self.at.min(self.text.len());
        &self.text[from..self.at]
    }
    /// The name after a sign, which can come from another variable.
    fn name(&mut self) -> Result<Vec<u8>> {
        match self.peek() {
            Some(b'%' | b'$') => {
                let place = self.place()?;
                Ok(self.variables.get(&place)?.text())
            }
            Some(b'(') => Ok(self.group()?.text()),
            _ => {
                let name = self.bare();
                ensure!(!name.is_empty(), "a variable has no name");
                Ok(name.to_vec())
            }
        }
    }
    pub fn place(&mut self) -> Result<Place> {
        self.skip();
        let text = match self.peek() {
            Some(b'%') => false,
            Some(b'$') => true,
            _ => bail!("{:?} is no variable", crate::value::decode(&self.text[self.at.min(self.text.len())..])),
        };
        self.at += 1;
        Ok(Place { text, name: self.name()? })
    }
    fn factor(&mut self) -> Result<Value> {
        self.skip();
        let first = self.peek().context("a value is missing")?;
        let value = match first {
            b'!' => {
                self.at += 1;
                let value = self.factor()?;
                return Ok((value.number() == 0.0).into());
            }
            b'-' => {
                self.at += 1;
                return Ok(Value::Number(-self.factor()?.number()));
            }
            b'+' => {
                self.at += 1;
                return self.factor();
            }
            b'(' => self.group()?,
            b'%' if self.text.get(self.at + 1) == Some(&b'(') => {
                self.at += 1;
                Value::Number(number(&self.group()?.text()))
            }
            b'$' if self.text.get(self.at + 1) == Some(&b'(') => {
                self.at += 1;
                let mut text = self.group()?.text();
                let width = number(self.digits()) as usize;
                let minus = usize::from(text.first() == Some(&b'-'));
                while text.len() < width.min(255) {
                    text.insert(minus, b'0');
                }
                Value::Text(text)
            }
            b'%' | b'$' => {
                let place = self.place()?;
                self.variables.get(&place)?
            }
            b'*' => self.star()?,
            b'"' | b'\'' => {
                let from = self.at + 1;
                self.at = from;
                while self.peek().with_context(|| "a string is not closed")? != first {
                    self.at += if lead(self.text[self.at]) { 2 } else { 1 };
                }
                self.at += 1;
                Value::Text(self.text[from..self.at - 1].to_vec())
            }
            b'0' if matches!(self.text.get(self.at + 1), Some(b'x' | b'X')) => {
                let from = self.at;
                self.at += 2;
                while self.peek().is_some_and(|b| b.is_ascii_hexdigit()) {
                    self.at += 1;
                }
                Value::Number(number(&self.text[from..self.at]))
            }
            b'0'..=b'9' => {
                let from = self.at;
                while self.peek().is_some_and(|b| b.is_ascii_digit() || b == b'.') {
                    self.at += 1;
                }
                // `003a` and the like are words after all.
                if self.peek().is_some_and(wordy) {
                    self.at = from;
                    return Ok(Value::Text(self.bare().to_vec()));
                }
                let text = std::str::from_utf8(&self.text[from..self.at])?;
                Value::Number(text.parse().with_context(|| format!("{text} is no number"))?)
            }
            b if wordy(b) => Value::Text(self.bare().to_vec()),
            _ => bail!("{:?} is no value", crate::value::decode(&self.text[self.at..])),
        };
        Ok(value)
    }
    /// A label, or the bytes a string begins with as a number.
    fn star(&mut self) -> Result<Value> {
        self.at += 1;
        match self.peek() {
            Some(b'(') => {
                let text = self.group()?.text();
                let count = (number(self.digits()) as usize).clamp(1, 4);
                let bytes = text.iter().take(count).enumerate();
                Ok((bytes.fold(0u32, |sum, (n, b)| sum | u32::from(*b) << (8 * n)) as i32).into())
            }
            Some(b'$' | b'%') => {
                let place = self.place()?;
                let text = self.variables.get(&place)?.text();
                Ok(i32::from(text.first().copied().unwrap_or(0)).into())
            }
            _ => {
                let from = self.at - 1;
                while let Some(b) = self.peek().filter(|b| !matches!(b, b' ' | b'\t' | b',' | b'+' | b')')) {
                    self.at += if lead(b) { 2 } else { 1 };
                }
                self.at = self.at.min(self.text.len());
                Ok(Value::Text(self.text[from..self.at].to_vec()))
            }
        }
    }
}

/// One operation, also for `cal` with its `=` taken off.
pub(crate) fn apply(sign: &[u8], left: Value, right: Value) -> Result<Value> {
    if sign == b"+" && (left.is_text() || right.is_text()) {
        return Ok(Value::Text(match (left, right) {
            (Value::Text(left), Value::Text(right)) => [left, right].concat(),
            // With a number it is a text that begins later.
            (Value::Text(mut text), Value::Number(n)) | (Value::Number(n), Value::Text(mut text)) => {
                text.drain(..(n as i64 as usize).min(text.len()));
                text
            }
            (Value::Number(_), Value::Number(_)) => vec![],
        }));
    }
    if (left.is_text() || right.is_text()) && matches!(sign, b"==" | b"!=" | b"<" | b"<=" | b">" | b">=") {
        let (left, right) = (left.text(), right.text());
        return Ok(match sign {
            b"==" => left == right,
            b"!=" => left != right,
            b"<" => left < right,
            b"<=" => left <= right,
            b">" => left > right,
            _ => left >= right,
        }
        .into());
    }
    let (a, b) = (left.number(), right.number());
    let bits = |f: fn(i32, i32) -> i32| Value::from(f(word(a), word(b)));
    Ok(match sign {
        b"&&" => (a != 0.0 && b != 0.0).into(),
        b"||" => (a != 0.0 || b != 0.0).into(),
        b"&" => bits(|a, b| a & b),
        b"|" => bits(|a, b| a | b),
        b"^" => bits(|a, b| a ^ b),
        b"<<" => bits(|a, b| a.wrapping_shl(b as u32)),
        b">>" => bits(|a, b| a.wrapping_shr(b as u32)),
        b"<" => (a < b).into(),
        b"<=" => (a <= b).into(),
        b">" => (a > b).into(),
        b">=" => (a >= b).into(),
        b"==" => (a == b).into(),
        b"!=" => (a != b).into(),
        b"+" => Value::Number(a + b),
        b"-" => Value::Number(a - b),
        b"*" => Value::Number(a * b),
        b"/" | b"\\" | b"%" => {
            ensure!(b != 0.0, "division by zero");
            Value::Number(match sign {
                b"/" => a / b,
                b"\\" => (a / b).trunc(),
                _ => a % b,
            })
        }
        _ => bail!("unknown operator {:?}", crate::value::decode(sign)),
    })
}
