// SPDX-License-Identifier: MPL-2.0
//! States of the story. One is a text of lines; a save has the states of the
//! choices before it, then its own. Files begin with the size of that text.
use crate::{
    files::Answer,
    sound::Tune,
    stage::{
        Kept, Stage,
        state::{Fields, bare, hide},
    },
    value::{Place, decode},
    world::World,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    io::{Read, Write},
};

const BETWEEN: &[u8] = b"`\n";
const SETTING: &str = "save/setting.dat";
const ALREADY: &str = "save/already.dat";
const LIMIT: u64 = 16 << 20;

pub(crate) struct Saves {
    /// The state a save would have, once it was made.
    pub current: Option<Vec<u8>>,
    /// States of the choices so far.
    stack: Vec<Vec<u8>>,
    pub comment: Vec<u8>,
    pub locked: [bool; 100],
}
impl Default for Saves {
    fn default() -> Self {
        Self { current: None, stack: vec![], comment: vec![], locked: [false; 100] }
    }
}
impl Saves {
    pub fn count(&self) -> i32 {
        self.stack.len().saturating_sub(1) as i32
    }
}

fn pack(text: &[u8]) -> Result<Vec<u8>> {
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    let mut packer = flate2::write::ZlibEncoder::new(&mut out, flate2::Compression::best());
    packer.write_all(text)?;
    packer.finish()?;
    Ok(out)
}
fn unpack(bytes: &[u8]) -> Result<Vec<u8>> {
    let (size, packed) = bytes.split_first_chunk::<4>().context("a save without a size")?;
    let size = u32::from_le_bytes(*size);
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(packed).take(LIMIT).read_to_end(&mut out)?;
    ensure!(out.len() == size as usize, "a save has {} bytes instead of {size}", out.len());
    Ok(out)
}
fn lines(text: &[u8]) -> impl Iterator<Item = (String, &[u8])> {
    text.split(|b| *b == b'\n').filter_map(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let at = line.iter().position(|b| *b == b'=')?;
        Some((decode(&line[..at]), &line[at + 1..]))
    })
}
fn states(text: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(at) = rest.windows(2).position(|two| two == BETWEEN) {
        out.push(rest[..at].to_vec());
        rest = &rest[at + 2..];
    }
    out.push(rest.to_vec());
    out
}

impl World {
    /// Variables whose names begin in a certain way, for a file.
    fn write_variables(&self, sign: &[u8], out: &mut Vec<u8>, end: &[u8]) {
        out.extend(b"Integer=");
        for (name, value) in self.variables.numbers.iter().filter(|(name, _)| name.starts_with(sign)) {
            out.extend([name, &b"="[..], value.to_string().as_bytes(), b","].concat());
        }
        out.extend(end);
        out.extend(b"String=");
        for (name, value) in self.variables.texts.iter().filter(|(name, _)| name.starts_with(sign)) {
            out.extend([name, &b"='"[..], &hide(value), b"',"].concat());
        }
        out.extend(end);
    }
    fn read_variables(&mut self, key: &str, line: &[u8]) {
        for one in line.split(|b| *b == b',') {
            let Some(at) = one.iter().position(|b| *b == b'=') else { continue };
            let (name, value) = (one[..at].to_vec(), &one[at + 1..]);
            if key == "Integer" {
                self.variables.numbers.insert(name, crate::value::number(value) as i32);
            } else {
                let value = value.strip_prefix(b"'").unwrap_or(value);
                self.variables.texts.insert(name, bare(value.strip_suffix(b"'").unwrap_or(value)));
            }
        }
    }

    // Settings, and what was read.

    fn packed(&self, name: &str) -> Option<Vec<u8>> {
        let bytes = self.store.get(name)?;
        unpack(&bytes).inspect_err(|error| log::warn!("Whale: {name}: {error:#}")).ok()
    }
    pub fn load_settings(&mut self) -> Result<()> {
        if let Some(text) = self.packed(SETTING) {
            self.settings.read(&text);
            for (key, line) in lines(&text) {
                match key.as_str() {
                    "saveProtect" => {
                        let mut own = Fields::new(line);
                        self.saves.locked.iter_mut().for_each(|locked| *locked = own.int() != 0);
                    }
                    "Integer" | "String" => self.read_variables(&key, line),
                    _ => {}
                }
            }
        }
        if let Some(text) = self.packed(ALREADY) {
            for (key, line) in lines(&text) {
                let Some(hash) = key.strip_prefix('S').and_then(|hash| u64::from_str_radix(hash, 16).ok()) else { continue };
                let numbers = line.split(|b| *b == b',').filter(|own| !own.is_empty());
                let numbers: BTreeSet<i32> = numbers.map(|own| crate::value::number(own) as i32).collect();
                self.read.entry(hash).or_default().extend(numbers);
            }
        }
        if self.old {
            // This build tells the time in a variable instead.
            let place = Place { text: false, name: b"s_TotalTime".to_vec() };
            self.variables.set(&place, ((self.settings.played * 1000) as i32).into());
        }
        self.sounds.settle(&self.settings);
        if self.settings.on("FullScreen") {
            self.out.ui.push(serde_json::json!({"op": "set_fullscreen", "enabled": true}));
        }
        Ok(())
    }
    fn write_packed(&mut self, name: &str, text: &[u8]) {
        match pack(text) {
            Ok(bytes) => {
                let time = self.unix_ms();
                self.store.put(name, bytes, time);
            }
            Err(error) => log::error!("Whale: {name}: {error:#}"),
        }
    }
    pub fn save_settings(&mut self) {
        let mut out = self.settings.write(self.played());
        out.extend(b"saveProtect=");
        out.extend(self.saves.locked.iter().flat_map(|own| [b'0' + u8::from(*own), b',']));
        out.extend(b"\r\n");
        self.write_variables(b"s_", &mut out, b"\r\n");
        self.write_packed(SETTING, &out);
    }
    pub fn save_already(&mut self) {
        let mut out = String::new();
        for (hash, own) in &self.read {
            out += &format!("S{hash:016x}=");
            own.iter().for_each(|line| out += &format!("{line},"));
            out += "\r\n";
        }
        self.write_packed(ALREADY, out.as_bytes());
    }

    // The state.

    pub fn make_save(&mut self) {
        if self.saves.current.is_some() {
            return;
        }
        self.commit();
        let mut out = vec![];
        self.stage.write_state(&mut out);
        for n in 1..10 {
            let own = &self.sounds.list[n];
            if own.count == 0 && self.sounds.busy(n as i32) {
                let tail = format!(",{},{},{},{}\n", own.count, own.volume, self.sounds.panned(n), self.sounds.position(n));
                out.extend([format!("Sound{n}=").as_bytes(), &hide(&own.name), tail.as_bytes()].concat());
            }
        }
        let mut put = |text: String| out.extend(text.bytes());
        let shape = &self.message.shape;
        put(format!("Massage={},{},{},{},{},{},{}\n", shape.ends[0], shape.ends[1], shape.indents[0], shape.indents[1],
            self.message.count, self.message.flag, self.saves.count()));
        let numbers = [
            shape.at[0], shape.at[1], shape.shift, shape.grid.size[0], shape.grid.size[1], shape.grid.gap[0],
            shape.grid.gap[1], shape.columns, shape.rows, shape.log.size[0], shape.log.size[1], shape.log.gap[0],
            shape.log.gap[1], shape.log_columns, shape.log_rows, self.stage.visible,
        ];
        put(format!("Window={}\n", numbers.map(|n| n.to_string()).join(",")));
        let (size, style) = self.label;
        let [a, b, c] = style.colors;
        put(format!("Font={size},{},{a:X},{b:X},{c:X}\n", style.bits));
        for (n, page) in self.message.pages.iter().enumerate() {
            let head = format!("Page{n}={},{},{:016x},{},{},", page.lines, page.at.1, page.at.0, page.pushed, page.flag);
            out.extend([head.as_bytes(), &hide(&page.tag), b",", &hide(&page.text), b"\n"].concat());
            for own in &page.sprites {
                out.extend(b"PageImage=");
                own.write(&mut out);
                out.push(b'\n');
            }
        }
        self.write_variables(b"g_", &mut out, b"\n");
        let page = self.message.pages.back().filter(|page| self.talking.is_some() && !page.text.is_empty());
        let (hash, line) = page.map_or_else(|| self.position(), |page| page.at);
        out.extend(format!("File={hash:016x},{line}\n").bytes());
        self.saves.current = Some(out);
    }
    fn commented(&self, mut state: Vec<u8>) -> Vec<u8> {
        state.extend([b"Comment=", &hide(&self.saves.comment)[..], b"\n"].concat());
        state
    }
    /// Keeps the state of a choice. `label` is where the story goes on behind
    /// it.
    pub fn push_save(&mut self, more: i32, label: &[u8]) -> Result<()> {
        self.make_save();
        let mut state = self.saves.current.take().unwrap_or_default();
        if !label.is_empty() {
            let (script, line) = self.flow.book.label(label).with_context(|| format!("no label {}", decode(label)))?;
            state.extend(format!("File2={:016x},{line}\n", self.library.hashes[script]).bytes());
        }
        let state = self.commented(state);
        if more == 0 {
            self.saves.stack.clear();
        }
        self.saves.stack.push(state);
        Ok(())
    }
    pub fn save_name(&self, n: i32, kind: i32) -> String {
        format!("save/save{n:03}.{}", if kind == 0 { "txt" } else { "dat" })
    }
    pub fn save_save(&mut self, n: i32, kind: i32) -> Result<()> {
        self.make_save();
        let state = self.commented(self.saves.current.clone().unwrap_or_default());
        let mut all = self.saves.stack.clone();
        all.push(state);
        let text = all.join(BETWEEN);
        let bytes = if kind == 0 { text } else { pack(&text)? };
        let time = self.unix_ms();
        self.store.put(&self.save_name(n, kind), bytes, time);
        Ok(())
    }
    fn saved_state(&self, n: i32, kind: i32) -> Option<Vec<u8>> {
        let name = self.save_name(n, kind);
        if kind == 0 { self.store.get(&name).map(|bytes| bytes.to_vec()) } else { self.packed(&name) }
    }
    pub fn save_text(&self, n: i32, kind: i32) -> Vec<u8> {
        let Some(text) = self.saved_state(n, kind) else { return vec![] };
        lines(&text).filter(|(key, _)| key == "Comment").last().map_or_else(Vec::new, |(_, own)| bare(own))
    }
    pub fn load_save(&mut self, n: i32, kind: i32) -> Answer {
        let Some(text) = self.saved_state(n, kind) else {
            log::warn!("Whale: there is no save {n}");
            return Ok(());
        };
        let mut all = states(&text);
        let own = all.pop().unwrap_or_default();
        self.restore(&own, false)?;
        self.saves.stack = all;
        Ok(())
    }
    /// Back to the choice before, or to a page of the log.
    pub fn pop_save(&mut self, n: i32) -> Answer {
        if n < 0 {
            let Some(own) = self.saves.stack.pop() else {
                log::warn!("Whale: there was no choice to go back to");
                return Ok(());
            };
            let stack = std::mem::take(&mut self.saves.stack);
            self.restore(&own, false)?;
            self.saves.stack = stack;
            return Ok(());
        }
        let Some((target, pushed)) = self.message.past(n).map(|page| (page.at, page.pushed)) else { return Ok(()) };
        let mut stack = std::mem::take(&mut self.saves.stack);
        stack.truncate(pushed.max(0) as usize + 1);
        let own = stack.last().context("there is no state to go back to")?.clone();
        self.restore(&own, true)?;
        self.saves.stack = stack;
        self.target = Some(target);
        self.modes.jump = 2;
        (self.stage.jump, self.waking, self.sounds.quiet) = (true, false, true);
        Ok(())
    }

    /// Puts everything as a state has it. `behind` goes on after the choice.
    fn restore(&mut self, state: &[u8], behind: bool) -> Result<()> {
        // Nothing is touched before the place is known.
        let place = |wanted: &str| {
            let (_, line) = lines(state).find(|(key, _)| key == wanted)?;
            let (hash, line) = decode(line).split_once(',').map(|(a, b)| (a.to_owned(), b.to_owned()))?;
            Some((u64::from_str_radix(&hash, 16).ok()?, line.parse::<usize>().ok()?))
        };
        let own = if behind { place("File2").or_else(|| place("File")) } else { place("File").or_else(|| place("File2")) };
        let (hash, line) = own.context("a state without a place")?;
        let script = self.script_of(hash)?;
        self.films.close_all();
        // Sprites and sounds of the system are in no state, and stay.
        self.sounds.stop_story();
        self.sounds.quiet = true;
        self.commit();
        let mut stage = Stage::new(self.stage.size, self.stage.scale);
        stage.sprites = std::mem::take(&mut self.stage.sprites);
        stage.sprites.retain(|_, own| own.seen().is_some_and(|props| props.layer & 8 != 0));
        (stage.now, stage.calm) = (self.now, self.stage.calm);
        self.stage = stage;
        self.input.buttons.clear();
        self.input.now = -1;
        self.modes = Default::default();
        self.message.format();
        self.message.pages.clear();
        self.variables.numbers.retain(|name, _| !name.starts_with(b"g_"));
        self.variables.texts.retain(|name, _| !name.starts_with(b"g_"));
        self.saves = Saves { locked: self.saves.locked, ..Saves::default() };
        (self.target, self.talking, self.turn, self.until) = (None, None, None, None);
        for (key, line) in lines(state) {
            if self.stage.read_state(&key, line) {
                continue;
            }
            self.read_line(&key, line)?;
        }
        if self.message.pages.is_empty() {
            self.message.pages.push_back(Default::default());
        }
        // The text at the place is told anew.
        self.message.page().text.clear();
        self.forget_said();
        self.flow.restart((script, line));
        self.screens.leave();
        (self.moved, self.waking) = (true, true);
        Ok(())
    }
    fn read_line(&mut self, key: &str, line: &[u8]) -> Result<()> {
        let mut own = Fields::new(line);
        match key {
            "Integer" | "String" => self.read_variables(key, line),
            "Comment" => self.saves.comment = bare(line),
            "Massage" => {
                let shape = &mut self.message.shape;
                (shape.ends, shape.indents) = (own.ints(), own.ints());
                (self.message.count, self.message.flag) = (own.int().max(1), own.int());
            }
            "Window" => {
                let shape = &mut self.message.shape;
                (shape.at, shape.shift) = (own.ints(), own.int());
                (shape.grid.size, shape.grid.gap) = (own.ints(), own.ints());
                [shape.columns, shape.rows] = own.ints();
                (shape.log.size, shape.log.gap) = (own.ints(), own.ints());
                [shape.log_columns, shape.log_rows] = own.ints();
                self.stage.visible = own.int();
            }
            "Font" => {
                self.label.0 = own.int();
                self.label.1.bits = own.int();
                self.label.1.colors = std::array::from_fn(|_| own.hex());
            }
            "PageImage" => {
                if let Some(kept) = Kept::read(&mut own, &self.stage) {
                    self.message.page().sprites.push(kept);
                }
            }
            _ => {
                if key.strip_prefix("Page").is_some_and(|n| n.parse::<usize>().is_ok()) {
                    let [lines, at] = own.ints();
                    let hash = u64::from_str_radix(&decode(&own.text()), 16).unwrap_or(0);
                    let [pushed, flag] = own.ints();
                    let (tag, text) = (own.text(), own.text());
                    let page = crate::message::Page { text, tag, lines, at: (hash, at), pushed, flag, sprites: vec![] };
                    self.message.pages.push_back(page);
                } else if let Some(n) = key.strip_prefix("Sound").and_then(|n| n.parse().ok()) {
                    let name = own.text();
                    let [count, volume, pan, start] = own.ints();
                    self.sounds.load(n, name)?;
                    self.sounds.play(n, Tune { fade: 1000, delay: 0, volume, pan, count, start })?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_have_their_size_and_fall_into_states() {
        let text = [&b"File=1,2\nComment=a\n"[..], b"File=3,4\nComment=b\n"].join(BETWEEN);
        let bytes = pack(&text).unwrap();
        assert_eq!(bytes[..4], (text.len() as u32).to_le_bytes());
        assert_eq!(unpack(&bytes).unwrap(), text);
        assert_eq!(states(&text).len(), 2);
        assert_eq!(lines(&states(&text)[1]).last().unwrap(), ("Comment".to_owned(), &b"b"[..]));
    }
}
