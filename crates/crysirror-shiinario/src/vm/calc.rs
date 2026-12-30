// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The calculator behind expression operands. Every value is a double. Plus
//! and minus bind loosest, all other operators share one level and run from
//! left to right, and a comma separates expressions of which the last counts.

use std::collections::HashMap;

use super::{Error, R, Vm, memory};

/// Conversion of a double to int as __ftol does it, kept to 32 bits.
pub fn to_int(v: f64) -> i32 {
    if v.is_finite() { v as i64 as i32 } else { 0 }
}

#[derive(Clone, Copy)]
enum Target {
    None,
    /// Address, and 'f', 'i' or zero for unsigned.
    Memory(i32, u8),
    Register(u8, i32),
}

/// Letter registers: arrays that dim() makes larger.
pub type Registers = HashMap<u8, Vec<f64>>;

struct Calculator<'a> {
    vm: &'a mut Vm,
    c: usize,
    text: &'a str,
    s: &'a [u8],
    at: usize,
    target: Target,
    depth: u32,
}

impl Vm {
    pub fn calculate(&mut self, c: usize, text: &str) -> R<f64> {
        let mut k = Calculator {
            vm: self,
            c,
            text,
            s: text.as_bytes(),
            at: 0,
            target: Target::None,
            depth: 0,
        };
        loop {
            let v = k.sum()?;
            k.skip();
            if k.peek(0) != b',' {
                return Ok(v);
            }
            k.at += 1;
        }
    }
}

const FUNCTIONS: [&str; 30] = [
    "atan2(", "asin(", "acos(", "atan(", "sqrt(", "rand(", "fabs(", "ceil(", "floor(", "peekb(",
    "peekw(", "peek(", "sin(", "cos(", "tan(", "int(", "rnd(", "pow(", "abs(", "log(", "shl(",
    "shr(", "sar(", "RGB(", "min(", "max(", "dim(", "-(", "!(", "~(",
];

fn truth(v: bool) -> f64 {
    f64::from(u8::from(v))
}

impl Calculator<'_> {
    fn fail(&self, what: &str) -> Error {
        self.vm.error(self.c, format!("Calc: {what} at {} in \"{}\"", self.at, self.text))
    }
    fn peek(&self, n: usize) -> u8 {
        self.s.get(self.at + n).copied().unwrap_or(0)
    }
    fn skip(&mut self) {
        while matches!(self.peek(0), b' ' | b'\t') {
            self.at += 1;
        }
    }
    fn expect(&mut self, b: u8) -> R<()> {
        self.skip();
        if self.peek(0) != b {
            return Err(self.fail(&format!("'{}' expected", char::from(b))));
        }
        self.at += 1;
        Ok(())
    }
    fn next_int(&mut self) -> R {
        Ok(to_int(self.primary()?))
    }

    fn sum(&mut self) -> R<f64> {
        self.depth += 1;
        if self.depth > 200 {
            return Err(self.fail("nesting"));
        }
        let mut v = self.term()?;
        loop {
            self.skip();
            let op = self.peek(0);
            if op != b'+' && op != b'-' {
                self.depth -= 1;
                return Ok(v);
            }
            self.at += 1;
            let assign = self.peek(0) == b'=';
            let target = self.target;
            self.at += usize::from(assign);
            let r = self.term()?;
            v = if op == b'+' { v + r } else { v - r };
            if assign {
                v = self.assign(target, v)?;
            }
        }
    }

    fn term(&mut self) -> R<f64> {
        let mut v = self.primary()?;
        loop {
            self.skip();
            let (op, next) = (self.peek(0), self.peek(1));
            let two = match (op, next) {
                (b'!' | b'=' | b'<' | b'>', b'=')
                | (b'<', b'<')
                | (b'>', b'>')
                | (b'&', b'&')
                | (b'|', b'|') => true,
                (b'=' | b'<' | b'>' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b'?', _) => false,
                _ => return Ok(v),
            };
            self.at += 1 + usize::from(two);
            if two {
                v = match (op, next) {
                    (b'!', _) => truth(v != self.primary()?),
                    (b'=', _) => truth(v == self.primary()?),
                    (b'<', b'<') => f64::from(to_int(v) << (self.next_int()? & 31)),
                    (b'>', b'>') => f64::from(to_int(v) >> (self.next_int()? & 31)),
                    (b'<', _) => truth(v <= self.primary()?),
                    (b'>', _) => truth(v >= self.primary()?),
                    (b'&', _) => {
                        let r = self.primary()?;
                        truth(v != 0. && r != 0.)
                    }
                    _ => {
                        let r = self.primary()?;
                        truth(v != 0. || r != 0.)
                    }
                };
                continue;
            }
            v = match op {
                b'=' => {
                    let target = self.target;
                    let r = self.sum()?;
                    self.assign(target, r)?
                }
                b'<' => truth(v < self.primary()?),
                b'>' => truth(v > self.primary()?),
                b'?' => {
                    let yes = self.primary()?;
                    self.expect(b':')?;
                    let no = self.primary()?;
                    if v != 0. { yes } else { no }
                }
                _ => {
                    let assign = self.peek(0) == b'=';
                    let target = self.target;
                    self.at += usize::from(assign);
                    let r = self.primary()?;
                    let result = match op {
                        b'*' => v * r,
                        b'/' if r == 0. => 0.,
                        b'/' => v / r,
                        b'%' => to_int(v).checked_rem(to_int(r)).unwrap_or(0).into(),
                        b'&' => (to_int(v) & to_int(r)).into(),
                        b'|' => (to_int(v) | to_int(r)).into(),
                        _ => (to_int(v) ^ to_int(r)).into(),
                    };
                    if assign { self.assign(target, result)? } else { result }
                }
            };
        }
    }

    fn assign(&mut self, target: Target, v: f64) -> R<f64> {
        match target {
            Target::Memory(at, b'f') => {
                self.vm.mem.set32(at, (v as f32).to_bits() as i32);
                Ok(v)
            }
            Target::Memory(at, suffix) => {
                let n = to_int(v);
                self.vm.mem.set32(at, n);
                Ok(if suffix == b'i' { n.into() } else { f64::from(n as u32) })
            }
            Target::Register(letter, index) => {
                let array = self.vm.system.registers.entry(letter).or_insert_with(|| vec![0.]);
                if let Some(x) = usize::try_from(index).ok().and_then(|n| array.get_mut(n)) {
                    *x = v;
                }
                Ok(v)
            }
            Target::None => Err(self.fail("nothing to assign to")),
        }
    }

    fn primary(&mut self) -> R<f64> {
        self.skip();
        let rest = &self.s[self.at.min(self.s.len())..];
        if let Some(name) = FUNCTIONS.iter().find(|f| rest.starts_with(f.as_bytes())) {
            self.at += name.len();
            return self.function(&name[..name.len() - 1]);
        }
        match self.peek(0) {
            b'~' => {
                self.at += 1;
                Ok((!self.next_int()?).into())
            }
            b'(' => {
                self.at += 1;
                let v = self.sum()?;
                self.expect(b')')?;
                Ok(self.suffixed(v))
            }
            _ => self.variable(),
        }
    }

    fn suffixed(&mut self, v: f64) -> f64 {
        match self.peek(0) {
            b'i' => {
                self.at += 1;
                to_int(v).into()
            }
            b'f' => {
                self.at += 1;
                v
            }
            _ => v,
        }
    }

    fn int(&mut self) -> R {
        Ok(to_int(self.sum()?))
    }
    fn pair(&mut self) -> R<(f64, f64)> {
        let x = self.sum()?;
        self.expect(b',')?;
        Ok((x, self.sum()?))
    }
    fn ints(&mut self) -> R<(i32, i32)> {
        let (x, y) = self.pair()?;
        Ok((to_int(x), to_int(y)))
    }

    fn function(&mut self, name: &str) -> R<f64> {
        let v = match name {
            "sin" => self.sum()?.sin(),
            "asin" => self.sum()?.asin(),
            "cos" => self.sum()?.cos(),
            "acos" => self.sum()?.acos(),
            "tan" => self.sum()?.tan(),
            "atan" => self.sum()?.atan(),
            "atan2" => {
                let (y, x) = self.pair()?;
                y.atan2(x)
            }
            "sqrt" => self.sum()?.sqrt(),
            "int" => self.int()?.into(),
            "rnd" => {
                let n = self.int()?;
                self.vm.rand().checked_rem(n).unwrap_or(0).into()
            }
            "rand" => self.vm.rand().into(),
            "pow" => {
                let (x, y) = self.pair()?;
                x.powf(y)
            }
            "fabs" => self.sum()?.abs(),
            "abs" => self.int()?.wrapping_abs().into(),
            "log" => self.sum()?.ln(),
            "ceil" => self.sum()?.ceil(),
            "floor" => self.sum()?.floor(),
            "shl" => {
                let (x, n) = self.ints()?;
                f64::from((x << (n & 31)) as u32)
            }
            "shr" => {
                let (x, n) = self.ints()?;
                f64::from(x as u32 >> (n & 31))
            }
            "sar" => {
                let (x, n) = self.ints()?;
                f64::from(x >> (n & 31))
            }
            "RGB" => {
                let r = self.int()?;
                self.expect(b',')?;
                let (g, b) = self.ints()?;
                f64::from((r & 0xff) << 16 | (g & 0xff) << 8 | (b & 0xff))
            }
            "min" => {
                let (x, y) = self.pair()?;
                x.min(y)
            }
            "max" => {
                let (x, y) = self.pair()?;
                x.max(y)
            }
            "peekb" => {
                let at = self.int()?;
                self.vm.mem.u8(at).into()
            }
            "peekw" => {
                let at = self.int()?;
                self.vm.mem.u16(at).into()
            }
            "peek" => {
                let at = self.int()?;
                f64::from(self.vm.mem.i32(at) as u32)
            }
            "-" => -self.sum()?,
            "!" => truth(self.sum()? == 0.),
            "~" => (!self.int()?).into(),
            _ => {
                // dim(A[n], B[m], ...)
                loop {
                    self.skip();
                    let letter = self.peek(0);
                    self.at += 1;
                    self.expect(b'[')?;
                    let size = self.int()?.clamp(1, 0x10_0000) as usize;
                    self.expect(b']')?;
                    self.vm.system.registers.insert(letter, vec![0.; size]);
                    self.skip();
                    if self.peek(0) != b',' {
                        break 0.;
                    }
                    self.at += 1;
                }
            }
        };
        self.expect(b')')?;
        Ok(self.suffixed(v))
    }

    fn sign(&mut self, b: u8) -> bool {
        self.skip();
        let found = self.peek(0) == b;
        self.at += usize::from(found);
        found
    }

    fn variable(&mut self) -> R<f64> {
        let not = self.sign(b'!');
        let invert = self.sign(b'~');
        let negate = self.sign(b'-') || {
            self.sign(b'+');
            false
        };
        self.skip();
        self.target = Target::None;
        let mut v = match self.peek(0) {
            letter @ (b'A'..=b'Z' | b'a'..=b'z') => {
                self.at += 1;
                let mut index = 0;
                if self.peek(0) == b'[' {
                    self.at += 1;
                    index = self.int()?;
                    self.expect(b']')?;
                }
                self.target = Target::Register(letter, index);
                let array = self.vm.system.registers.get(&letter);
                usize::try_from(index)
                    .ok()
                    .and_then(|n| array.and_then(|a| a.get(n)))
                    .copied()
                    .unwrap_or(0.)
            }
            b'_' | b'{' => self.storage()?,
            b'0'..=b'9' => self.number(),
            _ => return Err(self.fail("unexpected character")),
        };
        if negate {
            v = -v;
        }
        if invert {
            v = (!to_int(v)).into();
        }
        Ok(if not { truth(v == 0.) } else { v })
    }

    fn storage(&mut self) -> R<f64> {
        let at = if self.peek(0) == b'_' {
            let space = self.peek(1).to_ascii_uppercase();
            let digits = self.s.get(self.at + 2..self.at + 5);
            let n = digits
                .and_then(|d| std::str::from_utf8(d).ok())
                .and_then(|d| d.trim().parse::<i32>().ok())
                .ok_or_else(|| self.fail("bad variable"))?;
            let at = match space {
                b'D' => memory::A + 4 * n,
                b'L' => self.vm.f_address(self.c, n),
                b'M' => memory::G + 4 * n,
                b'S' => memory::B + 4 * n,
                b'Z' => self.vm.stack_address(self.c, self.vm.slots[self.c].sp + n),
                _ => return Err(self.fail("unknown variable space")),
            };
            self.at += 5;
            at
        } else {
            let start = self.at + 1;
            let end = self.s[start..]
                .iter()
                .position(|b| *b == b'}')
                .map(|n| start + n)
                .ok_or_else(|| self.fail("'}' missing"))?;
            self.at = end + 1;
            let name = self.text[start..end].to_owned();
            self.vm.named(self.c, &name)?
        };
        let raw = self.vm.mem.i32(at);
        let suffix = self.peek(0);
        if matches!(suffix, b'f' | b'i' | b'o') {
            self.at += 1;
        }
        self.target = Target::Memory(at, if matches!(suffix, b'f' | b'i') { suffix } else { 0 });
        Ok(match suffix {
            b'f' => f32::from_bits(raw as u32).into(),
            b'i' => raw.into(),
            b'o' => f64::from(raw.wrapping_add(self.vm.slots[self.c].code_base) as u32),
            _ => f64::from(raw as u32),
        })
    }

    fn number(&mut self) -> f64 {
        let mut v = 0.;
        if self.peek(0) == b'0' && self.peek(1) == b'x' {
            self.at += 2;
            while let Some(d) = char::from(self.peek(0)).to_digit(16) {
                v = v * 16. + f64::from(d);
                self.at += 1;
            }
            return v;
        }
        while self.peek(0).is_ascii_digit() {
            v = v * 10. + f64::from(self.peek(0) - b'0');
            self.at += 1;
        }
        if self.peek(0) == b'.' {
            self.at += 1;
            let mut scale = 0.1;
            while self.peek(0).is_ascii_digit() {
                v += f64::from(self.peek(0) - b'0') * scale;
                scale *= 0.1;
                self.at += 1;
            }
        }
        v
    }
}
