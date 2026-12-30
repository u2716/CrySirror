// SPDX-License-Identifier: MPL-2.0
//! YKS001 word code, typed index and CP932 literal pool. See SOURCE.json.
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Num(i32),
    Text(String),
}
impl Value {
    /// The integer view an expression takes; a string counts as zero.
    pub fn integer(&self) -> i32 {
        match self {
            Self::Num(n) => *n,
            Self::Text(_) => 0,
        }
    }
    /// The string view an expression takes; a number joins as nothing.
    pub fn string(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Num(_) => "".into(),
            Self::Text(s) => s.as_str().into(),
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    Local(u32),
    /// A cell of the literal pool the script assigns over. Constants show it,
    /// and variables whose index lies there are chosen by it.
    Literal(u32),
    Named(String, i32, bool),
}
#[derive(Debug)]
pub(crate) enum Token {
    Function(String),
    Control(String, i32),
    Constant(Value),
    Variable(Slot),
}
#[derive(Debug, Default)]
pub(crate) struct Script {
    pub code: Vec<u32>,
    pub index: Vec<Token>,
    /// Where each token's constant or variable index lies in the literal pool.
    pub cells: Vec<Option<u32>>,
    pub ends: BTreeMap<usize, usize>,
    /// Word position of every `#name` label.
    pub labels: BTreeMap<String, usize>,
}
fn word(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(i..)
            .and_then(|r| r.first_chunk())
            .context("truncated YKS word")?
            .to_owned(),
    ))
}
fn section(b: &[u8], i: usize, stride: usize) -> Result<std::ops::Range<usize>> {
    let at = word(b, i)? as usize;
    let count = word(b, i + 4)? as usize;
    let end = count
        .checked_mul(stride)
        .and_then(|v| at.checked_add(v))
        .context("YKS size overflow")?;
    ensure!(at >= 48 && end <= b.len(), "YKS section outside script");
    Ok(at..end)
}
impl Script {
    pub fn parse(b: &[u8]) -> Result<Self> {
        ensure!(
            b.len() <= 32 << 20 && b.starts_with(b"YKS001") && word(b, 8)? == 48,
            "unsupported YKS header"
        );
        let code = section(b, 16, 4)?;
        let index = section(b, 24, 16)?;
        let data = section(b, 32, 1)?;
        ensure!(
            code.end <= index.start
                && index.end <= data.start
                && code.len() <= 4 << 20
                && index.len() <= 4 << 20,
            "invalid YKS section layout"
        );
        // YKS001 has two published wire representations of the literal pool.
        // Instructions and descriptors are always ordinary little-endian words.
        let normalized;
        let pool = match &b[6..8] {
            [0, 0] => &b[data],
            [1, 0] => {
                normalized = b[data].iter().map(|v| v ^ 0xaa).collect::<Vec<_>>();
                normalized.as_slice()
            }
            _ => bail!("unsupported YKS data flags"),
        };
        let mut text_bytes = 0usize;
        let mut text = |at: u32| -> Result<String> {
            let rest = pool.get(at as usize..).context("YKS string offset")?;
            let size = rest
                .iter()
                .take(65536)
                .position(|&v| v == 0)
                .context("unterminated YKS string")?;
            text_bytes += size;
            ensure!(text_bytes <= 16 << 20, "YKS string budget");
            let (value, err) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(&rest[..size]);
            ensure!(!err, "invalid CP932 YKS string");
            Ok(value.into_owned())
        };
        let mut tokens = Vec::with_capacity(index.len() / 16);
        let mut cells = Vec::with_capacity(index.len() / 16);
        for r in b[index].chunks_exact(16) {
            let (kind, x, y, z) = (word(r, 0)?, word(r, 4)?, word(r, 8)?, word(r, 12)?);
            cells.push(match kind {
                2..=5 => Some(y),
                8 | 9 => Some(z),
                _ => None,
            });
            tokens.push(match kind {
                0 => Token::Function(text(x)?),
                1 => Token::Control(text(x)?, word(pool, y as usize)? as i32),
                2 | 4 => Token::Constant(Value::Num(word(pool, y as usize)? as i32)),
                3 | 5 => Token::Constant(Value::Text(text(y)?)),
                7 => Token::Variable(Slot::Named(text(x)?, 0, true)),
                // The native loader writes 11/12 back over 10 while it runs.
                11 | 12 => Token::Variable(Slot::Local(y)),
                8 | 9 => Token::Variable(Slot::Named(
                    text(x)?,
                    word(pool, z as usize)? as i32,
                    kind == 9,
                )),
                10 => Token::Variable(Slot::Local(y)),
                _ => bail!("unsupported YKS index type {kind:#x}"),
            });
        }
        let mut s = Self {
            code: b[code]
                .chunks_exact(4)
                .map(|r| u32::from_le_bytes(r.try_into().unwrap()))
                .collect(),
            index: tokens,
            cells,
            ends: BTreeMap::new(),
            labels: BTreeMap::new(),
        };
        let mut blocks = vec![];
        let mut pc = 0;
        while pc < s.code.len() {
            match s.token(pc)? {
                Token::Function(_) => {
                    let n = *s.code.get(pc + 1).context("missing YKS argument count")? as usize;
                    ensure!(
                        n <= 256 && pc + 2 + n <= s.code.len(),
                        "invalid YKS arguments at {pc}"
                    );
                    for arg in pc + 2..pc + 2 + n {
                        s.token(arg)?;
                    }
                    pc += n + 2;
                    continue;
                }
                Token::Control(label, _) if label == "{" => blocks.push(pc),
                Token::Control(label, _) if label == "}" => {
                    s.ends.insert(blocks.pop().context("unexpected YKS }")?, pc);
                }
                Token::Control(label, at) if usize::try_from(*at) == Ok(pc) => {
                    let label = label.clone();
                    s.labels.entry(label).or_insert(pc);
                }
                _ => (),
            }
            pc += 1;
        }
        ensure!(blocks.is_empty(), "unclosed YKS block");
        Ok(s)
    }
    /// Every string literal, for resolving resources ahead of their use.
    pub fn literals(&self) -> impl Iterator<Item = &str> {
        self.index.iter().filter_map(|token| match token {
            Token::Constant(Value::Text(text)) => Some(text.as_str()),
            _ => None,
        })
    }
    /// The literal cell behind the word at `pc`.
    pub fn cell(&self, pc: usize) -> Option<Slot> {
        let token = *self.code.get(pc)? as usize;
        self.cells.get(token).copied().flatten().map(Slot::Literal)
    }
    pub fn token(&self, pc: usize) -> Result<&Token> {
        self.index
            .get(*self.code.get(pc).context("YKS word offset")? as usize)
            .with_context(|| format!("invalid index at YKS word {pc}"))
    }
}

/// The native expression evaluator: `* / %` bind tighter than `+ -`, which bind
/// tighter than `< = >`; equal ranks associate to the left. The first operand
/// picks integer or string mode. Division by zero gives zero.
pub(crate) fn calculate(operands: &[Value], operators: &[&str]) -> Result<Option<Value>> {
    ensure!(
        operands.len() == operators.len() + 1,
        "invalid YKS expression"
    );
    if matches!(operands[0], Value::Text(_)) {
        // Strings only join; the first `=` compares both joined sides.
        let mut sides = [String::new(), String::new()];
        let mut side = 0;
        for (i, value) in operands.iter().enumerate() {
            if i > 0 && operators[i - 1] == "=" {
                side = 1;
            }
            sides[side].push_str(&value.string());
        }
        ensure!(sides[0].len() + sides[1].len() <= 65536, "YKS string limit");
        let [left, right] = sides;
        return Ok(if side == 1 {
            Some(Value::Num(i32::from(left == right)))
        } else {
            (!left.is_empty()).then_some(Value::Text(left))
        });
    }
    let rank = |op: &str| match op {
        "*" | "/" | "%" => Ok(9),
        "+" | "-" => Ok(8),
        "<" | "=" | ">" => Ok(7),
        _ => bail!("invalid YKS operator {op}"),
    };
    let apply = |values: &mut Vec<i32>, op: &str| {
        let (b, a) = (values.pop().unwrap_or(0), values.pop().unwrap_or(0));
        values.push(match op {
            "*" => a.wrapping_mul(b),
            "/" if b != 0 => a.wrapping_div(b),
            "%" if b != 0 => a.wrapping_rem(b),
            "/" | "%" => 0,
            "+" => a.wrapping_add(b),
            "-" => a.wrapping_sub(b),
            "<" => i32::from(a < b),
            ">" => i32::from(a > b),
            _ => i32::from(a == b),
        });
    };
    let mut values = vec![operands[0].integer()];
    let mut pending: Vec<&str> = vec![];
    for (op, value) in operators.iter().zip(&operands[1..]) {
        while let Some(top) = pending.last()
            && rank(top)? >= rank(op)?
        {
            let top = pending.pop().unwrap();
            apply(&mut values, top);
        }
        pending.push(op);
        values.push(value.integer());
    }
    while let Some(op) = pending.pop() {
        apply(&mut values, op);
    }
    Ok(values.pop().map(Value::Num))
}
