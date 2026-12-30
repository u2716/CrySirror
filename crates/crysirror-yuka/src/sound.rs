// SPDX-License-Identifier: MPL-2.0
//! Native sound numbers, their groups and the volumes both multiply.
use crate::{assets::Found, settings::Profile};
use anyhow::Result;
use crysirror_core::{
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, PcmBus, PreparedAudioChannels,
    },
    state::ClientId,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Sound {
    pub name: String,
    #[serde(skip)]
    pub found: Option<Arc<Found>>,
    pub looping: bool,
    pub volume: i32,
    #[serde(default)]
    pub silent: bool,
    /// Started and not stopped since; the mixer knows when it has finished.
    pub on: bool,
    /// Plays once until another file is loaded.
    pub once: bool,
    pub spent: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Group {
    pub range: [i32; 2],
    pub volume: i32,
    pub silent: bool,
    /// 1 both, else bit 2 is not started while skipping, bit 4 holds the
    /// automatic page turn while it plays.
    pub voice: i32,
}

const MUSIC: u32 = 1 << 20;

pub(crate) struct Sounds {
    client: ClientId,
    pub list: BTreeMap<i32, Sound>,
    pub groups: BTreeMap<i32, Group>,
    /// Starting a sound of the group silences the others of the targets.
    pub restrain: Option<(i32, Vec<i32>)>,
    pub music: Option<String>,
    /// The skip group is muted right now.
    pub skipping: bool,
    channels: PreparedAudioChannels,
}

impl Sounds {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            list: BTreeMap::new(),
            groups: BTreeMap::new(),
            restrain: None,
            music: None,
            skipping: false,
            channels: PreparedAudioChannels::new(client),
        }
    }
    fn channel(id: i32) -> u32 {
        id.rem_euclid(1 << 20) as u32
    }
    fn within(&self, id: i32) -> impl Iterator<Item = (&i32, &Group)> {
        self.groups
            .iter()
            .filter(move |(_, group)| (group.range[0]..=group.range[1]).contains(&id))
    }
    pub fn is_voice(&self, id: i32, bit: i32) -> bool {
        self.within(id)
            .any(|(_, group)| group.voice == 1 || group.voice & bit != 0)
    }
    pub fn in_group(&self, id: i32, number: i32) -> bool {
        self.within(id).any(|(n, _)| *n == number)
    }
    fn gain(&self, id: i32, profile: &Profile) -> f32 {
        let Some(sound) = self.list.get(&id) else {
            return 0.0;
        };
        if sound.silent {
            return 0.0;
        }
        let mut gain = sound.volume as f32 / 1000.0;
        for (number, group) in self.within(id) {
            gain *= group.volume as f32 / 1000.0;
            if group.silent || self.skipping && profile.skip_silent_group == Some(*number) {
                return 0.0;
            }
        }
        profile.sound_gain(gain)
    }
    pub fn load(&mut self, id: i32, name: &str, found: Option<Arc<Found>>) {
        if found.is_none() && !name.is_empty() {
            log::warn!("Yuka: no sound file {name}");
        }
        self.list.insert(
            id,
            Sound {
                name: name.to_owned(),
                found,
                looping: false,
                volume: 1000,
                silent: false,
                on: false,
                once: false,
                spent: false,
            },
        );
    }
    pub fn play(&mut self, h: &mut dyn HostServices, id: i32, profile: &Profile) -> Result<()> {
        if let Some((group, targets)) = self.restrain.clone()
            && self.in_group(id, group)
        {
            let others: Vec<i32> = self
                .list
                .iter()
                .filter(|(n, sound)| {
                    sound.on && **n != id && targets.iter().any(|t| self.in_group(**n, *t))
                })
                .map(|(n, _)| *n)
                .collect();
            for other in others {
                self.stop(h, other, 100)?;
            }
        }
        let gain = self.gain(id, profile);
        let bus = if self.is_voice(id, 4) {
            PcmBus::Voice
        } else if self.list.get(&id).is_some_and(|sound| sound.looping) {
            PcmBus::Music
        } else {
            PcmBus::Sfx
        };
        let Some(sound) = self.list.get_mut(&id) else {
            return Ok(());
        };
        if sound.once && sound.spent {
            return Ok(());
        }
        let Some(found) = &sound.found else {
            return Ok(());
        };
        sound.on = true;
        sound.spent = true;
        self.channels.begin(
            h,
            AudioRequest::PlayAsset {
                channel: Self::channel(id),
                source: AudioAsset {
                    path: found.path.clone(),
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    looping: sound.looping,
                    gain,
                    bus,
                    ..Default::default()
                },
            },
        )?;
        Ok(())
    }
    pub fn stop(&mut self, h: &mut dyn HostServices, id: i32, fade_ms: i32) -> Result<()> {
        if let Some(sound) = self.list.get_mut(&id)
            && sound.on
        {
            sound.on = false;
            self.channels
                .stop(h, Self::channel(id), fade_ms.max(0) as f32)?;
        }
        Ok(())
    }
    pub fn delete(&mut self, h: &mut dyn HostServices, id: i32, fade_ms: i32) -> Result<()> {
        self.stop(h, id, fade_ms)?;
        self.list.remove(&id);
        Ok(())
    }
    pub fn stop_all(&mut self, h: &mut dyn HostServices, fade_ms: i32) -> Result<()> {
        for id in self.list.keys().copied().collect::<Vec<_>>() {
            self.stop(h, id, fade_ms)?;
        }
        Ok(())
    }
    /// Ends what is being said.
    pub fn stop_voices(&mut self, h: &mut dyn HostServices, fade_ms: i32) -> Result<()> {
        for id in self.list.keys().copied().collect::<Vec<_>>() {
            if self.is_voice(id, 4) {
                self.stop(h, id, fade_ms)?;
            }
        }
        Ok(())
    }
    pub fn playing(&self, h: &dyn HostServices, id: i32) -> Result<bool> {
        let channel = Self::channel(id);
        Ok(self.list.get(&id).is_some_and(|sound| sound.on)
            && (self.channels.is_pending(channel) || h.audio_playing(self.client, channel)?))
    }
    pub fn speaking(&self, h: &dyn HostServices) -> Result<bool> {
        for id in self.list.keys() {
            if self.is_voice(*id, 4)
                && !self.within(*id).any(|(_, group)| group.silent)
                && self.playing(h, *id)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Sends the current volume of every sound `which` picks.
    pub fn refresh(
        &mut self,
        h: &mut dyn HostServices,
        profile: &Profile,
        fade_ms: i32,
        which: impl Fn(&Self, i32) -> bool,
    ) -> Result<()> {
        for id in self.list.keys().copied().collect::<Vec<_>>() {
            if self.list[&id].on && which(self, id) {
                let gain = self.gain(id, profile);
                self.channels
                    .gain(h, Self::channel(id), gain, fade_ms.max(0) as f32)?;
            }
        }
        Ok(())
    }
    pub fn play_music(
        &mut self,
        h: &mut dyn HostServices,
        name: &str,
        found: Option<Arc<Found>>,
    ) -> Result<()> {
        let Some(found) = found else {
            log::warn!("Yuka: no music file {name}");
            return Ok(());
        };
        self.music = Some(name.to_owned());
        self.channels.begin(
            h,
            AudioRequest::PlayAsset {
                channel: MUSIC,
                source: AudioAsset {
                    path: found.path.clone(),
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    looping: true,
                    bus: PcmBus::Music,
                    ..Default::default()
                },
            },
        )?;
        Ok(())
    }
    pub fn stop_music(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.music.take().is_some() {
            self.channels.stop(h, MUSIC, 0.0)?;
        }
        Ok(())
    }
    pub fn poll(&mut self, h: &mut dyn HostServices) -> Result<()> {
        for failure in self.channels.poll(h)? {
            log::warn!("Yuka sound {}: {:?}", failure.channel, failure.error);
            let channel = failure.channel;
            for (id, sound) in &mut self.list {
                sound.on &= Self::channel(*id) != channel;
            }
        }
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.list.clear();
        self.music = None;
        Ok(self.channels.shutdown(h)?)
    }
}
