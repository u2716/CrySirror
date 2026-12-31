// SPDX-License-Identifier: MPL-2.0
//! ADV input and audio scheduling. A delayed voice uses the same prepared
//! sound bank as an immediate one. Poll the host for completion, never infer
//! the length of an utterance from its text or the frame count.
use super::*;
use crysirror_core::service::buttons as b;

#[derive(Default, Serialize, Deserialize)]
struct Voice {
    mute_next: bool,
    #[serde(default)]
    next_scale: Option<u32>,
    #[serde(default)]
    current_scale: Option<u32>,
    held: Option<(u32, i32)>,
    delayed: Option<(u32, i32, u32)>,
    starting: Option<bool>,
    #[serde(default)]
    looping: bool,
    #[serde(default)]
    delayed_start: bool,
    #[serde(default)]
    background: Option<(u32, u32)>,
    #[serde(default)]
    suspended: bool,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Messages {
    #[serde(default)]
    pub(super) publication: text::Publication,
    #[serde(default)]
    pub(super) choices: window::Choices,
    #[serde(default)]
    pageless: bool,
    #[serde(default)]
    replay: std::collections::VecDeque<(usize, u32, i32)>,
    // None is the native initial selector, distinct from selecting slot zero.
    pub(super) layout: Option<u32>,
    skip: bool,
    suspend: bool,
    held_blocked: bool,
    key_skip: bool,
    #[serde(default)]
    read_skip: bool,
    #[serde(default)]
    fast: bool,
    advance_wheel: i32,
    auto: bool,
    option: i32,
    offset: i32,
    time: [Option<i32>; 2],
    pitch: [i32; 2],
    voiced: bool,
    // Loaded samples outlive a page and 1bc. Only plays on this page
    // should participate in clearing Auto's voice flag on indexed stop.
    #[serde(default)]
    voiced_channels: u8,
    timer: Option<(bool, u32)>,
    voices: [Voice; 3],
    delays: [Option<(bool, u32)>; 10],
    #[serde(default)]
    extra_delays: [Option<(bool, u32)>; 22],
}
impl Messages {
    pub(crate) fn voice_scale(&self, channel: u32) -> u32 {
        self.voice_override(channel).unwrap_or(10000)
    }
    pub(crate) fn voice_override(&self, channel: u32) -> Option<u32> {
        channel
            .checked_sub(12)
            .and_then(|n| self.voices.get(n as usize))
            .and_then(|v| v.current_scale)
    }
    pub(super) fn take_pageless_wait(&mut self) -> bool {
        std::mem::take(&mut self.pageless)
    }
    pub(super) fn advance_on_reveal_wheel(&self) -> bool {
        self.advance_wheel & 1 != 0
    }
    pub(super) fn replay(
        &mut self,
        mut voices: impl Iterator<Item = (usize, u32, i32)>,
    ) -> Option<(u32, u32)> {
        self.replay.clear();
        let (n, id, variant) = voices.next()?;
        let voice = self.voices.get_mut(n)?;
        voice.looping = variant & 1 != 0;
        voice.delayed_start = false;
        voice.starting = Some(false);
        self.replay.extend(voices.map(|(n, id, _)| (n, id, 0)));
        Some((12 + n as u32, id))
    }
    fn next_replay(&mut self, playing: [bool; 3], loads: &mut Vec<(u32, u32)>) {
        if let Some(&(n, file, variant)) = self.replay.front()
            && n < self.voices.len()
            && !playing[n]
            && self.voices[n].starting.is_none()
        {
            self.replay.pop_front();
            let v = &mut self.voices[n];
            v.looping = variant & 1 != 0;
            v.delayed_start = false;
            v.starting = Some(false);
            loads.push((12 + n as u32, file));
        }
    }

    pub(super) fn refresh_read(&mut self, enabled: bool, known: bool, wait: bool) {
        if !enabled {
            self.read_skip = false;
        } else if known {
            self.read_skip = true;
            self.fast = true;
        } else if !self.skip {
            self.read_skip = false;
        }
        if wait {
            if !self.read_skip && !self.key_skip {
                self.fast = false;
            }
            if self.skip && !self.suspend {
                self.fast = true;
            }
        }
    }
    pub(super) fn reset_input(&mut self) {
        self.fast = false;
        self.key_skip = false;
        self.held_blocked = true;
    }
    pub(super) fn skipping(&self) -> bool {
        (self.skip && !self.suspend) || self.fast || self.key_skip
    }
    fn base(&self, i: usize) -> i32 {
        self.time[i].unwrap_or([500, 2000][i])
    }
    pub(super) fn arm(&mut self, count: usize) {
        let selector = usize::from(!self.voiced);
        let glyphs = (count as i64 - i64::from(self.offset)).max(0);
        let ms = (i64::from(self.base(selector)) + i64::from(self.pitch[selector]) * glyphs)
            .clamp(0, u32::MAX as i64) as u32;
        self.timer = self.auto.then_some((
            self.voiced && self.option & 1 == 0,
            if ms == 0 { 100 } else { ms },
        ));
        self.voiced = false;
        self.voiced_channels = 0;
    }
    pub fn input(
        &mut self,
        keys: u64,
        held: u32,
        waiting: bool,
        revealing: bool,
        playing: bool,
        dt: u32,
    ) -> bool {
        let down = held & (1 << 6) != 0;
        if revealing && !down {
            self.held_blocked = false;
        }
        self.key_skip = down && !self.held_blocked;
        if !(waiting || revealing) {
            self.timer = None;
            return false;
        }
        if self.skipping()
            || keys & b::WHEEL_DOWN != 0
                && self.advance_wheel & (if revealing { 1 } else { 3 }) != 0
        {
            self.timer = None;
            return true;
        }
        if waiting && let Some((after_voice, remaining)) = &mut self.timer {
            if *after_voice && playing {
                return false;
            }
            *remaining = remaining.saturating_sub(dt);
            if *remaining == 0 {
                self.timer = None;
                return true;
            }
        }
        false
    }
    fn play(&mut self, n: usize, resource: u32, variant: i32) -> Option<u32> {
        let skip = self.skipping();
        let voice = &mut self.voices[n];
        self.voiced = true;
        self.voiced_channels |= 1 << n;
        if skip {
            voice.held = Some((resource, variant));
            return None;
        }
        voice.held = None;
        voice.current_scale = voice.next_scale.take();
        voice.looping = variant != 0;
        voice.delayed_start = false;
        voice.starting = Some(std::mem::take(&mut voice.mute_next));
        Some(resource)
    }
    pub fn cancel(&mut self, ch: u32) {
        if let Some(delay) = self.delays.get_mut(ch as usize) {
            *delay = None;
        }
        if ch == 10 || (15..=35).contains(&ch) {
            self.extra_delays[if ch == 10 { 0 } else { ch as usize - 14 }] = None;
        }
        if (12..=14).contains(&ch) {
            self.voices[(ch - 12) as usize] = Voice::default();
        }
    }
    pub(crate) fn foreground(&self, playing: [bool; 3]) -> bool {
        playing
            .into_iter()
            .zip(&self.voices)
            .any(|(active, v)| active && v.background.is_none())
    }
    pub(crate) fn duck_start(&self, channel: u32) -> Option<bool> {
        let v = self.voices.get(channel.checked_sub(12)? as usize)?;
        v.background.is_none().then_some(v.delayed_start)
    }
    pub(crate) fn pause_background(&mut self, playing: [bool; 3]) -> Vec<u32> {
        let mut pause = Vec::new();
        for (i, v) in self.voices.iter_mut().enumerate() {
            if let Some((resource, delay)) = v.background
                && (0..3).any(|j| j != i && playing[j])
            {
                if playing[i] && !v.suspended {
                    pause.push(12 + i as u32);
                    v.suspended = true;
                }
                v.delayed = Some((resource, 3, delay));
            }
        }
        pause
    }
    pub fn due(&mut self, dt: u32, playing: [bool; 3]) -> Vec<(u32, u32)> {
        let mut loads = vec![];
        for n in 0..3 {
            let mut scheduled = false;
            let mut start = None;
            if !self.skipping() {
                start = self.voices[n].held.take();
            }
            if let Some((resource, variant, t)) = &mut self.voices[n].delayed {
                if *variant & 3 == 3 && (0..3).any(|i| n != i && playing[i]) {
                    continue;
                }
                *t = t.saturating_sub(dt);
                if *t == 0 {
                    scheduled = true;
                    start = Some((*resource, *variant & 1));
                    self.voices[n].delayed = None;
                    self.voices[n].mute_next = false;
                }
            }
            if let Some((file, variant)) = start
                && let Some(id) = self.play(n, file, variant)
            {
                self.voices[n].delayed_start = scheduled;
                self.voices[n].suspended = false;
                loads.push((12 + n as u32, id));
            }
        }
        self.next_replay(playing, &mut loads);
        loads
    }
    pub fn starts(&mut self, dt: u32) -> Vec<(u32, bool, bool)> {
        let mut list = vec![];
        for (n, delay) in self
            .delays
            .iter_mut()
            .chain(&mut self.extra_delays)
            .enumerate()
        {
            if let Some((looping, time)) = delay {
                *time = time.saturating_sub(dt);
                if *time == 0 {
                    list.push((music::channels::sample(n as u32), *looping, false));
                    *delay = None;
                }
            }
        }
        for (n, v) in self.voices.iter_mut().enumerate() {
            if let Some(muted) = v.starting.take() {
                list.push((n as u32 + 12, v.looping, muted));
            }
        }
        list
    }
}
pub(super) fn argc(op: u32) -> Option<u32> {
    Some(match op {
        0x8d => 2,
        0x8e | 0x2ed | 0x2ee => 1,
        0x1d9 | 0x2ff | 0x302 => 2,
        0x25c => 8,
        0x25d => 3,
        0x25e => 5,
        0x25f | 0x260 => 4,
        0x261 => 1,
        0xfa | 0x304 | 0x305 => 0,
        0x84 | 0x301 => 1,
        0x300 | 0x303 => 3,
        0x1c5 => 4,
        0x82 | 0x1d1 => 5,
        0x2c2 => 6,
        0x1bf | 0x19b | 0x19c | 0x1bc | 0x1d5 => 0,
        0x1cf
        | 0x80
        | 0x88
        | 0xc4
        | 0x19a
        | 0x1b6
        | 0x1b7
        | 0x1bd
        | 0x1c7
        | 0x1ca..=0x1cc
        | 0x1c4
        | 0x306
        | 0x307
        | 0x2cc
        | 0x2cd
        | 0x2e8..=0x2ea
        | 0x2f6
        | 0x2f7 => 1,
        0x1b8 | 0x1b9 | 0x1be | 0x2e6 | 0x2e7 | 0x2f8 => 2,
        0x2bf | 0x2c0 | 0x2f4 => 3,
        0x2f5 => 4,
        _ => return None,
    })
}
impl Script {
    pub(super) fn message_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let num = |i: usize| self.num(s, a[i]);
        let out = |i: usize| self.key(a[i], false);
        let voice = |i: usize| -> Result<usize> {
            let n = num(i)?;
            ensure!((0..3).contains(&n), "invalid AGE voice {n}");
            Ok(n as usize)
        };
        match op {
            0x8d | 0x8e => return self.text_choice(s, op, a),
            0x82 | 0x84 | 0x1c5 | 0x1d1 | 0x2c2 => return self.history_op(s, op, a),
            0x25c..=0x261 | 0x300 | 0x301 | 0x303..=0x305 => return self.publication_op(s, op, a),
            // SYS4422@416de0 / SYS4433@417580: a bare input poll, not a
            // page break. The pending voice is released by due() on entry.
            0xfa => {
                let m = &mut s.age.messages;
                let early = self.bytes.starts_with(b"SYS3087");
                if !early && !m.key_skip {
                    m.fast = false;
                }
                if early || !(m.fast || m.key_skip) {
                    m.pageless = true;
                    s.menu.text_wait(s.pc - 1);
                    s.scene.waiting = true;
                    s.age.advance_clock(0, 0);
                }
            }
            // 4.48I @426160 arms a single play; @426250 retunes the
            // active voice without unmuting it or arming its successor.
            0x2ff | 0x302 => {
                let n = voice(0)?;
                let scale = num(1)?;
                ensure!(
                    (0..=10000).contains(&scale),
                    "invalid AGE voice scale {scale}"
                );
                let v = &mut s.age.messages.voices[n];
                if op == 0x302 {
                    v.current_scale = Some(scale as u32);
                    v.next_scale = None;
                    return Ok(Output::MixerChanged(3));
                }
                v.next_scale = Some(scale as u32);
            }
            // SYS4422 @420a30 resolves zero via the 0x80 selector, then
            // writes layout +70. SYS4443 @4588f0 is entered only on 1.
            // Use the layout-first ABI of 6E/79/7A/1C1. No observed
            // retail script exercises this operand pair yet.
            0x1d9 => {
                ensure!(
                    self.bytes.starts_with(b"SYS4") || self.bytes.starts_with(b"SYS5"),
                    "AGE 1D9 requires retained text layouts"
                );
                let slot = s.age.layout(num(0)?);
                let mode = num(1)?;
                s.age.messages.set_writing_mode(slot, mode)?;
            }
            0x80 => {
                let slot = num(0)? as u32;
                ensure!(slot < 10, "invalid ADV layout");
                s.age.messages.layout = Some(slot);
            }
            0x88 => {
                let on = num(0)? != 0;
                let m = &mut s.age.messages;
                m.skip = on;
                m.suspend = false;
                if !on {
                    m.fast = false;
                    m.key_skip = false;
                }
            }
            0x1c7 => s.put(
                out(0)?,
                i32::from(s.age.messages.fast || s.age.messages.key_skip),
            )?,
            0x1ca => {
                let enabled = num(0)? != 0;
                s.age.read.dirty |= s.age.read.enabled != enabled;
                s.age.read.enabled = enabled;
            }
            0x1cb => s.put(out(0)?, i32::from(s.age.read.enabled))?,
            0x1cc => s.put(out(0)?, i32::from(s.age.messages.read_skip))?,
            0x19a => s.put(out(0)?, s.age.messages.skip as i32)?,
            0x19b | 0x19c => {
                let m = &mut s.age.messages;
                m.suspend = op == 0x19b;
                m.fast = !m.suspend && (m.skip || m.read_skip);
                m.key_skip = false;
                m.held_blocked = true;
            }
            0x1b6 => s.put(out(0)?, s.age.messages.auto as i32)?,
            0x1b7 => {
                s.age.messages.auto = num(0)? != 0;
                if !s.age.messages.auto {
                    s.age.messages.timer = None;
                }
            }
            0x1b8 | 0x1b9 | 0x2e6 | 0x2e7 => {
                let i = num(0)? as usize;
                ensure!(i < 2, "invalid auto-message selector");
                match op {
                    0x1b8 => s.put(out(1)?, s.age.messages.base(i))?,
                    0x1b9 => s.age.messages.time[i] = Some(num(1)?),
                    0x2e6 => s.put(out(1)?, s.age.messages.pitch[i])?,
                    _ => s.age.messages.pitch[i] = num(1)?,
                }
            }
            0x2ed | 0x2ee => {
                ensure!(
                    self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4443".as_slice(),
                    "AGE MessageFade predates SYS4443"
                );
                if op == 0x2ed {
                    s.put(out(0)?, s.age.read.message_fade)?;
                } else {
                    let percent = num(0)?;
                    s.age.read.dirty |= s.age.read.message_fade != percent;
                    s.age.read.message_fade = percent;
                }
            }
            0x306 => s.put(out(0)?, s.age.read.effect_skip)?,
            0x307 => {
                let value = num(0)?;
                s.age.read.dirty |= s.age.read.effect_skip != value;
                s.age.read.effect_skip = value;
            }
            0x2cc => s.put(out(0)?, s.age.messages.advance_wheel)?,
            0x2cd => s.age.messages.advance_wheel = num(0)?,
            0x2e8 => s.age.messages.option = num(0)?,
            0x2e9 => s.age.messages.offset = num(0)?,
            0x2ea => s.put(out(0)?, s.age.messages.option)?,
            0x1cf => s.age.music.control(num(0)? as u32),
            0x1bf => s.age.music.arm_release(),
            0x1c4 => return Ok(Output::VoicePlaying(out(0)?)),
            0x1be => {
                let ch = num(1)?;
                ensure!(ch >= 0, "negative sound channel");
                if ch >= if self.xaudio_tracks() { 37 } else { 13 } {
                    if self.fixed_sys4_tables() {
                        eprintln!("AGE dsIsPlaying: invalid sound channel {ch}");
                    }
                    s.put(out(0)?, 0)?;
                } else {
                    return Ok(Output::Playing(out(0)?, self.sample_channel(ch as u32)));
                }
            }
            0x2bf => {
                let ch = num(0)?;
                if self.fixed_sys4_tables() {
                    ensure!(ch >= 0, "negative AGE delayed SFX channel");
                    if ch >= 10 {
                        eprintln!("AGE SetDelay: invalid sound channel {ch}");
                        return Ok(Output::Continue);
                    }
                }
                let ch = ch as usize;
                let value = Some((num(1)? != 0, num(2)?.max(0) as u32));
                if ch < 10 {
                    s.age.messages.delays[ch] = value;
                } else if self.xaudio_tracks() {
                    if ch < 32 {
                        s.age.messages.extra_delays[ch - 10] = value;
                    }
                } else {
                    bail!("invalid delayed SFX");
                }
            }
            0x2c0 | 0x2f5 => {
                let n = if op == 0x2c0 { 0 } else { voice(3)? };
                let (resource, variant, delay) = (num(0)? as u32, num(1)?, num(2)?.max(0) as u32);
                let v = &mut s.age.messages.voices[n];
                v.background = (op == 0x2f5 && variant & 3 == 3).then_some((resource, delay));
                v.suspended = false;
                v.delayed = Some((resource, variant, delay));
            }
            0x1d5 | 0x2f7 => {
                let n = if op == 0x1d5 { 0 } else { voice(0)? };
                s.age.messages.voices[n].mute_next = true;
            }
            // 4.60B 4197a0 / 4.72 4542a0 cover all three voices;
            // the indexed stop (2f6) below only releases one.
            0x1bc
                if matches!(
                    &self.bytes[..7],
                    b"SYS4445"
                        | b"SYS4448"
                        | b"SYS4450"
                        | b"SYS4460"
                        | b"SYS4472"
                        | b"SYS4482"
                        | b"SYS4485"
                ) =>
            {
                // StopChannel, not UnloadChannel. Keep the resident
                // source and the scheduler (2c0/2f5) separate from
                // held voices and pending starts of the stopped sound.
                for v in &mut s.age.messages.voices {
                    v.starting = None;
                    v.mute_next = false;
                    v.held = None;
                    v.next_scale = None;
                    v.current_scale = None;
                }
                s.age.messages.voiced_channels = 0;
                s.age.messages.replay.clear();
                s.age.messages.voiced = false;
                return Ok(Output::ResetVoices);
            }
            0x1bc if self.fixed_sys4_tables() => {
                // A stopped DirectSound voice is still a dsPlay source.
                s.age.messages.cancel(12);
                s.age.messages.voiced_channels &= !1;
                s.age.messages.voiced = false;
                return Ok(Output::ResetVoices);
            }
            0x1bc | 0x2f6 => {
                let n = if op == 0x1bc { 0 } else { voice(0)? };
                let ch = 12 + n as u32;
                s.age.messages.cancel(ch);
                s.age.messages.voiced_channels &= !(1 << n);
                if op == 0x1bc || s.age.messages.voiced_channels == 0 {
                    s.age.messages.voiced = false;
                }
                s.age.sounds.remove(&ch);
                return Ok(Output::ResetSfx(ch));
            }
            0xc4 | 0x1bd | 0x2f4 => {
                let n = if op == 0x2f4 { voice(2)? } else { 0 };
                let file = num(0)? as u32;
                let variant = if op == 0x2f4 {
                    num(1)?
                } else {
                    i32::from(op == 0x1bd)
                };
                s.age
                    .history
                    .push(history::Record::Voice(n, file as i32, variant))?;
                let v = &mut s.age.messages.voices[n];
                if v.background.take().is_some() {
                    v.delayed = None;
                    v.suspended = false;
                }
                if let Some(id) = s.age.messages.play(n, file, variant) {
                    let ch = n as u32 + 12;
                    s.age.sounds.insert(ch, id);
                    return Ok(Output::ResetSfx(ch));
                }
            }
            // 4.72 467170 has no pan under XAudio2. The emptied
            // 4.82J handler returns before resolving references.
            0x2f8 if self.bytes.starts_with(b"SYS4472") => {
                num(0)?;
                num(1)?;
            }
            // 4.85Q 463230: no immediate SetPan on the playing source.
            0x2f8 if self.bytes.starts_with(b"SYS4485") => {
                let (n, pan) = (num(0)?, num(1)?);
                if (0..3).contains(&n) {
                    s.age.music.fx.set_pan(12 + n as u32, pan);
                }
            }
            // 4.45D 4a4e60 rejects a channel past 14 without aborting.
            0x2f8 if self.bytes.starts_with(b"SYS4445") && num(0)? > 2 => {
                num(1)?;
            }
            0x2f8 => {
                let ch = 12 + voice(0)? as u32;
                let pan = num(1)?.clamp(-10000, 10000);
                return Ok(Output::VoicePan(ch, pan));
            }
            _ => bail!("unknown message opcode {op:#x}"),
        }
        Ok(Output::Continue)
    }
}
