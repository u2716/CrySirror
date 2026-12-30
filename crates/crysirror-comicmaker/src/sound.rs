// SPDX-License-Identifier: MPL-2.0
//! One channel for music and one for sounds, as the program has them.
use crate::files::Names;
use anyhow::Result;
use crysirror_core::{
    service::{AudioAsset, AudioParameters, AudioRequest, HostServices, PcmBus, PreparedAudioChannels},
    state::ClientId,
};

pub(crate) const MUSIC: usize = 0;
pub(crate) const SOUND: usize = 1;

#[derive(Clone, Default)]
struct Channel {
    name: String,
    /// Times it is still to be played after this one. `None` is for ever.
    again: Option<i32>,
    playing: bool,
    /// Begun, but not heard of by the mixer yet.
    fresh: bool,
}

pub(crate) struct Sounds {
    client: ClientId,
    host: PreparedAudioChannels,
    channels: [Channel; 2],
    start: [bool; 2],
    stop: [bool; 2],
    /// Out of a hundred.
    volumes: [i32; 2],
    changed: [bool; 2],
    pub enabled: [bool; 2],
}

impl Sounds {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            host: PreparedAudioChannels::new(client),
            channels: Default::default(),
            start: [false; 2],
            stop: [false; 2],
            volumes: [100; 2],
            changed: [false; 2],
            enabled: [true; 2],
        }
    }
    /// `times` below one is for ever.
    pub fn play(&mut self, n: usize, name: &str, times: i32) {
        self.stop(n);
        if name.is_empty() {
            return;
        }
        let again = (times >= 1).then(|| times - 1);
        let playing = self.enabled[n];
        self.channels[n] = Channel { name: name.to_owned(), again, playing, fresh: playing };
        self.start[n] = playing;
    }
    pub fn stop(&mut self, n: usize) {
        self.stop[n] |= self.channels[n].playing;
        self.start[n] = false;
        self.channels[n] = Channel::default();
    }
    pub fn playing(&self, n: usize) -> bool {
        self.channels[n].playing
    }
    /// What was asked for last and how often it still plays, for saves.
    pub fn music(&self) -> Option<(&str, i32)> {
        let own = &self.channels[MUSIC];
        (!own.name.is_empty()).then_some((&own.name, own.again.map_or(0, |n| n + 1)))
    }
    pub fn volume(&self, n: usize) -> i32 {
        self.volumes[n]
    }
    pub fn set_volume(&mut self, n: usize, volume: i32) {
        self.volumes[n] = volume.clamp(0, 100);
        self.changed[n] = true;
    }
    /// Music that was asked for begins when it is switched on again.
    pub fn enable(&mut self, n: usize, on: bool) {
        if self.enabled[n] == on {
            return;
        }
        self.enabled[n] = on;
        let own = &mut self.channels[n];
        if !on {
            self.stop[n] |= own.playing;
            (own.playing, self.start[n]) = (false, false);
        } else if n == MUSIC && !own.name.is_empty() {
            (own.playing, own.fresh, self.start[n]) = (true, true, true);
        }
    }

    fn gain(&self, n: usize) -> f32 {
        self.volumes[n] as f32 / 100.0
    }
    /// Learns what has ended and sends what was asked for.
    pub fn update(&mut self, h: &mut dyn HostServices, names: &Names) -> Result<()> {
        for failure in self.host.poll(h)? {
            log::warn!("Comic Maker: sound channel {} could not play", failure.channel);
        }
        for n in [MUSIC, SOUND] {
            let channel = n as u32;
            if std::mem::take(&mut self.stop[n]) {
                self.host.stop(h, channel, 0.0)?;
            }
            let own = &mut self.channels[n];
            if own.playing && !self.start[n] {
                if own.fresh {
                    own.fresh = false;
                } else if !self.host.is_pending(channel) && !h.audio_playing(self.client, channel)? {
                    match &mut own.again {
                        Some(0) | None => own.playing = false,
                        Some(again) => {
                            *again -= 1;
                            (self.start[n], own.fresh) = (true, true);
                        }
                    }
                }
            }
            let gain = self.gain(n);
            if std::mem::take(&mut self.start[n]) {
                let own = &mut self.channels[n];
                let Some(path) = names.find(&own.name)? else {
                    log::warn!("Comic Maker: no sound {}", own.name);
                    own.playing = false;
                    continue;
                };
                let bus = if n == MUSIC { PcmBus::Music } else { PcmBus::Sfx };
                let parameters = AudioParameters { looping: own.again.is_none(), gain, bus, ..Default::default() };
                let source = AudioAsset { path, frame_limit: None };
                self.host.begin(h, AudioRequest::PlayAsset { channel, source, intro: None, parameters })?;
                self.changed[n] = false;
            } else if std::mem::take(&mut self.changed[n]) && self.channels[n].playing {
                self.host.gain(h, channel, gain, 0.0)?;
            }
        }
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
    fn music_that_is_switched_off_is_remembered() {
        let mut sounds = Sounds::new(ClientId(1));
        sounds.enable(MUSIC, false);
        sounds.play(MUSIC, "a.mid", 0);
        assert!(!sounds.playing(MUSIC));
        assert_eq!(sounds.music(), Some(("a.mid", 0)));
        sounds.enable(MUSIC, true);
        assert!(sounds.playing(MUSIC));
        sounds.play(MUSIC, "b.mid", 3);
        assert_eq!(sounds.music(), Some(("b.mid", 3)));
        sounds.stop(MUSIC);
        assert_eq!(sounds.music(), None);
    }
}
