// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Sound effects in a table of buffers, and streamed music. Both are voices
//! of the host. Volumes of effects are hundredths of a decibel, those of
//! streams 0 to 100.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{FAIL, Instruction, NEXT, R, Table, Vm};
use crate::audio;

/// Number of a voice. Never zero.
pub type Voice = i32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Playback {
    pub looping: bool,
    pub start_ms: u32,
    /// Where a loop begins again.
    pub loop_ms: u32,
}

pub trait Output {
    /// A voice for a RIFF WAVE or Ogg Vorbis file.
    fn open(&mut self, file: Arc<[u8]>, music: bool) -> Voice;
    fn close(&mut self, voice: Voice);
    /// Play from the start.
    fn play(&mut self, voice: Voice, how: Playback);
    fn stop(&mut self, voice: Voice);
    fn pause(&mut self, voice: Voice, on: bool);
    /// Hundredths of a decibel, from -10000 to 0.
    fn volume(&mut self, voice: Voice, volume: i32);
    /// Hundredths of a decibel, from -10000 (left) to 10000 (right).
    fn pan(&mut self, voice: Voice, pan: i32);
    /// Speed against the rate of the file.
    fn speed(&mut self, voice: Voice, speed: f32);
    fn playing(&self, voice: Voice) -> bool;
    /// Everything stands still while the game does.
    fn pause_all(&mut self, on: bool);
}

const SLOTS: usize = 0x101;
/// Handles that scripts see. A value above 0xffff names a buffer directly.
const BUFFER: i32 = 0x1_0000;
const STREAM: i32 = 0x2_0000;

pub struct State {
    /// Voice of each buffer handle, and the handles in the table.
    buffers: BTreeMap<i32, (Voice, bool)>,
    /// Sample rates of the files behind the voices.
    rates: BTreeMap<Voice, i32>,
    table: [i32; SLOTS],
    next: i32,
    streams: BTreeMap<i32, Stream>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            buffers: BTreeMap::new(),
            rates: BTreeMap::new(),
            table: [0; SLOTS],
            next: 0,
            streams: BTreeMap::new(),
        }
    }
}

struct Stream {
    voice: Voice,
    /// 1 playing, 4 paused.
    status: i32,
    volume: i32,
    compressed: bool,
    start_ms: i32,
    loop_ms: i32,
    rate: i32,
    length_ms: i32,
    fade: Option<Fade>,
}

#[derive(Clone, Copy)]
struct Fade {
    step_ms: u32,
    delta: i32,
    target: i32,
    stop: bool,
    due: u32,
}

/// Volume of the streams' table: 1000 * log2(i / 100).
pub fn decibels(volume: i32) -> i32 {
    match volume {
        ..=0 => -10000,
        100.. => 0,
        v => (1000. * (f64::from(v) / 100.).log2()) as i32,
    }
}

/// Length of an Ogg stream in memory, up to the page that ends it.
fn ogg_length(vm: &Vm, address: i32) -> i32 {
    let mut at = address;
    while vm.mem.i32(at) == audio::OGG && at.wrapping_sub(address) < 0x1000_0000 {
        let last = vm.mem.u8(at + 5) & 4 != 0;
        let segments = i32::from(vm.mem.u8(at + 26));
        at += 27 + segments + (0..segments).map(|k| i32::from(vm.mem.u8(at + 27 + k))).sum::<i32>();
        if last {
            break;
        }
    }
    at.wrapping_sub(address)
}

/// Length of a music file in memory by its header, or zero.
fn music_length(vm: &Vm, address: i32) -> i32 {
    match vm.mem.i32(address) {
        audio::RIFF => vm.mem.i32(address + 4).wrapping_add(8),
        audio::OGG => ogg_length(vm, address),
        m if m & 0xff_ffff == audio::OGV => vm.mem.i32(address + 8).wrapping_add(52),
        _ => 0,
    }
}

impl Vm {
    fn buffer(&self, value: i32) -> i32 {
        if value as u32 > 0xffff {
            value
        } else {
            self.sound.table.get(value as usize).copied().unwrap_or(0)
        }
    }
    fn buffer_voice(&self, value: i32) -> Option<Voice> {
        self.sound.buffers.get(&self.buffer(value)).map(|b| b.0)
    }
    fn release_buffer(&mut self, value: i32) {
        let handle = self.buffer(value);
        if let Some((voice, _)) = self.sound.buffers.remove(&handle) {
            self.sound.rates.remove(&voice);
            self.host.sound().close(voice);
        }
        if let Some(slot) = usize::try_from(value).ok().and_then(|n| self.sound.table.get_mut(n)) {
            *slot = 0;
        }
    }
    /// A sound that cannot be decoded leaves its slot silent.
    fn make_buffer(&mut self, n: i32, data: &[u8]) -> R {
        if !(0..SLOTS as i32).contains(&n) {
            return Ok(FAIL);
        }
        self.release_buffer(n);
        match audio::playable(data) {
            Ok(file) => {
                let rate = audio::sample_rate(&file).unwrap_or(44100);
                let voice = self.host.sound().open(file, false);
                self.sound.rates.insert(voice, rate);
                let handle = BUFFER + self.sound.next % 0x1_0000;
                self.sound.next += 1;
                self.sound.buffers.insert(handle, (voice, false));
                self.sound.table[n as usize] = handle;
            }
            Err(e) => self.host.note(&format!("sound {n}: {e}")),
        }
        Ok(NEXT)
    }

    fn stream(&mut self, c: usize, i: &Instruction) -> R<Option<&mut Stream>> {
        let handle = self.v(c, i, 0)?;
        Ok(self.sound.streams.get_mut(&handle))
    }

    /// Steps of the fades that are due.
    pub(crate) fn step_fades(&mut self) {
        let now = self.clock();
        for s in self.sound.streams.values_mut() {
            let mut changed = false;
            while let Some(fade) = &mut s.fade
                && now.wrapping_sub(fade.due) as i32 >= 0
            {
                changed = true;
                fade.due = fade.due.wrapping_add(fade.step_ms);
                s.volume += fade.delta;
                let up = fade.delta > 0;
                if if up { s.volume >= fade.target } else { s.volume <= fade.target } {
                    s.volume = fade.target;
                    if !up && fade.stop {
                        self.host.sound().stop(s.voice);
                        s.status = 0;
                    }
                    s.fade = None;
                }
            }
            if changed {
                self.host.sound().volume(s.voice, decibels(s.volume));
            }
        }
    }
}

pub fn register(t: &mut Table) {
    t.on(0x06a5, |vm, _, _| {
        for n in 0..SLOTS as i32 {
            if vm.buffer(n) != 0 {
                vm.release_buffer(n);
            }
        }
        Ok(NEXT)
    });
    t.on(0x06a6, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let file = vm.text(c, i, 1)?;
        let Some(data) = vm.read_script_file(&file) else { return Ok(FAIL) };
        vm.make_buffer(n, &data)
    });
    // A sound in memory, as long as its container says or as the file that
    // was read last.
    t.on(0x06b1, |vm, c, i| {
        let [n, address] = vm.vs(c, i)?;
        let length = match vm.mem.i32(address) {
            audio::OGG => ogg_length(vm, address),
            _ => vm.global(0x4c_4514),
        };
        let data = vm.mem.vec(address, length.clamp(12, 0x1000_0000) as usize);
        vm.make_buffer(n, &data)
    });
    t.on(0x06a7, |vm, c, i| {
        let [n, flags] = vm.vs(c, i)?;
        let handle = vm.buffer(n);
        if let Some((voice, looping)) = vm.sound.buffers.get_mut(&handle) {
            *looping = flags & 1 != 0;
            let how = Playback { looping: *looping, ..Default::default() };
            vm.host.sound().play(*voice, how);
        }
        Ok(NEXT)
    });
    t.on(0x06a8, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        if let Some(voice) = vm.buffer_voice(n) {
            vm.host.sound().stop(voice);
        }
        Ok(NEXT)
    });
    t.on(0x06a9, |vm, c, i| {
        let [n, volume] = vm.vs(c, i)?;
        if let Some(voice) = vm.buffer_voice(n) {
            vm.host.sound().volume(voice, volume.clamp(-10000, 0));
        }
        Ok(NEXT)
    });
    t.on(0x06aa, |vm, c, i| {
        let [n, pan] = vm.vs(c, i)?;
        if let Some(voice) = vm.buffer_voice(n) {
            vm.host.sound().pan(voice, pan.clamp(-10000, 10000));
        }
        Ok(NEXT)
    });
    // SetFrequency; zero is the rate of the file.
    t.on(0x06ab, |vm, c, i| {
        let [n, rate] = vm.vs(c, i)?;
        if rate != 0 && !(100..=200_000).contains(&rate) {
            return Ok(FAIL);
        }
        if let Some(voice) = vm.buffer_voice(n) {
            let own = vm.sound.rates.get(&voice).copied().unwrap_or(44100);
            let speed = if rate == 0 { 1. } else { rate as f32 / own as f32 };
            vm.host.sound().speed(voice, speed);
        }
        Ok(NEXT)
    });
    // DSBSTATUS: 1 playing, 4 looping.
    t.on(0x06af, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        let status = match vm.sound.buffers.get(&vm.buffer(n)).copied() {
            None => -1,
            Some((voice, looping)) if vm.host.sound().playing(voice) => 1 | i32::from(looping) << 2,
            Some(_) => 0,
        };
        vm.set(c, i, 1, status)
    });
    t.on(0x06b0, |vm, c, i| {
        let n = vm.v(c, i, 0)?;
        vm.release_buffer(n);
        Ok(NEXT)
    });

    // Streams. Bit 0 of the flags: the file is in memory.
    t.on(0x06d6, |vm, c, i| {
        let [source, flags] = vm.vs(c, i)?;
        let data: Arc<[u8]> = if flags & 1 != 0 {
            let size = match vm.files.sizes.get(&source) {
                Some(&n) if n > 0 => n,
                _ => music_length(vm, source),
            };
            vm.mem.vec(source, size.clamp(0, 0x1000_0000) as usize).into()
        } else {
            let name = vm.page.decode(&vm.mem.cstr(source));
            match vm.read_script_file(&name) {
                Some(d) => d,
                None => return Ok(FAIL),
            }
        };
        let file = match audio::playable(&data) {
            Ok(f) => f,
            Err(e) => {
                vm.host.note(&format!("music: {e}"));
                return Ok(FAIL);
            }
        };
        let magic = i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let stream = Stream {
            rate: audio::sample_rate(&file).unwrap_or(44100),
            length_ms: audio::length_ms(&file).unwrap_or(0),
            voice: vm.host.sound().open(file, true),
            status: 0,
            volume: 100,
            compressed: magic == audio::OGG || magic & 0xff_ffff == audio::OGV,
            start_ms: 0,
            loop_ms: -1,
            fade: None,
        };
        let handle = STREAM + vm.sound.next;
        vm.sound.next += 1;
        vm.sound.streams.insert(handle, stream);
        vm.set(c, i, 2, handle)
    });
    t.on(0x06d8, |vm, c, i| {
        let handle = vm.v(c, i, 0)?;
        if let Some(s) = vm.sound.streams.remove(&handle) {
            vm.host.sound().close(s.voice);
        }
        Ok(NEXT)
    });
    t.on(0x06d9, |vm, c, i| {
        let [handle, flags] = vm.vs(c, i)?;
        if let Some(s) = vm.sound.streams.get_mut(&handle) {
            s.status = 1;
            let start_ms = s.start_ms.max(0) as u32;
            let how = Playback {
                looping: flags & 2 != 0,
                start_ms,
                loop_ms: u32::try_from(s.loop_ms).unwrap_or(0),
            };
            vm.host.sound().volume(s.voice, decibels(s.volume));
            vm.host.sound().play(s.voice, how);
        }
        Ok(NEXT)
    });
    t.on(0x06da, |vm, c, i| {
        if let Some(s) = vm.stream(c, i)? {
            s.status = 0;
            let voice = s.voice;
            vm.host.sound().stop(voice);
        }
        Ok(NEXT)
    });
    t.on(0x06db, |vm, c, i| {
        if let Some(s) = vm.stream(c, i)?
            && s.status & 5 == 1
        {
            s.status |= 4;
            let voice = s.voice;
            vm.host.sound().pause(voice, true);
        }
        Ok(NEXT)
    });
    t.on(0x06dc, |vm, c, i| {
        if let Some(s) = vm.stream(c, i)?
            && s.status & 4 != 0
        {
            s.status &= !4;
            let voice = s.voice;
            vm.host.sound().pause(voice, false);
        }
        Ok(NEXT)
    });
    t.on(0x06df, |vm, c, i| {
        let volume = vm.v(c, i, 1)?;
        if let Some(s) = vm.stream(c, i)? {
            s.volume = volume;
            let voice = s.voice;
            vm.host.sound().volume(voice, decibels(volume));
        }
        Ok(NEXT)
    });
    // A fade in steps. Going down it stops the stream, unless bit 31 of the
    // target is set.
    t.on(0x06ec, |vm, c, i| {
        let [_, ms, delta, target] = vm.vs(c, i)?;
        let now = vm.clock();
        if let Some(s) = vm.stream(c, i)?
            && s.status & 1 != 0
            && s.volume != target & i32::MAX
        {
            let step_ms = (ms as u32 / 5).max(1) * 5;
            s.fade = Some(Fade {
                step_ms,
                delta: if delta == 0 { -1 } else { delta },
                target: target & i32::MAX,
                stop: target >= 0,
                due: now.wrapping_add(step_ms),
            });
        }
        Ok(NEXT)
    });
    t.on(0x06e3, |vm, c, i| {
        let v = vm.stream(c, i)?.map_or(-1, |s| s.volume);
        vm.set(c, i, 1, v)
    });
    t.on(0x06e6, |vm, c, i| {
        let v = vm.stream(c, i)?.map_or(0, |s| s.rate);
        vm.set(c, i, 1, v)
    });
    t.on(0x06f0, |vm, c, i| {
        let v = vm.stream(c, i)?.map_or(0, |s| s.length_ms);
        vm.set(c, i, 1, v)
    });
    t.on(0x06e8, |vm, c, i| {
        let handle = vm.v(c, i, 0)?;
        let mut status = 0;
        if let Some(s) = vm.sound.streams.get_mut(&handle) {
            if s.status & 5 == 1 && !vm.host.sound().playing(s.voice) {
                s.status = 0;
            }
            status = s.status;
        }
        vm.set(c, i, 1, status)
    });
    // Start, loop start and number of loops of compressed streams; -1 leaves
    // a value as it is.
    t.on(0x06ef, |vm, c, i| {
        let [_, start, from, _count] = vm.vs(c, i)?;
        let Some(s) = vm.stream(c, i)?.filter(|s| s.compressed) else { return Ok(FAIL) };
        if start != -1 {
            s.start_ms = start;
        }
        if from != -1 {
            s.loop_ms = from;
        }
        Ok(NEXT)
    });
}

#[cfg(test)]
mod tests {
    use super::decibels;

    #[test]
    fn volume_table_matches_the_executable() {
        for (v, db) in [(0, -10000), (1, -6643), (2, -5643), (25, -2000), (50, -1000), (99, -14), (100, 0)]
        {
            assert_eq!(decibels(v), db, "{v}");
        }
    }
}
