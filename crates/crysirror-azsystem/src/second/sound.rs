// SPDX-License-Identifier: MPL-2.0
//! The native sound channels: four for music, eight for effects, eight for
//! effects among the voices, thirty-two for the voices of as many people, and
//! one for the screens. Volumes are percentages of the settings' levels.
use super::block::{Block, opt};
use crate::files::Files;
use anyhow::Result;
use crysirror_core::{
    service::{AudioAsset, AudioParameters, AudioRequest, HostServices, PcmBus, PreparedAudioChannels},
    state::ClientId,
};
use std::ops::Range;

pub(crate) const MUSIC: usize = 0;
pub(crate) const SOUND: usize = 4;
pub(crate) const VSOUND: usize = 12;
pub(crate) const VOICE: usize = 20;
pub(crate) const SYSTEM: usize = 52;
/// A voice that is no person's: only the common level counts.
pub(crate) const ANYONE: usize = 53;
const COUNT: usize = 53;

/// Which of the settings' levels a channel follows.
fn level(n: usize) -> usize {
    match n {
        ..SOUND => 2,
        SOUND..VSOUND => 3,
        VSOUND..VOICE => 4,
        SYSTEM => 1,
        // Voices, and those of nobody in particular.
        _ => 5,
    }
}

/// Amplitude of a volume in percent: a tenth of it is 33 decibels less.
fn gain(percent: f32) -> f32 {
    if percent <= 0.0 { 0.0 } else { (percent / 100.0).min(1.0).powf(1.661) }
}

#[derive(Clone, Default)]
struct Channel {
    name: String,
    on: bool,
    looping: bool,
    /// Its own volume, before the settings.
    volume: i32,
    /// What its setting made of it when it was last looked at.
    level: f32,
    ramp: Option<Ramp>,
    side: u32,
    fresh: bool,
    paused: bool,
}

#[derive(Clone, Copy)]
struct Ramp {
    begin: u64,
    time: u64,
    from: f32,
    to: f32,
}
impl Ramp {
    fn at(self, now: u64) -> f32 {
        let t = now.saturating_sub(self.begin) as f32 / self.time.max(1) as f32;
        self.from + (self.to - self.from) * t.min(1.0)
    }
}

enum Order {
    Play { n: usize, side: u32, name: String, looping: bool, gain: f32 },
    Gain { channel: u32, gain: f32 },
    Pause { channel: u32, on: bool },
    Stop { channel: u32, fade: u64 },
}

/// What to play and how.
#[derive(Clone, Copy)]
pub(crate) struct Tune<'a> {
    pub name: &'a str,
    pub looping: bool,
    pub volume: i32,
    pub fade: i32,
    /// Everything goes on while it fades.
    pub free: bool,
}

pub(crate) struct Sounds {
    client: ClientId,
    list: Vec<Channel>,
    orders: Vec<Order>,
    host: PreparedAudioChannels,
    pub hold: u64,
    now: u64,
    /// The music is lowered while someone speaks.
    pub lowered: bool,
}

pub(crate) fn enabled(options: &Block, n: usize) -> bool {
    options.on(opt::USE)
        && options.on(opt::USE + level(n))
        && (!(VOICE..SYSTEM).contains(&n) || options.on(opt::USE_PERSON + n - VOICE))
}

fn scaled(options: &Block, n: usize, volume: i32) -> f32 {
    let percent = |at: usize| options.int(at).clamp(0, 100) as f32 / 100.0;
    let person = if (VOICE..SYSTEM).contains(&n) { percent(opt::VOLUME_PERSON + 4 * (n - VOICE)) } else { 1.0 };
    volume as f32 * percent(opt::VOLUME) * percent(opt::VOLUME + 4 * level(n)) * person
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
            lowered: false,
        }
    }
    fn host_channel(&self, n: usize) -> u32 {
        n as u32 * 2 + self.list[n].side
    }
    /// The level a volume comes to with the settings.
    fn target(&self, options: &Block, n: usize, volume: i32) -> f32 {
        let lower = self.lowered && level(n) == 2;
        let lower = if lower { options.int(opt::VOICE_ON_MUSIC) as f32 / 100.0 } else { 1.0 };
        scaled(options, n, volume) * lower
    }
    fn hold(&mut self, time: i32, free: bool) {
        if !free && time > 0 {
            self.hold = self.hold.max(self.now + time as u64);
        }
    }

    /// Plays a file. The same one goes on when it plays already.
    pub fn play(&mut self, options: &Block, n: usize, tune: Tune) {
        self.play_as(options, n, n, tune);
    }
    /// Plays with the settings of another channel.
    pub fn play_as(&mut self, options: &Block, n: usize, like: usize, tune: Tune) {
        if n >= COUNT || tune.name.is_empty() {
            return;
        }
        let same = self.list[n].on && self.list[n].name.eq_ignore_ascii_case(tune.name);
        if same && n < SYSTEM {
            return;
        }
        self.stop(n, 0, true);
        let to = self.target(options, like, tune.volume);
        let on = enabled(options, like);
        let fade = if on { tune.fade.max(0) } else { 0 };
        self.list[n] = Channel {
            name: tune.name.to_owned(),
            on,
            looping: tune.looping,
            volume: tune.volume,
            level: to,
            side: self.list[n].side,
            ramp: (fade > 0).then_some(Ramp { begin: self.now, time: fade as u64, from: 0.0, to }),
            fresh: true,
            paused: false,
        };
        if on {
            let gain = if fade > 0 { 0.0 } else { gain(to) };
            let (side, name) = (self.list[n].side, tune.name.to_owned());
            self.orders.push(Order::Play { n, side, name, looping: tune.looping, gain });
            self.hold(fade, tune.free);
        }
    }
    /// The new file rises while the old one falls.
    pub fn cross(&mut self, options: &Block, n: usize, tune: Tune) {
        if n >= COUNT || tune.name.is_empty() || self.playing(n) && self.list[n].name.eq_ignore_ascii_case(tune.name) {
            return;
        }
        if self.list[n].on && enabled(options, n) {
            let channel = self.host_channel(n);
            self.orders.push(Order::Stop { channel, fade: tune.fade.max(0) as u64 * 10 / 11 });
            self.list[n].on = false;
            self.list[n].side ^= 1;
        }
        self.play(options, n, tune);
    }
    pub fn stop(&mut self, n: usize, fade: i32, free: bool) {
        let Some(channel) = self.list.get(n) else { return };
        let side = channel.side;
        if channel.on {
            let channel = self.host_channel(n);
            self.orders.push(Order::Stop { channel, fade: fade.max(0) as u64 });
            self.hold(fade, free);
        }
        self.list[n] = Channel { side, ..Channel::default() };
    }
    pub fn stop_range(&mut self, range: Range<usize>, fade: i32, free: bool) {
        range.for_each(|n| self.stop(n, fade, free));
    }
    /// Stops what would end by itself.
    pub fn stop_single(&mut self, range: Range<usize>) {
        range.filter(|n| !self.list[*n].looping).collect::<Vec<_>>().into_iter().for_each(|n| self.stop(n, 0, true));
    }
    pub fn stop_all(&mut self) {
        self.stop_range(0..COUNT, 0, true);
    }
    pub fn fade(&mut self, options: &Block, n: usize, volume: i32, time: i32, free: bool) {
        if self.list.get(n).is_some_and(|channel| channel.on) {
            let to = self.target(options, n, volume);
            self.list[n].volume = volume;
            self.ramp(n, to, time);
            self.hold(time, free);
        }
    }
    fn ramp(&mut self, n: usize, to: f32, time: i32) {
        let from = self.list[n].ramp.map_or(self.list[n].level, |ramp| ramp.at(self.now));
        self.list[n].level = to;
        self.list[n].ramp = Some(Ramp { begin: self.now, time: time.max(0) as u64, from, to });
    }
    pub fn pause(&mut self, n: usize, on: bool) {
        if self.list.get(n).is_some_and(|channel| channel.on && channel.paused != on) {
            self.list[n].paused = on;
            self.orders.push(Order::Pause { channel: self.host_channel(n), on });
        }
    }
    /// Settings changed. What is switched off falls silent; what repeats
    /// starts again when it is switched on.
    pub fn refresh(&mut self, options: &Block, range: Range<usize>) {
        for n in range {
            let channel = self.list[n].clone();
            let on = enabled(options, n);
            if channel.on && !on {
                self.stop(n, 0, true);
                if channel.looping {
                    self.list[n] = Channel { on: false, ramp: None, ..channel };
                }
            } else if !channel.on && on && channel.looping && !channel.name.is_empty() {
                let tune = Tune { name: &channel.name, looping: true, volume: channel.volume, fade: 0, free: true };
                self.play(options, n, tune);
            } else if channel.on {
                self.ramp(n, self.target(options, n, channel.volume), 0);
            }
        }
    }
    /// Lowers the music under a voice, or raises it again.
    pub fn lower(&mut self, options: &Block, on: bool) {
        if options.int(opt::VOICE_ON_MUSIC) < 100 && self.lowered != on {
            self.lowered = on;
            for n in MUSIC..SOUND {
                if self.list[n].on {
                    self.ramp(n, self.target(options, n, self.list[n].volume), 500);
                }
            }
        }
    }
    /// Keeps a sound of the screens for when it is wanted.
    pub fn load(&mut self, name: &str, volume: i32) {
        self.stop(SYSTEM, 0, true);
        (self.list[SYSTEM].name, self.list[SYSTEM].volume) = (name.to_owned(), volume);
    }
    pub fn play_loaded(&mut self, options: &Block, looping: bool) {
        let Channel { name, volume, .. } = self.list[SYSTEM].clone();
        self.play(options, SYSTEM, Tune { name: &name, looping, volume, fade: 0, free: true });
    }
    pub fn volume(&mut self, n: usize, level: f32) {
        if self.list[n].on {
            self.ramp(n, level, 0);
        }
    }
    pub fn playing(&self, n: usize) -> bool {
        self.list.get(n).is_some_and(|channel| channel.on)
    }
    pub fn any(&self, mut range: Range<usize>) -> bool {
        range.any(|n| self.list[n].on)
    }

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
            if let Some(ramp) = one.ramp {
                if now >= ramp.begin + ramp.time {
                    one.ramp = None;
                }
                self.orders.push(Order::Gain { channel, gain: gain(ramp.at(now)) });
            }
        }
        Ok(())
    }
    pub fn send(&mut self, h: &mut dyn HostServices, files: &Files) -> Result<()> {
        for order in std::mem::take(&mut self.orders) {
            match order {
                Order::Stop { channel, fade } => self.host.stop(h, channel, fade as f32)?,
                Order::Gain { channel, gain } => self.host.gain(h, channel, gain, 16.0)?,
                Order::Pause { channel, on } => self.host.pause(h, channel, on, 0.0)?,
                Order::Play { n, side, name, looping, gain } => {
                    let Some(path) = files.path(&super::block::named(&name, "ogg"))? else {
                        log::warn!("AZ System: no sound {name}");
                        self.list[n].on = false;
                        continue;
                    };
                    let bus = match n {
                        ..SOUND => PcmBus::Music,
                        VOICE..SYSTEM => PcmBus::Voice,
                        _ => PcmBus::Sfx,
                    };
                    let parameters = AudioParameters { looping, gain, bus, ..Default::default() };
                    let source = AudioAsset { path, frame_limit: None };
                    let channel = n as u32 * 2 + side;
                    self.host.begin(h, AudioRequest::PlayAsset { channel, source, intro: None, parameters })?;
                }
            }
        }
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        Ok(self.host.shutdown(h)?)
    }
}
