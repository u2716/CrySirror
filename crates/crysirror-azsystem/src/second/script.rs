// SPDX-License-Identifier: MPL-2.0
//! `ASB` scripts of this generation: records of an opcode and an expression
//! in postfix order, and the machine that works the expression out.
use super::block::{Block, TEXT_SIZE, at, opt};
use crate::script::decode;
use anyhow::{Context, Result, bail, ensure};
use std::io::Read;

pub(crate) struct Script {
    data: Vec<u8>,
    starts: Vec<usize>,
}

/// One instruction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Record {
    pub at: usize,
    pub code: u16,
    /// Where a jump goes, or the number a label or a choice has.
    pub jump: u32,
    pub count: i16,
    pub line: u16,
}

fn half(data: &[u8], at: usize) -> Result<u16> {
    let bytes = data.get(at..at + 2).context("truncated ASB script")?;
    Ok(u16::from_le_bytes(bytes.try_into()?))
}
fn word(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).context("truncated ASB script")?;
    Ok(u32::from_le_bytes(bytes.try_into()?))
}

impl Script {
    pub fn open(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.starts_with(b"ASB\0"), "not an ASB script");
        let (packed, size) = (word(bytes, 4)? as usize, word(bytes, 8)?);
        ensure!(size <= 64 << 20, "ASB script is larger than expected");
        let mut body = bytes.get(16..16 + packed).context("truncated ASB script")?.to_vec();
        let step = size ^ 0x9e37_0001;
        for four in body.chunks_exact_mut(4) {
            let value = u32::from_le_bytes([four[0], four[1], four[2], four[3]]);
            four.copy_from_slice(&value.wrapping_sub(step).to_le_bytes());
        }
        let mut data = Vec::with_capacity(size as usize);
        flate2::read::ZlibDecoder::new(&body[..]).take(u64::from(size) + 1).read_to_end(&mut data)?;
        ensure!(data.len() == size as usize, "ASB script of another size");
        Self::parse(data)
    }
    fn parse(data: Vec<u8>) -> Result<Self> {
        let (mut starts, mut at) = (vec![], 0);
        loop {
            starts.push(at);
            let code = half(&data, at + 2)?;
            if code == 0 {
                break;
            }
            let length = half(&data, at)? as usize;
            ensure!((12..0x8000).contains(&length), "ASB record {code} of length {length}");
            at += length;
        }
        Ok(Self { data, starts })
    }
    pub fn record(&self, index: usize) -> Result<Record> {
        let at = *self.starts.get(index).with_context(|| format!("no ASB record {index}"))?;
        let code = half(&self.data, at + 2)?;
        if code == 0 {
            return Ok(Record { at, code, jump: 0, count: 0, line: 0 });
        }
        Ok(Record {
            at,
            code,
            jump: word(&self.data, at + 4)?,
            count: half(&self.data, at + 8)? as i16,
            line: half(&self.data, at + 10)?,
        })
    }
    pub fn len(&self) -> usize {
        self.starts.len()
    }
    /// First record at or after an offset.
    pub fn at_offset(&self, offset: u32) -> usize {
        self.starts.partition_point(|at| *at < offset as usize).min(self.len() - 1)
    }
    /// The record of a label.
    pub fn label(&self, name: &str) -> Option<usize> {
        (0..self.len()).find(|index| {
            let named = |record: Record| record.code == 2 && self.name(record).is_some_and(|own| own == name);
            self.record(*index).is_ok_and(named)
        })
    }
    fn name(&self, record: Record) -> Option<String> {
        let length = half(&self.data, record.at).ok()? as usize;
        self.data.get(record.at + 14..record.at + length).map(decode)
    }
    fn tokens(&self, record: Record) -> Result<Vec<Token>> {
        let mut at = record.at + 12;
        let mut tokens = vec![];
        for _ in 0..record.count.max(0) {
            let length = *self.data.get(at).context("truncated ASB operand")? as usize;
            let body = self.data.get(at..at + length).filter(|b| b.len() >= 2).context("truncated ASB operand")?;
            let data = &body[2..];
            tokens.push(match body[1] {
                3 => Token::Call(half(data, 0)?),
                4 => Token::Value(Value::Variable(half(data, 0)?, half(data, 2)?)),
                5 => Token::Value(Value::Bool(data.first().is_some_and(|b| *b != 0))),
                6 => Token::Value(Value::Int(word(data, 0)? as i32)),
                7 => Token::Value(Value::Text(decode(data))),
                28 => Token::Comma,
                sign @ (8..=15 | 17..=27) => Token::Sign(sign),
                kind => bail!("unknown ASB operand {kind} on line {}", record.line),
            });
            at += length;
        }
        Ok(tokens)
    }
}

#[derive(Debug)]
enum Token {
    Call(u16),
    Value(Value),
    Comma,
    Sign(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    /// Its kind and number. It stays a name until something reads it.
    Variable(u16, u16),
    Bool(bool),
    Int(i32),
    Text(String),
}

impl Value {
    pub fn truth(&self) -> bool {
        match self {
            Self::Bool(on) => *on,
            Self::Int(n) => *n != 0,
            Self::Text(text) => !text.is_empty(),
            Self::Variable(..) => false,
        }
    }
    pub fn int(&self) -> i32 {
        match self {
            Self::Bool(on) => i32::from(*on),
            Self::Int(n) => *n,
            Self::Text(text) => number(text),
            Self::Variable(..) => 0,
        }
    }
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Int(n) => n.to_string(),
            _ => String::new(),
        }
    }
}

/// What `atoi` reads.
pub(crate) fn number(text: &str) -> i32 {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let digits = digits.bytes().take_while(u8::is_ascii_digit);
    digits.fold(0i32, |n, digit| n.wrapping_mul(10).wrapping_add(i32::from(digit - b'0'))).wrapping_mul(sign)
}

/// The variables of both blocks.
pub(crate) struct Memory<'a> {
    pub story: &'a mut Block,
    pub options: &'a mut Block,
}

impl Memory<'_> {
    fn place(&mut self, kind: u16) -> Result<(&mut Block, usize)> {
        Ok(match kind {
            0 => (&mut *self.story, at::FLAGS),
            1 => (&mut *self.story, at::VARIABLES),
            2 => (&mut *self.story, at::TEXTS),
            3 => (&mut *self.options, opt::FLAGS),
            4 => (&mut *self.options, opt::VARIABLES),
            5 => (&mut *self.options, opt::TEXTS),
            _ => bail!("ASB variable of kind {kind}"),
        })
    }
    pub fn read(&mut self, value: &Value) -> Result<Value> {
        let Value::Variable(kind, index) = *value else { return Ok(value.clone()) };
        let index = if index < 100 { usize::from(index) } else { 0 };
        let (block, from) = self.place(kind)?;
        Ok(match kind % 3 {
            0 => Value::Bool(block.on(from + index)),
            1 => Value::Int(block.int(from + index * 4)),
            _ => Value::Text(block.text(from + index * TEXT_SIZE, TEXT_SIZE)),
        })
    }
    fn write(&mut self, kind: u16, index: u16, value: &Value) -> Result<()> {
        let index = if index < 100 { usize::from(index) } else { 0 };
        let (block, from) = self.place(kind)?;
        match kind % 3 {
            0 => block.set(from + index, value.truth()),
            1 => block.set_int(from + index * 4, value.int()),
            _ => block.set_text(from + index * TEXT_SIZE, TEXT_SIZE, &value.text()),
        }
        Ok(())
    }
}

/// Comparison and joining, by the kind of the left side.
fn compare(sign: u8, left: &Value, right: &Value) -> Option<bool> {
    use std::cmp::Ordering::{Equal, Greater, Less};
    Some(match (left, sign) {
        (_, 14) if !matches!(left, Value::Text(_)) => left.truth() || right.truth(),
        (_, 15) if !matches!(left, Value::Text(_)) => left.truth() && right.truth(),
        (Value::Bool(left), 8 | 9) => (*left == right.truth()) == (sign == 8),
        (Value::Int(left), 8..=13) => {
            let order = left.cmp(&right.int());
            match sign {
                8 => order == Equal,
                9 => order != Equal,
                10 => order == Less,
                11 => order != Greater,
                12 => order == Greater,
                _ => order != Less,
            }
        }
        (Value::Text(left), 8 | 9 | 10 | 12) => {
            let order = left.as_str().cmp(right.text().as_str());
            match sign {
                8 => order == Equal,
                9 => order != Equal,
                10 => order == Less,
                _ => order == Greater,
            }
        }
        _ => return None,
    })
}

fn reckon(sign: u8, left: &Value, right: &Value) -> Result<Value> {
    Ok(match (left, sign) {
        (Value::Int(a), 19..=23) => {
            let b = right.int();
            ensure!(b != 0 || sign < 22, "an ASB expression divides by zero");
            Value::Int(match sign {
                19 => a.wrapping_add(b),
                20 => a.wrapping_sub(b),
                21 => a.wrapping_mul(b),
                22 => a.wrapping_div(b),
                _ => a.wrapping_rem(b),
            })
        }
        (Value::Text(a), 19) => Value::Text(a.clone() + &right.text()),
        _ => bail!("ASB sign {sign} does not fit {left:?}"),
    })
}

/// Works out the operands of a record. `call` answers functions, which get
/// their operands worked out already; nothing means it does not know one.
pub(crate) fn evaluate(
    script: &Script,
    record: Record,
    memory: &mut Memory,
    call: &mut dyn FnMut(&mut Memory, u16, &[Value]) -> Result<Value>,
) -> Result<Option<Vec<Value>>> {
    let mut stack: Vec<Value> = vec![];
    let mut commas = 0;
    for token in script.tokens(record)? {
        ensure!(stack.len() < 128, "an ASB expression is too deep");
        match token {
            Token::Value(value) => stack.push(value),
            Token::Comma => commas += 1,
            Token::Call(code) => {
                // A function that finds too few values gets none of them.
                let from = stack.len().checked_sub(commas + 1).unwrap_or(stack.len());
                let given = stack.split_off(from);
                let given = given.iter().map(|value| memory.read(value)).collect::<Result<Vec<_>>>()?;
                commas = 0;
                stack.push(call(memory, code, &given)?);
            }
            Token::Sign(sign) => {
                let value = work(sign, &mut stack, memory)?;
                stack.push(value);
            }
        }
    }
    if stack.len() != commas + 1 && record.count > 0 {
        return Ok(None);
    }
    stack.iter().map(|value| memory.read(value)).collect::<Result<_>>().map(Some)
}

fn work(sign: u8, stack: &mut Vec<Value>, memory: &mut Memory) -> Result<Value> {
    let mut pop = || stack.pop().context("an ASB expression lacks operands");
    let right = pop()?;
    if matches!(sign, 17 | 26 | 27) {
        return match (sign, &right) {
            (17, _) => match memory.read(&right)? {
                Value::Int(n) => Ok(Value::Int(n.wrapping_neg())),
                other => bail!("an ASB expression negates {other:?}"),
            },
            (_, Value::Variable(kind @ (1 | 4), index)) => {
                let value = memory.read(&right)?.int().wrapping_add(if sign == 26 { 1 } else { -1 });
                memory.write(*kind, *index, &Value::Int(value))?;
                Ok(right)
            }
            _ => bail!("an ASB expression counts {right:?}"),
        };
    }
    let left = pop()?;
    let value = memory.read(&right)?;
    if let 18 | 24 | 25 = sign {
        let Value::Variable(kind, index) = left else { bail!("an ASB expression assigns to {left:?}") };
        let value = match sign {
            18 => value,
            _ => reckon(sign - 5, &memory.read(&left)?, &value)?,
        };
        memory.write(kind, index, &value)?;
        return Ok(left);
    }
    let left = memory.read(&left)?;
    if sign >= 19 {
        return reckon(sign, &left, &value);
    }
    compare(sign, &left, &value).map(Value::Bool).with_context(|| format!("ASB sign {sign} does not fit {left:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::second::block;

    fn token(kind: u8, data: &[u8]) -> Vec<u8> {
        [&[data.len() as u8 + 2, kind], data].concat()
    }
    fn run(tokens: &[Vec<u8>]) -> Result<Vec<Value>> {
        let body = tokens.concat();
        let mut data = (body.len() as u16 + 12).to_le_bytes().to_vec();
        data.extend([4, 0, 0, 0, 0, 0, tokens.len() as u8, 0, 1, 0]);
        data.extend(body);
        data.extend([12, 0, 0, 0]);
        let script = Script::parse(data)?;
        let (mut story, mut options) = (block::story(), block::options());
        story.set_int(at::VARIABLES + 4, 5);
        let mut memory = Memory { story: &mut story, options: &mut options };
        let mut call = |_: &mut Memory, code: u16, given: &[Value]| {
            assert_eq!(code, 115);
            Ok(Value::Int(given[0].int().max(given[1].int())))
        };
        evaluate(&script, script.record(0)?, &mut memory, &mut call)?.context("skipped")
    }
    fn int(n: i32) -> Vec<u8> {
        token(6, &n.to_le_bytes())
    }

    #[test]
    fn expressions_are_worked_out() {
        let variable = token(4, &[1, 0, 1, 0]);
        assert_eq!(run(&[int(7), int(9), token(28, &[]), token(3, &[115, 0]), int(4), token(20, &[])]).unwrap(), [Value::Int(5)]);
        assert_eq!(run(&[variable.clone(), int(3), token(24, &[])]).unwrap(), [Value::Int(8)]);
        assert_eq!(run(&[variable, int(5), token(8, &[]), int(2), token(28, &[])]).unwrap(), [Value::Bool(true), Value::Int(2)]);
        assert!(run(&[int(1), int(2)]).is_err());
    }
    #[test]
    fn numbers_are_read_as_far_as_they_go() {
        assert_eq!([number(" -12x"), number("+3"), number("x")], [-12, 3, 0]);
    }
}
