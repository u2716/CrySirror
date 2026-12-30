// SPDX-License-Identifier: MPL-2.0
//! Two music players that change places, numbered effect channels and
//! single sounds, each with its own volume below a common one.
use crate::{
    memory::decode,
    player::{Answer, Args, Files, Halt, Names, Player, given, unhandled},
};
use anyhow::{Context, Result};
use crysirror_core::{
    path::VfsPath,
    service::{
        AudioAsset, AudioParameters, AudioPreparePhase, AudioRequest, HostServices, PcmBus,
        PreparedAudioChannels,
    },
    state::ClientId,
};
use std::{collections::BTreeMap, sync::Arc};

/// Handles scripts get for the music and for numbered channels.
const MUSIC: i32 = 0x6100_0000;
const CHANNELS: i32 = 0x6000_0000;
const LAST: i32 = 0x6200_0000;

#[derive(Clone, Debug)]
struct Sound {
    file: String,
    /// Played once before the file repeats.
    intro: Option<String>,
    looping: bool,
    /// 0 to 100, below `master` out of 256.
    volume: i32,
    master: i32,
    pan: i32,
    /// Which switch and common volume it follows: 1, 2 or 4.
    group: u8,
    on: bool,
    /// The fade in or out that runs until a time.
    fade: Option<u64>,
    /// That fade ends the sound.
    leaving: bool,
    /// How often it was paused.
    held: i32,
    /// Samples a second, or 0 for those of the file.
    rate: i32,
    /// Where the next start begins, in milliseconds.
    from: i32,
    /// What the running voice has not been told yet.
    seek: Option<i32>,
    retune: bool,
}
impl Default for Sound {
    fn default() -> Self {
        Self {
            file: String::new(),
            intro: None,
            looping: false,
            volume: 100,
            master: 256,
            pan: 0,
            group: 1,
            on: false,
            fade: None,
            leaving: false,
            held: 0,
            rate: 0,
            from: 0,
            seek: None,
            retune: false,
        }
    }
}
impl Sound {
    fn gain(&self) -> f32 {
        (self.volume * self.master) as f32 / 25600.0
    }
}

/// What the music is changing to: 1 a volume, 2 in, 3 out, 4 another piece.
#[derive(Clone, Debug)]
struct Change {
    kind: i32,
    end: u64,
    volume: i32,
    /// The next piece starts at a time and takes this long to come in.
    next: Option<(u64, i32)>,
}

pub(crate) struct Sounds {
    client: ClientId,
    pub names: Arc<Names>,
    channels: PreparedAudioChannels,
    list: BTreeMap<i32, Sound>,
    count: i32,
    /// Which of the two music players is the present one.
    turn: i32,
    change: Option<Change>,
    /// Music, effects, and two groups of voices.
    switches: [bool; 4],
    /// Common volume a newly loaded sound gets, by group; -1 leaves its own.
    usual: [i32; 3],
    singles: i32,
    lengths: BTreeMap<String, Length>,
    /// Loudness of the sounds something follows.
    levels: BTreeMap<i32, Option<f32>>,
    now: u64,
    duck: Option<Duck>,
    /// What is left of the music while a voice speaks.
    lowered: f32,
    /// Jumps the mixer still works on.
    seeks: Vec<u64>,
    pub samples: crate::pcm::Samples,
}

/// Music goes down while a sound plays and comes back after it.
struct Duck {
    sound: i32,
    level: f32,
    from: f32,
    /// 0 down, 1 waits for the sound, 2 waits on, 3 up.
    state: u8,
    since: u64,
}
impl Duck {
    const DOWN: u64 = 500;
    const REST: u64 = 1000;
    const UP: u64 = 1000;
}

enum Length {
    Asked(u64),
    Known(i32),
}

/// A sound file as the file system names it.
pub(crate) fn asset(names: &Names, name: &str) -> Result<VfsPath> {
    names.find(name)?.with_context(|| format!("no sound file {name}"))
}

impl Sounds {
    pub fn new(client: ClientId, names: Arc<Names>) -> Self {
        Self {
            client,
            names,
            channels: PreparedAudioChannels::new(client),
            list: BTreeMap::new(),
            count: 0,
            turn: 0,
            change: None,
            switches: [true; 4],
            usual: [-1; 3],
            singles: 0,
            lengths: BTreeMap::new(),
            levels: BTreeMap::new(),
            now: 0,
            duck: None,
            lowered: 1.0,
            seeks: vec![],
            samples: Default::default(),
        }
    }
    fn channel(id: i32) -> u32 {
        (id - CHANNELS) as u32 & 0x7FF_FFFF
    }
    fn present(&self) -> i32 {
        MUSIC + self.turn
    }
    fn effect(&self, n: i32) -> Option<i32> {
        (0..self.count).contains(&n).then_some(CHANNELS + n)
    }
    fn allowed(&self, id: i32, group: u8) -> bool {
        match id {
            MUSIC..LAST => self.switches[0],
            LAST.. => true,
            _ => match group {
                1 => self.switches[1],
                2 => self.switches[2],
                4 => self.switches[3],
                _ => true,
            },
        }
    }

    fn start(&mut self, h: &mut dyn HostServices, id: i32, from: Option<(f32, i32)>) -> Result<()> {
        let Some(sound) = self.list.get_mut(&id).filter(|sound| !sound.file.is_empty()) else { return Ok(()) };
        (sound.on, sound.held, sound.leaving, sound.seek) = (true, 0, false, None);
        sound.retune = sound.rate != 0;
        let start_ms = std::mem::take(&mut sound.from).max(0) as u64;
        let bus = match (id, sound.group) {
            (MUSIC..LAST, _) => PcmBus::Music,
            (_, 2 | 4) => PcmBus::Voice,
            _ => PcmBus::Sfx,
        };
        let source = |name: &str| Ok::<_, anyhow::Error>(AudioAsset { path: asset(&self.names, name)?, frame_limit: None });
        let gain = sound.gain() * if (MUSIC..LAST).contains(&id) { self.lowered } else { 1.0 };
        let request = AudioRequest::PlayAsset {
            channel: Self::channel(id),
            source: source(&sound.file)?,
            intro: sound.intro.as_deref().map(source).transpose()?,
            parameters: AudioParameters {
                looping: sound.looping,
                start_ms,
                gain: from.map_or(gain, |(level, _)| level),
                pan: 0.5 + sound.pan.clamp(-10_000, 10_000) as f32 / 20_000.0,
                bus,
                ..Default::default()
            },
        };
        self.channels.begin(h, request)?;
        if let Some((_, ms)) = from {
            self.channels.gain(h, Self::channel(id), gain, ms as f32)?;
        }
        Ok(())
    }
    fn stop(&mut self, h: &mut dyn HostServices, id: i32, ms: i32) -> Result<()> {
        if let Some(sound) = self.list.get_mut(&id)
            && sound.on
        {
            (sound.on, sound.held, sound.leaving) = (false, 0, false);
            (sound.fade, sound.seek) = (None, None);
            self.channels.stop(h, Self::channel(id), ms.max(0) as f32)?;
        }
        Ok(())
    }
    fn send(&mut self, h: &mut dyn HostServices, id: i32, ms: i32) -> Result<()> {
        if let Some(sound) = self.list.get(&id).filter(|sound| sound.on) {
            let lowered = if (MUSIC..LAST).contains(&id) { self.lowered } else { 1.0 };
            self.channels.gain(h, Self::channel(id), sound.gain() * lowered, ms.max(0) as f32)?;
        }
        Ok(())
    }
    pub fn playing(&self, h: &dyn HostServices, id: i32) -> Result<bool> {
        let channel = Self::channel(id);
        Ok(self.list.get(&id).is_some_and(|sound| sound.on && sound.held == 0)
            && (self.channels.is_pending(channel) || h.audio_playing(self.client, channel)?))
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, now: u64) -> Result<()> {
        self.now = now;
        for failure in self.channels.poll(h)? {
            log::warn!("Lucifen sound {}: {:?}", failure.channel, failure.error);
            for (id, sound) in &mut self.list {
                sound.on &= Self::channel(*id) != failure.channel;
            }
        }
        let followed: Vec<i32> = self.levels.keys().copied().collect();
        for id in followed {
            let level = if self.playing(h, id)? {
                let peaks = h.audio_source_level(self.client, Self::channel(id))?.unwrap_or_default();
                Some(peaks.into_iter().max().unwrap_or(0) as f32 / f32::from(i16::MAX))
            } else {
                None
            };
            self.levels.insert(id, level);
        }
        self.control(h)?;
        if let Some((_, ms)) = self.change.as_ref().and_then(|c| c.next).filter(|(at, _)| *at <= now) {
            if let Some(change) = &mut self.change {
                change.next = None;
            }
            self.start(h, self.present(), Some((0.0, ms)))?;
        }
        if self.change.as_ref().is_some_and(|change| change.next.is_none() && change.end <= now)
            && let Some(change) = self.change.take()
        {
            let id = self.present();
            if change.kind == 3 {
                self.stop(h, id, 0)?;
                self.forget(id);
            } else if change.kind == 4 {
                self.forget(MUSIC + 1 - self.turn);
            }
            if let Some(sound) = self.list.get_mut(&id) {
                sound.volume = change.volume;
            }
        }
        self.tick_duck(h)
    }
    fn tick_duck(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = self.now;
        let Some(duck) = &self.duck else { return Ok(()) };
        let (speaks, music) = (self.playing(h, duck.sound)?, self.playing(h, self.present())?);
        let Some(duck) = &mut self.duck else { return Ok(()) };
        let passed = now.saturating_sub(duck.since);
        let mut over = !music;
        let lowered = match duck.state {
            0 => {
                let t = (passed as f32 / Duck::DOWN as f32).min(1.0);
                if passed >= Duck::DOWN {
                    duck.state = 1;
                }
                duck.from + (duck.level - duck.from) * t
            }
            1 => {
                if !speaks {
                    (duck.state, duck.since) = (2, now);
                }
                duck.level
            }
            2 => {
                if passed > Duck::REST {
                    (duck.state, duck.since) = (3, now);
                }
                duck.level
            }
            _ => {
                over |= passed >= Duck::UP;
                duck.level + (1.0 - duck.level) * (passed as f32 / Duck::UP as f32)
            }
        };
        let lowered = if over { 1.0 } else { lowered };
        if over {
            self.duck = None;
        }
        if lowered != self.lowered {
            self.lowered = lowered;
            self.send(h, self.present(), 0)?;
        }
        Ok(())
    }
    /// Passes jumps and speeds on once the voice exists, and ends fades.
    fn control(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let (client, now) = (self.client, self.now);
        let mut open = vec![];
        for ticket in std::mem::take(&mut self.seeks) {
            if h.audio_seek_preparation(client, ticket)?.phase == AudioPreparePhase::Pending {
                open.push(ticket);
            } else {
                h.release_audio_seek(client, ticket)?;
            }
        }
        let mut gone = vec![];
        for (id, sound) in &mut self.list {
            if sound.fade.take_if(|end| *end <= now).is_some() && std::mem::take(&mut sound.leaving) {
                gone.push(*id);
            }
            let channel = Self::channel(*id);
            if !sound.on || sound.seek.is_none() && !sound.retune || self.channels.is_pending(channel) {
                continue;
            }
            let Some(info) = h.audio_info(client, channel)? else { continue };
            let own = info.source_rate.max(1);
            if std::mem::take(&mut sound.retune) {
                let rate = if sound.rate == 0 { 1.0 } else { sound.rate as f32 / own as f32 };
                h.submit_audio(client, AudioRequest::SetRate { channel, rate })?;
            }
            if let Some(ms) = sound.seek.take() {
                open.push(h.begin_audio_seek(client, channel, ms.max(0) as u64 * u64::from(own) / 1000)?);
            }
        }
        self.seeks = open;
        for id in gone {
            self.stop(h, id, 0)?;
        }
        Ok(())
    }
    /// 1 no sound, 3 it does not play. Every pause needs its own `resume`.
    fn pause(&mut self, h: &mut dyn HostServices, id: i32) -> Result<i32> {
        let playing = self.playing(h, id)?;
        let Some(sound) = self.list.get_mut(&id).filter(|sound| !sound.file.is_empty()) else { return Ok(1) };
        if sound.held == 0 {
            if !playing {
                return Ok(3);
            }
            self.channels.pause(h, Self::channel(id), true, 0.0)?;
        }
        sound.held += 1;
        Ok(0)
    }
    /// 1 no sound, 2 it was not paused.
    fn resume(&mut self, h: &mut dyn HostServices, id: i32) -> Result<i32> {
        let Some(sound) = self.list.get_mut(&id).filter(|sound| !sound.file.is_empty()) else { return Ok(1) };
        if sound.held == 0 {
            return Ok(2);
        }
        sound.held -= 1;
        if sound.held == 0 {
            self.channels.pause(h, Self::channel(id), false, 0.0)?;
        }
        Ok(0)
    }
    fn pan(&mut self, h: &mut dyn HostServices, id: i32, pan: i32) -> Result<()> {
        let Some(sound) = self.list.get_mut(&id) else { return Ok(()) };
        sound.pan = pan.clamp(-10_000, 10_000);
        if sound.on && !self.channels.is_pending(Self::channel(id)) {
            let pan = 0.5 + sound.pan as f32 / 20_000.0;
            h.submit_audio(self.client, AudioRequest::SetPan { channel: Self::channel(id), pan, fade_ms: 0.0 })?;
        }
        Ok(())
    }
    fn singles(&self) -> Vec<i32> {
        self.list.range(LAST..).map(|(id, _)| *id).collect()
    }
    /// Starts to follow how loud a sound is.
    pub fn follow(&mut self, id: i32) {
        self.levels.insert(id, Some(0.0));
    }
    pub fn level(&self, id: i32) -> Option<f32> {
        self.levels.get(&id).copied().flatten()
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.list.clear();
        Ok(self.channels.shutdown(h)?)
    }

    fn forget(&mut self, id: i32) {
        if let Some(sound) = self.list.get_mut(&id) {
            (sound.file, sound.intro) = (String::new(), None);
        }
    }
    /// Ends a change at once, as asking for another one does.
    fn settle(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some(change) = &mut self.change {
            change.end = 0;
            if let Some(next) = &mut change.next {
                *next = (0, 0);
            }
            let now = self.now;
            self.poll(h, now)?;
        }
        Ok(())
    }
    fn same(&self, h: &dyn HostServices, file: &str, intro: Option<&str>) -> Result<bool> {
        let id = self.present();
        Ok(self.list.get(&id).is_some_and(|sound| {
            sound.file.eq_ignore_ascii_case(file)
                && intro.is_none_or(|intro| {
                    sound.intro.as_deref().is_some_and(|own| own.eq_ignore_ascii_case(intro))
                })
        }) && self.playing(h, id)?)
    }
    fn set_music(&mut self, id: i32, file: &str, intro: Option<&str>, looping: bool) {
        let sound = self.list.entry(id).or_default();
        sound.file = file.into();
        sound.intro = intro.map(Into::into);
        sound.looping = looping;
    }
    /// Length of a sound file in milliseconds.
    fn length(&mut self, h: &mut dyn HostServices, name: &str) -> Answer {
        match self.lengths.get(name) {
            Some(Length::Known(ms)) => return Ok(*ms),
            Some(Length::Asked(ticket)) => {
                let ticket = *ticket;
                let done = h.audio_resource_preparation(self.client, ticket)?;
                if done.phase == AudioPreparePhase::Pending {
                    return Err(Halt::Wait);
                }
                h.release_audio_resource_preparation(self.client, ticket)?;
                let mut ms = 0;
                if let Some(resource) = done.resource {
                    let info = h.audio_resource_info(self.client, resource)?;
                    let frames = info.source_frames.unwrap_or(0);
                    ms = (frames * 1000 / u64::from(info.source_rate.max(1))) as i32;
                    h.release_audio_resource(self.client, resource)?;
                }
                self.lengths.insert(name.into(), Length::Known(ms));
                return Ok(ms);
            }
            None => {}
        }
        let source = AudioAsset { path: asset(&self.names, name)?, frame_limit: None };
        let ticket = h.begin_audio_resource(self.client, source, true)?;
        self.lengths.insert(name.into(), Length::Asked(ticket));
        Err(Halt::Wait)
    }
}

/// Who speaks: the settings screen lists the voices with a volume each.
#[derive(Default)]
pub(crate) struct Voices {
    pub extension: String,
    pub list: Vec<Voice>,
    /// Voice files that stand for a person, with the person's number.
    pub names: Vec<(String, usize)>,
}
#[derive(Clone, Debug)]
pub(crate) struct Voice {
    pub name: Vec<u8>,
    pub other: Vec<u8>,
    pub volume: i32,
    pub on: bool,
    pub heard: bool,
}

impl Voices {
    pub const FILE: &'static str = "SCRIPT\\VOICEINF.DAT";
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes;
        let mut take = |n: usize| -> Result<&[u8]> {
            let (head, tail) = rest.split_at_checked(n).context("truncated Lucifen voice list")?;
            rest = tail;
            Ok(head)
        };
        let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let text = |b: &[u8]| b.split(|c| *c == 0).next().unwrap_or(b).to_vec();
        let n = usize::from(take(1)?[0]);
        let extension = decode(&text(take(n)?)).into_owned();
        take(4)?;
        let count = word(take(4)?);
        let mut out = Self { extension, ..Default::default() };
        for person in 0..count {
            let n = usize::from(take(1)?[0]);
            let name = text(take(n)?);
            let n = usize::from(take(1)?[0]);
            let other = text(take(n)?);
            out.list.push(Voice { name, other, volume: 100, on: true, heard: n > 0 });
            for _ in 0..word(take(4)?) {
                let n = usize::from(take(1)?[0]);
                out.names.push((decode(&text(take(n)?)).into_owned(), person));
            }
        }
        Ok(out)
    }
}

impl Player {
    /// The voice list, read once.
    pub fn voices(&mut self) -> Answer<&mut Voices> {
        if self.voices.is_none() {
            let bytes = self.files.bytes(Voices::FILE)?;
            self.voices = Some(match bytes {
                Some(bytes) => Voices::parse(&bytes)?,
                None => Voices::default(),
            });
        }
        self.voices.as_mut().ok_or(Halt::Wait)
    }
    fn exists(files: &mut Files, name: &str) -> Answer<bool> {
        files.exists(name)
    }
    fn pcm_of(&mut self, h: &mut dyn HostServices, id: i32) -> Answer<Option<Arc<crate::pcm::Pcm>>> {
        match self.sounds.list.get(&id).map(|sound| sound.file.clone()).filter(|file| !file.is_empty()) {
            Some(file) => Ok(Some(self.pcm(h, &file)?)),
            None => Ok(None),
        }
    }
    /// Loads a file into a numbered channel: 0, 1 no channel, 2 no file.
    fn load_sound(&mut self, h: &mut dyn HostServices, n: i32, file: &str) -> Answer {
        let Some(id) = self.sounds.effect(n) else { return Ok(1) };
        let found = Self::exists(&mut self.files, file)?;
        self.sounds.stop(h, id, 0)?;
        self.sounds.forget(id);
        if !found {
            return Ok(2);
        }
        let usual = self.sounds.usual;
        let sound = self.sounds.list.entry(id).or_default();
        let master = match sound.group {
            2 if usual[1] != -1 => usual[1],
            4 if usual[2] != -1 => usual[2],
            _ => usual[0],
        };
        if master >= 0 {
            (sound.volume, sound.master) = (100, master);
        }
        sound.file = file.into();
        sound.looping = false;
        Ok(0)
    }
    /// 0 playing, -1 switched off, 1 no such channel, 2 nothing loaded.
    fn play_sound(&mut self, h: &mut dyn HostServices, n: i32, looping: bool, ms: i32) -> Answer {
        let Some(id) = self.sounds.effect(n) else { return Ok(1) };
        let Some(sound) = self.sounds.list.get_mut(&id) else { return Ok(1) };
        sound.looping = looping;
        let (group, empty) = (sound.group, sound.file.is_empty());
        if !self.sounds.allowed(id, group) {
            return Ok(-1);
        }
        if !empty {
            self.sounds.start(h, id, (ms > 0).then_some((0.0, ms)))?;
        }
        Ok(0)
    }
    /// Plays a voice file at the volume of the person who speaks. `ids` are
    /// the names whose place in the list is the answer.
    pub fn speak(&mut self, h: &mut dyn HostServices, n: i32, name: &str, ids: &[i32]) -> Answer {
        let voices = self.voices()?;
        if voices.names.is_empty() {
            return Ok(-5);
        }
        let Some(at) = voices.names.iter().position(|(own, _)| own == name) else { return Ok(-3) };
        let person = voices.names[at].1;
        if n < 0 {
            return Ok(if n == -1 { at as i32 } else { person as i32 });
        }
        let voice = &mut voices.list[person];
        let (on, volume) = (voice.on, voice.volume);
        let file = format!("VOICE\\{name}.{}", voices.extension.trim_start_matches('.'));
        if !on || !self.sounds.switches[3] {
            return Ok(-2);
        }
        if self.load_sound(h, n, &file)? != 0 {
            return Ok(-4);
        }
        self.voices()?.list[person].heard = false;
        if let Some(sound) = self.sounds.effect(n).and_then(|id| self.sounds.list.get_mut(&id)) {
            sound.master = volume.clamp(0, 256);
        }
        Ok(if ids.is_empty() {
            at as i32
        } else {
            ids.iter().position(|id| *id == at as i32).map_or(-1, |place| place as i32)
        })
    }

    fn change_music(&mut self, h: &mut dyn HostServices, ms: i32, a: [i32; 3], cross: Option<[i32; 2]>) -> Answer {
        let file = self.text(a[0])?;
        let intro = match given(a[1]) {
            Some(_) if a[2] != 0 => Some(self.text(a[2])?).filter(|name| !name.is_empty()),
            _ => None,
        };
        let looping = given(a[1]).is_none_or(|looping| looping != 0);
        let mut found = Self::exists(&mut self.files, &file)?;
        if let Some(intro) = &intro {
            found &= Self::exists(&mut self.files, intro)?;
        }
        let sounds = &mut self.sounds;
        sounds.settle(h)?;
        if sounds.same(h, &file, intro.as_deref())? {
            return Ok(-1);
        }
        if !found {
            return Ok(2);
        }
        let old = sounds.present();
        let before = sounds.list.entry(old).or_default().volume;
        let master = sounds.list[&old].master;
        let mut volume = before;
        let Some([overlap, level]) = cross else {
            sounds.stop(h, old, 0)?;
            sounds.set_music(old, &file, intro.as_deref(), looping);
            if !sounds.switches[0] {
                return Ok(-2);
            }
            sounds.start(h, old, (ms > 0).then_some((0.0, ms)))?;
            if ms > 0 {
                sounds.change = Some(Change { kind: 2, end: sounds.now + ms as u64, volume, next: None });
            }
            return Ok(0);
        };
        if level >= 0 {
            volume = level.min(100);
        }
        sounds.turn = 1 - sounds.turn;
        let new = sounds.present();
        sounds.set_music(new, &file, intro.as_deref(), looping);
        if let Some(sound) = sounds.list.get_mut(&new) {
            (sound.volume, sound.master) = (volume, master);
        }
        if !sounds.switches[0] {
            return Ok(-2);
        }
        sounds.stop(h, old, ms)?;
        let wait = (ms - overlap.min(ms)).max(0);
        sounds.change = Some(Change {
            kind: 4,
            end: sounds.now + (ms + wait) as u64,
            volume,
            next: Some((sounds.now + wait as u64, ms)),
        });
        Ok(0)
    }

    /// Native functions 0x24E to 0x270 and 0x285 to 0x2A4.
    pub fn sound_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let (one, two) = (a[0], a[1]);
        match id {
            0x254 | 0x256 | 0x257 => {
                let file = self.text(one)?;
                if !Self::exists(&mut self.files, &file)? {
                    return Ok(0);
                }
                self.sounds.singles += 1;
                let handle = LAST + self.sounds.singles;
                self.sounds.list.insert(handle, Sound { file, ..Default::default() });
                Ok(handle)
            }
            // Another player over the sound of an effect channel.
            0x255 => {
                let Some(sound) = self.sounds.list.get(&one).cloned() else { return Ok(0) };
                self.sounds.singles += 1;
                let handle = LAST + self.sounds.singles;
                self.sounds.list.insert(handle, Sound { on: false, ..sound });
                Ok(handle)
            }
            0x258 => {
                let handle = self.machine.memory.get(one as u32)?;
                self.sounds.stop(h, handle, 0)?;
                if handle < LAST || self.sounds.list.remove(&handle).is_none() {
                    return Ok(1);
                }
                self.set(one, 0)?;
                Ok(0)
            }
            0x259 | 0x25A => {
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-1) };
                sound.looping = id == 0x25A;
                self.sounds.start(h, one, None)?;
                Ok(0)
            }
            0x25B if one == 0 => Ok(-1),
            0x25C if one == 0 => Ok(-1),
            0x25B => Ok(self.sounds.pause(h, one)?),
            0x25C => Ok(self.sounds.resume(h, one)?),
            0x25D => {
                self.sounds.stop(h, one, 0)?;
                Ok(if one == 0 { -1 } else { 0 })
            }
            // Decoders are part of the host; there is nothing to plug in.
            0x24E..=0x251 => Ok(0),
            0x252 => Ok(-2),
            0x253 => {
                for id in self.sounds.singles() {
                    self.sounds.stop(h, id, 0)?;
                    self.sounds.list.remove(&id);
                }
                Ok(0)
            }
            // `[sound, ms, loops]`: comes in; 0x25F goes out and stops.
            0x25E => {
                let end = self.sounds.now + two.max(0) as u64;
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-2) };
                if sound.fade.is_some() && !sound.leaving {
                    return Ok(2);
                }
                if sound.held > 0 {
                    sound.held = 1;
                    self.sounds.resume(h, one)?;
                } else {
                    sound.looping = a[2] != 0;
                    self.sounds.start(h, one, (two > 0).then_some((0.0, two)))?;
                }
                if let Some(sound) = self.sounds.list.get_mut(&one) {
                    (sound.fade, sound.leaving) = (Some(end), false);
                }
                Ok(0)
            }
            0x25F => {
                let end = self.sounds.now + two.max(0) as u64;
                let playing = self.sounds.playing(h, one)?;
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-2) };
                if !playing {
                    return Ok(2);
                }
                if sound.leaving {
                    return Ok(3);
                }
                (sound.fade, sound.leaving) = (Some(end), true);
                self.sounds.channels.gain(h, Sounds::channel(one), 0.0, two.max(0) as f32)?;
                Ok(0)
            }
            0x260..=0x262 => {
                for one in self.sounds.singles() {
                    match id {
                        0x260 => _ = self.sounds.pause(h, one)?,
                        0x261 => _ = self.sounds.resume(h, one)?,
                        _ => self.sounds.stop(h, one, 0)?,
                    }
                }
                Ok(0)
            }
            0x263 => {
                let Some(file) = self.sounds.list.get(&one).map(|sound| sound.file.clone()) else { return Ok(-1) };
                if two < 0 || two >= self.sounds.length(h, &file)? {
                    return Ok(3);
                }
                let playing = self.sounds.playing(h, one)?;
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-1) };
                if playing || sound.held > 0 { sound.seek = Some(two) } else { sound.from = two }
                Ok(0)
            }
            0x264 => {
                let Some(pcm) = self.pcm_of(h, one)? else { return Ok(-1) };
                let format = [pcm.channels, pcm.rate, pcm.bits];
                for (at, value) in a[1..4].iter().zip(format) {
                    if *at != 0 {
                        self.set(*at, value)?;
                    }
                }
                Ok(0)
            }
            0x266 => {
                let Some(sound) = self.sounds.list.get(&one) else { return Ok(0) };
                if !sound.on {
                    return Ok(sound.from);
                }
                let info = h.audio_info(self.client, Sounds::channel(one))?;
                Ok(info.map_or(0, |info| (info.position_frames * 1000 / u64::from(info.source_rate.max(1))) as i32))
            }
            0x269 => {
                self.sounds.pan(h, one, two)?;
                Ok(if one == 0 { -1 } else { 0 })
            }
            0x26A => {
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-1) };
                if two != 0 && !(100..=100_000).contains(&two) {
                    return Ok(2);
                }
                (sound.rate, sound.retune) = (two, true);
                Ok(0)
            }
            // Changes volume, side and speed by what is given.
            0x26B => {
                let own = match self.pcm_of(h, one)? {
                    Some(pcm) => pcm.rate,
                    None => return Ok(-1),
                };
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-1) };
                if two != 0 {
                    (sound.volume, sound.master) = (100, (sound.volume * sound.master / 100 + two).clamp(0, 256));
                }
                if a[3] != 0 {
                    let now = if sound.rate == 0 { own } else { sound.rate };
                    (sound.rate, sound.retune) = ((now + a[3]).clamp(100, 100_000), true);
                }
                let pan = sound.pan + a[2];
                self.sounds.send(h, one, 0)?;
                self.sounds.pan(h, one, pan)?;
                Ok(0)
            }
            0x26C => {
                let own = match self.pcm_of(h, one)? {
                    Some(pcm) => pcm.rate,
                    None => return Ok(-1),
                };
                let Some(sound) = self.sounds.list.get(&one) else { return Ok(-1) };
                let rate = if sound.rate == 0 { own } else { sound.rate };
                for (at, value) in a[1..4].iter().zip([sound.volume * sound.master / 100, sound.pan, rate]) {
                    if *at != 0 {
                        self.set(*at, value)?;
                    }
                }
                Ok(0)
            }
            0x26D => Ok(self.pcm_of(h, one)?.map_or(0, |pcm| pcm.bytes.len() as i32)),
            0x26E => Ok(self.pcm_of(h, one)?.map_or(0, |pcm| pcm.sample(two as u32 as usize))),
            0x26F => Ok(self.pcm_of(h, one)?.map_or(0, |pcm| pcm.level(two as u32 as usize, a[2] as u32) as i32)),
            // Writes a sound of the game as a wave file.
            0x270 => {
                if one == 0 || two == 0 {
                    return Ok(1);
                }
                let (from, to) = (self.text(one)?, self.text(two)?);
                if !Self::exists(&mut self.files, &from)? {
                    return Ok(2);
                }
                let wave = self.pcm(h, &from)?.wave();
                Ok(if self.write_whole(&to, wave) { 0 } else { 3 })
            }
            0x28C | 0x28D => {
                let music = self.sounds.present();
                Ok(if id == 0x28C { self.sounds.pause(h, music)? } else { self.sounds.resume(h, music)? })
            }
            0x265 => {
                let Some(file) = self.sounds.list.get(&one).map(|sound| sound.file.clone()) else { return Ok(0) };
                if file.is_empty() { Ok(0) } else { self.sounds.length(h, &file) }
            }
            0x267 => Ok(i32::from(self.sounds.playing(h, one)?)),
            0x268 => {
                let Some(sound) = self.sounds.list.get_mut(&one) else { return Ok(-2) };
                (sound.volume, sound.master) = (100, two.clamp(0, 256));
                self.sounds.send(h, one, 0)?;
                Ok(0)
            }
            0x285 => {
                let on = two != 0;
                match (one, two) {
                    (0, _) => {
                        let music = self.sounds.present();
                        let changed = std::mem::replace(&mut self.sounds.switches[0], on) != on;
                        if changed && on {
                            self.sounds.start(h, music, None)?;
                        } else if changed {
                            self.sounds.settle(h)?;
                            self.sounds.stop(h, music, 0)?;
                        }
                    }
                    (1, _) => self.switch_effects(h, on, a[2] as u8)?,
                    (2, 0) => self.switch_effects(h, a[2] != 0, 0)?,
                    (2, 1 | 2) => self.sounds.switches[two as usize + 1] = a[2] != 0,
                    (3, 0..=2) => self.sounds.usual[two as usize] = a[2],
                    _ => {}
                }
                Ok(0)
            }
            0x286 => Ok(match (one, two) {
                (0, _) => self.sounds.switches[0].into(),
                (1, _) | (2, 0) => self.sounds.switches[1].into(),
                (2, 1 | 2) => self.sounds.switches[two as usize + 1].into(),
                (3, 0..=2) => self.sounds.usual[two as usize],
                _ => 0,
            }),
            0x287 => {
                for n in 0..self.sounds.count {
                    let handle = CHANNELS + n;
                    let on = self.sounds.playing(h, handle)?;
                    if let Some(sound) = self.sounds.list.get_mut(&handle)
                        && sound.group & a[2] as u8 != 0
                        && (two == 0 || on)
                    {
                        sound.master = one.clamp(0, 256);
                        self.sounds.send(h, handle, 0)?;
                    }
                }
                Ok(0)
            }
            0x288 => {
                for n in 0..2 {
                    let sound = self.sounds.list.entry(MUSIC + n).or_default();
                    if one >= 0 && n == self.sounds.turn {
                        sound.volume = one.min(100);
                    }
                    if two >= 0 {
                        sound.master = two.min(256);
                    }
                }
                self.sounds.send(h, self.sounds.present(), 0)?;
                Ok(0)
            }
            0x289 => {
                let music = self.sounds.present();
                self.sounds.list.entry(music).or_default();
                self.sounds.pan(h, music, one)?;
                Ok(0)
            }
            0x28A => self.change_music(h, 0, [one, two, a[2]], None),
            0x28B => {
                self.sounds.settle(h)?;
                let music = self.sounds.present();
                self.sounds.stop(h, music, 0)?;
                self.sounds.forget(music);
                Ok(0)
            }
            0x28E | 0x290 => {
                let (ms, level) = if id == 0x290 { (one, 0) } else { (two, one.clamp(0, 100)) };
                self.sounds.settle(h)?;
                let music = self.sounds.present();
                if !self.sounds.playing(h, music)? {
                    self.sounds.stop(h, music, 0)?;
                    self.sounds.forget(music);
                    return Ok(-1);
                }
                let sound = self.sounds.list.entry(music).or_default();
                let before = std::mem::replace(&mut sound.volume, level);
                self.sounds.send(h, music, ms)?;
                let (kind, volume) = if id == 0x290 { (3, before) } else { (1, level) };
                let end = self.sounds.now + ms.max(0) as u64;
                self.sounds.change = Some(Change { kind, end, volume, next: None });
                Ok(0)
            }
            0x28F => self.change_music(h, one, [two, a[2], a[3]], None),
            0x291 => {
                let overlap = given(a[2]).and(given(a[4])).unwrap_or(one);
                let level = given(a[2]).and(given(a[4])).map_or(-1, |_| a[5]);
                self.change_music(h, one, [two, a[2], a[3]], Some([overlap, level]))
            }
            0x292 => {
                let mut playing = self.sounds.change.is_some();
                for n in 0..2 {
                    playing |= self.sounds.playing(h, MUSIC + n)?;
                }
                Ok(playing.into())
            }
            0x293 => Ok(self.sounds.change.as_ref().map_or(0, |change| change.kind)),
            0x294 => Ok(self.sounds.present()),
            0x295 => {
                for n in one.max(0)..self.sounds.count {
                    self.sounds.stop(h, CHANNELS + n, 0)?;
                    self.sounds.list.remove(&(CHANNELS + n));
                }
                self.sounds.count = one.clamp(0, 256);
                for n in 0..self.sounds.count {
                    self.sounds.list.entry(CHANNELS + n).or_default();
                }
                Ok(i32::from(one <= 0))
            }
            0x296..=0x298 => {
                let Some(handle) = self.sounds.effect(one) else { return Ok(1) };
                let sound = self.sounds.list.entry(handle).or_default();
                match id {
                    0x296 => {
                        if two >= 0 {
                            sound.volume = two.min(100);
                        }
                        if a[2] >= 0 {
                            sound.master = a[2].min(256);
                        }
                        self.sounds.send(h, handle, 0)?;
                    }
                    0x297 => self.sounds.pan(h, handle, two)?,
                    _ if two & 7 == 0 => return Ok(2),
                    _ => sound.group = two as u8,
                }
                Ok(0)
            }
            0x299 | 0x29A => {
                let file = self.text(two)?;
                self.load_sound(h, one, &file)
            }
            0x29B | 0x29D => {
                let Some(handle) = self.sounds.effect(one) else { return Ok(i32::from(id == 0x29D)) };
                self.sounds.stop(h, handle, 0)?;
                if id == 0x29B {
                    self.sounds.forget(handle);
                }
                Ok(0)
            }
            0x29C => self.play_sound(h, one, two != 0, 0),
            0x29E | 0x2A0 => {
                let (n, level, ms) = if id == 0x29E { (one, two.clamp(0, 100), a[2]) } else { (two, 0, one) };
                let Some(handle) = self.sounds.effect(n) else { return Ok(2) };
                if id == 0x2A0 {
                    if !self.sounds.playing(h, handle)? {
                        return Ok(-1);
                    }
                    self.sounds.stop(h, handle, ms)?;
                    self.sounds.forget(handle);
                    return Ok(0);
                }
                let end = self.sounds.now + ms.max(0) as u64;
                let sound = self.sounds.list.entry(handle).or_default();
                (sound.volume, sound.fade) = (level, Some(end));
                self.sounds.send(h, handle, ms)?;
                Ok(0)
            }
            0x29F => {
                let file = self.text(two)?;
                match self.load_sound(h, a[2], &file)? {
                    0 => {}
                    failed => return Ok(failed),
                }
                let done = self.play_sound(h, a[2], a[3] != 0, one)?;
                if let Some(sound) = self.sounds.effect(a[2]).and_then(|id| self.sounds.list.get_mut(&id)) {
                    sound.fade = Some(self.sounds.now + one.max(0) as u64);
                }
                Ok(done)
            }
            0x2A1 | 0x2A2 => {
                let Some(handle) = self.sounds.effect(one) else { return Ok(0) };
                Ok(i32::from(if id == 0x2A1 {
                    self.sounds.playing(h, handle)?
                } else {
                    self.sounds.list.get(&handle).is_some_and(|sound| sound.fade.is_some())
                }))
            }
            0x2A3 => Ok(self.sounds.effect(one).unwrap_or(0)),
            0x2A5 => {
                let level = match given(two).filter(|two| *two != 0) {
                    Some(two) => crate::memory::float_prefix(&self.text(two)?) as f32,
                    None => f32::from(*self.settings.byte(105)) / 100.0,
                };
                let Some(sound) = self.sounds.effect(one).filter(|_| level < 1.0) else { return Ok(0) };
                let sounds = &mut self.sounds;
                if !sounds.playing(h, sound)? || !sounds.playing(h, sounds.present())? {
                    return Ok(0);
                }
                let level = if level < 0.0 { 0.5 } else { level };
                // A second voice while the music is low keeps it there.
                let state = u8::from(sounds.duck.as_ref().is_some_and(|duck| matches!(duck.state, 1 | 2)));
                let (from, since) = (sounds.lowered, sounds.now);
                sounds.duck = Some(Duck { sound, level, from, state, since });
                Ok(self.handle())
            }
            0x2A4 => {
                let name = self.text(two)?;
                let count = a[2].clamp(0, 13) as usize;
                let ids: Vec<i32> = a[3..3 + count].to_vec();
                self.speak(h, one, &name, &ids)
            }
            _ => Err(unhandled(id)),
        }
    }
    fn switch_effects(&mut self, h: &mut dyn HostServices, on: bool, groups: u8) -> Result<()> {
        if std::mem::replace(&mut self.sounds.switches[1], on) != on && groups != 0 {
            for n in 0..self.sounds.count {
                let handle = CHANNELS + n;
                let Some(sound) = self.sounds.list.get(&handle) else { continue };
                if sound.group & groups == 0 || !sound.looping {
                    continue;
                }
                if on {
                    self.sounds.start(h, handle, None)?;
                } else {
                    self.sounds.stop(h, handle, 0)?;
                    if let Some(sound) = self.sounds.list.get_mut(&handle) {
                        sound.looping = true;
                    }
                }
            }
        }
        Ok(())
    }
}
