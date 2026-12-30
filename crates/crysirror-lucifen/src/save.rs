// SPDX-License-Identifier: MPL-2.0
//! Files the player writes: numbered saves, the variables all saves share,
//! and what has been read. All use the original layouts.
use crate::{
    survey::Generation,
    layers::Pick,
    machine::Filter,
    memory::{decode, encode},
    player::{Answer, Args, Player, unhandled},
    surface::Surface,
    text::{Mark, wide},
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::service::CivilTime;
use crysirror_resource::lzss::{LzssParams, decompress_exact_12_4, lzss_compress_bytewise};

const LOG: &[u8; 4] = b"TLOG";
/// Picture, title and comment of a save, and where its data starts.
const SHOT: [usize; 2] = [100, 75];
/// Where the parts of a save begin after its picture.
struct Layout {
    mark: &'static [u8; 4],
    /// Three numbers of the game, as its calendar.
    date: usize,
    title: usize,
    comment: usize,
    data: usize,
}
impl Layout {
    const fn new(mark: &'static [u8; 4], numbers: usize) -> Self {
        let date = 8 + SHOT[0] * SHOT[1] * 3;
        let title = date + numbers * 4;
        Self { mark, date, title, comment: title + 0x2C, data: title + 0x2C + 0x90 }
    }
    fn of(generation: Generation) -> Self {
        match generation {
            Generation::First => Self::new(b"OT01", 0),
            Generation::Second => Self::new(b"SHEP", 3),
        }
    }
}

/// Bits of what a script has shown, texts first and then choices.
#[derive(Clone, Debug, Default)]
pub(crate) struct Script {
    name: String,
    counts: [u32; 2],
    bits: [Vec<u8>; 2],
}

#[derive(Default)]
pub(crate) struct Flags {
    pub scripts: Vec<Script>,
    pub file: String,
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).context("truncated Lucifen file")?;
        self.0 = tail;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn short(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn word(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }
}

fn word(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u32).to_le_bytes());
}
fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, b| sum.wrapping_add(*b))
}
/// The bytes as they are stored, and their full size or 0 when not packed.
fn pack(bytes: Vec<u8>) -> Result<(Vec<u8>, usize)> {
    let mut packed = vec![];
    lzss_compress_bytewise(&bytes, &LzssParams::default(), &mut packed, || Ok(()))?;
    Ok(if packed.len() + 8 < bytes.len() { (packed, bytes.len()) } else { (bytes, 0) })
}
fn unpack(bytes: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(size <= 64 << 20, "oversized Lucifen save");
    if size == 0 { Ok(bytes.to_vec()) } else { decompress_exact_12_4(bytes, size) }
}
/// As much of a text as fits, without half a character.
fn cut(text: &[u8], room: usize) -> &[u8] {
    let mut at = 0;
    while at < text.len() {
        let next = at + if wide(text[at]) { 2 } else { 1 };
        if next > room || next > text.len() {
            break;
        }
        at = next;
    }
    &text[..at]
}
fn padded(text: &[u8], size: usize) -> Vec<u8> {
    let mut out = cut(text, size - 1).to_vec();
    out.resize(size, 0);
    out
}
fn bare(text: &[u8]) -> &[u8] {
    text.split(|b| *b == 0).next().unwrap_or(text)
}
fn date(time: CivilTime) -> String {
    let day = ["日", "月", "火", "水", "木", "金", "土"][usize::from(time.weekday().unwrap_or(0) % 7)];
    format!("{:04}/{:02}/{:02}({day}) {:02}:{:02}", time.year, time.month, time.day, time.hour, time.minute)
}

impl Flags {
    /// `SOB_INIT.DAT`: the scripts and how many bits each needs.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut from = Reader(bytes);
        let mut scripts = vec![];
        for _ in 0..from.short()? {
            let size = usize::from(from.byte()?);
            let name = decode(bare(from.take(size)?)).to_ascii_uppercase();
            let counts = [from.short()?, from.short()?].map(u32::from);
            let bits = counts.map(|n| vec![0; n.div_ceil(8) as usize]);
            scripts.push(Script { name, counts, bits });
        }
        Ok(Self { scripts, file: String::new() })
    }
    fn place(&self, running: &str, mark: Mark) -> Option<usize> {
        match mark.kind {
            0 => self.scripts.iter().position(|script| script.name == running),
            1 => self.scripts.len().checked_sub(1),
            _ => None,
        }
    }
}

impl Player {
    pub fn flag(&self, mark: Mark, sort: usize) -> bool {
        let script = self.flags.place(self.machine.script(), mark).map(|at| &self.flags.scripts[at]);
        script.is_some_and(|script| {
            let (byte, bit) = (usize::from(mark.index >> 3), mark.index & 7);
            script.bits[sort].get(byte).is_some_and(|byte| byte >> bit & 1 != 0)
        })
    }
    pub fn set_flag(&mut self, mark: Mark, sort: usize, on: bool) {
        let Some(at) = self.flags.place(self.machine.script(), mark) else { return };
        let script = &mut self.flags.scripts[at];
        if u32::from(mark.index) < script.counts[sort]
            && let Some(byte) = script.bits[sort].get_mut(usize::from(mark.index >> 3))
        {
            let bit = 1 << (mark.index & 7);
            if on { *byte |= bit } else { *byte &= !bit }
        }
    }
    fn write_flags(&mut self) -> Answer {
        if self.flags.file.is_empty() {
            return Ok(1);
        }
        let mut data = vec![];
        for script in &self.flags.scripts {
            let name = encode(&script.name);
            data.push(name.len() as u8 + 1);
            data.extend(name.iter());
            data.push(0);
            for (count, bits) in script.counts.iter().zip(&script.bits) {
                word(&mut data, *count as usize);
                word(&mut data, bits.len());
                data.extend(bits);
            }
        }
        let mut out = LOG.to_vec();
        let voices = self.voices()?;
        word(&mut out, voices.list.len());
        for voice in &voices.list {
            out.extend(voice.volume.to_le_bytes());
            out.extend([u8::from(voice.on), u8::from(voice.heard)]);
        }
        let (data, size) = pack(data)?;
        word(&mut out, data.len());
        if !data.is_empty() {
            word(&mut out, size);
            word(&mut out, self.flags.scripts.len());
            out.extend(data);
        }
        self.store.put(&self.flags.file.clone(), out, self.unix_ms());
        Ok(0)
    }
    /// 0 read, 1 there is no such file, 2 it is damaged.
    pub fn read_flags(&mut self) -> Answer {
        self.voices()?;
        let Some(entry) = self.store.get(&self.flags.file).cloned() else { return Ok(1) };
        Ok(match self.take_flags(&entry.bytes) {
            Ok(()) => 0,
            Err(error) => {
                log::warn!("Lucifen: {}: {error:#}", self.flags.file);
                2
            }
        })
    }
    fn take_flags(&mut self, bytes: &[u8]) -> Result<()> {
        let mut from = Reader(bytes);
        ensure!(from.take(4)? == LOG, "no read flags");
        let count = from.word()?;
        let mut voices = vec![];
        for _ in 0..count {
            voices.push((from.word()? as i32, from.byte()? != 0, from.byte()? != 0));
        }
        if let Some(own) = &mut self.voices
            && own.list.len() == count
        {
            for (voice, (volume, on, heard)) in own.list.iter_mut().zip(voices) {
                (voice.volume, voice.on, voice.heard) = (volume, on, heard);
            }
        }
        let size = from.word()?;
        if size == 0 {
            return Ok(());
        }
        let full = from.word()?;
        let count = from.word()?;
        let data = unpack(from.take(size)?, full)?;
        let mut from = Reader(&data);
        for script in &mut self.flags.scripts {
            script.bits.iter_mut().for_each(|bits| bits.fill(0));
        }
        for _ in 0..count {
            let size = usize::from(from.byte()?);
            let name = decode(bare(from.take(size)?)).to_ascii_uppercase();
            let mut own = self.flags.scripts.iter_mut().find(|script| script.name == name);
            for sort in 0..2 {
                let count = from.word()? as u32;
                let size = from.word()?;
                let bits = from.take(size)?;
                if let Some(own) = &mut own
                    && own.counts[sort] == count
                    && own.bits[sort].len() == size
                {
                    own.bits[sort].copy_from_slice(bits);
                }
            }
        }
        Ok(())
    }

    /// Variables of a class: 0 those of one game, 1 those of all.
    fn write_variables(&self, saved: bool, class: u8, out: &mut Vec<u8>) -> Result<()> {
        let m = &self.machine;
        let copy = if saved { m.saved } else { m.live };
        for (index, variable) in m.variables.iter().enumerate() {
            if takes(class, variable.class) && variable.kind <= 1 {
                out.push(variable.kind);
                out.extend_from_slice(m.memory.read(m.contents(copy, index)?, variable.size as usize)?);
            }
        }
        Ok(())
    }
    fn read_variables(&mut self, class: u8, from: &mut Reader<'_>) -> Result<()> {
        // Everything is checked before the first variable changes.
        let mut values = vec![];
        for (index, variable) in self.machine.variables.iter().enumerate() {
            if takes(class, variable.class) && variable.kind <= 1 {
                ensure!(from.byte()? == variable.kind, "saved variable {index}");
                values.push((index, from.take(variable.size as usize)?));
            }
        }
        for (index, value) in values {
            let at = self.machine.contents(self.machine.live, index)?;
            self.machine.memory.write(at, value)?;
        }
        Ok(())
    }
    /// `heads` are the variable and the text that can be read back alone.
    fn write_global(&mut self, name: &str, class: u8, saved: bool, heads: [Vec<u8>; 2]) -> Answer {
        if name.is_empty() {
            return Ok(1);
        }
        let mut data = vec![];
        self.write_variables(saved, class, &mut data)?;
        if data.is_empty() {
            return Ok(2);
        }
        let (data, size) = pack(data)?;
        let mut out = vec![];
        word(&mut out, data.len());
        word(&mut out, size);
        for head in heads {
            word(&mut out, head.len());
            out.extend(head);
        }
        out.extend([class, sum(&data)]);
        out.extend(data);
        self.store.put(name, out, self.unix_ms());
        Ok(0)
    }
    /// The bytes of a variable and of a text that head a file.
    fn heads(&self, plain: i32, text: i32) -> Result<Option<[Vec<u8>; 2]>> {
        let m = &self.machine;
        let mut out = [vec![], vec![]];
        for (own, at) in [plain, text].into_iter().enumerate().filter(|(_, at)| *at != 0) {
            let found = (0..m.variables.len()).find(|n| m.variable(m.live, *n).is_ok_and(|own| own as i32 == at));
            let Some(index) = found.filter(|n| i32::from(m.variables[*n].kind) == own as i32) else { return Ok(None) };
            let from = m.contents(m.live, index)?;
            out[own] = if own == 0 {
                m.memory.read(from, m.variables[index].size as usize)?.to_vec()
            } else {
                [m.memory.raw(from as i32)?, &[0]].concat()
            };
        }
        Ok(Some(out))
    }
    /// Reads only what heads a file of variables: 1 no file, 2 nothing there,
    /// 3 it does not fit.
    fn read_heads(&mut self, name: &str, plain: i32, text: i32) -> Answer {
        let Some(own) = self.heads(plain, text)? else { return Ok(3) };
        let Some(entry) = self.store.get(name).cloned() else { return Ok(1) };
        let mut from = Reader(&entry.bytes);
        from.take(8)?;
        for (n, at) in [plain, text].into_iter().enumerate() {
            let size = from.word()?;
            let bytes = from.take(size)?;
            if at == 0 {
                continue;
            }
            if size == 0 {
                return Ok(2);
            }
            if n == 0 && size > own[0].len() {
                return Ok(3);
            }
            let to = if n == 0 { at } else { self.machine.memory.get(at as u32)? };
            self.machine.memory.write(to as u32, bytes)?;
        }
        Ok(0)
    }
    fn read_global(&mut self, name: &str) -> Answer {
        let Some(entry) = self.store.get(name).cloned() else { return Ok(1) };
        let mut read = || -> Result<()> {
            let mut from = Reader(&entry.bytes);
            let (size, full) = (from.word()?, from.word()?);
            for _ in 0..2 {
                let more = from.word()?;
                from.take(more)?;
            }
            let (class, check) = (from.byte()?, from.byte()?);
            let data = from.take(size)?;
            ensure!(sum(data) == check, "checksum");
            let data = unpack(data, full)?;
            self.read_variables(class, &mut Reader(&data))
        };
        Ok(match read() {
            Ok(()) => 0,
            Err(error) => {
                log::warn!("Lucifen: {name}: {error:#}");
                2
            }
        })
    }

    fn slot_file(group: i32, slot: i32) -> String {
        format!("DATA{group:02}{slot:02}.SAV")
    }
    /// The file of a slot; slot -1 is the newest automatic one.
    fn slot(&mut self, group: i32, slot: i32) -> Option<String> {
        let named = |slot| Self::slot_file(group, slot);
        if slot >= 0 {
            return Some(named(slot)).filter(|name| self.store.get(name).is_some());
        }
        let (counter, first) = match group {
            10 => (155, 0),
            11 => (156, 5),
            _ => return None,
        };
        let mut at = i32::from(*self.settings.byte(counter));
        for _ in first..10 {
            at = if at <= first { 9 } else { at - 1 };
            let name = named(at);
            if self.store.get(&name).is_some() {
                return Some(name);
            }
        }
        None
    }
    /// What a save keeps of the running game.
    fn write_state(&mut self, log: bool) -> Result<Vec<u8>> {
        for index in self.saves.watched.clone() {
            let m = &mut self.machine;
            let (from, to) = (m.contents(m.live, index)?, m.contents(m.saved, index)?);
            let size = m.variables[index].size as usize;
            m.memory.copy(from, to, size)?;
        }
        let log = log && *self.settings.byte(27) != 0;
        let mut out = vec![0];
        self.write_variables(true, 0, &mut out)?;
        out.push(log.into());
        if log {
            self.text.write(&mut out);
            let kept = self.saves.kept.as_deref().unwrap_or(&[]);
            word(&mut out, kept.len());
            out.extend(kept);
        }
        Ok(out)
    }
    fn read_state(&mut self, state: &[u8]) -> Result<()> {
        let mut from = Reader(state);
        let class = from.byte()?;
        ensure!(class == 0, "saved variables of class {class}");
        self.read_variables(class, &mut from)?;
        self.unload_choice()?;
        self.text.reset();
        self.saves.kept = None;
        if from.byte()? != 0 {
            let keep = self.text.logging && *self.settings.byte(27) != 0;
            let used = self.text.restore(from.0)?;
            from.take(used)?;
            if !keep {
                self.text.log.clear();
            }
            let size = from.word()?;
            if size > 0 {
                self.saves.kept = Some(from.take(size)?.to_vec());
            }
        }
        Ok(())
    }
    fn save(&mut self, group: i32, slot: i32) -> Answer {
        let shot = self.shot()?;
        let title = if self.saves.title == 0 { vec![] } else { self.machine.memory.raw(self.saves.title)?.to_vec() };
        let mut comment = vec![];
        if self.saves.comment != 0
            && self.machine.memory.get(self.saves.comment as u32)? != 0
            && *self.settings.byte(157) != 0
            && self.text.enabled
        {
            let message = self.text.plain(false);
            if !message.is_empty() {
                if let Some(name) = self.text.name(1) {
                    comment.extend(encode("【").iter());
                    comment.extend(name);
                    comment.extend(encode("】").iter());
                    comment.push(b'\n');
                }
                comment.extend(message);
            }
        }
        let mut slot = slot;
        if slot < 0 {
            let (counter, first) = match group {
                10 => (155, 0),
                11 => (156, 5),
                _ => return Ok(1),
            };
            let counter = self.settings.byte(counter);
            slot = i32::from(*counter);
            *counter = if slot >= 9 { first } else { slot as u8 + 1 };
        }
        let (data, size) = pack(self.write_state(true)?)?;
        let layout = Layout::of(self.config.generation);
        let mut out = layout.mark.to_vec();
        word(&mut out, 0);
        out.extend(shot);
        for n in 0..(layout.title - layout.date) / 4 {
            let from = self.saves.facts[2];
            let value = if from == 0 { 0 } else { self.machine.memory.get(from as u32 + n as u32 * 4)? };
            out.extend(value.to_le_bytes());
        }
        out.extend(padded(&title, 0x2C));
        out.extend(padded(cut(&comment, 139), 0x90));
        word(&mut out, data.len());
        word(&mut out, size);
        out.push(sum(&data));
        out.extend(data);
        self.store.put(&Self::slot_file(group, slot), out, self.unix_ms());
        match group {
            10 => *self.settings.byte(159) = slot as u8,
            11 if slot >= 5 => *self.settings.byte(160) = slot as u8,
            _ => {}
        }
        *self.settings.byte(158) = 1;
        self.save_settings();
        Ok(0)
    }
    /// The small picture of a save: a file made for it, or the screen.
    fn shot(&mut self) -> Answer<Vec<u8>> {
        let [w, h] = SHOT;
        let blank = || Surface::new(w as i32, h as i32, 32).context("save picture");
        let mut picture = None;
        let dark = self.saves.facts[1];
        if dark != 0 && self.machine.memory.get(dark as u32)? != 0 {
            picture = Some(blank()?);
        }
        if self.saves.picture != 0 {
            let name = self.text(self.saves.picture)?;
            let name = name.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
            let name = format!("SYS\\_{name}");
            if name.len() > 5 && self.files.exists(&name)? {
                picture = self.files.picture(&name, 32)?.map(|found| Surface::clone(&found));
            }
        }
        let picture = match picture {
            Some(picture) => picture,
            None => match self.stage.screens.get(&self.saves.screen) {
                None => blank()?,
                Some(screen) => {
                    let mut whole = screen.canvas.clone();
                    self.stage.compose(self.saves.screen, &mut whole, Pick::All, true);
                    whole
                }
            },
        };
        let mut out = Vec::with_capacity(w * h * 3);
        let (pw, ph) = (picture.width as usize, picture.height as usize);
        for y in 0..h {
            for x in 0..w {
                // The mean of the pixels a small one stands for.
                let (left, top) = (x * pw / w, y * ph / h);
                let (right, bottom) = (((x + 1) * pw / w).max(left + 1), ((y + 1) * ph / h).max(top + 1));
                let mut sums = [0u32; 3];
                for y in top..bottom {
                    for x in left..right {
                        let colour = picture.sample(x as i32, y as i32).colour;
                        (0..3).for_each(|n| sums[n] += u32::from(colour[n]));
                    }
                }
                let count = ((right - left) * (bottom - top)) as u32;
                out.extend([2, 1, 0].map(|n: usize| (sums[n] / count) as u8));
            }
        }
        Ok(out)
    }
    fn load(&mut self, group: i32, slot: i32) -> Answer {
        let Some(name) = self.slot(group, slot) else { return Ok(-1) };
        let Some(entry) = self.store.get(&name).cloned() else { return Ok(1) };
        let layout = Layout::of(self.config.generation);
        let mut read = || -> Result<()> {
            let mut from = Reader(&entry.bytes);
            if from.take(4)? != layout.mark || from.word()? != 0 {
                bail!("not a save");
            }
            from.take(layout.data - 8)?;
            let (size, full, check) = (from.word()?, from.word()?, from.byte()?);
            let data = from.take(size)?;
            ensure!(sum(data) == check, "checksum");
            self.read_state(&unpack(data, full)?)
        };
        Ok(match read() {
            Ok(()) => 0,
            Err(error) => {
                log::warn!("Lucifen: {name}: {error:#}");
                3
            }
        })
    }
    /// When a save was written, as the original shows it.
    fn saved_at(&self, ms: i64) -> Answer<String> {
        let now = self.civil()?;
        Ok(CivilTime::from_unix_ms(self.client, ms, now.utc_offset_seconds).map_or_else(String::new, date))
    }

    /// Native functions 0x1E to 0x36.
    pub fn save_call(&mut self, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        let layout = Layout::of(self.config.generation);
        match id {
            // One variable of the saved copy.
            0x1E => {
                let found = (0..self.machine.variables.len())
                    .find(|index| self.machine.variable(self.machine.live, *index).is_ok_and(|at| at as i32 == one));
                let Some(index) = found else { return Ok(0) };
                let m = &mut self.machine;
                let (live, saved) = (m.contents(m.live, index)?, m.contents(m.saved, index)?);
                let size = m.variables[index].size as usize;
                m.memory.copy(live, saved, size)?;
                Ok(1)
            }
            0x1F => {
                let name = self.text(one)?;
                let Some(heads) = self.heads(two, a[2])? else { return Ok(4) };
                self.write_global(&name, 0, a[3] & 255 != 0, heads)
            }
            0x20 => {
                let name = if one == 0 { self.system.global_file.clone() } else { self.text(one)? };
                self.read_heads(&name, two, a[2])
            }
            0x21 => {
                let name = if one == 0 { self.system.global_file.clone() } else { self.text(one)? };
                self.read_global(&name)
            }
            0x23 => {
                let name = self.system.global_file.clone();
                let done = self.write_global(&name, 1, false, Default::default())?;
                if done == 0 && !self.flags.file.is_empty() {
                    return self.write_flags();
                }
                Ok(done)
            }
            0x24 => {
                let name = self.system.global_file.clone();
                self.read_global(&name)
            }
            0x25 | 0x36 => Ok(0),
            0x27 => {
                if one == 0 {
                    return Ok(0);
                }
                (self.saves.title, self.saves.comment) = (two, a[2]);
                self.saves.watched.clear();
                Ok(1)
            }
            0x28 => {
                let found = (0..self.machine.variables.len())
                    .find(|index| self.machine.variable(self.machine.live, *index).is_ok_and(|at| at as i32 == one));
                if let Some(index) = found
                    && !self.saves.watched.contains(&index)
                {
                    self.saves.watched.push(index);
                }
                Ok(found.is_some().into())
            }
            0x29 => {
                (self.saves.screen, self.saves.picture) = (one, two);
                Ok(1)
            }
            0x2A => self.save(one, two),
            0x2B => self.load(one, two),
            // `[text, group, slot, line break]`: title and time in one text.
            0x2C => {
                if one == 0 {
                    return Ok(1);
                }
                let Some(name) = self.slot(two, a[2]) else { return Ok(-1) };
                let Some(entry) = self.store.get(&name).cloned() else { return Ok(2) };
                let title = decode(bare(entry.bytes.get(layout.title..layout.comment).unwrap_or(&[]))).into_owned();
                let between = match a[3] & 255 {
                    0 => " ",
                    1 => "\n",
                    _ => "",
                };
                let time = self.saved_at(entry.modified_ms)?;
                self.machine.memory.set_text(one, &format!("『{title}』{between}【記録日時 {time}】"))?;
                Ok(0)
            }
            // `[group, slot, bitmap, title, comment, time, wrap, numbers]`
            0x2D => {
                let Some(name) = self.slot(one, two) else { return Ok(-1) };
                let Some(entry) = self.store.get(&name).cloned() else { return Ok(2) };
                if entry.bytes.len() < layout.data {
                    return Ok(2);
                }
                let time = if a[5] != 0 { self.saved_at(entry.modified_ms)? } else { String::new() };
                if a[2] != 0 {
                    let target = self.widget_surface(a[2]);
                    let Some(to) = self.stage.bitmap(target) else { return Ok(1) };
                    for (n, pixel) in (0..).zip(entry.bytes[8..layout.date].chunks_exact(3)) {
                        let at = [n % SHOT[0] as i32, n / SHOT[0] as i32];
                        to.put(at[0], at[1], [pixel[2], pixel[1], pixel[0], 255]);
                    }
                    to.version += 1;
                }
                if a[3] != 0 {
                    self.machine.memory.set_raw(a[3], bare(&entry.bytes[layout.title..layout.comment]))?;
                }
                if a[4] != 0 {
                    let text = bare(&entry.bytes[layout.comment..layout.data]);
                    let text = if a[6] & 255 != 0 { wrap(text) } else { text.to_vec() };
                    self.machine.memory.set_raw(a[4], &text)?;
                }
                if a[5] != 0 {
                    self.machine.memory.set_text(a[5], &time)?;
                }
                if a[7] != 0 && layout.date < layout.title {
                    for (n, own) in (0..).zip(entry.bytes[layout.date..layout.title].chunks_exact(4)) {
                        self.set(a[7] + n * 4, i32::from_le_bytes([own[0], own[1], own[2], own[3]]))?;
                    }
                }
                Ok(0)
            }
            0x2E => {
                let Some(name) = self.slot(one, two) else { return Ok(-1) };
                let Some(entry) = self.store.get(&name).cloned() else { return Ok(1) };
                let mut bytes = entry.bytes.to_vec();
                if a[2] != 0 && bytes.len() >= layout.data {
                    let text = cut(self.machine.memory.raw(a[2])?, 139).to_vec();
                    bytes[layout.comment..layout.data].copy_from_slice(&padded(&text, 0x90));
                    self.store.put(&name, bytes, self.unix_ms());
                }
                Ok(0)
            }
            0x2F => {
                let Some(name) = self.slot(one, two) else { return Ok(1) };
                let Some(entry) = self.store.get(&name).cloned() else { return Ok(3) };
                // A copy keeps the time of the save.
                self.store.put(&Self::slot_file(a[2], a[3]), entry.bytes.to_vec(), entry.modified_ms);
                Ok(0)
            }
            0x30 => {
                let Some(name) = self.slot(one, two) else { return Ok(1) };
                Ok(if self.store.remove(&name) { 0 } else { 2 })
            }
            // Keeps the state of the game aside, goes back to it, forgets it.
            0x31 => {
                self.saves.kept = None;
                let log = *self.settings.byte(153) == 0;
                self.saves.kept = Some(self.write_state(log)?);
                Ok(0)
            }
            0x32 => {
                let Some(kept) = self.saves.kept.take() else { return Ok(1) };
                self.read_state(&kept)?;
                Ok(0)
            }
            0x33 => Ok(self.saves.kept.is_some().into()),
            0x34 => {
                self.saves.kept = None;
                Ok(0)
            }
            _ => Err(unhandled(id)),
        }
    }
}

/// What the scripts told about the running game.
#[derive(Default)]
pub(crate) struct Saves {
    /// Addresses of what a script tells about its state: whether to draw the
    /// picture anew, whether to leave it black, and three numbers to keep.
    pub facts: [i32; 3],
    title: i32,
    comment: i32,
    /// Variables that saves take as they are now.
    watched: Vec<usize>,
    screen: i32,
    picture: i32,
    kept: Option<Vec<u8>>,
}

fn takes(class: u8, variable: u8) -> bool {
    Filter { class: if class < 2 { i32::from(class) + 2 } else { 0 }, kind: 0 }
        .takes(&crate::sob::Variable { kind: 0, class: variable, offset: 0, size: 0 })
}

/// Four lines of 34 columns.
fn wrap(text: &[u8]) -> Vec<u8> {
    let (mut out, mut column, mut line, mut at) = (vec![], 0, 0, 0);
    while at < text.len() {
        let size = if wide(text[at]) { 2 } else { 1 };
        let end = text[at] == b'\n';
        if !end {
            column += size;
        }
        if end || column > 34 {
            line += 1;
            if line >= 4 {
                break;
            }
            out.push(b'\n');
            column = 0;
            if end {
                at += 1;
            }
            continue;
        }
        out.extend(&text[at..(at + size).min(text.len())]);
        at += size;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_flags_are_read() {
        let flags = Flags::parse(b"\x02\0\x05MAIN\0\x09\0\0\0\x04lib\0\x01\0\x02\0").unwrap();
        assert_eq!(flags.scripts.len(), 2);
        assert_eq!(flags.scripts[0].bits[0].len(), 2);
        assert_eq!(flags.place("MAIN", Mark { kind: 0, index: 0 }), Some(0));
        assert_eq!(flags.place("MAIN", Mark { kind: 1, index: 0 }), Some(1));
        assert_eq!(flags.place("MAIN", Mark { kind: 2, index: 0 }), None);
    }

    #[test]
    fn packed_data_comes_back() {
        let bytes: Vec<u8> = (0..4000u32).map(|n| (n / 90) as u8).collect();
        let (packed, size) = pack(bytes.clone()).unwrap();
        assert!(packed.len() < 1000 && size == 4000);
        assert_eq!(unpack(&packed, size).unwrap(), bytes);
        assert_eq!(pack(vec![1, 2, 3]).unwrap(), (vec![1, 2, 3], 0));
    }

    #[test]
    fn comments_wrap() {
        let text = [b'a'; 40];
        assert_eq!(wrap(&text), [&[b'a'; 34][..], b"\n", &[b'a'; 6]].concat());
        assert_eq!(cut(b"a\x82\xa0", 2), b"a");
    }
}
