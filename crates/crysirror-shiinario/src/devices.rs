// SPDX-License-Identifier: MPL-2.0
//! The host's keys, clock, voices and movies, in the terms of [`Io`].

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, bail};
use crysirror_core::Error;
use crysirror_core::service::{
    AudioBalanceCommand, AudioParameters, AudioRequest, CivilTime, CivilTimeQuery, CivilTimeState,
    CivilTimeZoneQuery, CivilTimeZoneState, ControllerAxis, ControllerButton,
    ControllerInputSample, EncodedAudio, HostServices, MediaPhase, MediaRequest,
    MediaSourceOptions, MemoryAssetReader, PcmBus, PreparedAudioChannels, TextInputSessionHandle,
    TextInputSessionSpec, buttons, extended_keys,
};
use crysirror_core::state::ClientId;

use crate::bridge::{Film, Io, Play, SharedIo, Sound, Zone, frames, local};
use crate::vm::events::message;
use crate::vm::sound::Voice;
use crate::vm::{Joystick, LocalTime, MovieFrame};

const ALT: usize = 0x12;
const RETURN: usize = 0x0d;

/// Buttons of the host by virtual key. The mouse has numbers there too.
const KEYS: &[(u64, usize)] = &[
    (buttons::MOUSE_LEFT, 0x01),
    (buttons::MOUSE_RIGHT, 0x02),
    (buttons::MOUSE_MIDDLE, 0x04),
    (buttons::BACKSPACE, 0x08),
    (buttons::TAB, 0x09),
    (buttons::ENTER, RETURN),
    (buttons::SHIFT, 0x10),
    (buttons::CTRL, 0x11),
    (buttons::ALT, ALT),
    (buttons::ESCAPE, 0x1b),
    (buttons::SPACE, 0x20),
    (buttons::PAGE_UP, 0x21),
    (buttons::PAGE_DOWN, 0x22),
    (buttons::END, 0x23),
    (buttons::HOME, 0x24),
    (buttons::LEFT, 0x25),
    (buttons::UP, 0x26),
    (buttons::RIGHT, 0x27),
    (buttons::DOWN, 0x28),
    (buttons::INSERT, 0x2d),
    (buttons::DELETE, 0x2e),
    (buttons::KEY_0, 0x30),
    (buttons::KEY_1, 0x31),
    (buttons::KEY_2, 0x32),
    (buttons::KEY_3, 0x33),
    (buttons::KEY_4, 0x34),
    (buttons::KEY_5, 0x35),
    (buttons::KEY_6, 0x36),
    (buttons::KEY_7, 0x37),
    (buttons::KEY_8, 0x38),
    (buttons::KEY_9, 0x39),
    (buttons::KEY_A, 0x41),
    (buttons::KEY_B, 0x42),
    (buttons::KEY_C, 0x43),
    (buttons::KEY_D, 0x44),
    (buttons::KEY_E, 0x45),
    (buttons::KEY_F, 0x46),
    (buttons::KEY_H, 0x48),
    (buttons::KEY_I, 0x49),
    (buttons::KEY_J, 0x4a),
    (buttons::KEY_L, 0x4c),
    (buttons::KEY_M, 0x4d),
    (buttons::KEY_N, 0x4e),
    (buttons::KEY_Q, 0x51),
    (buttons::KEY_R, 0x52),
    (buttons::KEY_S, 0x53),
    (buttons::KEY_T, 0x54),
    (buttons::KEY_V, 0x56),
    (buttons::KEY_W, 0x57),
    (buttons::KEY_Z, 0x5a),
    (buttons::F1, 0x70),
    (buttons::F2, 0x71),
    (buttons::F3, 0x72),
    (buttons::F4, 0x73),
    (buttons::F5, 0x74),
    (buttons::F6, 0x75),
    (buttons::F7, 0x76),
    (buttons::F8, 0x77),
    (buttons::F9, 0x78),
    (buttons::F10, 0x79),
    (buttons::F11, 0x7a),
    (buttons::F12, 0x7b),
];
const MORE_KEYS: &[(u64, usize)] = &[
    (extended_keys::KEY_G, 0x47),
    (extended_keys::KEY_K, 0x4b),
    (extended_keys::KEY_O, 0x4f),
    (extended_keys::KEY_P, 0x50),
    (extended_keys::KEY_U, 0x55),
    (extended_keys::KEY_X, 0x58),
    (extended_keys::KEY_Y, 0x59),
];

/// A window message for the scripts, or Alt and Enter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Message(i32, i32, i32),
    Fullscreen,
}

fn stick(pad: &ControllerInputSample) -> Joystick {
    let axis = |a: ControllerAxis| pad.axes[a as usize];
    let held = |b: ControllerButton| pad.buttons[b as usize] >= 0.5;
    let mut x = axis(ControllerAxis::LeftX) + axis(ControllerAxis::DpadX);
    let mut y = -axis(ControllerAxis::LeftY) - axis(ControllerAxis::DpadY);
    x += f32::from(held(ControllerButton::DpadRight)) - f32::from(held(ControllerButton::DpadLeft));
    y += f32::from(held(ControllerButton::DpadDown)) - f32::from(held(ControllerButton::DpadUp));
    let place = |v: f32| ((v.clamp(-1., 1.) + 1.) * 32767.5) as i32;
    let buttons = pad.buttons[..ControllerButton::DpadUp as usize]
        .iter()
        .enumerate()
        .fold(0, |n, (k, v)| n | i32::from(*v >= 0.5) << k);
    Joystick { x: place(x), y: place(y), buttons }
}

#[derive(Default)]
pub struct Input {
    held: Vec<bool>,
    /// Time and place of the last left click.
    click: Option<(u64, (i32, i32))>,
}

impl Input {
    /// Take the step's input, and give the messages that it means.
    pub fn read(
        &mut self,
        io: &mut Io,
        host: &dyn HostServices,
        client: ClientId,
        input: crysirror_core::service::InputFrame,
    ) -> Vec<Event> {
        let sources = host.input_sources(client).ok();
        let more = sources.as_ref().map_or(0, |s| s.sources.extended_keys);
        io.joystick = sources.as_ref().and_then(|s| s.sources.controllers.first()).map(stick);
        self.update(io, input, more, host.now_ms())
    }

    fn update(
        &mut self,
        io: &mut Io,
        input: crysirror_core::service::InputFrame,
        more: u64,
        now: u64,
    ) -> Vec<Event> {
        let held = input.buttons_down | input.buttons_pressed;
        for &(bit, key) in KEYS {
            io.keys[key] = held & bit != 0;
        }
        for &(bit, key) in MORE_KEYS {
            io.keys[key] = more & bit != 0;
        }
        io.mouse = (input.pointer_x, input.pointer_y);
        let down = |k: usize| i32::from(io.keys[k]);
        io.mouse_buttons = down(1) | down(2) << 1 | down(4) << 2;
        let state = down(1) | down(2) << 1 | down(0x10) << 2 | down(0x11) << 3 | down(4) << 4;
        let at = message::point(io.mouse.0, io.mouse.1);
        self.held.resize(256, false);
        let mut events = Vec::new();
        for key in 0..256 {
            let on = io.keys[key];
            if std::mem::replace(&mut self.held[key], on) == on {
                continue;
            }
            let id = match (key, on) {
                (1, true) => {
                    let near = |a: i32, b: i32| a.abs_diff(b) <= 2;
                    let twice = self.click.take().is_some_and(|(then, p)| {
                        now - then <= 500 && near(p.0, io.mouse.0) && near(p.1, io.mouse.1)
                    });
                    if twice {
                        message::LEFT_DOUBLE
                    } else {
                        self.click = Some((now, io.mouse));
                        message::LEFT_DOWN
                    }
                }
                (1, false) => message::LEFT_UP,
                (2, true) => message::RIGHT_DOWN,
                (2, false) => message::RIGHT_UP,
                (4, true) => message::MIDDLE_DOWN,
                (4, false) => message::MIDDLE_UP,
                (RETURN, true) if io.keys[ALT] => {
                    events.push(Event::Fullscreen);
                    continue;
                }
                _ => {
                    let l = message::key(crate::vm::input::scan_of(key as i32), on, false);
                    let id = if on { message::KEY_DOWN } else { message::KEY_UP };
                    events.push(Event::Message(id, key as i32, l));
                    continue;
                }
            };
            events.push(Event::Message(id, state, at));
        }
        for (bit, turn) in [(buttons::WHEEL_UP, 120), (buttons::WHEEL_DOWN, -120)] {
            if input.buttons_pressed & bit != 0 {
                events.push(Event::Message(message::WHEEL, turn << 16 | state, at));
            }
        }
        events
    }
}

/// The clock on the wall, asked now and then.
#[derive(Default)]
pub struct Clock {
    query: Option<Box<dyn CivilTimeQuery>>,
    sample: Option<(CivilTime, u64)>,
    next: u64,
    zone: Option<Box<dyn CivilTimeZoneQuery>>,
    asked: bool,
}

impl Clock {
    pub fn poll(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
        zone: &Zone,
    ) -> Option<LocalTime> {
        let now = host.now_ms();
        if !std::mem::replace(&mut self.asked, true) {
            self.zone = host.begin_civil_timezone(client).ok();
        }
        match self.zone.as_mut().map(|z| z.poll()) {
            None | Some(Ok(CivilTimeZoneState::Pending)) => {}
            Some(answer) => {
                if let Ok(CivilTimeZoneState::Ready(found)) = answer {
                    *zone.borrow_mut() = Some(found);
                }
                self.zone = None;
            }
        }
        match self.query.as_mut().map(|q| q.poll()) {
            Some(Ok(CivilTimeState::Pending)) => {}
            Some(answer) => {
                if let Ok(CivilTimeState::Ready(time)) = answer {
                    self.sample = Some((time, now));
                }
                self.query = None;
            }
            None if now >= self.next => {
                self.next = now + 60_000;
                self.query = host.begin_civil_time(client).ok();
            }
            None => {}
        }
        let (time, then) = self.sample.as_ref()?;
        let ms = time.unix_ms + now.saturating_sub(*then) as i64;
        CivilTime::from_unix_ms(client, ms, time.utc_offset_seconds).map(|t| local(&t))
    }
}

/// Sound and movies of the scripts.
pub struct Devices {
    client: ClientId,
    audio: PreparedAudioChannels,
    /// Balance and speed that a voice gets when it is ready.
    voices: HashMap<Voice, Option<(i32, f32)>>,
    /// Last picture taken of every movie.
    films: HashMap<i32, Option<u64>>,
    text_input: Option<(TextInputSessionHandle, [i32; 4])>,
}

impl Devices {
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            audio: PreparedAudioChannels::new(client),
            voices: HashMap::new(),
            films: HashMap::new(),
            text_input: None,
        }
    }

    fn play(&mut self, host: &mut dyn HostServices, voice: Voice, play: Play) -> Result<()> {
        let parameters = AudioParameters {
            gain: play.gain,
            rate: play.speed,
            looping: play.how.looping,
            loop_start: frames(&play.file, play.how.loop_ms),
            start_ms: play.how.start_ms.into(),
            clamp_range: true,
            restart: true,
            bus: if play.music { PcmBus::Music } else { PcmBus::Sfx },
            ..Default::default()
        };
        let source = EncodedAudio { bytes: play.file, frame_limit: None };
        let channel = voice as u32;
        let request = if play.music {
            AudioRequest::Play { channel, source, intro: None, parameters }
        } else {
            AudioRequest::PlayResident { channel, source, intro: None, parameters }
        };
        self.audio.begin(host, request)?;
        self.voices.insert(voice, Some((play.pan, play.speed)));
        Ok(())
    }

    fn balance(&self, host: &mut dyn HostServices, voice: Voice, pan: i32) -> Result<()> {
        let command = AudioBalanceCommand::Set { db100: pan, cancel_track: true };
        host.submit_audio(self.client, AudioRequest::Balance { channel: voice as u32, command })?;
        Ok(())
    }

    fn sound(&mut self, host: &mut dyn HostServices, sound: Sound) -> Result<()> {
        match sound {
            Sound::Play(voice, play) => return self.play(host, voice, play),
            Sound::Stop(voice) => {
                if self.voices.remove(&voice).is_some() {
                    self.audio.stop(host, voice as u32, 0.)?;
                }
            }
            Sound::Pause(voice, on) if self.voices.contains_key(&voice) => {
                self.audio.pause(host, voice as u32, on, 0.)?;
            }
            Sound::Gain(voice, gain) if self.voices.contains_key(&voice) => {
                self.audio.gain(host, voice as u32, gain, 0.)?;
            }
            Sound::Pan(voice, pan) => match self.voices.get_mut(&voice) {
                Some(Some(later)) => later.0 = pan,
                Some(None) => self.balance(host, voice, pan)?,
                None => {}
            },
            Sound::Speed(voice, rate) => match self.voices.get_mut(&voice) {
                Some(Some(later)) => later.1 = rate,
                Some(None) => {
                    let channel = voice as u32;
                    host.submit_audio(self.client, AudioRequest::SetRate { channel, rate })?;
                }
                None => {}
            },
            Sound::Pause(..) | Sound::Gain(..) => {}
        }
        Ok(())
    }

    fn film(&mut self, host: &mut dyn HostServices, film: Film) -> Result<()> {
        let client = self.client;
        let request = match film {
            Film::Play { id, file, from_ms, gain } => {
                let options = MediaSourceOptions { looping: false, audio: true, gain };
                let reader = Arc::new(MemoryAssetReader(file));
                host.media_reader(client, id as u32, reader, options)?;
                self.films.insert(id, None);
                if from_ms == 0 {
                    return Ok(());
                }
                MediaRequest::Seek { id: id as u32, position_ms: from_ms.into() }
            }
            Film::Stop(id) => {
                if self.films.remove(&id).is_none() {
                    return Ok(());
                }
                MediaRequest::Remove { id: id as u32 }
            }
            Film::Pause(id, _) | Film::Gain(id, _) if !self.films.contains_key(&id) => {
                return Ok(());
            }
            Film::Pause(id, true) => MediaRequest::Pause { id: id as u32 },
            Film::Pause(id, false) => MediaRequest::Resume { id: id as u32 },
            Film::Gain(id, gain) => MediaRequest::SetGain { id: id as u32, gain },
        };
        host.media_request(client, request)?;
        Ok(())
    }

    /// What the interpreter left to do.
    pub fn run(&mut self, host: &mut dyn HostServices, io: &SharedIo) -> Result<()> {
        let (sounds, reels) = {
            let mut io = io.borrow_mut();
            (std::mem::take(&mut io.sounds), std::mem::take(&mut io.reels))
        };
        for s in sounds {
            self.sound(host, s)?;
        }
        for f in reels {
            self.film(host, f)?;
        }
        Ok(())
    }

    /// What became of the voices and the movies.
    pub fn observe(&mut self, host: &mut dyn HostServices, io: &SharedIo) -> Result<()> {
        let mut io = io.borrow_mut();
        for failure in self.audio.poll(host)? {
            let why = failure.error.unwrap_or_default();
            io.notes.push(format!("a sound cannot play: {why}"));
            self.audio.stop(host, failure.channel, 0.)?;
            self.voices.remove(&(failure.channel as Voice));
            io.playing.remove(&(failure.channel as Voice));
        }
        for voice in self.voices.keys().copied().collect::<Vec<_>>() {
            let channel = voice as u32;
            if self.audio.is_pending(channel) {
                continue;
            }
            if let Some((pan, rate)) = self.voices.insert(voice, None).flatten() {
                if pan != 0 {
                    self.balance(host, voice, pan)?;
                }
                host.submit_audio(self.client, AudioRequest::SetRate { channel, rate })?;
            }
            if !host.audio_info(self.client, channel)?.is_some_and(|i| i.source_playing) {
                self.audio.finished(channel);
                self.voices.remove(&voice);
                io.playing.remove(&voice);
            }
        }
        for (&id, seen) in &mut self.films {
            let Some(state) = io.films.get_mut(&id) else { continue };
            let info = host.media_info(self.client, id as u32)?;
            state.position = info.position_ms.min(i32::MAX as u64) as u32;
            state.ended = matches!(info.phase, MediaPhase::Ended | MediaPhase::Stopped);
            state.failed = info.phase == MediaPhase::Failed;
            if let Some(frame) = host.media_frame(self.client, id as u32)?
                && seen.replace(frame.revision) != Some(frame.revision)
            {
                let [width, height] = frame.size().map(|n| n as i32);
                let bgr = frame.rgba().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
                state.frame = Some(MovieFrame { width, height, bgr });
            }
        }
        Ok(())
    }

    /// Characters for an edit control.
    pub fn text_field(&mut self, host: &mut dyn HostServices, io: &SharedIo) -> Result<()> {
        let wanted = io.borrow().text_field;
        let spec = |area| TextInputSessionSpec {
            capture: true,
            cursor_area: Some(area),
            ..Default::default()
        };
        match (wanted, self.text_input) {
            (Some(area), None) => match host.open_text_input_session(self.client, spec(area)) {
                Ok(handle) => self.text_input = Some((handle, area)),
                Err(Error::Unsupported(_)) => {}
                Err(e) => bail!(e),
            },
            (Some(area), Some((handle, old))) if area != old => {
                host.configure_text_input_session(self.client, handle, spec(area))?;
                self.text_input = Some((handle, area));
            }
            (None, Some((handle, _))) => {
                self.text_input = None;
                host.release_text_input_session(self.client, handle)?;
            }
            _ => {}
        }
        if let Some((handle, _)) = self.text_input {
            let typed = host.take_text_input_committed(self.client, handle)?;
            io.borrow_mut().typed.push_str(&typed);
        }
        Ok(())
    }

    /// Let go of everything, whatever fails on the way.
    pub fn close(&mut self, host: &mut dyn HostServices) -> Result<()> {
        self.voices.clear();
        let mut result = self.audio.shutdown(host);
        if let Some((handle, _)) = self.text_input.take() {
            result = result.and(host.release_text_input_session(self.client, handle));
        }
        for (id, _) in self.films.drain() {
            let remove = MediaRequest::Remove { id: id as u32 };
            result = result.and(host.media_request(self.client, remove).map(drop));
        }
        Ok(result?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::InputFrame;

    fn frame(down: u64, pressed: u64) -> InputFrame {
        InputFrame { buttons_down: down, buttons_pressed: pressed, pointer_x: 5, pointer_y: 7 }
    }

    #[test]
    fn input_becomes_messages() {
        let (mut input, mut io) = (Input::default(), Io::default());
        let at = 7 << 16 | 5;
        let left = buttons::MOUSE_LEFT;
        assert_eq!(input.update(&mut io, frame(left, left), 0, 0), [Event::Message(0x201, 1, at)]);
        assert_eq!((io.mouse_buttons, io.keys[1]), (1, true));
        assert_eq!(input.update(&mut io, frame(left, 0), 0, 10), []);
        assert_eq!(input.update(&mut io, frame(0, 0), 0, 20), [Event::Message(0x202, 0, at)]);
        assert_eq!(input.update(&mut io, frame(left, left), 0, 99), [Event::Message(0x203, 1, at)]);
        input.update(&mut io, frame(0, 0), 0, 100);
        let wheel = frame(0, buttons::WHEEL_DOWN);
        assert_eq!(input.update(&mut io, wheel, 0, 200), [Event::Message(0x20a, -120 << 16, at)]);
        let keys = input.update(&mut io, frame(0, 0), extended_keys::KEY_X, 300);
        assert_eq!(keys, [Event::Message(0x100, 0x58, 1 | 0x2d << 16)]);
        input.update(&mut io, frame(buttons::ALT, 0), 0, 400);
        let both = frame(buttons::ALT | buttons::ENTER, 0);
        assert_eq!(input.update(&mut io, both, 0, 500), [Event::Fullscreen]);
    }

    #[test]
    fn sticks_use_the_windows_range() {
        let mut pad = ControllerInputSample::default();
        assert_eq!((stick(&pad).x, stick(&pad).buttons), (32767, 0));
        pad.axes[ControllerAxis::LeftY as usize] = 1.;
        pad.buttons[ControllerButton::East as usize] = 1.;
        pad.buttons[ControllerButton::DpadRight as usize] = 1.;
        let joy = stick(&pad);
        assert_eq!((joy.x, joy.y, joy.buttons), (65535, 0, 2));
    }
}
