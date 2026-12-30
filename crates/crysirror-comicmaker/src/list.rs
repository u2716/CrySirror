// SPDX-License-Identifier: MPL-2.0
//! The `name=value` lists that saves of the third generation are made of, and
//! the numbers in them.

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct List(pub Vec<(String, String)>);

/// A whole number as the runtime library of the program reads it.
pub(crate) fn number(text: &str) -> Option<i32> {
    let text = text.trim_start();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let hex = ["$", "0x", "0X", "x", "X"].iter().find_map(|mark| digits.strip_prefix(mark));
    let value = match hex {
        Some(hex) if hex.len() <= 8 => i64::from(u32::from_str_radix(hex, 16).ok()? as i32),
        Some(_) => return None,
        None if digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse().ok()?,
        None => return None,
    };
    i32::try_from(if negative { -value } else { value }).ok()
}

impl List {
    pub fn parse<'a>(lines: impl IntoIterator<Item = &'a str>) -> Self {
        let pair = |line: &str| line.split_once('=').map(|(name, value)| (name.to_owned(), value.to_owned()));
        Self(lines.into_iter().filter_map(pair).collect())
    }
    pub fn write(&self) -> String {
        self.0.iter().map(|(name, value)| format!("{name}={value}\r\n")).collect()
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
    pub fn text(&self, name: &str) -> String {
        self.get(name).unwrap_or_default().to_owned()
    }
    pub fn number(&self, name: &str, default: i32) -> i32 {
        self.get(name).and_then(number).unwrap_or(default)
    }
    pub fn on(&self, name: &str, default: bool) -> bool {
        self.number(name, default.into()) != 0
    }
    pub fn set(&mut self, name: &str, value: impl ToString) {
        match self.0.iter_mut().find(|(own, _)| own.eq_ignore_ascii_case(name)) {
            Some((_, own)) => *own = value.to_string(),
            None => self.0.push((name.into(), value.to_string())),
        }
    }
    pub fn flag(&mut self, name: &str, on: bool) {
        self.set(name, i32::from(on));
    }
}

/// Lists that a line with only a border follows.
pub(crate) fn split<'a>(text: &'a str, border: &str) -> Vec<Vec<&'a str>> {
    let mut out = vec![vec![]];
    for line in text.lines() {
        if line == border {
            out.push(vec![]);
        } else if let Some(last) = out.last_mut() {
            last.push(line);
        }
    }
    out.retain(|lines| !lines.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_names_are_read_like_the_program_does() {
        assert_eq!([number(" 12"), number("-$10"), number("0xffffffff"), number("1 "), number("")],
            [Some(12), Some(-16), Some(-1), None, None]);
        let mut own = List::parse(["A.b=1=2", "c="]);
        own.set("a.B", 3);
        own.flag("d", true);
        assert_eq!(own.write(), "A.b=3\r\nc=\r\nd=1\r\n");
        assert_eq!((own.number("c", 7), own.on("D", false)), (7, true));
        assert_eq!(split("a\r\n@X\r\nb\r\nc\r\n@X\r\n", "@X"), [vec!["a"], vec!["b", "c"]]);
    }
}
