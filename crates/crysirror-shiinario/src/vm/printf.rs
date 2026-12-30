// SPDX-License-Identifier: MPL-2.0 AND MIT
//! wsprintfA and wvsprintfA of user32: integers and strings, 1024 bytes.

use super::memory::Memory;
use super::{FAIL, NEXT, Table};

const LIMIT: usize = 1024;

pub fn format(mem: &Memory, format: i32, mut arg: impl FnMut() -> i32) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut p = format;
    let peek = |p: i32| mem.u8(p);
    while out.len() < LIMIT {
        let b = peek(p);
        p += 1;
        if b == 0 {
            break;
        }
        if b != b'%' {
            out.push(b);
            continue;
        }
        let (mut left, mut zero, mut alternate) = (false, false, false);
        loop {
            match peek(p) {
                b'-' => left = true,
                b'0' => zero = true,
                b'#' => alternate = true,
                _ => break,
            }
            p += 1;
        }
        let number = |p: &mut i32| {
            let mut n = 0usize;
            while peek(*p).is_ascii_digit() {
                n = (n * 10 + usize::from(peek(*p) - b'0')).min(LIMIT);
                *p += 1;
            }
            n
        };
        let width = number(&mut p);
        let mut precision = None;
        if mem.u8(p) == b'.' {
            p += 1;
            precision = Some(number(&mut p));
        }
        let mut small = false;
        match mem.u8(p) {
            b'l' | b'L' => p += 1,
            b'h' | b'H' => {
                small = true;
                p += 1;
            }
            _ => {}
        }
        let kind = mem.u8(p);
        p += 1;
        let digits = |s: String| {
            let pad = precision.unwrap_or(0).saturating_sub(s.len());
            ("0".repeat(pad) + &s).into_bytes()
        };
        let mut prefix = "";
        let body = match kind {
            b'd' | b'i' => {
                let mut v = arg();
                if small {
                    v = (v as i16).into();
                }
                if v < 0 {
                    prefix = "-";
                }
                digits(v.unsigned_abs().to_string())
            }
            b'u' | b'x' | b'X' => {
                let mut v = arg() as u32;
                if small {
                    v &= 0xffff;
                }
                if alternate && v != 0 && kind != b'u' {
                    prefix = if kind == b'x' { "0x" } else { "0X" };
                }
                digits(match kind {
                    b'u' => v.to_string(),
                    b'x' => format!("{v:x}"),
                    _ => format!("{v:X}"),
                })
            }
            b'c' | b'C' => vec![arg() as u8],
            b's' | b'S' => {
                let at = arg();
                let mut text = if at == 0 { b"(null)".to_vec() } else { mem.cstr(at) };
                if at != 0 {
                    text.truncate(precision.unwrap_or(LIMIT));
                }
                text
            }
            0 => {
                p -= 1;
                Vec::new()
            }
            // An unknown type is copied.
            other => vec![other],
        };
        let pad = width.saturating_sub(body.len() + prefix.len());
        if !left && !zero {
            out.extend(std::iter::repeat_n(b' ', pad));
        }
        out.extend(prefix.as_bytes());
        if !left && zero {
            out.extend(std::iter::repeat_n(b'0', pad));
        }
        out.extend(body);
        if left {
            out.extend(std::iter::repeat_n(b' ', pad));
        }
    }
    out.truncate(LIMIT);
    out
}

pub fn register(t: &mut Table) {
    t.on(0x02db, |vm, c, i| {
        if i.args.len() < 2 {
            return Ok(FAIL);
        }
        let mut v = Vec::new();
        for k in 0..i.args.len() {
            v.push(vm.v(c, i, k)?);
        }
        let mut rest = v[2..].iter().copied();
        let out = format(&vm.mem, v[1], || rest.next().unwrap_or(0));
        vm.mem.write_cstr(v[0], &out);
        Ok(NEXT)
    });
    t.on(0x02da, |vm, c, i| {
        let [to, text, mut list] = vm.vs(c, i)?;
        let out = format(&vm.mem, text, || {
            let v = vm.mem.i32(list);
            list = list.wrapping_add(4);
            v
        });
        vm.mem.write_cstr(to, &out);
        Ok(NEXT)
    });
}
