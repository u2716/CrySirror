// SPDX-License-Identifier: MPL-2.0
//! Title sound viewer, application scene 11.
use super::*;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Music {
    pub(super) tracks: Vec<String>,
    pub(super) title: String,
    pub(super) available: Vec<bool>,
    pub(super) current: Option<usize>,
    last: Option<usize>,
    pub(super) playing: bool,
    pub(super) paused: bool,
    pub(super) shuffle: bool,
    pub(super) continuous: bool,
    pub(super) changed: bool,
    pub(super) ended: bool,
    order: Vec<usize>,
    seed: u32,
}
impl Music {
    pub(super) fn heard(&mut self, name: &str) {
        let name = name.replace('\\', "/");
        for (s, heard) in self.tracks.iter().zip(&mut self.available) {
            if *s == name {
                *heard = true;
            }
        }
    }
}
impl Menu {
    pub(in super::super) fn music_active(&self) -> bool {
        self.music.playing && !self.music.paused && !self.music.ended && self.pending.is_empty()
    }
    pub(in super::super) fn music_ended(&mut self) {
        self.music.ended = true;
    }
    pub(in super::super) fn heard(&mut self, name: &str) {
        self.music.heard(name);
    }
}

impl Music {
    pub(super) fn valid(&self) -> bool {
        let n = self.tracks.len();
        n <= 50
            && self.available.len() == n
            && self
                .current
                .is_none_or(|i| self.available.get(i) == Some(&true))
            && self.last.is_none_or(|i| i < n)
            && (!self.paused || self.playing)
            && (!self.playing || self.current.is_some())
            && self.order.len() <= 50
            && self.order.iter().all(|&i| i < n)
            && self
                .tracks
                .iter()
                .all(|s| VfsPath::new(Mount::Asset, s).is_ok())
    }
    pub(super) fn row(&self, i: usize, hover: Option<usize>) -> u32 {
        if !self.available.contains(&true) {
            return 4;
        }
        match i {
            9 if self.playing && !self.paused => 2,
            10 if !self.playing => 4,
            10 if self.paused => 2,
            11 if !self.playing => 2,
            13 if self.shuffle => 2,
            14 if self.continuous => 2,
            _ => u32::from(hover == Some(i)),
        }
    }
    fn choose(&mut self, previous: bool) {
        let n = self.tracks.len();
        if n == 0 {
            return;
        }
        let track = |i: usize| self.order.get(i).copied().unwrap_or(i);
        let mut cursor = (0..n)
            .find(|&i| Some(track(i)) == self.current)
            .unwrap_or(if previous { 0 } else { n - 1 });
        for _ in 0..n {
            cursor = (cursor + if previous { n - 1 } else { 1 }) % n;
            let i = track(cursor);
            if self.available[i] {
                self.current = Some(i);
                return;
            }
        }
    }
    fn stop(&mut self, pending: &mut Vec<u8>) {
        self.last = self.current.take();
        self.playing = false;
        self.paused = false;
        self.ended = false;
        pending.push(13);
    }
    pub(super) fn leave(&mut self, pending: &mut Vec<u8>) {
        if self.changed {
            pending.push(14);
        }
        self.current = None;
        self.last = None;
        self.playing = false;
        self.paused = false;
        self.changed = false;
        self.shuffle = false;
        self.continuous = false;
        self.order.clear();
        self.ended = false;
    }
    pub(super) fn click(&mut self, i: usize, pending: &mut Vec<u8>) {
        match i {
            8 | 12 => {
                self.choose(i == 8);
                if !self.playing {
                    return;
                }
            }
            10 => {
                self.paused = true;
                pending.push(12);
                return;
            }
            9 if self.paused => {
                self.paused = false;
                pending.push(12);
                return;
            }
            9 => {
                if self.shuffle {
                    self.current = None;
                    self.choose(false);
                } else if self.current.is_none() {
                    self.current = self.last;
                    if self.current.is_none() {
                        self.choose(false);
                    }
                }
            }
            11 => {
                self.stop(pending);
                return;
            }
            13 => {
                self.shuffle = !self.shuffle;
                self.continuous = false;
                self.order.clear();
                if self.shuffle {
                    // 627120 swaps every position with MT output modulo the entire table.
                    let n = self.tracks.len();
                    self.order.extend(0..n);
                    let mut rng = crysirror_core::random::Mt19937::new(self.seed);
                    for j in 0..n {
                        self.order.swap(j, rng.next_u32() as usize % n);
                    }
                    self.seed = rng.next_u32();
                }
                return;
            }
            14 => {
                self.continuous = !self.continuous;
                self.shuffle = false;
                self.order.clear();
                return;
            }
            16.. => self.current = Some(i - 16),
            _ => unreachable!(),
        }
        self.playing = true;
        self.paused = false;
        self.changed = true;
        pending.push(11);
    }
    pub(super) fn on_end(&mut self, pending: &mut Vec<u8>) {
        self.ended = false;
        if self.shuffle || self.continuous {
            self.click(12, pending);
        } else {
            self.stop(pending);
        }
    }
}
impl Menu {
    pub(super) fn music_output(&self, cue: u8) -> Result<Output> {
        let m = &self.music;
        Ok(match cue {
            11 => {
                let i = m.current.context("missing music selection")?;
                ensure!(
                    m.available.get(i) == Some(&true),
                    "unavailable music selection"
                );
                let track = m.tracks.get(i).context("invalid music selection")?;
                VfsPath::new(Mount::Asset, track)?;
                Output::Sound(0, track.clone(), false, self.sections.music_level(), 0, 0)
            }
            12 => Output::NekoMusicPause(m.paused),
            13 => Output::Stop(0, 0),
            14 => {
                VfsPath::new(Mount::Asset, &m.title)?;
                Output::Sound(
                    0,
                    m.title.clone(),
                    true,
                    self.sections.music_level() / 5,
                    0,
                    1000,
                )
            }
            _ => anyhow::bail!("unknown music output"),
        })
    }
}
