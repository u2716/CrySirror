// SPDX-License-Identifier: MPL-2.0
//! Channel 11 has both a retained track selector and a live stream. Selecting a
//! track for a later fade need not replace the live stream immediately.
use super::*;
#[path = "age_channel_fade.rs"]
pub(crate) mod channels;
#[path = "age_fx.rs"]
pub(crate) mod fx;
#[path = "age_music_range.rs"]
pub(crate) mod range;
#[derive(Serialize, Deserialize)]
struct Fade {
    to: u32,
    elapsed: u32,
    duration: u32,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Music {
    #[serde(default)]
    pub(crate) fx: fx::Effects,
    #[serde(default)]
    pub(crate) use_table: bool,
    #[serde(default)]
    next: range::Regions,
    #[serde(default)]
    pub(crate) current: range::Regions,
    #[serde(default)]
    loop_count: i32,
    #[serde(default)]
    control: u32,
    #[serde(default)]
    ducked: bool,
    #[serde(default)]
    release: bool,
    pub(super) retained: u32,
    pub active: Option<(u32, bool)>,
    pub paused: bool,
    level: u32,
    fade: Option<Fade>,
}
impl Default for Music {
    fn default() -> Self {
        Self {
            fx: Default::default(),
            use_table: false,
            next: Default::default(),
            current: Default::default(),
            loop_count: 0,
            control: 0,
            ducked: false,
            release: false,
            retained: 0,
            active: None,
            paused: false,
            level: 10000,
            fade: None,
        }
    }
}
impl Music {
    pub fn valid(&self) -> bool {
        self.fx.valid()
            && self.level <= 10000
            && self
                .fade
                .as_ref()
                .is_none_or(|f| f.to <= 10000 && f.elapsed < f.duration)
    }
    #[cfg(test)]
    pub fn gain(&self) -> f32 {
        amplitude(self.level_now())
    }
    fn level_now(&self) -> u32 {
        let mut level = self.level;
        if let Some(f) = &self.fade {
            let steps = if f.duration >= 1000 { 100 } else { 10 };
            let step = u64::from(f.elapsed) * steps / u64::from(f.duration);
            level =
                ((u64::from(self.level) * (steps - step) + u64::from(f.to) * step) / steps) as u32;
        }
        level
    }
    pub fn tick(&mut self, ms: u32) {
        if let Some(f) = &mut self.fade {
            f.elapsed = f.elapsed.saturating_add(ms);
            if f.elapsed >= f.duration {
                self.finish();
            }
        }
    }
    pub(super) fn control(&mut self, value: u32) {
        self.control = value;
    }
    pub(crate) fn voice_start(&mut self, delayed: bool) {
        // Default MusicFadeOnVoicePlayingVol is 50 percent in the
        // native basis-point domain, not a linear 0.5 gain.
        if self.active.is_some() && self.control & 1 == 0 && self.fade.is_none() {
            self.level = 5000;
            self.ducked = true;
            self.release = false;
        }
        if delayed {
            self.arm_release();
        }
    }
    pub(super) fn arm_release(&mut self) {
        if self.control & 0x10000 != 0 {
            self.control = 0;
        }
        if self.control & 1 == 0 {
            self.release = true;
        }
    }
    pub(crate) fn poll_voice(&mut self, playing: bool) {
        if !playing && self.release && self.ducked && self.control & 1 == 0 && self.fade.is_none() {
            self.release = false;
            self.ducked = false;
            self.fade = Some(Fade {
                to: 10000,
                elapsed: 0,
                duration: 1000,
            });
        }
    }
    fn finish(&mut self) {
        if let Some(fade) = self.fade.take() {
            self.level = fade.to;
            if self.level == 0 {
                self.stop();
            }
        }
    }
    fn stop(&mut self) {
        self.ducked = false;
        self.active = None;
        self.paused = false;
        self.retained = 0;
    }
    fn play(&mut self, id: u32, looping: bool, keep: bool, check_mode: bool) -> bool {
        self.finish();
        if keep
            && id != 0
            && self.retained == id
            && self
                .active
                .is_some_and(|(number, looped)| number == id && (!check_mode || looped))
        {
            return false;
        }
        if id != 0 {
            self.retained = id;
        }
        self.paused = false;
        self.ducked = false;
        self.level = 10000;
        self.current = self.next;
        self.loop_count = if looping { -1 } else { 0 };
        self.active = (self.retained != 0).then_some((self.retained, looping));
        self.active.is_some()
    }
    pub fn arm(&mut self, volume: u32, ms: u32, playing: bool, clear_early: bool) -> bool {
        self.ducked = false;
        let start = self.retained != 0
            && (!playing || self.active.is_none() || self.paused || self.level == 0);
        if start {
            self.level = 0;
            self.current = self.next;
            self.loop_count = -1;
            self.active = Some((self.retained, true));
            self.paused = false;
        }
        if volume == 0 && clear_early {
            self.retained = 0;
        }
        self.fade = Some(Fade {
            to: volume,
            elapsed: 0,
            duration: ms,
        });
        self.tick(0);
        start
    }
}
impl Catalog {
    pub(crate) fn music(&self, fs: &dyn ClientStorage, id: u32) -> Result<Arc<[u8]>> {
        let filename = format!("BGM{id:03}.OGG");
        for i in 0..self.count {
            let pos = self.records + 80 * i as usize;
            let field = &self.bytes[pos..pos + 64];
            if field
                .split(|&b| b == 0)
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(filename.as_bytes()))
            {
                return Ok(self.read_member(fs, i)?.into());
            }
        }
        bail!("missing AGE music {filename}")
    }
}
impl Script {
    pub(super) fn sample_channel(&self, n: u32) -> u32 {
        if self.xaudio_tracks() {
            channels::sample(n)
        } else {
            n
        }
    }
    pub(super) fn music_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let modern = self.bytes.starts_with(b"SYS4433") || self.bytes.starts_with(b"SYS4438");
        if matches!(op, 0x35c | 0x35d) {
            return self.range_op(s, op, a);
        }
        s.age.music.use_table = self.xaudio_tracks();
        let restart = match op {
            0xb7 | 0xb9 | 0xbf => {
                let id = self.num(s, a[0])? as u32;
                s.age.music.play(id, op != 0xb9, op == 0xbf, modern)
            }
            0xb8 => {
                s.age.music.finish();
                s.age.music.stop();
                false
            }
            0xc0 => {
                s.put(self.key(a[0], false)?, s.age.music.retained as i32)?;
                return Ok(Output::Continue);
            }
            0xc1 => {
                s.age.music.paused = !s.age.music.paused;
                false
            }
            0xc2 => {
                let target = self.num(s, a[0])?.clamp(0, 10000) as u32;
                let ms = self.num(s, a[1])?.max(0) as u32;
                return Ok(Output::MusicFade(
                    target,
                    if s.age.messages.skipping() { 0 } else { ms },
                    modern,
                ));
            }
            0xc3 => {
                let id = self.num(s, a[0])?;
                s.age.music.finish();
                s.age.music.retained = id as u32;
                false
            }
            _ => bail!("invalid AGE music operation"),
        };
        Ok(Output::Music(restart))
    }
}

// DirectSound and DirectShow use 1000*log2(level/10000) millibels.
// The registry's -1 marks an unset fader, not silence.
fn amplitude(level: u32) -> f32 {
    if level == 0 {
        0.
    } else {
        10f32.powf(0.5 * (level as f32 / 10000.).log2())
    }
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Mixer {
    volume: [i32; 5],
    routes: [bool; 4],
    music_mode: Option<i32>,
}
impl Default for Mixer {
    fn default() -> Self {
        Self {
            volume: [-1; 5],
            routes: [true; 4],
            music_mode: None,
        }
    }
}
impl Mixer {
    pub(crate) fn init(&mut self, dir: &Catalog) -> Result<()> {
        if self.music_mode.is_none() {
            let alt = dir
                .setting("NOSETMUSIC")?
                .is_some_and(|v| v.trim_ascii() == b"3");
            self.music_mode = Some(if alt { 2 } else { 1 });
        }
        Ok(())
    }
    pub(crate) fn direct_sound_music(&self) -> bool {
        self.music_mode == Some(2)
    }
    pub(crate) fn enabled(&self, cat: usize) -> bool {
        self.routes[cat - 1]
    }
    fn level(&self, cat: usize) -> u32 {
        match self.volume[cat] {
            v @ 0..=10000 => v as u32,
            _ => 10000,
        }
    }
    pub(crate) fn gain(&self, cat: usize) -> f32 {
        if cat == 0 || !self.enabled(cat) {
            return 0.;
        }
        amplitude(self.level(0) * self.level(cat) / 10000)
    }
    pub(crate) fn sample_gain(&self, cat: usize, scale: u32) -> f32 {
        if cat != 3 || scale == 10000 {
            return self.gain(cat);
        }
        if !self.enabled(cat) {
            return 0.;
        }
        let level = self.level(cat) * scale.min(10000) / 10000;
        amplitude(self.level(0) * level / 10000)
    }
    pub(crate) fn master(&self) -> u32 {
        self.level(0)
    }
    // Xa2Info stores the master at source-volume publication. A master
    // change alone only retunes the separate mastering voice.
    pub(crate) fn xaudio_gain(&self, cat: usize, source_master: u32, scale: Option<u32>) -> f32 {
        if !self.enabled(cat) {
            return 0.;
        }
        let source = scale.unwrap_or(source_master) as f32 * self.level(cat) as f32 / 100_000_000.;
        source * (self.master() as f32 / 10000.)
    }
    pub(crate) fn bgm_gain(&self, music: &Music) -> f32 {
        self.playing_bgm_gain(music, self.master())
    }
    pub(crate) fn playing_bgm_gain(&self, music: &Music, source_master: u32) -> f32 {
        if !self.enabled(1) {
            return 0.;
        }
        if music.use_table {
            return self.xaudio_gain(1, source_master, None) * (music.level_now() as f32 / 10000.);
        }
        let level = music.level_now() * self.level(1) / 10000;
        amplitude(self.level(0) * level / 10000)
    }
}
impl Script {
    pub(super) fn mixer_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let cat = self.num(s, a[0])? as usize;
        let min = usize::from(matches!(op, 0xc7 | 0x1ba));
        if !(min..=4).contains(&cat) {
            eprintln!("AGE: invalid sound category {cat} for {op:#x}");
            return Ok(Output::Continue);
        }
        if matches!(op, 0xc5 | 0xc7) {
            let mixer = &s.age.read.mixer;
            let value = if op == 0xc5 {
                mixer.volume[cat]
            } else {
                i32::from(mixer.enabled(cat))
            };
            s.put(self.key(a[1], false)?, value)?;
            return Ok(Output::Continue);
        }
        let value = self.num(s, a[1])?;
        let mixer = &mut s.age.read.mixer;
        if op == 0xc6 {
            ensure!(
                (-1..=10000).contains(&value),
                "invalid AGE sound level {value}"
            );
            mixer.volume[cat] = value;
        } else {
            let enabled = value != 0;
            if mixer.enabled(cat) == enabled {
                return Ok(Output::Continue);
            }
            mixer.routes[cat - 1] = enabled;
            if cat == 1 {
                let alt = matches!(mixer.music_mode, Some(2 | -1));
                mixer.music_mode = Some(match (alt, enabled) {
                    (true, true) => 2,
                    (true, false) => -1,
                    (false, true) => 1,
                    (false, false) => 0,
                });
            }
        }
        s.age.read.dirty = true;
        Ok(Output::MixerChanged(cat))
    }
}

/// PCM numbered file lists (42e800/42e850, add at 48a1b0). A reset
/// through N creates the intervening empty lists. Entry zero is implicit.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SoundLists {
    through: i32,
    entries: BTreeMap<i32, Vec<i32>>,
}
impl SoundLists {
    pub(crate) fn valid(&self) -> bool {
        self.through >= 0
            && self.entries.len() <= 65536
            && self
                .entries
                .iter()
                .all(|(&id, v)| (1..=self.through).contains(&id) && v.len() <= 0xffffff)
    }
    pub(super) fn reset(&mut self, id: i32) -> i32 {
        if id < 0 {
            return -1;
        }
        if id > self.through {
            self.through = id;
            return id - 1;
        }
        self.entries.remove(&id);
        0
    }
    pub(super) fn add(&mut self, id: i32, file: i32) -> Result<i32> {
        if !(1..=self.through).contains(&id) {
            return Ok(-1);
        }
        ensure!(
            self.entries.len() < 65536 || self.entries.contains_key(&id),
            "sound list count"
        );
        let items = self.entries.entry(id).or_default();
        if let Some((i, cell)) = items.iter_mut().enumerate().find(|(_, n)| **n == 0) {
            *cell = file;
            return Ok(i as i32 + 1);
        }
        ensure!(items.len() < 0xffffff, "sound list index overflow");
        items.push(file);
        Ok((id << 24) | items.len() as i32)
    }
}
