// SPDX-License-Identifier: MPL-2.0
//! Scripts taken apart into lines, and lines into commands.
use crate::value::{decode, lead};
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, ops::Range, sync::Arc};

#[derive(Debug)]
pub(crate) struct Command {
    pub name: String,
    /// Arguments as they are written.
    pub args: Vec<Vec<u8>>,
}

#[derive(Debug)]
pub(crate) enum Line {
    Empty,
    Label,
    Text(Vec<u8>),
    Commands(Vec<Command>),
}

#[derive(Debug, Default)]
pub(crate) struct Script {
    pub lines: Vec<Line>,
}

/// Steps over one character or a whole quoted string.
fn step(text: &[u8], at: usize) -> usize {
    let b = text[at];
    if b != b'"' && b != b'\'' {
        return (at + if lead(b) { 2 } else { 1 }).min(text.len());
    }
    let mut end = at + 1;
    while end < text.len() && text[end] != b {
        end += if lead(text[end]) { 2 } else { 1 };
    }
    (end + 1).min(text.len())
}

/// Where a character stands outside of strings.
fn find(text: &[u8], stop: impl Fn(&[u8]) -> bool) -> usize {
    let mut at = 0;
    while at < text.len() && !stop(&text[at..]) {
        at = step(text, at);
    }
    at
}

pub(crate) fn arguments(text: &[u8]) -> Vec<Vec<u8>> {
    let mut rest = text.trim_ascii();
    let mut args = vec![];
    while !rest.is_empty() {
        let end = find(rest, |text| text[0] == b',');
        args.push(rest[..end].trim_ascii().to_vec());
        if end + 1 == rest.len() {
            args.push(vec![]);
        }
        rest = rest.get(end + 1..).unwrap_or(&[]);
    }
    args
}

/// The brackets a text begins with, and what follows them.
fn condition(text: &[u8]) -> Result<Range<usize>> {
    ensure!(text.first() == Some(&b'('), "a condition stands in brackets");
    let (mut at, mut depth) = (0, 0);
    while at < text.len() {
        match text[at] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        at = step(text, at);
        if depth == 0 {
            return Ok(0..at);
        }
    }
    anyhow::bail!("a condition is not closed")
}

fn commands(text: &[u8]) -> Result<Vec<Command>> {
    let end = find(text, |text| text[0] == b';' || text.starts_with(b"//"));
    let mut rest = &text[..end];
    let mut found = vec![];
    while !rest.is_empty() {
        rest = rest.trim_ascii_start();
        let named = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@') || *b >= 0x80;
        let mut size = 0;
        while let Some(b) = rest.get(size).filter(|b| named(b)) {
            size += if lead(*b) { 2 } else { 1 };
        }
        let (name, tail) = rest.split_at(size.min(rest.len()));
        let (name, tail) = (decode(name), tail.trim_ascii_start());
        match name.as_str() {
            "if" | "elseif" => {
                let range = condition(tail).with_context(|| decode(rest))?;
                rest = &tail[range.end..];
                found.push(Command { name, args: vec![tail[range].to_vec()] });
            }
            "else" => {
                rest = tail;
                found.push(Command { name, args: vec![] });
            }
            _ => {
                let end = find(tail, |text| text[0] == b':');
                rest = tail.get(end + 1..).unwrap_or(&[]);
                if !name.is_empty() {
                    found.push(Command { name, args: arguments(&tail[..end]) });
                } else {
                    ensure!(tail[..end].trim_ascii().is_empty(), "{:?} is no command", decode(&tail[..end]));
                }
            }
        }
    }
    Ok(found)
}

impl Script {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut lines = vec![];
        for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            lines.push(match line.first() {
                None => Line::Empty,
                Some(b'*') => Line::Label,
                Some(b) if b.is_ascii_alphabetic() => {
                    Line::Commands(commands(line).with_context(|| format!("line {}: {}", n + 1, decode(line)))?)
                }
                Some(b';') => Line::Empty,
                Some(_) => Line::Text(line.to_vec()),
            });
        }
        Ok(Self { lines })
    }
}

/// All scripts of a game. A label is known in every one of them.
#[derive(Default)]
pub(crate) struct Book {
    pub scripts: Vec<Arc<Script>>,
    labels: HashMap<Vec<u8>, (usize, usize)>,
    /// What a label's place is called, for messages.
    names: Vec<Vec<(usize, Vec<u8>)>>,
}

impl Book {
    pub fn add(&mut self, bytes: &[u8]) -> Result<()> {
        let id = self.scripts.len();
        let script = Script::parse(bytes)?;
        let mut names = vec![];
        for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
            if let Some(name) = line.strip_prefix(b"*") {
                let end = find(name, |text| matches!(text[0], b' ' | b'\t' | b'\r' | b';' | b':'));
                self.labels.entry(name[..end].to_vec()).or_insert((id, n));
                names.push((n, name[..end].to_vec()));
            }
        }
        self.scripts.push(Arc::new(script));
        self.names.push(names);
        Ok(())
    }
    /// Script and line of a label, with or without its star.
    pub fn label(&self, name: &[u8]) -> Option<(usize, usize)> {
        self.labels.get(name.strip_prefix(b"*").unwrap_or(name)).copied()
    }
    /// The label before a line and how far the line is from it.
    pub fn place(&self, script: usize, line: usize) -> (Vec<u8>, usize) {
        let before = self.names[script].iter().rev().find(|(n, _)| *n <= line);
        before.map_or((vec![], line), |(n, name)| (name.clone(), line - n))
    }
}
