// SPDX-License-Identifier: MPL-2.0
//! Sound numbers, groups, music sequences and movies.
use super::{Answer, Args};
use crate::{
    sound::Group,
    vm::{Flow, Player},
    wait::Wait,
};
use crysirror_core::service::HostServices;

const NONE: Answer = Ok(Some(Flow::NONE));

impl Player {
    pub(super) fn sound(&mut self, h: &mut dyn HostServices, op: &str, a: Args) -> Answer {
        let id = a.n(0);
        let count = a.len();
        let profile = self.profile.clone();
        match op {
            "SoundLoad" | "SoundLoadStream" => {
                let name = a.s(1);
                if let Some(flow) = self.need([name.as_str()])? {
                    return Ok(Some(flow));
                }
                self.sounds.stop(h, id, 0)?;
                let found = self.found(&name);
                self.sounds.load(id, &name, found);
            }
            "SoundDelete" => self.sounds.delete(h, id, 0)?,
            "SoundDeleteToFade" => {
                let ms = a.some(1).unwrap_or(1000);
                self.sounds.delete(h, id, ms)?;
            }
            "SoundPlay" | "SoundPlayLoop" | "SoundPlayOneOnly" => {
                let name = (count >= 2).then(|| a.s(1));
                if let Some(name) = &name {
                    if let Some(flow) = self.need([name.as_str()])? {
                        return Ok(Some(flow));
                    }
                    if self.sounds.is_voice(id, 4) && std::mem::take(&mut self.key_waited) {
                        self.sounds.stop_voices(h, 100)?;
                    }
                    self.sounds.stop(h, id, 0)?;
                    let found = self.found(name);
                    self.sounds.load(id, name, found);
                    let recorded = self
                        .settings
                        .history_groups
                        .iter()
                        .any(|group| self.sounds.in_group(id, *group));
                    if recorded && self.in_story() {
                        self.history.voices.push(name.clone());
                    }
                }
                if let Some(sound) = self.sounds.list.get_mut(&id) {
                    if op == "SoundPlayLoop" {
                        sound.looping = true;
                    }
                    sound.once = op == "SoundPlayOneOnly";
                }
                let looping = self.sounds.list.get(&id).is_some_and(|s| s.looping);
                let silent = self.skipping() && self.sounds.is_voice(id, 2) || self.modes.no_draw;
                if looping || !silent {
                    self.sounds.play(h, id, &profile)?;
                }
            }
            "SoundStop" => {
                let ms = if self.skipping() { 0 } else { 1000 };
                self.sounds.stop(h, id, a.some(1).unwrap_or(ms))?;
            }
            "SoundStopToFade" => self.sounds.stop(h, id, a.some(1).unwrap_or(1000))?,
            "SoundStopALL" => self.sounds.stop_all(h, 500)?,
            "SoundLoopSet" => {
                if let Some(sound) = self.sounds.list.get_mut(&id) {
                    sound.looping = count < 2 || a.n(1) != 0;
                }
            }
            "SoundLoopGet" => {
                let looping = self.sounds.list.get(&id).is_some_and(|s| s.looping);
                return Ok(Some(Flow::number(looping)));
            }
            "SoundVolume" | "SoundVolumeToFade" => {
                let Some(sound) = self.sounds.list.get_mut(&id) else {
                    return Ok(Some(Flow::number(0)));
                };
                if let Some(volume) = a.some(1) {
                    sound.volume = volume.clamp(0, 1000);
                }
                let volume = sound.volume;
                let ms = if op == "SoundVolume" {
                    0
                } else {
                    a.some(2).unwrap_or(1000)
                };
                self.sounds.refresh(h, &profile, ms, |_, n| n == id)?;
                return Ok(Some(Flow::number(volume)));
            }
            "SoundSilentSet" => {
                if let Some(sound) = self.sounds.list.get_mut(&id) {
                    sound.silent = a.n(1) != 0;
                }
                self.sounds.refresh(h, &profile, 0, |_, n| n == id)?;
            }
            "SoundSilentGet" => {
                let silent = self.sounds.list.get(&id).is_some_and(|s| s.silent);
                return Ok(Some(Flow::number(silent)));
            }
            "SoundPlayWait" => return Ok(Some(Flow::Wait(Wait::Sound(id)))),
            "SoundPlayCheck" => {
                // 0 is not loaded or silent, 1 plays, 2 plays again and again.
                let looping = self.sounds.list.get(&id).is_some_and(|s| s.looping);
                let state = match self.sounds.playing(h, id)? {
                    false => 0,
                    true => 1 + i32::from(looping),
                };
                return Ok(Some(Flow::number(state)));
            }
            "SoundGroupSet" => {
                if id >= 0 {
                    let group = self.sounds.groups.entry(id).or_insert(Group {
                        range: [0, -1],
                        volume: 1000,
                        silent: false,
                        voice: 0,
                    });
                    group.range = [a.n(1), a.n(2)];
                }
            }
            "SoundGroupVolumeSet" | "SoundGroupVolumeSetToFade" | "SoundGroupVolumeGet" => {
                let Some(group) = self.sounds.groups.get_mut(&id) else {
                    return Ok(Some(Flow::number(0)));
                };
                if op != "SoundGroupVolumeGet"
                    && let Some(volume) = a.some(1)
                {
                    group.volume = volume.clamp(0, 1000);
                }
                let volume = group.volume;
                let ms = if op == "SoundGroupVolumeSetToFade" {
                    a.some(2).unwrap_or(1000)
                } else {
                    0
                };
                self.sounds
                    .refresh(h, &profile, ms, |sounds, n| sounds.in_group(n, id))?;
                return Ok(Some(Flow::number(volume)));
            }
            "SoundGroupSilentSet" | "SoundGroupSilentSetToFade" | "SoundGroupSilentGet" => {
                let Some(group) = self.sounds.groups.get_mut(&id) else {
                    return Ok(Some(Flow::number(0)));
                };
                if op != "SoundGroupSilentGet"
                    && let Some(silent) = a.some(1)
                {
                    group.silent = silent != 0;
                }
                let silent = group.silent;
                let ms = if op == "SoundGroupSilentSetToFade" {
                    a.some(2).unwrap_or(1000)
                } else {
                    0
                };
                self.sounds
                    .refresh(h, &profile, ms, |sounds, n| sounds.in_group(n, id))?;
                return Ok(Some(Flow::number(silent)));
            }
            "SoundGroupAutomodeSkipSet" | "SoundGroupAutomodeSkipGet" => {
                let Some(group) = self.sounds.groups.get_mut(&id) else {
                    return Ok(Some(Flow::number(0)));
                };
                if op == "SoundGroupAutomodeSkipSet" {
                    group.voice = a.some(1).unwrap_or(1);
                }
                let voice = group.voice;
                return Ok(Some(Flow::number(voice)));
            }
            "SoundGroupRestrainTarget" => {
                self.sounds.restrain = (count >= 2).then(|| (id, a.list(1)));
            }
            "MIDIPlay" => {
                let name = a.s(0);
                if let Some(flow) = self.need([name.as_str()])? {
                    return Ok(Some(flow));
                }
                let found = self.found(&name);
                self.sounds.stop_music(h)?;
                self.sounds.play_music(h, &name, found)?;
            }
            "MIDIStop" => self.sounds.stop_music(h)?,
            // There is no disc; the original goes on without one as well.
            "CDPlayMode" | "CD" | "CDNameSet" | "CDWait" | "CDSilentSet" => {}
            "CDPlayTime" | "CDSilentGet" => return Ok(Some(Flow::number(0))),
            "MoviePlay" => {
                let movie = Wait::movie(self, &a.s(0))?;
                return Ok(Some(Flow::Wait(movie)));
            }
            "MovieVolumeSet" => {
                self.settings.movie_volume = id.clamp(0, 1000);
                return Ok(Some(Flow::number(self.settings.movie_volume)));
            }
            "MovieVolumeGet" => return Ok(Some(Flow::number(self.settings.movie_volume))),
            _ => return Ok(None),
        }
        NONE
    }
}
