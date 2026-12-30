// SPDX-License-Identifier: MPL-2.0
//! The message a script shows, its choices, and the log of what was read.
use crate::{
    memory::Memory,
    player::{Answer, Args, Player, unhandled},
};
use anyhow::{Context, Result, ensure};
use std::collections::VecDeque;

/// Which bit of the read flags belongs to a text: 0 the running script's, 1
/// the library's, 2 none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mark {
    pub kind: u8,
    pub index: u16,
}
const NO_MARK: Mark = Mark { kind: 2, index: 0 };

/// Choices of a finished question.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asked {
    pub texts: Vec<Vec<u8>>,
    pub chosen: u8,
    pub mark: Mark,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Entry {
    pub name: Option<Vec<u8>>,
    pub message: Vec<u8>,
    pub mark: Mark,
    pub asked: Option<Asked>,
}

pub(crate) struct Text {
    pub now: Entry,
    pub read: bool,
    /// Messages and choices are shown at all.
    pub enabled: bool,
    pub choosing: bool,
    pub choices: Vec<Vec<u8>>,
    pub capacity: usize,
    pub choice_mark: Mark,
    pub count: u8,
    pub chosen: u8,
    /// The choices came with the message, not one by one.
    recorded: bool,
    /// They belong to a message of the log.
    pub done: bool,
    pub log: VecDeque<Entry>,
    pub limit: usize,
    pub logging: bool,
    pub place: i32,
    pub cursor: usize,
    kept: Option<usize>,
    pub picture: Vec<u8>,
    pub size: i32,
}
impl Default for Text {
    fn default() -> Self {
        Self {
            now: Entry::default(),
            read: false,
            enabled: true,
            choosing: true,
            choices: vec![],
            capacity: 8,
            choice_mark: NO_MARK,
            count: 0,
            chosen: 0,
            recorded: false,
            done: false,
            log: VecDeque::new(),
            limit: 200,
            logging: false,
            place: 0,
            cursor: 0,
            kept: None,
            picture: vec![],
            size: 0,
        }
    }
}

/// What comes next in a message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    /// A character, by its bytes.
    Glyph(Vec<u8>),
    Line,
    /// Waits for a click: 1, before `&`: 2, at the end: 3.
    Wait(u8),
    Page,
    End,
    Picture,
    Size,
    Data,
}

pub(crate) fn wide(b: u8) -> bool {
    matches!(b, 0x81..=0x9F | 0xE0..=0xFC)
}

/// Copies a text of a script and puts in the texts it refers to, up to a
/// byte `stop` takes. Returns the text and where it ended.
fn gather(m: &Memory, mut at: u32, stop: impl Fn(u8) -> bool, message: bool) -> Result<(Vec<u8>, u32)> {
    let mut out = vec![];
    let byte = |at: u32| -> Result<u8> { Ok(m.read(at, 1)?[0]) };
    loop {
        ensure!(out.len() < 1 << 20, "endless Lucifen message");
        let b = byte(at)?;
        if stop(b) {
            return Ok((out, at));
        }
        match b {
            b'%' => {
                let mut text = m.get(at + 2)?;
                if byte(at + 1)? != 0 {
                    text = m.get(text as u32)?;
                }
                out.extend_from_slice(m.raw(text)?);
                at += 6;
            }
            b'<' if message && byte(at + 1)? == b'"' => {
                out.extend_from_slice(b"<\"");
                at += 2;
                loop {
                    let b = byte(at)?;
                    ensure!(b != 0, "open picture name in a Lucifen message");
                    out.push(b);
                    at += 1;
                    if b == b'"' {
                        break;
                    }
                }
            }
            b'[' if message && byte(at + 1)? == 0 => {
                let size = u32::from(byte(at + 6)?) | u32::from(byte(at + 7)?) << 8;
                out.extend_from_slice(m.read(at, size as usize + 8)?);
                at += size + 8;
            }
            b'[' if message => {
                out.extend_from_slice(m.read(at, 2)?);
                at += 2;
            }
            b => {
                out.push(b);
                at += 1;
                if wide(b) {
                    out.push(byte(at)?);
                    at += 1;
                }
            }
        }
    }
}

impl Text {
    /// Reads a message record.
    fn take(&mut self, m: &Memory, at: u32) -> Result<()> {
        let head = m.read(at, 4)?;
        let mark = Mark { kind: head[0], index: u16::from_le_bytes([head[1], head[2]]) };
        let (mut name, mut from) = (None, at + 3);
        if head[3] == b'#' {
            let (text, end) = gather(m, at + 4, |b| b == b'$' || b == 0, false)?;
            name = Some(text);
            from = end + 1;
            while matches!(m.read(from, 1)?[0], b'$' | b'&') {
                from += 1;
            }
        }
        let (message, _) = gather(m, from, |b| b == 0, true)?;
        self.settle();
        self.now = Entry { name, message, mark, asked: None };
        if self.logging && self.limit > 0 {
            if self.log.len() == self.limit {
                self.log.pop_front();
            }
            self.log.push_back(self.now.clone());
            self.place = self.log.len() as i32 - 1;
        }
        (self.cursor, self.done) = (0, true);
        Ok(())
    }
    /// Writes the question that was answered into the log.
    pub fn settle(&mut self) {
        if self.done || self.choices.is_empty() || !self.logging {
            return;
        }
        let asked = Asked { texts: self.choices.clone(), chosen: self.chosen, mark: self.choice_mark };
        if let Some(last) = self.log.back_mut()
            && last.asked.is_none()
        {
            last.asked = Some(asked);
        }
    }
    fn clear_choices(&mut self) {
        self.choices.clear();
        (self.done, self.choice_mark, self.recorded) = (false, NO_MARK, false);
    }
    fn answered(&self) -> bool {
        self.logging && self.log.back().is_some_and(|last| last.asked.is_some())
    }
    pub fn reset(&mut self) {
        self.now = Entry::default();
        self.cursor = 0;
        self.picture.clear();
        self.log.clear();
        self.place = 0;
        self.clear_choices();
    }
    fn take_choices(&mut self, m: &Memory, at: u32) -> Result<i32> {
        if !self.choosing {
            return Ok(1);
        }
        let head: [u8; 5] = m.read(at, 5)?.try_into()?;
        self.count = head[3];
        if self.answered() {
            return Ok(-1);
        }
        self.clear_choices();
        self.choice_mark = Mark { kind: head[0], index: u16::from_le_bytes([head[1], head[2]]) };
        let mut from = at + 5;
        for _ in 0..usize::from(head[3]).min(self.capacity) {
            let size = u32::from(m.read(from, 1)?[0]);
            ensure!(size >= 2, "Lucifen choice record");
            let (text, _) = gather(m, from + 2, |b| b == 0, false)?;
            self.choices.push(text);
            from += size;
        }
        self.recorded = true;
        Ok(0)
    }
    fn choose(&mut self, n: u8) {
        if self.logging
            && let Some(asked) = self.log.back_mut().and_then(|last| last.asked.as_mut())
        {
            asked.chosen = n;
        } else {
            self.chosen = n;
        }
    }
    /// Shows an entry of the log again.
    fn look(&mut self, n: i32) -> bool {
        self.settle();
        self.done = true;
        self.choices.clear();
        let Some(entry) = usize::try_from(n).ok().and_then(|n| self.log.get(n)).cloned() else { return false };
        (self.cursor, self.place) = (0, n);
        self.recorded = entry.asked.is_some();
        if let Some(asked) = &entry.asked {
            self.choices = asked.texts.clone();
            (self.chosen, self.choice_mark) = (asked.chosen, asked.mark);
        } else {
            self.choice_mark = NO_MARK;
        }
        self.now = entry;
        true
    }

    /// One step through the message. `None` when it cannot be read.
    pub fn next(&mut self) -> Option<Item> {
        let text = &self.now.message[self.cursor.min(self.now.message.len())..];
        let at = |n: usize| text.get(n).copied().unwrap_or(0);
        let (item, mut size) = match at(0) {
            0 => (Item::End, 0),
            b'$' if at(1) == b'&' => (Item::Wait(2), 1),
            b'$' if at(1) == 0 => (Item::Wait(3), 1),
            b'$' => (Item::Wait(1), 1),
            b'&' => (Item::Page, 1),
            b'\\' => (Item::Line, 1),
            b'<' if at(1) == b'<' => (Item::Glyph(b"<".to_vec()), 2),
            b'<' if at(1) == b'"' => {
                let end = text[2..].iter().position(|b| *b == b'"')? + 2;
                if end == 2 || at(end + 1) != b'>' {
                    return None;
                }
                self.picture = text[2..end].to_vec();
                (Item::Picture, end + 2)
            }
            b'<' => {
                let end = text.iter().position(|b| *b == b'>')?;
                self.size = std::str::from_utf8(&text[1..end]).ok()?.trim().parse().ok()?;
                (Item::Size, end + 1)
            }
            b'[' if at(1) == 0 => (Item::Data, usize::from(u16::from_le_bytes([at(6), at(7)])) + 8),
            b'[' => (Item::Glyph(vec![at(1)]), 2),
            b'@' if at(1) == b'@' => (Item::Glyph(b"@".to_vec()), 2),
            b'@' => {
                let digits = text[1..].iter().take(6).take_while(|b| b.is_ascii_digit()).count();
                (Item::Glyph(text[..=digits].to_vec()), digits + 1)
            }
            b if wide(b) => (Item::Glyph(vec![b, at(1)]), 2),
            b => (Item::Glyph(vec![b]), 1),
        };
        if matches!(item, Item::Picture | Item::Size | Item::Data) && at(size) == b'\\' {
            size += 1;
        }
        self.cursor += size;
        Some(item)
    }
    /// Goes on to the next page or the end.
    pub fn skip_page(&mut self) -> bool {
        while let Some(item) = self.next() {
            if matches!(item, Item::Page | Item::End) {
                return true;
            }
        }
        false
    }
    /// The message without its marks.
    pub fn plain(&self, lines: bool) -> Vec<u8> {
        let mut at = Self { now: self.now.clone(), ..Self::default() };
        let mut out = vec![];
        while let Some(item) = at.next() {
            match item {
                Item::Glyph(glyph) if glyph[0] == b'@' && glyph.len() > 1 => {}
                Item::Glyph(glyph) => out.extend(glyph),
                Item::Line if lines => out.extend(b"\r\n"),
                Item::Line | Item::Picture | Item::Size | Item::Data => {}
                Item::Wait(_) | Item::Page | Item::End => break,
            }
        }
        out
    }
    /// A line of the name from 1, or all of it with 0.
    pub fn name(&self, line: usize) -> Option<&[u8]> {
        let name = self.now.name.as_deref()?;
        if line == 0 {
            return Some(name);
        }
        let mut lines = vec![];
        let (mut from, mut at) = (0, 0);
        while at < name.len() {
            if name[at] == b'\\' {
                lines.push(&name[from..at]);
                from = at + 1;
            }
            at += if wide(name[at]) { 2 } else { 1 };
        }
        lines.push(&name[from..]);
        lines.get(line - 1).copied().filter(|line| !line.is_empty())
    }

    /// The log as save files hold it. Texts end with a zero byte there.
    pub fn write(&self, out: &mut Vec<u8>) {
        let word = |out: &mut Vec<u8>, n: usize| out.extend((n as u32).to_le_bytes());
        word(out, self.log.len());
        for entry in &self.log {
            match &entry.name {
                Some(name) => {
                    word(out, name.len() + 1);
                    out.extend(name);
                    out.push(0);
                }
                None => word(out, 0),
            }
            word(out, entry.message.len() + 1);
            out.extend(&entry.message);
            out.push(0);
            out.push(entry.mark.kind);
            out.extend(entry.mark.index.to_le_bytes());
            let Some(asked) = &entry.asked else {
                word(out, 0);
                continue;
            };
            let mut block = vec![];
            for text in &asked.texts {
                let text = &text[..text.len().min(252)];
                block.push(text.len() as u8 + 3);
                block.push(0);
                block.extend(text);
                block.push(0);
            }
            word(out, block.len());
            out.extend(block);
            word(out, asked.texts.len());
            out.extend([asked.chosen, asked.mark.kind]);
            out.extend(asked.mark.index.to_le_bytes());
        }
    }
    /// Reads such a log and returns how many bytes it took.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut rest = bytes;
        let mut take = |n: usize| -> Result<&[u8]> {
            let (head, tail) = rest.split_at_checked(n).context("truncated Lucifen message log")?;
            rest = tail;
            Ok(head)
        };
        let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let bare = |b: &[u8]| b[..b.len().saturating_sub(1)].to_vec();
        let mut log = VecDeque::new();
        for _ in 0..word(take(4)?) {
            let size = word(take(4)?);
            let name = take(size)?;
            let name = (size > 0).then(|| bare(name));
            let size = word(take(4)?);
            let message = bare(take(size)?);
            let mark = take(3)?;
            let mark = Mark { kind: mark[0], index: u16::from_le_bytes([mark[1], mark[2]]) };
            let size = word(take(4)?);
            let mut asked = None;
            if size > 0 {
                let block = take(size)?;
                let count = word(take(4)?);
                let end = take(4)?;
                let mut texts = vec![];
                let mut at = 0;
                for _ in 0..count {
                    let size = usize::from(*block.get(at).context("truncated Lucifen choices")?);
                    let text = block.get(at + 2..at + size).context("truncated Lucifen choices")?;
                    texts.push(text.split(|b| *b == 0).next().unwrap_or(&[]).to_vec());
                    at += size;
                }
                let mark = Mark { kind: end[1], index: u16::from_le_bytes([end[2], end[3]]) };
                asked = Some(Asked { texts, chosen: end[0], mark });
            }
            log.push_back(Entry { name, message, mark, asked });
        }
        let used = bytes.len() - rest.len();
        while log.len() > self.limit {
            log.pop_front();
        }
        self.place = log.len() as i32 - 1;
        self.log = log;
        Ok(used)
    }
}

impl Player {
    /// Marks the message as read once a stop in it was reached.
    pub fn mark_read(&mut self) {
        if !self.text.read {
            let mark = self.text.now.mark;
            self.set_flag(mark, 0, true);
        }
    }
    fn look(&mut self, n: i32) -> Answer {
        if self.text.log.is_empty() {
            return Ok(-1);
        }
        let last = self.text.log.len() as i32 - 1;
        if !self.text.look(n.clamp(0, last)) {
            return Ok(1);
        }
        let mark = self.text.now.mark;
        self.text.read = self.flag(mark, 0);
        self.refresh_choice()?;
        Ok(0)
    }
    /// The bit of the choice `n`.
    pub fn choice_mark(&self, n: i32) -> Option<Mark> {
        let mark = self.text.choice_mark;
        let usable = self.text.recorded && mark.kind < 2 && (0..i32::from(self.text.count.max(1))).contains(&n);
        usable.then(|| Mark { index: mark.index.wrapping_add(n as u16), ..mark })
    }

    /// Native functions 0x1CD to 0x1F7.
    pub fn text_call(&mut self, id: u32, a: Args) -> Answer {
        let one = a[0];
        let truth = |v: bool| Ok(i32::from(v));
        match id {
            0x1CD => self.text.logging = one != 0,
            0x1CE => {
                if !self.text.enabled {
                    return Ok(-1);
                }
                self.text.take(&self.machine.memory, one as u32)?;
                let mark = self.text.now.mark;
                self.text.read = self.flag(mark, 0);
            }
            0x1CF => self.text.enabled = one & 255 != 0,
            0x1D1 => {
                let Some(name) = self.text.name(a[1].max(0) as usize).map(<[u8]>::to_vec) else { return Ok(0) };
                if one != 0 {
                    self.machine.memory.set_raw(one, &name)?;
                }
                return Ok(name.len() as i32 + 1);
            }
            0x1D7 => {
                self.set(one, self.text.now.name.is_some().into())?;
                self.set(a[1], self.text.cursor as i32)?;
            }
            0x1D8 => {
                if self.text.picture.is_empty() {
                    return Ok(0);
                }
                let name = self.text.picture.clone();
                self.machine.memory.set_raw(one, &name)?;
                return Ok(1);
            }
            0x1D9 => return Ok(self.text.size),
            0x1DA => return truth(self.text.place > 0),
            0x1DB => return truth(self.text.place < self.text.log.len() as i32 - 1),
            0x1DC => {
                let text = self.text.plain(true);
                if one != 0 {
                    self.machine.memory.set_raw(one, &text)?;
                }
                return Ok(text.len() as i32 + 1);
            }
            0x1DD => return Ok(self.text.log.len() as i32),
            0x1DE => return Ok(self.text.place),
            0x1DF => return if self.text.place > 0 { self.look(self.text.place - 1) } else { Ok(-1) },
            0x1E0 => {
                let next = self.text.place + 1;
                return if next < self.text.log.len() as i32 { self.look(next) } else { Ok(-1) };
            }
            0x1E1 => return self.look(0),
            0x1E2 => return self.look(i32::MAX),
            0x1E3 => return self.look(one),
            0x1E4 => return self.look(self.text.place.saturating_add(one)),
            0x1E5 => {
                if self.text.now.message.is_empty() {
                    return Ok(0);
                }
                self.text.kept = Some(self.text.cursor);
                return Ok(1);
            }
            0x1E6 => {
                let Some(kept) = self.text.kept else { return Ok(0) };
                self.text.cursor = kept;
                return Ok(1);
            }
            0x1E7 => {
                self.unload_choice()?;
                self.text.reset();
            }
            0x1E8 => return truth(self.text.read),
            0x1E9 => self.flags.file = self.text(one)?,
            0x1EA => return self.read_flags(),
            0x1EB => {
                let done = self.text.take_choices(&self.machine.memory, one as u32)?;
                if done <= 0 {
                    self.refresh_choice()?;
                }
                return Ok(done);
            }
            0x1EC => self.text.choosing = one & 255 != 0,
            0x1ED => {
                self.unload_choice()?;
                self.text.clear_choices();
                self.text.capacity = one.clamp(0, 64) as usize;
                return Ok(1);
            }
            0x1EE => {
                self.unload_choice()?;
                (self.text.choice_mark.index, self.text.count) = (0, 0);
            }
            0x1EF => {
                self.unload_choice()?;
                if !self.text.choosing {
                    return Ok(-1);
                }
                if self.text.answered() {
                    return Ok(-2);
                }
                if self.text.done {
                    self.text.clear_choices();
                }
                if self.text.choices.len() >= self.text.capacity {
                    return Ok(2);
                }
                let text = self.machine.memory.raw(one)?.to_vec();
                if text.len() > 252 {
                    return Ok(3);
                }
                self.text.choices.push(text);
            }
            0x1F0 => {
                self.unload_choice()?;
                self.text.clear_choices();
            }
            0x1F1 => return Ok(self.text.choices.len() as i32),
            0x1F4 => {
                let text = usize::try_from(one).ok().and_then(|n| self.text.choices.get(n)).cloned();
                let Some(text) = text else { return Ok(0) };
                return Ok(self.own_text(&text)?);
            }
            0x1F5 => {
                self.text.choose(one as u8);
                if let Some(mark) = self.choice_mark(one & 255) {
                    self.set_flag(mark, 1, true);
                }
                return Ok(1);
            }
            0x1F6 => return Ok(if self.text.recorded { self.text.chosen.into() } else { 255 }),
            0x1F7 => return truth(self.choice_mark(one & 255).is_some_and(|mark| self.flag(mark, 1))),
            _ => return Err(unhandled(id)),
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &[u8]) -> Text {
        Text { now: Entry { message: text.to_vec(), ..Entry::default() }, ..Text::default() }
    }

    #[test]
    fn a_message_is_read_step_by_step() {
        let mut text = message(b"a\x82\xa0\\<4>$b$&[<<<<\"x.elg\">\\c@12$");
        let mut items = vec![];
        loop {
            items.push(text.next().unwrap());
            if items.last() == Some(&Item::End) {
                break;
            }
        }
        let glyph = |b: &[u8]| Item::Glyph(b.to_vec());
        let mut expected = vec![glyph(b"a"), glyph(b"\x82\xa0"), Item::Line, Item::Size, Item::Wait(1), glyph(b"b")];
        expected.extend([Item::Wait(2), Item::Page, glyph(b"<"), glyph(b"<"), Item::Picture, glyph(b"c")]);
        expected.extend([glyph(b"@12"), Item::Wait(3), Item::End]);
        assert_eq!(items, expected);
        assert_eq!(text.size, 4);
        assert_eq!(message(b"a\\b$c").plain(true), b"a\r\nb");
    }

    #[test]
    fn the_log_survives_a_save() {
        let asked = Asked { texts: vec![b"yes".to_vec(), b"no".to_vec()], chosen: 1, mark: Mark { kind: 0, index: 7 } };
        let mut text = Text::default();
        text.log.push_back(Entry { name: Some(b"n".to_vec()), message: b"m$".to_vec(), asked: Some(asked), ..Entry::default() });
        text.log.push_back(Entry { message: b"k".to_vec(), ..Entry::default() });
        let mut bytes = vec![];
        text.write(&mut bytes);
        bytes.push(9);
        let mut other = Text::default();
        assert_eq!(other.restore(&bytes).unwrap(), bytes.len() - 1);
        assert_eq!(other.log, text.log);
    }

    #[test]
    fn names_have_lines() {
        let text = Text { now: Entry { name: Some(b"\x83\x5c\\x".to_vec()), ..Entry::default() }, ..Text::default() };
        assert_eq!(text.name(1), Some(&b"\x83\x5c"[..]));
        assert_eq!(text.name(2), Some(&b"x"[..]));
        assert_eq!(text.name(3), None);
    }
}
