// SPDX-License-Identifier: MPL-2.0
//! Music, sounds and voices, each known by its object, over the shared mixer.
use crate::{files::Files, model::{Media, Object}};
use anyhow::{Result, bail};
use crysirror_core::{
    service::{AudioAsset, AudioParameters, AudioRequest, AudioSourceMeterSpec, EncodedAudio, HostServices, PcmBus, PreparedAudioChannels},
    state::ClientId,
};
use crysirror_formats_arc::rugp::vorbis::{Setups, optimized_to_ogg};
use std::collections::BTreeMap;

/// Full volume in the scripts.
pub(crate) const FULL: i32 = 4096;
/// The original adds up the sound in buffers of this many samples.
const METER: AudioSourceMeterSpec = AudioSourceMeterSpec { reference_rate: 44100, window_frames: 4096, history_windows: 1 };
/// Name that the voice of a message has here.
pub(crate) const VOICE: &str = "\u{0}voice";

/// The sound in an object as a file of a common kind.
pub(crate) fn file(object: Object, setups: &Setups) -> Result<Vec<u8>> {
    if let Object::Packed(bytes) = &object {
        return optimized_to_ogg(bytes, setups);
    }
    let Object::Bytes(bytes) = object else { bail!("not a sound") };
    // Some lie there with a head of their own before the wave.
    if let Some(at) = bytes.windows(4).take(64).position(|own| own == b"RIFF") {
        return Ok(bytes[at..].to_vec());
    }
    crysirror_formats_arc::rugp::rha_to_mp3(&bytes)
}

struct Voice {
    channel: u32,
    /// What it plays: an object, or a track of the disc.
    file: String,
    track: Option<u32>,
    music: bool,
    looped: bool,
    begun: bool,
    /// Begun, but not heard of by the mixer yet.
    fresh: bool,
    /// Volume and what it changes to: from, to, start and length.
    level: [i32; 2],
    since: u64,
    length: u64,
    /// It ends when the volume is reached.
    fading: bool,
    sent: f32,
}

impl Voice {
    fn volume(&self, now: u64) -> i32 {
        let past = now.saturating_sub(self.since);
        if past >= self.length {
            return self.level[1];
        }
        self.level[0] + ((self.level[1] - self.level[0]) as i64 * past as i64 / self.length as i64) as i32
    }
}

pub(crate) struct Sounds {
    client: ClientId,
    host: PreparedAudioChannels,
    voices: BTreeMap<String, Voice>,
    ended: Vec<u32>,
    next: u32,
    /// How loud music, sounds and voices are.
    pub levels: [f32; 3],
}

impl Sounds {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            host: PreparedAudioChannels::new(client),
            voices: BTreeMap::new(),
            ended: vec![],
            next: 0,
            levels: [1.0; 3],
        }
    }
    /// Volumes from and to, and how long that takes.
    pub fn play(&mut self, key: &str, media: &Media, file: Option<String>, [from, to, time]: [i32; 3], now: u64) {
        if media.music {
            // It goes on when it is the one that plays.
            if self.voices.get(key).is_some_and(|own| own.music && !own.fading) {
                return;
            }
            self.stop_kind(true);
        }
        self.start(key, file, media.track, media.music, media.looped, [from, to, time], now);
    }
    pub fn speak(&mut self, file: String, now: u64) {
        self.start(VOICE, Some(file), None, false, false, [FULL, FULL, 0], now);
    }
    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        key: &str,
        file: Option<String>,
        track: Option<u32>,
        music: bool,
        looped: bool,
        [from, to, time]: [i32; 3],
        now: u64,
    ) {
        self.stop(key);
        if file.is_none() && track.is_none() {
            return;
        }
        let used = |n: u32| self.voices.values().any(|own| own.channel == n) || self.ended.contains(&n);
        let channel = (0..64).map(|i| (self.next + i) % 64).find(|n| !used(*n)).unwrap_or(63);
        self.next = channel + 1;
        let own = Voice {
            channel,
            file: file.unwrap_or_default(),
            track,
            music,
            looped,
            begun: false,
            fresh: true,
            level: [from, to],
            since: now,
            length: time.max(0) as u64,
            fading: false,
            sent: 0.0,
        };
        self.voices.insert(key.to_owned(), own);
    }
    pub fn stop(&mut self, key: &str) {
        if let Some(own) = self.voices.remove(key) {
            self.ended.push(own.channel);
        }
    }
    /// Stops all music, or all sounds but voices.
    pub fn stop_kind(&mut self, music: bool) {
        let gone: Vec<String> =
            self.voices.iter().filter(|(key, own)| own.music == music && *key != VOICE).map(|(key, _)| key.clone()).collect();
        gone.iter().for_each(|key| self.stop(key));
    }
    pub fn stop_all(&mut self) {
        let all: Vec<String> = self.voices.keys().cloned().collect();
        all.iter().for_each(|key| self.stop(key));
    }
    pub fn fade(&mut self, key: &str, [from, to, time]: [i32; 3], ends: bool, now: u64) {
        if let Some(own) = self.voices.get_mut(key) {
            own.level = [from, to];
            own.since = now;
            own.length = time.max(0) as u64;
            own.fading = ends;
        }
    }
    pub fn playing(&self, key: &str) -> bool {
        self.voices.contains_key(key)
    }
    /// How loud the voice itself is now, whatever its volume, as mouths count
    /// it: half of what its samples are on the average.
    pub fn loudness(&self, h: &dyn HostServices) -> Result<i32> {
        let Some(own) = self.voices.get(VOICE).filter(|own| own.begun && !own.fresh) else { return Ok(0) };
        let [a, b] = h.audio_source_level(self.client, own.channel)?.unwrap_or_default();
        Ok(((a + b) / 4) as i32)
    }
    /// True for one that would never end.
    pub fn endless(&self, key: &str) -> bool {
        self.voices.get(key).is_some_and(|own| own.looped && !own.fading)
    }
    /// What goes on by itself, for saves, with its volume.
    pub fn lasting(&self) -> Vec<(String, i32)> {
        let lasting = self.voices.iter().filter(|(_, own)| own.looped && !own.fading);
        lasting.map(|(key, own)| (key.clone(), own.level[1])).collect()
    }
    /// Learns what has ended and sends what was asked for.
    pub fn update(&mut self, h: &mut dyn HostServices, files: &mut Files, now: u64) -> Result<()> {
        for failure in self.host.poll(h)? {
            log::warn!("rUGP: sound channel {} could not play", failure.channel);
        }
        for channel in self.ended.drain(..) {
            self.host.stop(h, channel, 0.0)?;
        }
        let mut gone = vec![];
        for (key, own) in &mut self.voices {
            let kind = if own.music { 0 } else if key == VOICE { 2 } else { 1 };
            let gain = own.volume(now).clamp(0, FULL) as f32 / FULL as f32 * self.levels[kind];
            if !own.begun {
                let bus = [PcmBus::Music, PcmBus::Sfx, PcmBus::Voice][kind];
                let parameters = AudioParameters { looping: own.looped, gain, bus, ..Default::default() };
                let channel = own.channel;
                let request = if own.file.is_empty() {
                    let number = own.track.unwrap_or(0);
                    let Some(path) = files.world.track(number) else {
                        log::warn!("rUGP: no track {number} of the disc");
                        gone.push(key.clone());
                        continue;
                    };
                    let source = AudioAsset { path, frame_limit: None };
                    AudioRequest::PlayAsset { channel, source, intro: None, parameters }
                } else {
                    let Some(bytes) = files.sound(&own.file)? else { continue };
                    let Some(bytes) = bytes else {
                        gone.push(key.clone());
                        continue;
                    };
                    let source = EncodedAudio { bytes, frame_limit: None };
                    AudioRequest::PlayResident { channel, source, intro: None, parameters }
                };
                if key == VOICE {
                    self.host.begin_metered(h, request, METER)?;
                } else {
                    self.host.begin(h, request)?;
                }
                (own.begun, own.sent) = (true, gain);
                continue;
            }
            if own.fresh {
                own.fresh = self.host.is_pending(own.channel);
                continue;
            }
            let over = own.fading && now >= own.since + own.length;
            if over || !self.host.is_pending(own.channel) && !h.audio_playing(self.client, own.channel)? {
                gone.push(key.clone());
            } else if gain != own.sent {
                self.host.gain(h, own.channel, gain, 0.0)?;
                own.sent = gain;
            }
        }
        gone.iter().for_each(|key| self.stop(key));
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        Ok(self.host.shutdown(h)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_replaces_music_and_goes_on_when_asked_again() {
        let mut sounds = Sounds::new(ClientId(1));
        let media = |music| Media { music, looped: true, file: None, track: Some(2) };
        sounds.play("a", &media(true), None, [FULL, FULL, 0], 0);
        sounds.play("x", &media(false), None, [0, 1024, 1000], 0);
        let channel = sounds.voices["a"].channel;
        sounds.play("a", &media(true), None, [FULL, FULL, 0], 5);
        assert_eq!(sounds.voices["a"].channel, channel);
        sounds.play("b", &media(true), None, [FULL, FULL, 0], 5);
        assert!(!sounds.playing("a") && sounds.playing("b") && sounds.playing("x"));
        assert_eq!(sounds.voices["x"].volume(500), 512);
        assert_eq!(sounds.lasting(), [("b".into(), FULL), ("x".into(), 1024)]);
        sounds.stop_kind(false);
        assert!(!sounds.playing("x"));
    }
}
