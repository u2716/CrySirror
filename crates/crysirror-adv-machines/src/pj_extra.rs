// SPDX-License-Identifier: MPL-2.0
//! SF0001 skip selectors, text-box deltas and mixer commands.
use super::*;
#[path = "pj_extra_ui.rs"]
mod ui;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Extra {
    #[serde(default)]
    panels: ui::Panels,
    duck_default: u32,
    duck_override: u32,
    duck: Duck,
    voice_paused: bool,
    last_voice: Option<String>,
    group: Option<i32>,
    pending_group: Option<(String, i32)>,
    // LYRSADV 46B87F saves the extended log parameters immediately
    // after the 20 style words, in the same 32-DWORD record.
    log_layout: [i32; 8],
    pub(super) effects: [Option<Clip>; 9],
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Clip {
    handle: i32,
    pub(super) file: u32,
    pub(super) balance: i32,
    pub(super) secondary: bool,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
enum Envelope {
    #[default]
    Timer,
    Increment,
    Linear,
}

#[derive(Clone, Serialize, Deserialize)]
struct Duck {
    kind: Envelope,
    active: bool,
    scale: i32,
    from: i32,
    target: i32,
    step: i32,
    tick: u32,
    started: u32,
}

impl Default for Duck {
    fn default() -> Self {
        Self {
            kind: Envelope::Timer,
            active: false,
            scale: 10000,
            from: 10000,
            target: 10000,
            step: 0,
            tick: 0,
            started: 0,
        }
    }
}

impl Duck {
    fn level(ratio: u32) -> i32 {
        if ratio & 65535 == 0 {
            return 10000;
        }
        ((ratio >> 16).max(1) * 10000 / (ratio & 65535)).min(10000) as i32
    }

    // 040917 432727 uses timeGetTime and thousandths. The later
    // audio workers step on service polls, which include message wakeups.
    // Here each host playback observation supplies one such poll.
    fn poll(&mut self, on: bool, ratio: u32, now: u32) {
        if self.active != on {
            self.active = on;
            self.from = self.scale;
            self.target = if on { Self::level(ratio) } else { 10000 };
            self.started = now;
            self.tick = 0;
            if on {
                self.step = (self.from - self.target) / 5;
            }
            if !on {
                return;
            }
        }
        if self.scale == self.target {
            return;
        }
        self.tick = self.tick.saturating_add(1);
        match self.kind {
            Envelope::Timer => {
                let ms = now.wrapping_sub(self.started).min(501);
                let diff = (self.target - self.from).unsigned_abs();
                let delta = (diff * ms / 5000) as i32 * 10;
                self.scale = if ms > 500 {
                    self.target / 10 * 10
                } else if on {
                    self.from - delta
                } else {
                    self.from + delta
                };
            }
            // TSADV 44C3C0/44C6CF truncates the increment once, so
            // e.g. a 1/3 ratio actually takes six polls to settle.
            Envelope::Increment => {
                let diff = self.target - self.scale;
                self.scale += diff.signum() * diff.abs().min(self.step.abs().max(1));
                if self.step == 0 {
                    self.scale = self.target;
                }
            }
            // LYRSADV 4678F6 uses MulDiv, rounding independently per step.
            Envelope::Linear => {
                let diff = self.target - self.from;
                self.scale =
                    self.from + diff.signum() * ((diff.abs() * self.tick.min(5) as i32 + 2) / 5);
            }
        }
    }
}

impl Extra {
    pub(super) fn valid(&self) -> bool {
        if !self.panels.valid() {
            return false;
        }
        let duck = &self.duck;
        [duck.scale, duck.from, duck.target]
            .iter()
            .all(|n| (0..=10000).contains(n))
            && duck.step.unsigned_abs() <= 2000
            && [self.duck_default, self.duck_override]
                .iter()
                .all(|n| *n == 0 || n & 65535 != 0)
            && self.effects.iter().flatten().all(|clip| {
                clip.file != 0 && clip.handle >= 0 && clip.balance.unsigned_abs() <= 10000
            })
            && self
                .last_voice
                .as_ref()
                .is_none_or(|name| name.len() <= 128)
            && self
                .pending_group
                .as_ref()
                .is_none_or(|(name, _)| name.len() <= 128)
    }

    pub(super) fn index(&self, handle: i32) -> Option<usize> {
        if (0..9).contains(&handle) {
            Some(handle as usize)
        } else {
            self.effects
                .iter()
                .position(|c| c.is_some_and(|v| v.handle == handle))
        }
    }

    pub(super) fn record_voice(&mut self, voice: Option<String>) {
        self.last_voice = voice;
    }
    pub(super) fn playing_voice(&mut self, name: &str) {
        self.group = self
            .pending_group
            .take()
            .filter(|(n, _)| n == name)
            .map(|(_, g)| g);
        self.voice_paused = false;
    }
}

impl Settings {
    // LYRSADV 402DC8, 40300F..4030E9. Selectors *set* the corresponding
    // skip bits. A second invocation isn't a click on a toggle button.
    fn select_skip(&mut self, selector: i32) {
        match selector {
            0 => {
                self.skip &= !0xff;
                self.button_skip = false;
            }
            1 if !self.skip_unread => self.skip |= 2,
            2 => self.skip |= if self.skip_unread { 0x40 } else { 0x42 },
            3 | 4 => {
                self.skip |= if selector == 3 { 1 } else { 0x81 };
                self.button_skip = true;
            }
            _ => {}
        }
    }

    // LYRSADV 463BE0 selects the ratio; 465D00 and 4675C0 expand it
    // into ten-thousandths. A zero override re-enables policy fallback.
    fn duck_ratio(&self) -> u32 {
        match (self.flags >> 18) & 3 {
            1 => self.extra.duck_override,
            2 if self.extra.duck_override != 0 => self.extra.duck_override,
            2 => self.extra.duck_default,
            _ => 0,
        }
    }
    pub(super) fn pj_extra_gain(&self, channel: u32, level: i32) -> i32 {
        if channel != 0 {
            return level;
        }
        ((level * self.extra.duck.scale.clamp(0, 10000) + 5000) / 10000).min(10000)
    }
    pub(crate) fn voice_active(&mut self, on: bool) -> bool {
        let ratio = self.duck_ratio();
        let duck = &mut self.extra.duck;
        let before = duck.scale;
        duck.poll(
            on && self.extra.group.is_none_or(|g| g >= 0),
            ratio,
            self.clock,
        );
        before != duck.scale
    }
    fn set_duck_policy(&mut self, profile: &Script) {
        let ratio = self.duck_ratio();
        let duck = &mut self.extra.duck;
        duck.kind = if profile.voice_capacity == 64 {
            Envelope::Linear
        } else if profile.extended_duck {
            Envelope::Increment
        } else {
            Envelope::Timer
        };
        // Only 2019 posts 51D on policy edits; 465D00 retargets a
        // running attack, or immediately updates a held attenuation.
        if duck.kind == Envelope::Linear && duck.active {
            let held = duck.scale == duck.target && duck.tick >= 5;
            duck.target = Duck::level(ratio);
            if held {
                duck.scale = duck.target;
            }
        }
    }
}

fn pan(n: i32) -> i32 {
    // Both native pan tables fall back to centre for an out-of-range selector.
    match n {
        0 => -10000,
        1 => -100,
        2 => -10,
        4 => 10,
        5 => 100,
        6 => 10000,
        _ => 0,
    }
}
pub(super) fn effect_channel(slot: u32) -> u32 {
    if slot < 4 { slot + 2 } else { slot + 3 }
}

impl Script {
    pub(super) fn extra_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let arg = |i: usize| word(&self.code, pos + i * 4);
        let int = |i| value(s, arg(i)?);
        const RET: u32 = 0x40000000;
        match op {
            // 40A2B2 / 40F84B / 40D079 only advance the operand pointer.
            0x00100002 => {
                arg(1)?;
            }
            // 404CB8 / 4070CF validate the operand but discard the result.
            0x00100302 => {
                int(1)?;
            }
            0x00100202 => s.pj.select_skip(int(1)?),
            // 40715D and 407208. The setter actually ORs four bits after
            // clearing only three; the fourth can latch the adjacent flag.
            0x00100702 => s.pj.flags = (s.pj.flags & !(1 << 23)) | (u32::from(int(1)? != 0) << 23),
            0x00100802 => s.pj.flags = (s.pj.flags & !(7 << 20)) | ((int(1)? as u32 & 15) << 20),
            0x00200701 => s.put(RET, ((s.pj.flags >> 23) & 1) as i32)?,
            0x00200801 => s.put(RET, ((s.pj.flags >> 20) & 7) as i32)?,
            // Native constants: 40780E / 4079FA, 406310 / 40631F.
            0x00200001 | 0x00200301 => s.put(RET, 1)?,
            0x00200201 => s.put(RET, 0)?,
            0x00100b02 => {
                let n = int(1)?;
                // ANEIMO 404EE0 only has the script-controlled bit.
                // TSADV 405E32 / LYRSADV 40728B add a fallback policy.
                let bits = if !self.extended_duck {
                    u32::from(n != 0)
                } else {
                    match n {
                        1 => 2,
                        2 => 1,
                        _ => 0,
                    }
                };
                s.pj.flags = (s.pj.flags & !(3 << 18)) | bits << 18;
                s.pj.set_duck_policy(self);
                return Ok(Output::PjGain(0));
            }
            0x00200b01 => {
                let bits = (s.pj.flags >> 18) & 3;
                let mode = if !self.extended_duck {
                    bits & 1
                } else {
                    [0, 2, 1, 0][bits as usize]
                };
                s.put(RET, mode as i32)?;
            }
            0x00100d02 | 0x05000302 | 0x05000402 => {
                // 413D84 skips the nominal operand completely, including
                // variable resolution, then clears only the override.
                let n = if op == 0x05000402 { 0 } else { int(1)? as u32 };
                ensure!(n == 0 || n & 65535 != 0, "zero PJADV gain denominator");
                if op == 0x00100d02 {
                    s.pj.extra.duck_default = n;
                } else {
                    s.pj.extra.duck_override = n;
                }
                s.pj.set_duck_policy(self);
                return Ok(Output::PjGain(0));
            }
            0x00200d01 => s.put(RET, s.pj.extra.duck_default as i32)?,
            // 40E44A shares the string writer, using the editable name.
            0x03001b02 => {
                let id = int(1)?;
                if let Some(b) = s.pj.ui.boxes.get(&id) {
                    s.pj.ui
                        .formats
                        .entry(id)
                        .or_default()
                        .write(b, &s.pj.current_name);
                    s.scene.dirty = true;
                }
            }
            // 46CC10 adds to the origin and translates existing glyphs.
            // Our glyphs are local to the box so its rect moves them too.
            0x03001c04 => {
                let (id, dx, dy) = (int(1)?, int(2)?, int(3)?);
                if let Some(b) = s.pj.ui.boxes.get_mut(&id) {
                    let xy = [b[0].wrapping_add(dx), b[1].wrapping_add(dy)];
                    ensure!(
                        xy.iter().all(|n| n.unsigned_abs() <= 16384),
                        "invalid PJADV text origin"
                    );
                    b[..2].copy_from_slice(&xy);
                    s.scene.dirty = true;
                }
            }
            // 417465..41753C. The latter's low-byte count is one
            // short. Both operands belong to 80030E02.
            0x80030d07 | 0x80030e02 => {
                let (offset, count) = if op == 0x80030d07 { (0, 6) } else { (6, 2) };
                let mut layout = s.pj.extra.log_layout;
                for i in 0..count {
                    layout[offset + i] = int(i + 1)?;
                }
                s.pj.extra.log_layout = layout;
            }
            // 4144FC / 4146C8 stage a file. No audio starts until 0x508.
            0x05050004 | 0x05060004 => {
                let (slot, id, balance) = (int(1)?, arg(2)?, pan(int(3)?));
                let secondary = op == 0x05060004;
                if secondary {
                    self.file(id)?;
                } else {
                    self.used_file(s, id)?;
                }
                // 46333A allocates IDs starting at 9 for a negative handle;
                // 464472 maps these IDs to the first free channel, evicting
                // the final one when all nine are playing.
                let handle = if slot < 0 {
                    let id = i32::try_from(s.pj.next_sound.max(9)).context("invalid SE handle")?;
                    s.pj.next_sound = id.checked_add(1).unwrap_or(9) as u32;
                    id
                } else {
                    slot
                };
                let index = if handle < 9 {
                    handle as usize
                } else {
                    (0..9)
                        .find(|&i| !s.pj.effect_routes.contains_key(&effect_channel(i)))
                        .unwrap_or(8) as usize
                };
                s.pj.extra.effects[index] = Some(Clip {
                    handle,
                    file: id,
                    balance,
                    secondary,
                });
                s.put(RET, handle)?;
                return Ok(Output::Stop(effect_channel(index as u32), 0));
            }
            // 0x507 unloads the slot, 0x509 stops playback and retains it.
            0x05050102 | 0x05060102 | 0x05050303 => {
                let slot = int(1)?;
                let unload = op != 0x05050303;
                let ms = if unload { 0 } else { int(2)?.max(0) as u32 };
                if slot < 0 {
                    // 464612/464678/4646D9 select by mixer on unload.
                    // 4647A3 uses the loop flag instead for a stop of -2.
                    ensure!(!unload || slot >= -3, "invalid PJADV SE selector {slot}");
                    let selected = |secondary: bool| slot == -3 || (slot == -2) == secondary;
                    let channels =
                        s.pj.effect_routes
                            .iter()
                            .filter_map(|(&ch, &secondary)| {
                                let yes = if unload {
                                    selected(secondary)
                                } else {
                                    slot != -2 || !s.pj.loops.contains_key(&ch)
                                };
                                yes.then_some(ch)
                            })
                            .collect();
                    if unload {
                        for clip in &mut s.pj.extra.effects {
                            if clip.is_some_and(|v| selected(v.secondary)) {
                                *clip = None;
                            }
                        }
                    }
                    return Ok(Output::PjStopSelected(channels, ms));
                }
                if let Some(i) = s.pj.extra.index(slot) {
                    if unload {
                        s.pj.extra.effects[i] = None;
                    }
                    return Ok(Output::Stop(effect_channel(i as u32), ms));
                }
            }
            0x05050204 | 0x05060204 => {
                let (slot, looping, _) = (int(1)?, int(2)? != 0, int(3)?);
                ensure!(slot >= 0, "invalid PJADV SE play handle {slot}");
                if let Some(i) = s.pj.extra.index(slot)
                    && let Some(clip) = s.pj.extra.effects[i]
                {
                    let channel = effect_channel(i as u32);
                    let name = self.file(clip.file)?;
                    s.pj.effect_routes.insert(channel, clip.secondary);
                    return Ok(Output::Pan(channel, name, looping, clip.balance));
                }
            }
            0x05020005 => {
                // 414101: group, literal FL index, pan, omit-from-log.
                let (group, id, balance, omit) = (int(1)?, arg(2)?, pan(int(3)?), int(4)? != 0);
                let name = self.file(id)?;
                if !omit {
                    s.pj.extra.record_voice(Some(name.clone()));
                }
                if group != 0 && s.pj.voice_level(&name) != 0 {
                    s.pj.extra.pending_group = Some((name.clone(), group));
                    return Ok(Output::Pan(1, name, false, balance));
                }
            }
            0x05020201 => {
                s.pj.extra.voice_paused ^= true;
                return Ok(Output::PjVoicePause(s.pj.extra.voice_paused));
            }
            // 457130 copies the current history voice list, 41808A
            // applies the first voice's rule and plays it at centre.
            0x05020501 => {
                if let Some(name) = &s.pj.extra.last_voice
                    && s.pj.voice_level(name) != 0
                {
                    return Ok(Output::Pan(1, name.clone(), false, 0));
                }
            }
            0x05020602 => {
                let group = int(1)?;
                // 4650D8: -1 matches any nonnegative group, not a wildcard
                // for the private negative voice identifiers.
                let active = s.pj.extra.group.unwrap_or(i32::MAX);
                return Ok(Output::PjVoicePlaying(if group == -1 {
                    active >= 0
                } else {
                    group == active
                }));
            }
            _ => bail!("unhandled PJADV command {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn program(words: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(1u32.to_le_bytes());
        files.extend(b"test.wav");
        files.resize(48, 0);
        let p = Script::new(code, b"PJADV_TF0001\0\0\0\0May\0".to_vec(), files).unwrap();
        (
            p,
            State {
                pc: 32,
                ..Default::default()
            },
        )
    }
    #[test]
    fn pj_extra_snapshot_rejects_invalid_attenuation() {
        let mut extra = Extra::default();
        assert!(extra.valid());
        extra.duck.from = i32::MIN;
        assert!(!extra.valid());
        extra.duck.from = 10000;
        extra.duck_default = 0x10000;
        assert!(!extra.valid());
    }

    #[test]
    fn pj_extra_skip_selectors_preserve_auto_and_respect_unread() {
        let (p, mut s) = program(&[
            0x00100202, 1, 0x00100202, 2, 0x00100202, 3, 0x00100202, 3, 0x00100202, 0, 0x00100202,
            4, 0x00100202, 9,
        ]);
        s.pj.skip = 0x800;
        s.pj.skip_unread = true;
        for bits in [0, 0x40, 0x41, 0x41, 0, 0x81, 0x81] {
            p.step(&mut s).unwrap();
            s.pj.input(0);
            assert_eq!(s.pj.skip, 0x800 | bits);
        }
    }
    #[test]
    fn pj_extra_getters_and_native_discard_have_distinct_operand_rules() {
        let (p, mut s) = program(&[
            0x00100002, 0xffffffff, 0x00100702, 0, 0x00100802, 10, 0x00200701, 0x00200801,
            0x00200201, 0x00200301, 0x00200001, 0x00201b02, 0x00100302, 0xffffffff,
        ]);
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        for value in [1, 2, 0, 1, 1, 0] {
            p.step(&mut s).unwrap();
            assert_eq!(s.ints[&0x40000000], value);
        }
        assert!(p.step(&mut s).is_err());
    }
    #[test]
    fn pj_extra_music_duck_override_is_transient_and_default_is_packed() {
        let (p, mut s) = program(&[
            0x00100b02, 1, 0x00100d02, 0x30004, 0x00200d01, 0x05000302, 2, 0x05000402, 0xf0000000,
            0x00200b01, 0x05000302, 0x10000, 0x05020005, 17, 1, 3, 1,
        ]);
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.gain(0), 1.);
        for gain in [0.95, 0.90, 0.85, 0.80, 0.75] {
            assert!(s.pj.voice_active(true));
            assert_eq!(s.pj.gain(0), gain);
        }
        assert_eq!(s.pj.gain(1), 1.);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 0x30004);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.gain(0), 0.5);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.gain(0), 0.75);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 1);
        assert!(!s.pj.voice_active(false));
        for gain in [0.80, 0.85, 0.90, 0.95, 1.] {
            assert!(s.pj.voice_active(false));
            assert_eq!(s.pj.gain(0), gain);
        }
        assert!(p.step(&mut s).is_err());
    }
    #[test]
    fn pj_extra_legacy_boolean_and_extended_duck_modes_differ() {
        for (markers, input, mode, gain) in
            [(false, 2, 1, 0.333), (true, 2, 2, 0.3333), (true, 3, 0, 1.)]
        {
            let mut words = vec![0x00100b02, input, 0x00200b01, 0x05000302, 3];
            if markers {
                words.extend([0x00100d02, 4]);
            }
            let (p, mut s) = program(&words);
            p.step(&mut s).unwrap();
            p.step(&mut s).unwrap();
            assert_eq!(s.ints[&0x40000000], mode);
            p.step(&mut s).unwrap();
            s.pj.voice_active(true);
            if markers {
                for _ in 0..4 {
                    s.pj.voice_active(true);
                }
                if input == 2 {
                    assert_eq!(s.pj.gain(0), 0.3335);
                }
                s.pj.voice_active(true);
            } else {
                s.pj.clock = 250;
                s.pj.voice_active(true);
                assert_eq!(s.pj.gain(0), 0.667);
                s.pj.clock = 501;
                s.pj.voice_active(true);
            }
            assert_eq!(s.pj.gain(0), gain);
        }
    }

    #[test]
    fn pj_extra_text_name_and_relative_motion_affect_existing_glyphs() {
        let (p, mut s) = program(&[
            0x03010002, 16, 0x0300000b, 5, 10, 30, 200, 60, 16, 18, 22, 0xffffff, 1, 0x03001b02, 5,
            0x03001c04, 5, 7, 0xffffffb,
        ]);
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        let l = &layers[&150005];
        assert_eq!(l["rect"], serde_json::json!([17, 25, 200, 60]));
        assert_eq!(l["paint"]["glyphs"][0]["character"], "M");
    }
    #[test]
    fn pj_extra_explicit_effect_restarts_after_stop_but_not_unload() {
        for prefix in [0x05050000, 0x05060000] {
            let (p, mut s) = program(&[
                prefix | 4,
                1,
                1,
                0xfffffff,
                prefix | 0x204,
                1,
                0,
                0,
                0x05050303,
                1,
                120,
                prefix | 0x204,
                1,
                1,
                0,
                prefix | 0x102,
                1,
                prefix | 0x204,
                1,
                1,
                0,
            ]);
            assert!(matches!(p.step(&mut s).unwrap(), Output::Stop(3, 0)));
            assert_eq!(s.ints[&0x40000000], 1);
            let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert!(
                matches!(p.step(&mut s).unwrap(),Output::Pan(3,name,false,0) if name=="test.wav")
            );
            assert_eq!(s.pj.mixer(3), if prefix == 0x05050000 { 2 } else { 4 });
            assert!(matches!(p.step(&mut s).unwrap(), Output::Stop(3, 120)));
            assert!(matches!(
                p.step(&mut s).unwrap(),
                Output::Pan(3, _, true, 0)
            ));
            assert!(matches!(p.step(&mut s).unwrap(), Output::Stop(3, 0)));
            assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
        }
    }
    #[test]
    fn pj_extra_log_extension_consumes_both_values_and_roundtrips() {
        let (p, mut s) = program(&[0x80030d07, 1, 2, 3, 4, 5, 6, 0x80030e02, 65, 65, 0x00200301]);
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(s.pj.extra.log_layout, [1, 2, 3, 4, 5, 6, 65, 65]);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 1);
    }

    #[test]
    fn pj_extra_se_selectors_distinguish_looping_from_secondary_bus() {
        let (p, mut s) = program(&[
            0x05050004, 0xfffffff, 1, 3, 0x05050204, 9, 1, 0, 0x05060004, 0xfffffff, 1, 6,
            0x05060204, 10, 0, 0, 0x05050303, 0xffffffe, 17, 0x05060102, 0xfffffff, 0x05060204, 10,
            1, 0, 0x05050204, 9, 0, 0,
        ]);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 9);
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::Pan(2, _, true, 0)
        ));
        s.pj.loops.insert(2, ("test.wav".into(), 0.5));
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 10);
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::Pan(3, _, false, 10000)
        ));
        assert!(
            matches!(p.step(&mut s).unwrap(),Output::PjStopSelected(channels,17) if channels==[3])
        );
        assert!(
            matches!(p.step(&mut s).unwrap(),Output::PjStopSelected(channels,0) if channels==[2])
        );
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::Pan(3, _, true, 10000)
        ));
        assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    }

    #[test]
    fn pj_extra_voice_group_pan_pause_and_log_opt_out() {
        let (p, mut s) = program(&[
            0x05020005, 17, 1, 2, 1, 0x05020602, 17, 0x05020602, 16, 0x05020602, 0xfffffff,
            0x05020201, 0x05020201, 0x05020501, 0x05020005, 17, 1, 3, 0, 0x05020501,
        ]);
        let Output::Pan(1, name, false, -10) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert!(s.pj.prepare_voice(&name));
        for expected in [true, false, true] {
            assert!(matches!(p.step(&mut s).unwrap(),Output::PjVoicePlaying(m) if m==expected));
        }
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::PjVoicePause(true)
        ));
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::PjVoicePause(false)
        ));
        assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
        p.step(&mut s).unwrap();
        assert!(matches!(p.step(&mut s).unwrap(),Output::Pan(1,n,false,0) if n==name));
    }
}
