// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 46EC10: parse after CP932 decoding, never treat a trail byte as '\'.
use super::*;

// Unicode supplementary private-use scalars aren't representable in CP932.
// Keep the original FFxx index in snapshots; resolve the host image only at draw.
pub(super) const EXTERNAL: u32 = 0xf0000;

pub(super) enum Item<'a> {
    Scalar(char),
    Colour(u32),
    Ruby(&'a str, &'a str),
    Number(u32, bool),
}
#[derive(Clone, Copy)]
pub(super) struct Tokens<'a>(pub(super) &'a str);
impl<'a> Iterator for Tokens<'a> {
    type Item = Item<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        let c = self.0.chars().next()?;
        self.0 = &self.0[c.len_utf8()..];
        if c != '\\' || self.0.is_empty() {
            return Some(Item::Scalar(c));
        }
        let op = self.0.as_bytes()[0];
        if !op.is_ascii() {
            return Some(Item::Scalar(c));
        }
        let tail = &self.0[1..];
        match op {
            b'\\' => {
                self.0 = tail;
                Some(Item::Scalar('\\'))
            }
            b'n' | b'N' | b'r' | b'R' => {
                self.0 = tail;
                Some(Item::Scalar('\n'))
            }
            b'c' | b'C' => {
                // 46ECF4 accumulates all consecutive hex digits in a DWORD.
                let mut col = 0u32;
                let mut used = 0;
                for d in tail.bytes().map_while(|v| (v as char).to_digit(16)) {
                    col = col.wrapping_mul(16).wrapping_add(d);
                    used += 1;
                }
                self.0 = &tail[used..];
                Some(Item::Colour(col))
            }
            b's' | b'S' | b'g' | b'G' | b'F' | b'f' => {
                let mut n = 0u32;
                let mut used = 0;
                for v in tail.bytes().take_while(u8::is_ascii_digit) {
                    n = n.saturating_mul(10).saturating_add(u32::from(v - b'0'));
                    used += 1;
                }
                if matches!(op, b'f' | b'F') {
                    self.0 = &tail[used..];
                    return Some(Item::Number(n, op == b'F'));
                }
                // 46EE53 -> 46DE20. One two-byte glyph for the entire escape.
                if n <= 255 {
                    self.0 = &tail[used..];
                    return Some(Item::Scalar(char::from_u32(EXTERNAL + n).unwrap()));
                }
                Some(Item::Scalar(c))
            }
            b'{' => {
                if let Some((pair, rest)) = tail.split_once('}')
                    && let Some((base, reading)) = pair.split_once('|')
                {
                    self.0 = rest;
                    Some(Item::Ruby(base, reading))
                } else {
                    Some(Item::Scalar(c))
                }
            }
            _ => Some(Item::Scalar(c)),
        }
    }
}

impl Item<'_> {
    fn visible(&self) -> bool {
        !matches!(self, Self::Colour(_) | Self::Scalar('\n'))
    }
}

pub(crate) fn units(text: &str) -> usize {
    Tokens(text).filter(Item::visible).count()
}
pub(crate) fn prefix(text: &str, n: usize) -> &str {
    let mut it = Tokens(text);
    let mut left = n;
    while left > 0 {
        let Some(item) = it.next() else { break };
        left -= usize::from(item.visible());
    }
    &text[..text.len() - it.0.len()]
}

// 46EC7C loads the same 0x6C3FD8 bank as 4010A2. 46E890 formats 'f'
// with ASCII and 'F' with the full-width digits/minus at 4B1BC0.
pub(crate) fn expand_numbers(text: &str, ints: &BTreeMap<u32, i32>) -> Result<String> {
    let mut out = String::new();
    let mut it = Tokens(text);
    let mut start = text.len();
    while let Some(item) = it.next() {
        if let Item::Number(index, wide) = item {
            ensure!(index < 0x08000000, "invalid PJADV inline variable index");
            let n = ints.get(&(0x10000000 | index)).copied().unwrap_or(0);
            for c in n.to_string().chars() {
                out.push(if wide {
                    char::from_u32(c as u32 + 0xfee0).unwrap()
                } else {
                    c
                });
            }
        } else {
            out.push_str(&text[text.len() - start..text.len() - it.0.len()]);
        }
        ensure!(out.len() <= 65536, "PJADV inline expansion overflow");
        start = it.0.len();
    }
    Ok(out)
}
