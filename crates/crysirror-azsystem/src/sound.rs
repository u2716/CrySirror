// SPDX-License-Identifier: MPL-2.0
//! The 24 native sound channels: two for music, two for effects, twenty for
//! voices. Fades walk the volume scale one step in 50 ms, and natively the
//! story stands still while they do.
use crate::files::Files;
use anyhow::Result;
use crysirror_core::{
    service::{AudioAsset, AudioParameters, AudioRequest, HostServices, PcmBus, PreparedAudioChannels},
    state::ClientId,
};

pub(crate) const MUSIC: usize = 0;
pub(crate) const SOUND: usize = 2;
pub(crate) const VOICE: usize = 4;
const COUNT: usize = 24;
const STEP: u64 = 50;

/// Gain of the 76 steps of a volume setting.
pub(crate) fn gain(volume: i32) -> f32 {
    let volume = volume.clamp(0, 75);
    let hundredths = match volume {
        0..=2 => -10000 + volume * 1000,
        3..=7 => -7000 + (volume - 3) * 500,
        8..=56 => -4900 + (volume - 8) * 100,
        57..=65 => -90 + (volume - 57) * 10,
        _ => volume - 75,
    };
    if hundredths == -10000 { 0.0 } else { 10f32.powf(hundredths as f32 / 2000.0) }
}

#[derive(Clone, Default)]
struct Channel {
    name: String,
    on: bool,
    looping: bool,
    volume: i32,
    /// Which of the two host channels plays it.
    side: u32,
    ramp: Option<Ramp>,
    /// Begun, but not heard of by the mixer yet.
    fresh: bool,
}

#[derive(Clone, Copy)]
struct Ramp {
    from: u64,
    to: i32,
}

enum Order {
    Play { channel: u32, name: String, looping: bool, volume: i32, pan: i32 },
    Gain { channel: u32, volume: i32 },
    Stop { channel: u32, fade: u64 },
}

pub(crate) struct Sounds {
    client: ClientId,
    list: Vec<Channel>,
    orders: Vec<Order>,
    host: PreparedAudioChannels,
    /// The story stands still until then.
    pub hold: u64,
    pub now: u64,
}

impl Sounds {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            list: vec![Channel::default(); COUNT],
            orders: vec![],
            host: PreparedAudioChannels::new(client),
            hold: 0,
            now: 0,
        }
    }
    fn host_channel(&self, n: usize) -> u32 {
        n as u32 * 2 + self.list[n].side
    }
    /// Plays a file. The same one goes on when it still plays.
    pub fn play(&mut self, n: usize, on: bool, name: &str, looping: bool, pan: i32, volume: i32, fade: bool) -> bool {
        let Some(now) = self.list.get(n) else { return false };
        if name.is_empty() {
            return false;
        }
        if now.on && now.name.eq_ignore_ascii_case(name) {
            return true;
        }
        self.stop(n, false);
        if !on {
            (self.list[n].name, self.list[n].looping) = (name.to_owned(), looping);
            return false;
        }
        let channel = self.host_channel(n);
        let start = if fade { 0 } else { volume };
        self.orders.push(Order::Play { channel, name: name.to_owned(), looping, volume: start, pan });
        self.list[n] = Channel {
            name: name.to_owned(),
            on: true,
            looping,
            volume,
            side: self.list[n].side,
            ramp: fade.then_some(Ramp { from: self.now, to: volume }),
            fresh: true,
        };
        if fade {
            self.hold = self.hold.max(self.now + STEP * volume.max(0) as u64);
        }
        true
    }
    /// The new file comes in while the old one leaves half a second later.
    pub fn cross(&mut self, n: usize, on: bool, name: &str, looping: bool, volume: i32) {
        let Some(old) = self.list.get(n).cloned() else { return };
        if name.is_empty() || old.on && old.name.eq_ignore_ascii_case(name) {
            return;
        }
        if !old.on || !on {
            self.play(n, on, name, looping, 0, volume, true);
            return;
        }
        let gone = STEP * (volume.max(0) as u64 + 10);
        self.orders.push(Order::Stop { channel: self.host_channel(n), fade: gone });
        self.list[n].side ^= 1;
        self.list[n].on = false;
        let channel = self.host_channel(n);
        self.orders.push(Order::Play { channel, name: name.to_owned(), looping, volume: 0, pan: 0 });
        self.list[n] = Channel {
            name: name.to_owned(),
            on: true,
            looping,
            volume,
            side: self.list[n].side,
            ramp: Some(Ramp { from: self.now, to: volume }),
            fresh: true,
        };
        self.hold = self.hold.max(self.now + gone);
    }
    pub fn stop(&mut self, n: usize, fade: bool) {
        let Some(channel) = self.list.get(n) else { return };
        if channel.on {
            let fade = if fade { STEP * (channel.volume.max(0) as u64 + 1) } else { 0 };
            self.hold = self.hold.max(if fade > 0 { self.now + fade } else { 0 });
            self.orders.push(Order::Stop { channel: self.host_channel(n), fade });
        }
        let side = channel.side;
        self.list[n] = Channel { side, ..Channel::default() };
    }
    pub fn stop_all(&mut self) {
        (0..COUNT).for_each(|n| self.stop(n, false));
    }
    pub fn stop_sounds(&mut self) {
        (SOUND..VOICE).for_each(|n| self.stop(n, false));
    }
    pub fn stop_voices(&mut self) {
        (VOICE..COUNT).for_each(|n| self.stop(n, false));
    }
    pub fn set_volume(&mut self, n: usize, volume: i32) {
        if self.list[n].on && self.list[n].volume != volume {
            self.list[n].volume = volume;
            self.list[n].ramp = None;
            self.orders.push(Order::Gain { channel: self.host_channel(n), volume });
        }
    }
    /// A setting changes while something plays. What was switched off starts
    /// over when it is switched on.
    pub fn regulate(&mut self, n: usize, on: bool, volume: i32) {
        if self.list[n].on && !on {
            let (name, looping) = (self.list[n].name.clone(), self.list[n].looping);
            self.stop(n, false);
            (self.list[n].name, self.list[n].looping) = (name, looping);
        } else if on && !self.list[n].on && self.list[n].looping {
            let name = self.list[n].name.clone();
            self.play(n, true, &name, true, 0, volume, false);
        }
        self.set_volume(n, volume);
    }
    pub fn playing(&self, n: usize) -> bool {
        self.list.get(n).is_some_and(|channel| channel.on)
    }
    pub fn speaking(&self) -> bool {
        self.list[VOICE..].iter().any(|channel| channel.on && !channel.looping)
    }

    /// Learns what has ended and moves the fades.
    pub fn poll(&mut self, h: &mut dyn HostServices, now: u64) -> Result<()> {
        self.now = now;
        for failure in self.host.poll(h)? {
            log::warn!("AZ System: sound channel {} could not play", failure.channel);
        }
        for n in 0..COUNT {
            let channel = self.host_channel(n);
            let one = &mut self.list[n];
            if !one.on {
                continue;
            }
            if one.fresh {
                one.fresh = false;
            } else if !self.host.is_pending(channel) && !h.audio_playing(self.client, channel)? {
                one.on = false;
                continue;
            }
            if let Some(Ramp { from, to }) = one.ramp {
                let level = (now.saturating_sub(from) / STEP) as i32;
                one.ramp = (level < to).then_some(Ramp { from, to });
                self.orders.push(Order::Gain { channel, volume: level.min(to) });
            }
        }
        Ok(())
    }
    /// Sends what the step asked for.
    pub fn send(&mut self, h: &mut dyn HostServices, files: &Files) -> Result<()> {
        for order in std::mem::take(&mut self.orders) {
            match order {
                Order::Stop { channel, fade } => self.host.stop(h, channel, fade as f32)?,
                Order::Gain { channel, volume } => self.host.gain(h, channel, gain(volume), STEP as f32)?,
                Order::Play { channel, name, looping, volume, pan } => {
                    let Some(path) = files.path(&name)? else {
                        log::warn!("AZ System: no sound {name}");
                        self.list[channel as usize / 2].on = false;
                        continue;
                    };
                    let bus = match channel as usize / 2 {
                        ..SOUND => PcmBus::Music,
                        SOUND..VOICE => PcmBus::Sfx,
                        _ => PcmBus::Voice,
                    };
                    // One side is made quieter by a hundredth of a decibel
                    // for each unit; the mixer wants a balance.
                    let far = 10f32.powf(-(pan.abs() as f32) / 2000.0);
                    let pan = if pan < 0 { far / (1.0 + far) } else { 1.0 / (1.0 + far) };
                    let parameters = AudioParameters { looping, gain: gain(volume), bus, pan, ..Default::default() };
                    let source = AudioAsset { path, frame_limit: None };
                    let request = AudioRequest::PlayAsset { channel, source, intro: None, parameters };
                    self.host.begin(h, request)?;
                }
            }
        }
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        Ok(self.host.shutdown(h)?)
    }
}
