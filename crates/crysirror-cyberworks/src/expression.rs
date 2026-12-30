// SPDX-License-Identifier: MPL-2.0
//! Ordinary plaintext M#139. 459920 substitutes octal address references,
//! 44E8F0 reduces expressions using the title's unusual precedence. Higher
//! levels bind more tightly; comparison binds before logical and arithmetic.
use super::*;

struct Parser<'a> {
    src: &'a str,
    vars: &'a Vars,
}
impl Parser<'_> {
    fn take(&mut self, s: &str) -> bool {
        self.src = self.src.trim_start();
        if let Some(tail) = self.src.strip_prefix(s) {
            self.src = tail;
            true
        } else {
            false
        }
    }
    fn operand(&mut self, depth: u8) -> Result<i32> {
        ensure!(depth < 64, "expression nesting limit");
        if self.take("(") {
            let n = self.expression(1, depth + 1)?;
            ensure!(self.take(")"), "missing closing parenthesis");
            return Ok(n);
        }
        if self.take("-") {
            return Ok(self.operand(depth + 1)?.wrapping_neg());
        }
        if self.take("!") {
            return Ok(i32::from(self.operand(depth + 1)? == 0));
        }
        let src = self.src;
        let address =
            src.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '$' | '@' | '#'));
        let digits = if address { &src[1..] } else { src };
        let n = digits.bytes().take_while(u8::is_ascii_digit).count();
        ensure!(n > 0, "expected expression operand");
        self.src = &digits[n..];
        if address {
            let key = i32::from_str_radix(&digits[..n], 8).context("invalid octal address")?;
            Ok(self.vars.value(script::Arg::Address(key)))
        } else {
            Ok(digits[..n].parse()?)
        }
    }
    fn expression(&mut self, min: u8, depth: u8) -> Result<i32> {
        let mut x = self.operand(depth)?;
        const OPS: [(&str, u8); 14] = [
            ("==", 4),
            ("<=", 4),
            (">=", 4),
            ("!=", 4),
            (">", 4),
            ("<", 4),
            ("&&", 3),
            ("||", 3),
            ("*", 2),
            ("/", 2),
            ("%", 2),
            ("~", 2),
            ("+", 1),
            ("-", 1),
        ];
        loop {
            self.src = self.src.trim_start();
            let Some((op, prec)) = OPS
                .iter()
                .copied()
                .find(|(op, p)| *p >= min && self.src.starts_with(*op))
            else {
                break;
            };
            self.src = &self.src[op.len()..];
            let y = self.expression(prec + 1, depth + 1)?;
            x = match op {
                "+" => x.wrapping_add(y),
                "-" => x.wrapping_sub(y),
                "*" => x.wrapping_mul(y),
                "/" => x.checked_div(y).context("invalid expression division")?,
                "%" => x.checked_rem(y).context("invalid expression remainder")?,
                "~" => x ^ y,
                "==" => i32::from(x == y),
                "<=" => i32::from(x <= y),
                ">=" => i32::from(x >= y),
                "!=" => i32::from(x != y),
                ">" => i32::from(x > y),
                "<" => i32::from(x < y),
                "&&" => i32::from(x != 0 && y != 0),
                "||" => i32::from(x != 0 || y != 0),
                _ => unreachable!(),
            }
        }
        Ok(x)
    }
}
fn evaluate(src: &str, vars: &Vars) -> Result<bool> {
    ensure!(src.is_ascii(), "non-ASCII expression");
    let mut p = Parser { src, vars };
    if p.take("exit") {
        ensure!(p.src.trim().is_empty(), "trailing expression text");
        return Ok(false);
    }
    ensure!(p.take("if") && p.take("("), "expected if condition");
    let n = p.expression(1, 0)?;
    ensure!(p.take(")"), "unterminated condition");
    p.take("{");
    ensure!(p.src.trim().is_empty(), "trailing expression text");
    Ok(n != 0)
}
pub(super) fn branch(vars: &Vars, p: &Script, r: &Record, next: usize) -> Result<usize> {
    let [script::Arg::Number(id)] = r.args.as_ref() else {
        bail!("expected expression and marker")
    };
    let src = message::plain_text(r.string.as_deref().context("missing M#139 expression")?)?;
    if evaluate(&src, vars)? {
        Ok(next)
    } else {
        p.after_marker(next, *id, true)
    }
}

#[cfg(test)]
#[test]
fn native_precedence_and_address_substitution() -> Result<()> {
    let mut vars = Vars::default();
    vars.set(8, 7)?;
    for (source, ok) in [
        ("if(A10==7)", true),
        ("if(2+3==0)", true),
        ("if((2+3)==0)", false),
        ("if(1||0&&0)", false),
        ("if(((7~5)*2)==4){", true),
        ("if(!(3>=3))", false),
        ("if((-7%3)==-1)", true),
        ("if((12/3)<=4&&9>2)", true),
        ("if(1!=0&&3<9)", true),
        ("exit", false),
    ] {
        assert_eq!(evaluate(source, &vars)?, ok, "{source}");
    }
    for source in [
        "if(1/0)",
        "if(1%0)",
        "if(1",
        "if(A89)",
        "if(a=2)",
        "if(1) garbage",
    ] {
        assert!(evaluate(source, &vars).is_err(), "{source}");
    }
    Ok(())
}
