// SPDX-License-Identifier: MPL-2.0
//! String commands: parts, kana, and patterns in the way of Perl.
use crate::value::{decode, encode, lead};
use anyhow::{Context, Result, bail, ensure};

/// Sizes of the characters of a CP932 text.
fn steps(text: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let size = if lead(*text.get(at)?) { 2 } else { 1 };
        let one = &text[at..(at + size).min(text.len())];
        at += one.len();
        Some((at - one.len(), one))
    })
}

pub(crate) fn change_case(text: &mut [u8], up: bool) {
    let mut at = 0;
    while at < text.len() {
        if lead(text[at]) {
            at += 1;
        } else if up {
            text[at].make_ascii_uppercase();
        } else {
            text[at].make_ascii_lowercase();
        }
        at += 1;
    }
}

/// Where a sign stands first, or -1.
pub(crate) fn position(text: &[u8], sign: &[u8]) -> i32 {
    let found = steps(text).find(|(at, _)| !sign.is_empty() && text[*at..].starts_with(sign));
    found.map_or(-1, |(at, _)| at as i32)
}
pub(crate) fn count(text: &[u8], sign: &[u8]) -> i32 {
    steps(text).filter(|(at, _)| !sign.is_empty() && text[*at..].starts_with(sign)).count() as i32
}
pub(crate) fn split(text: &[u8], by: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![];
    let mut from = 0;
    for (at, _) in steps(text) {
        if at >= from && !by.is_empty() && text[at..].starts_with(by) {
            out.push(text[from..at].to_vec());
            from = at + by.len();
        }
    }
    out.push(text[from..].to_vec());
    out
}

/// Lines of a file in CP932 or UTF-16.
pub(crate) fn lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    let bytes = match bytes.strip_prefix(b"\xff\xfe") {
        Some(wide) => encode(&encoding_rs::UTF_16LE.decode_without_bom_handling(wide).0),
        None => bytes.to_vec(),
    };
    let text = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let mut out: Vec<_> = text.split(|b| *b == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec()).collect();
    if text.is_empty() {
        out.clear();
    }
    out
}

const NARROW: &str = "ｶﾞｷﾞｸﾞｹﾞｺﾞｻﾞｼﾞｽﾞｾﾞｿﾞﾀﾞﾁﾞﾂﾞﾃﾞﾄﾞﾊﾞﾋﾞﾌﾞﾍﾞﾎﾞｳﾞﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜｦﾝｧｨｩｪｫｬｭｮｯｰ";
const WIDE: &str = "ガギグゲゴザジズゼゾダヂヅデドバビブベボヴパピプペポアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲンァィゥェォャュョッー";

/// The letters of `to` say from what to what: `h`, `k` and `c` make hiragana,
/// katakana and narrow katakana of the others; `H`, `K` and `C` the reverse.
pub(crate) fn kana(text: &[u8], to: &[u8]) -> Vec<u8> {
    let hiragana = |c: char| match c {
        'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    };
    let katakana = |c: char| match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c,
    };
    let widen = |text: &str| {
        let mut out = String::new();
        let mut rest = text.chars().peekable();
        let narrow: Vec<char> = NARROW.chars().collect();
        while let Some(c) = rest.next() {
            let mark = rest.peek().copied().filter(|c| matches!(c, 'ﾞ' | 'ﾟ'));
            let pair = mark.and_then(|mark| narrow[..52].chunks(2).position(|own| own == [c, mark]));
            let single = || narrow[52..].iter().position(|own| *own == c).map(|n| n + 26);
            if pair.is_some() {
                rest.next();
            }
            out.push(pair.or_else(single).and_then(|n| WIDE.chars().nth(n)).unwrap_or(c));
        }
        out
    };
    let thin = |text: &str| -> String {
        let narrow: Vec<char> = NARROW.chars().collect();
        let mut out = String::new();
        for c in text.chars() {
            match WIDE.chars().position(|own| own == c) {
                Some(n @ ..26) => out.extend(&narrow[n * 2..n * 2 + 2]),
                Some(n) => out.push(narrow[26 + n]),
                None => out.push(c),
            }
        }
        out
    };
    let mut text = decode(text);
    let has = |c: u8| to.contains(&c);
    if has(b'C') {
        text = widen(&text).chars().map(hiragana).collect();
    } else if has(b'h') {
        text = text.chars().map(hiragana).collect();
    }
    if has(b'c') {
        text = thin(&text.chars().map(katakana).collect::<String>());
    } else if has(b'k') {
        text = text.chars().map(katakana).collect();
    }
    if has(b'H') {
        text = text.chars().map(katakana).collect();
    } else if has(b'K') {
        text = widen(&text);
    }
    encode(&text)
}

/// `s/this/that/gk`, `m/this/`, `/this/` or `tr/these/those/`.
pub(crate) enum Pattern {
    Find { own: regex::Regex, with: String, all: bool },
    Letters { from: Vec<char>, to: Vec<char>, delete: bool },
}

/// Parts of a pattern between its delimiters. A backslash keeps the next one.
fn parts(text: &str, by: char, count: usize) -> Result<Vec<String>> {
    let mut out = vec![String::new()];
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        let open = out.len() <= count;
        let last = out.last_mut().context("no part")?;
        if c == '\\' {
            let next = rest.next().context("a pattern ends with a backslash")?;
            if next != by {
                last.push(c);
            }
            last.push(next);
        } else if c == by && open {
            out.push(String::new());
        } else {
            last.push(c);
        }
    }
    ensure!(out.len() == count + 1, "a pattern is not closed: {text}");
    Ok(out)
}

fn escapes(text: &str) -> Vec<char> {
    let mut out = vec![];
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        out.push(match (c, c == '\\') {
            (_, true) => match rest.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('f') => '\x0c',
                Some('x') => {
                    let digits: String = rest.by_ref().take(2).collect();
                    u8::from_str_radix(&digits, 16).map_or('x', char::from)
                }
                Some(c) => c,
                None => '\\',
            },
            _ => c,
        });
    }
    out
}

/// Letters of a set with its ranges written out.
fn letters(text: &str) -> Vec<char> {
    let all = escapes(text);
    let mut out = vec![];
    let mut at = 0;
    while at < all.len() {
        if let [low, '-', high, ..] = all[at..] {
            out.extend(low..=high);
            at += 3;
        } else {
            out.push(all[at]);
            at += 1;
        }
    }
    out
}

impl Pattern {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text = decode(bytes);
        let text = text.trim_start();
        let (kind, rest) = if let Some(rest) = text.strip_prefix("tr").or_else(|| text.strip_prefix('y')) {
            ('t', rest)
        } else if let Some(rest) = text.strip_prefix('s') {
            ('s', rest)
        } else {
            ('m', text.strip_prefix('m').unwrap_or(text))
        };
        let by = rest.chars().next().context("an empty pattern")?;
        ensure!(!by.is_alphanumeric(), "{text} is no pattern");
        let rest = &rest[by.len_utf8()..];
        if kind == 't' {
            let [from, to, flags] = &parts(rest, by, 2)?[..] else { bail!("{text} is no pattern") };
            let (from, mut to, delete) = (letters(from), letters(to), flags.contains('d'));
            if to.is_empty() && !delete {
                to.clone_from(&from);
            }
            return Ok(Self::Letters { from, to, delete });
        }
        let found = parts(rest, by, if kind == 's' { 2 } else { 1 })?;
        let flags = found.last().map_or("", |flags| flags);
        let own = regex::RegexBuilder::new(&classes(&found[0]))
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .ignore_whitespace(flags.contains('x'))
            .build()
            .with_context(|| text.to_owned())?;
        let with = if kind == 's' { found[1].clone() } else { String::new() };
        Ok(Self::Find { own, with, all: flags.contains('g') })
    }
    /// What becomes of a text, and how often something was found.
    pub fn replace(&self, bytes: &[u8]) -> (Vec<u8>, usize) {
        let text = decode(bytes);
        match self {
            Self::Letters { from, to, delete } => {
                let mut count = 0;
                let out: String = text
                    .chars()
                    .filter_map(|c| {
                        let Some(n) = from.iter().position(|own| *own == c) else { return Some(c) };
                        count += 1;
                        if *delete { to.get(n).copied() } else { to.get(n).or(to.last()).copied() }
                    })
                    .collect();
                (encode(&out), count)
            }
            Self::Find { own, with, all } => {
                let mut count = 0;
                let limit = if *all { 0 } else { 1 };
                let out = own.replacen(&text, limit, |found: &regex::Captures| {
                    count += 1;
                    fill(with, found)
                });
                (encode(&out), count)
            }
        }
    }
    pub fn find(&self, bytes: &[u8]) -> Option<(usize, Vec<u8>)> {
        let Self::Find { own, .. } = self else { return None };
        let text = decode(bytes);
        let found = own.find(&text)?;
        Some((encode(&text[..found.start()]).len(), encode(found.as_str())))
    }
    pub fn split(&self, bytes: &[u8]) -> Vec<Vec<u8>> {
        match self {
            Self::Find { own, .. } => own.split(&decode(bytes)).map(encode).collect(),
            Self::Letters { .. } => vec![bytes.to_vec()],
        }
    }
}

/// Brackets inside a set are plain in Perl.
fn classes(text: &str) -> String {
    let (mut out, mut inside) = (String::new(), false);
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(rest.next());
                continue;
            }
            '[' if inside => out.push('\\'),
            '[' => inside = true,
            ']' => inside = false,
            '&' | '~' if inside => out.push('\\'),
            _ => {}
        }
        out.push(c);
    }
    out
}

fn fill(with: &str, found: &regex::Captures) -> String {
    let all: Vec<char> = with.chars().collect();
    let (mut out, mut at) = (String::new(), 0);
    while at < all.len() {
        let group = |n: char| n.to_digit(10).and_then(|n| found.get(n as usize)).map_or("", |own| own.as_str());
        match all[at..] {
            ['$' | '\\', n, ..] if n.is_ascii_digit() => {
                out.push_str(group(n));
                at += 2;
            }
            ['$', '&', ..] => {
                out.push_str(group('0'));
                at += 2;
            }
            ['\\', c, ..] => {
                let size = if c == 'x' { 4 } else { 2 };
                let own: String = all[at..(at + size).min(all.len())].iter().collect();
                out.extend(escapes(&own));
                at += size;
            }
            [c, ..] => {
                out.push(c);
                at += 1;
            }
            [] => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replaced(text: &str, pattern: &str) -> String {
        decode(&Pattern::parse(&encode(pattern)).unwrap().replace(&encode(text)).0)
    }

    #[test]
    fn patterns_do_what_scripts_want_of_them() {
        assert_eq!(replaced("07月", "tr/0-9/０-９/kg"), "０７月");
        assert_eq!(replaced("BG a_b, 500", "s|BG ([^@, ]+).*|bg/$1.tlg|"), "bg/a_b.tlg");
        assert_eq!(replaced("【名前】文章", "s/(【(.+)】)?(.+)/$3/kg"), "文章");
        assert_eq!(replaced("a\x0cb", "s/\x0c/\\r\\n/g"), "a\r\nb");
        assert_eq!(replaced("一￥二", "s/￥/\\n/g"), "一\n二");
        assert_eq!(Pattern::parse(&encode("s/^[「【（]//kg")).unwrap().replace(&encode("「あ")).1, 1);
    }

    #[test]
    fn strings_are_cut_between_characters() {
        // The second byte of this character is a backslash.
        let text = encode("表\\裏");
        assert_eq!(position(&text, b"\\"), 2);
        assert_eq!(split(b"a,,b", b","), [&b"a"[..], b"", b"b"]);
        assert_eq!(decode(&kana(&encode("カなｶﾞ"), b"h")), "かなｶﾞ");
        assert_eq!(decode(&kana(&encode("カなｶﾞ"), b"k")), "カナｶﾞ");
        assert_eq!(decode(&kana(&encode("がな"), b"c")), "ｶﾞﾅ");
        assert_eq!(lines(b"a\r\nb\r\n"), [b"a", b"b"]);
    }
}
