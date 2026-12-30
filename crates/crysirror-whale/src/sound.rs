// SPDX-License-Identifier: MPL-2.0
//! The sound channels: a film, two for music, seven for effects, five each
//! for sounds and voices of the screens, and the voices of the story.
use crate::{files::Files, settings::Settings, value::decode};
use anyhow::Result;
use crysirror_core::{
    service::{
        AudioAsset, AudioParameters, AudioPlaybackInfo, AudioPreparePhase, AudioRequest, HostServices, PcmBus,
        PreparedAudioChannels,
    },
    state::ClientId,
};

pub(crate) const COUNT: usize = 32;
const VOICES: std::ops::Range<usize> = 15..COUNT;

/// The settings' name of a channel's group.
fn group(n: usize) -> &'static str {
    match n {
        0 => "Movie",
        1..=2 => "Bgm",
        3..=9 => "Se",
        10..=14 => "SysSe",
        15..=19 => "SysVo",
        _ => "Vo",
    }
}

/// A value on its way.
#[derive(Clone, Copy, Debug)]
struct Ramp {
    from: f64,
    to: f64,
    begin: u64,
    time: u64,
}
impl Ramp {
    fn at(value: f64) -> Self {
        Self { from: value, to: value, begin: 0, time: 0 }
    }
    fn now(&self, now: u64) -> f64 {
        let gone = now.saturating_sub(self.begin);
        if gone >= self.time { self.to } else { self.from + (self.to - self.from) * gone as f64 / self.time as f64 }
    }
    fn go(&mut self, to: f64, time: i32, now: u64) {
        let time = if time <= 1 { 0 } else { time as u64 };
        *self = Self { from: self.now(now), to, begin: now, time };
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub name: Vec<u8>,
    on: bool,
    /// When it begins, for one that has to wait.
    due: Option<u64>,
    /// When it is to end.
    end: Option<u64>,
    pub volume: i32,
    level: Ramp,
    second: Ramp,
    pan: Ramp,
    /// Times it is played; none is without end.
    pub count: i32,
    /// Where it begins, in milliseconds.
    pub start: i32,
    /// Repeated part in samples.
    repeat: [u64; 2],
    paused: bool,
    fresh: bool,
    info: Option<AudioPlaybackInfo>,
    sent: (f32, f32),
}
impl Default for Channel {
    fn default() -> Self {
        Self {
            name: vec![],
            on: false,
            due: None,
            end: None,
            volume: 100,
            level: Ramp::at(100.0),
            second: Ramp::at(100.0),
            pan: Ramp::at(0.0),
            count: 1,
            start: 0,
            repeat: [0; 2],
            paused: false,
            fresh: false,
            info: None,
            sent: (-1.0, 0.0),
        }
    }
}

enum Order {
    Begin(usize),
    Stop(usize),
    Pause(usize, bool),
    Seek(usize, u64),
    Repeat(usize),
}

pub(crate) struct Sounds {
    client: ClientId,
    pub list: Vec<Channel>,
    orders: Vec<Order>,
    host: PreparedAudioChannels,
    seeks: Vec<u64>,
    now: u64,
    spoken: bool,
    /// The story is passed over; only what goes on is heard afterwards.
    pub quiet: bool,
}

/// How `sd` begins a sound.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tune {
    pub fade: i32,
    pub delay: i32,
    pub volume: i32,
    pub pan: i32,
    pub count: i32,
    pub start: i32,
}

impl Sounds {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            list: vec![Channel::default(); COUNT],
            orders: vec![],
            host: PreparedAudioChannels::new(client),
            seeks: vec![],
            now: 0,
            spoken: false,
            quiet: false,
        }
    }
    fn get(&mut self, n: i32) -> Result<&mut Channel> {
        let own = usize::try_from(n).ok().and_then(|n| self.list.get_mut(n));
        own.ok_or_else(|| anyhow::anyhow!("there is no sound channel {n}"))
    }
    /// Lowers what stands behind the voices as the settings want it.
    pub fn settle(&mut self, settings: &Settings) {
        for (n, own) in self.list.iter_mut().enumerate() {
            own.second = Ramp::at(match n {
                1..=2 => settings.get("BgmMax").into(),
                3..=9 => settings.get("SeMax").into(),
                _ => 100.0,
            });
        }
    }
    /// Keeps a file for `play`.
    pub fn load(&mut self, n: i32, name: Vec<u8>) -> Result<()> {
        self.stop(n, 0, 0)?;
        self.get(n)?.name = name;
        Ok(())
    }
    pub fn play(&mut self, n: i32, tune: Tune) -> Result<()> {
        let now = self.now;
        let own = self.get(n)?;
        if own.name.is_empty() {
            return Ok(());
        }
        own.volume = tune.volume;
        own.level = Ramp::at(if tune.fade > 1 { 0.0 } else { tune.volume.into() });
        let begin = now + tune.delay.max(0) as u64;
        if tune.fade > 1 {
            own.level = Ramp { from: 0.0, to: tune.volume.into(), begin, time: tune.fade as u64 };
        }
        own.pan = Ramp::at(tune.pan.into());
        (own.count, own.start, own.repeat) = (tune.count, tune.start, [0; 2]);
        (own.on, own.end, own.paused, own.info) = (true, None, false, None);
        if tune.delay > 0 {
            own.due = Some(begin);
        } else {
            (own.due, own.fresh) = (None, true);
            self.orders.push(Order::Begin(n as usize));
        }
        Ok(())
    }
    pub fn stop(&mut self, n: i32, fade: i32, delay: i32) -> Result<()> {
        let now = self.now;
        let own = self.get(n)?;
        if own.due.take().is_some() {
            own.on = false;
        }
        if !own.on {
            return Ok(());
        }
        let fade = if fade <= 1 { 0 } else { fade };
        if fade == 0 && delay <= 0 {
            (own.on, own.end) = (false, None);
            self.orders.push(Order::Stop(n as usize));
        } else {
            let begin = now + delay.max(0) as u64;
            own.level = Ramp { from: own.level.now(now), to: 0.0, begin, time: fade as u64 };
            own.end = Some(begin + fade as u64);
        }
        Ok(())
    }
    /// Music and the sounds of the story, not those of the screens.
    pub fn stop_story(&mut self) {
        for n in 0..10 {
            let _ = self.stop(n, 0, 0);
        }
    }
    pub fn volume(&mut self, n: i32, volume: i32, time: i32) -> Result<()> {
        let now = self.now;
        let own = self.get(n)?;
        own.volume = volume;
        own.level.go(volume.into(), time, now);
        Ok(())
    }
    pub fn second(&mut self, n: i32, volume: i32, time: i32) -> Result<()> {
        let now = self.now;
        self.get(n)?.second.go(volume.into(), time, now);
        Ok(())
    }
    pub fn pan(&mut self, n: i32, pan: i32, time: i32) -> Result<()> {
        let now = self.now;
        self.get(n)?.pan.go(pan.into(), time, now);
        Ok(())
    }
    pub fn pause(&mut self, n: i32, on: bool) -> Result<()> {
        let own = self.get(n)?;
        if own.on && own.paused != on {
            own.paused = on;
            self.orders.push(Order::Pause(n as usize, on));
        }
        Ok(())
    }
    pub fn playing(&self, n: i32) -> bool {
        usize::try_from(n).ok().and_then(|n| self.list.get(n)).is_some_and(|own| own.on && own.due.is_none())
    }
    /// Heard, or about to be.
    pub fn busy(&self, n: i32) -> bool {
        usize::try_from(n).ok().and_then(|n| self.list.get(n)).is_some_and(|own| own.on)
    }
    pub fn name(&self, n: i32) -> &[u8] {
        usize::try_from(n).ok().and_then(|n| self.list.get(n)).map_or(&[], |own| &own.name)
    }
    /// Where a sound is, in milliseconds, and to which side it goes.
    pub fn position(&self, n: usize) -> i32 {
        let info = self.list[n].info;
        info.map_or(0, |info| (info.position_frames as f64 * 1000.0 / f64::from(info.source_rate.max(1))) as i32)
    }
    pub fn panned(&self, n: usize) -> i32 {
        self.list[n].pan.to as i32
    }
    /// Whether a voice is heard.
    pub fn speaking(&self) -> bool {
        VOICES.into_iter().any(|n| self.playing(n as i32))
    }
    fn rate(&mut self, n: i32) -> Result<f64> {
        Ok(self.get(n)?.info.map_or(44100.0, |info| f64::from(info.source_rate)))
    }
    /// Samples played and samples there are.
    pub fn samples(&mut self, n: i32) -> Result<[f64; 2]> {
        let own = self.get(n)?;
        let info = own.info.filter(|_| own.due.is_none());
        Ok(info.map_or([0.0; 2], |info| [info.position_frames as f64, info.source_frames.unwrap_or(0) as f64]))
    }
    pub fn times(&mut self, n: i32) -> Result<[f64; 2]> {
        let rate = self.rate(n)?;
        Ok(self.samples(n)?.map(|frames| frames * 1000.0 / rate))
    }
    pub fn seek(&mut self, n: i32, to: f64, samples: bool) -> Result<()> {
        let rate = if samples { 1.0 } else { self.rate(n)? / 1000.0 };
        if self.playing(n) {
            self.orders.push(Order::Seek(n as usize, (to * rate).max(0.0) as u64));
        }
        Ok(())
    }
    /// The part that is heard again and again.
    pub fn repeat(&mut self, n: i32, range: [f64; 2], samples: bool) -> Result<()> {
        let rate = if samples { 1.0 } else { self.rate(n)? / 1000.0 };
        self.get(n)?.repeat = range.map(|at| (at * rate).max(0.0) as u64);
        self.orders.push(Order::Repeat(n as usize));
        Ok(())
    }

    /// Begins what would still be heard after the story was passed over.
    pub fn wake(&mut self) {
        self.quiet = false;
        for own in &mut self.list {
            if own.fresh && own.count == 1 {
                (own.on, own.fresh) = (false, false);
            }
        }
    }
    /// A channel's own volumes together, from 0 to 1.
    pub fn own(&self, n: usize) -> f64 {
        self.list[n].level.now(self.now) * self.list[n].second.now(self.now) / 10_000.0
    }
    /// Amplitude of a channel without its own volume.
    pub fn level(settings: &Settings, n: usize) -> f64 {
        let one = |name: &str| f64::from(settings.get(&format!("{name}Volume")).clamp(0, 100)) / 100.0;
        let on = |name: &str| f64::from(u8::from(settings.on(&format!("{name}Mute"))));
        one("Master") * on("Master") * one(group(n)) * on(group(n))
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, settings: &Settings, now: u64) -> Result<()> {
        self.now = now;
        for failure in self.host.poll(h)? {
            log::warn!("Whale: a sound could not play: {failure:?}");
        }
        let client = self.client;
        let mut still = vec![];
        for ticket in std::mem::take(&mut self.seeks) {
            if h.audio_seek_preparation(client, ticket)?.phase == AudioPreparePhase::Pending {
                still.push(ticket);
            } else {
                h.release_audio_seek(client, ticket)?;
            }
        }
        self.seeks = still;
        for (n, own) in self.list.iter_mut().enumerate() {
            if own.due.is_some_and(|due| now >= due) {
                (own.due, own.fresh) = (None, true);
                self.orders.push(Order::Begin(n));
            }
            if own.end.is_some_and(|end| now >= end) {
                (own.on, own.end) = (false, None);
                self.orders.push(Order::Stop(n));
            }
            if !own.on || own.due.is_some() || own.fresh || self.host.is_pending(n as u32) {
                continue;
            }
            own.info = h.audio_info(client, n as u32)?;
            if !h.audio_playing(client, n as u32)? {
                (own.on, own.end) = (false, None);
            }
        }
        let spoken = self.speaking();
        if spoken != self.spoken {
            self.spoken = spoken;
            let fade = settings.get("FadeVolDown");
            for (range, down, low, high) in
                [(1..3, "BgmVolDown", "BgmMin", "BgmMax"), (3..10, "SeVolDown", "SeMin", "SeMax")]
            {
                for n in range {
                    if spoken && settings.on(down) {
                        self.second(n, settings.get(low), fade)?;
                    } else if !spoken {
                        self.second(n, settings.get(high), fade * 4)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn gain(&self, settings: &Settings, n: usize) -> f32 {
        (self.own(n) * Self::level(settings, n)).clamp(0.0, 1.0) as f32
    }
    /// From -100 on the left to 100 on the right.
    fn side(&self, n: usize) -> f32 {
        (self.list[n].pan.now(self.now) / 200.0 + 0.5).clamp(0.0, 1.0) as f32
    }
    pub fn send(&mut self, h: &mut dyn HostServices, files: &Files, settings: &Settings) -> Result<()> {
        if self.quiet {
            return Ok(());
        }
        let client = self.client;
        for order in std::mem::take(&mut self.orders) {
            match order {
                Order::Stop(n) => self.host.stop(h, n as u32, 0.0)?,
                Order::Pause(n, on) => self.host.pause(h, n as u32, on, 0.0)?,
                Order::Seek(n, frame) => match h.begin_audio_seek(client, n as u32, frame) {
                    Ok(ticket) => self.seeks.push(ticket),
                    Err(error) => log::warn!("Whale: a sound could not be moved: {error}"),
                },
                Order::Repeat(n) => {
                    let own = &self.list[n];
                    // One that has not begun gets its part when it does.
                    if own.on && !own.fresh && !self.host.is_pending(n as u32) {
                        let [start, end] = own.repeat;
                        let passes = (own.count > 0).then_some(own.count as u32);
                        let end = (end > start).then_some(end);
                        h.submit_audio(client, AudioRequest::SetLoopSchedule { channel: n as u32, start, end, passes })?;
                    }
                }
                Order::Begin(n) => {
                    let own = &self.list[n];
                    // One that was begun anew is only begun once.
                    if !own.on || !own.fresh {
                        continue;
                    }
                    let Some(path) = files.path(&own.name)? else {
                        log::warn!("Whale: no sound {}", decode(&own.name));
                        self.list[n].on = false;
                        continue;
                    };
                    let bus = match n {
                        1..=2 => PcmBus::Music,
                        3..=9 => PcmBus::Sfx,
                        10..=14 => PcmBus::Ui,
                        _ => PcmBus::Voice,
                    };
                    let [loop_start, end] = own.repeat;
                    let (gain, pan) = (self.gain(settings, n), self.side(n));
                    let parameters = AudioParameters {
                        looping: own.count != 1,
                        loop_passes: (own.count > 1).then_some(own.count as u32),
                        loop_start,
                        loop_end: (end > loop_start).then_some(end),
                        clamp_range: own.start > 0 || loop_start > 0,
                        start_ms: own.start.max(0) as u64,
                        paused: own.paused,
                        gain,
                        pan,
                        bus,
                        ..AudioParameters::default()
                    };
                    let source = AudioAsset { path, frame_limit: None };
                    self.list[n].sent = (gain, pan);
                    self.list[n].fresh = false;
                    self.host.begin(h, AudioRequest::PlayAsset { channel: n as u32, source, intro: None, parameters })?;
                }
            }
        }
        for n in 0..COUNT {
            if !self.list[n].on || self.list[n].due.is_some() {
                continue;
            }
            let (gain, pan) = (self.gain(settings, n), self.side(n));
            let sent = self.list[n].sent;
            if gain != sent.0 {
                self.host.gain(h, n as u32, gain, 16.0)?;
                self.list[n].sent.0 = gain;
            }
            if pan != sent.1 && !self.host.is_pending(n as u32) {
                h.submit_audio(client, AudioRequest::SetPan { channel: n as u32, pan, fade_ms: 16.0 })?;
                self.list[n].sent.1 = pan;
            }
        }
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        for ticket in std::mem::take(&mut self.seeks) {
            h.release_audio_seek(self.client, ticket)?;
        }
        Ok(self.host.shutdown(h)?)
    }
}
