// SPDX-License-Identifier: MPL-2.0
//! Music, sounds and voices.

use super::no_such;
use crate::{engine::Engine, files::Mount, sound::channel, vars::*, vm::Flow};
use anyhow::{Result, ensure};

/// No music or repeating sound.
const NONE: i32 = 0xFFFF;
/// Music and sounds end within a second.
const FADE_MS: f32 = 1000.0;
const CHANNELS: usize = 3;

impl Engine {
    pub(super) fn sound_instruction(&mut self, code: u8) -> Result<Flow> {
        match code {
            // BGMplay
            0x21 => {
                let kind = self.byte()?;
                let track = self.arg()?;
                if kind == 2 {
                    // A second track of unknown use.
                    self.arg()?;
                }
                if self.vars[SW_BGMREQNO] != track {
                    self.vars[SW_BGMREQNO] = track;
                    self.save.unlock_track(track);
                    self.play(channel::MUSIC, Mount::Music, track, kind != 0);
                }
            }
            // BGMstop: this game has one music channel.
            0x22 => {
                self.byte()?;
                self.sounds.stop(channel::MUSIC, FADE_MS);
                self.vars[SW_BGMREQNO] = NONE;
            }
            // SEplay
            0x23 => {
                let at = self.channel()?;
                let kind = if self.vm.external_text() {
                    self.byte()?
                } else {
                    0
                };
                ensure!(kind <= 2, "unsupported SEplay operation {kind}");
                if kind == 2 {
                    self.sounds.pause(channel::SOUND + at, false);
                    return Ok(Flow::Next);
                }
                let [sound, looping] = self.args()?;
                let looping = looping != 0;
                self.vars[SW_SEREQNO + at] = if looping { sound } else { NONE };
                self.play(channel::SOUND + at, Mount::Sound, sound, looping);
                if kind == 1 {
                    self.sounds.pause(channel::SOUND + at, true);
                }
            }
            // SEstop
            0x24 => {
                let at = self.channel()?;
                self.sounds.stop(channel::SOUND + at, FADE_MS);
                self.vars[SW_SEREQNO + at] = NONE;
            }
            // The multilingual edition has a separate system sound CPK.
            0x26 if self.vm.external_wave => {
                let sound = self.arg()?;
                self.play(channel::INTERFACE, Mount::SystemSound, sound, false);
            }
            0x27 if self.vm.external_wave => self.sounds.stop(channel::INTERFACE, 0.),
            // The inline edition has no archive for these sounds.
            0x26 => {
                self.arg()?;
                return self.left_out("sounds of the interface (00 26)");
            }
            0x27 => {}
            // BGMflag
            0x2C => {
                let track = self.arg()?;
                self.save.unlock_track(track);
            }
            // VoicePlay
            0x37 => {
                let at = self.channel()?;
                let voice = self.arg()?;
                let looping = self.vm.external_text() && self.arg()? != 0;
                self.play(channel::VOICE + at, Mount::Voice, voice, looping);
            }
            // VoiceStop
            0x38 => {
                let at = self.channel()?;
                let fade = if self.vm.external_text() {
                    self.arg()?.max(0) as f32
                } else {
                    0.
                };
                self.sounds.stop(channel::VOICE + at, fade);
            }
            // The pinned reference only reads the channel. Preparation
            // and playback completion are different events.
            0x39 | 0x3C => {
                self.byte()?;
                return self.left_out(if code == 0x39 {
                    "VoicePlayWait (00 39)"
                } else {
                    "SEplayWait (00 3C)"
                });
            }
            // BGMduelPlay: two tracks to change between. Only their marks are known.
            0x3A => {
                match self.byte()? {
                    0 => {
                        let [first, second] = self.args()?;
                        self.save.unlock_track(first);
                        self.save.unlock_track(second);
                    }
                    2 | 3 => {
                        self.arg()?;
                    }
                    _ => {}
                }
                return self.left_out("two tracks at once (00 3A)");
            }
            // SNDpause
            0x3B => {
                let paused = self.byte()? != 0;
                for at in channel::SOUND..channel::BACKLOG {
                    self.sounds.pause(at, paused);
                }
            }
            0x3E => {
                for i in 0..channel::COUNT {
                    self.sounds.stop(i, 0.);
                }
                self.vars[SW_BGMREQNO] = NONE;
                for i in 0..CHANNELS {
                    self.vars[SW_SEREQNO + i] = NONE;
                }
            }
            0x3F => return self.left_out("SNDloadStop (00 3F)"),
            // The reference leaves BGMstopWait empty. Wait only on a
            // requested stop. A replacement loop must not trap the thread.
            0x40 => {
                if self.sounds.playing[channel::MUSIC].is_some_and(|p| p.stopping) {
                    return Ok(Flow::Retry);
                }
            }
            // SysVoicePlay: without a known archive.
            0x4D => {
                self.byte()?;
                self.arg()?;
                return self.left_out("system voices (00 4D)");
            }
            _ => return no_such(0, code),
        }
        Ok(Flow::Next)
    }

    fn channel(&mut self) -> Result<usize> {
        let channel = usize::from(self.byte()?);
        ensure!(channel < CHANNELS, "sound channel {channel}");
        Ok(channel)
    }

    /// A missing file only ends what the channel played.
    pub(super) fn play(&mut self, channel: usize, mount: Mount, id: i32, looping: bool) {
        if self.has(mount, id) {
            self.sounds.play(channel, mount, id, looping);
        } else {
            self.sounds.stop(channel, 0.0);
        }
    }
}
