// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The interpreter's side of the player. The interpreter runs inside of one
//! step of the adapter and never holds the host's services: it reads what the
//! step wrote into [`Io`], and leaves what it wants done there.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use crysirror_core::path::{Mount, VfsPath};
use crysirror_core::service::{CivilTime, CivilTimeZoneProfile, ClientStorage};
use crysirror_core::state::ClientId;
use crysirror_tasks::{Task, TaskPool};
use crysirror_video::mpeg_probe::find_sequence_header;

use crate::ENGINE_ID;
use crate::audio;
use crate::fonts::Fonts;
use crate::setup::{FILE_LIMIT, Game};
use crate::vm::movie::{Player, Progress};
use crate::vm::sound::{Output, Playback, Voice};
use crate::vm::{FontRequest, Glyph, Host, Joystick, Load, LocalTime, MovieFrame};

/// A message box that the player has to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub caption: String,
    pub kind: i32,
}

impl Question {
    /// Numbers of the buttons as Windows has them, the one that has the
    /// focus, and the one that Escape stands for.
    pub fn buttons(&self) -> (&'static [i32], i32, Option<i32>) {
        let ids: &[i32] = match self.kind & 15 {
            1 => &[1, 2],
            2 => &[3, 4, 5],
            3 => &[6, 7, 2],
            4 => &[6, 7],
            5 => &[4, 2],
            _ => &[1],
        };
        let first = (self.kind >> 8 & 3) as usize;
        let escape = if ids.len() == 1 { Some(1) } else { ids.contains(&2).then_some(2) };
        (ids, ids[first.min(ids.len() - 1)], escape)
    }
    pub fn label(id: i32) -> &'static str {
        match id {
            2 => "キャンセル",
            3 => "中止",
            4 => "再試行",
            5 => "無視",
            6 => "はい",
            7 => "いいえ",
            _ => "OK",
        }
    }
}

#[derive(Clone)]
pub struct Play {
    pub file: Arc<[u8]>,
    pub music: bool,
    pub how: Playback,
    pub gain: f32,
    pub pan: i32,
    pub speed: f32,
}

pub enum Sound {
    Play(Voice, Play),
    Stop(Voice),
    Pause(Voice, bool),
    Gain(Voice, f32),
    Pan(Voice, i32),
    Speed(Voice, f32),
}

pub enum Film {
    Play { id: i32, file: Arc<[u8]>, from_ms: u32, gain: f32 },
    Pause(i32, bool),
    Gain(i32, f32),
    Stop(i32),
}

/// What the step knows about a movie.
#[derive(Default)]
pub struct Screening {
    pub ended: bool,
    pub failed: bool,
    pub position: u32,
    pub frame: Option<MovieFrame>,
}

pub struct Io {
    // For the interpreter.
    pub now: u32,
    pub time: LocalTime,
    pub keys: [bool; 256],
    pub mouse_buttons: i32,
    pub mouse: (i32, i32),
    pub active: bool,
    pub joystick: Option<Joystick>,
    pub typed: String,
    pub playing: HashMap<Voice, bool>,
    pub films: HashMap<i32, Screening>,
    pub answer: Option<i32>,

    // For the host.
    pub question: Option<Question>,
    pub title: Option<String>,
    pub fullscreen: Option<bool>,
    pub warp: Option<(i32, i32)>,
    pub text_field: Option<[i32; 4]>,
    pub sounds: Vec<Sound>,
    pub reels: Vec<Film>,
    pub notes: Vec<String>,
}

impl Default for Io {
    fn default() -> Self {
        Self {
            now: 0,
            time: LocalTime { year: 2000, month: 1, day: 1, weekday: 6, ..Default::default() },
            keys: [false; 256],
            mouse_buttons: 0,
            mouse: (0, 0),
            active: true,
            joystick: None,
            typed: String::new(),
            playing: HashMap::new(),
            films: HashMap::new(),
            answer: None,
            question: None,
            title: None,
            fullscreen: None,
            warp: None,
            text_field: None,
            sounds: Vec::new(),
            reels: Vec::new(),
            notes: Vec::new(),
        }
    }
}

pub type SharedIo = Rc<RefCell<Io>>;
pub type Zone = Rc<RefCell<Option<CivilTimeZoneProfile>>>;

/// Amplitude of a volume in hundredths of a decibel.
pub fn gain(volume: i32) -> f32 {
    if volume <= -10000 { 0. } else { 10f32.powf(volume as f32 / 2000.) }
}

pub fn local(t: &CivilTime) -> LocalTime {
    LocalTime {
        year: t.year,
        month: t.month.into(),
        day: t.day.into(),
        weekday: t.weekday().unwrap_or(0).into(),
        hour: t.hour.into(),
        minute: t.minute.into(),
        second: t.second.into(),
        millisecond: t.millisecond.into(),
    }
}

// Sound.

struct Channel {
    file: Arc<[u8]>,
    music: bool,
    volume: i32,
    pan: i32,
    speed: f32,
    paused: bool,
}

struct Mixer {
    io: SharedIo,
    channels: BTreeMap<Voice, Channel>,
    still: bool,
}

impl Mixer {
    fn send(&self, sound: Sound) {
        self.io.borrow_mut().sounds.push(sound);
    }
}

impl Output for Mixer {
    fn open(&mut self, file: Arc<[u8]>, music: bool) -> Voice {
        let voice = (1..).find(|n| !self.channels.contains_key(n)).unwrap_or(1);
        let channel = Channel { file, music, volume: 0, pan: 0, speed: 1., paused: false };
        self.channels.insert(voice, channel);
        voice
    }
    fn close(&mut self, voice: Voice) {
        if self.channels.remove(&voice).is_some() {
            self.send(Sound::Stop(voice));
            self.io.borrow_mut().playing.remove(&voice);
        }
    }
    fn play(&mut self, voice: Voice, how: Playback) {
        let Some(c) = self.channels.get_mut(&voice) else { return };
        c.paused = false;
        let play = Play {
            file: c.file.clone(),
            music: c.music,
            how,
            gain: gain(c.volume),
            pan: c.pan,
            speed: c.speed,
        };
        self.send(Sound::Play(voice, play));
        self.io.borrow_mut().playing.insert(voice, true);
        if self.still {
            self.send(Sound::Pause(voice, true));
        }
    }
    fn stop(&mut self, voice: Voice) {
        if self.channels.contains_key(&voice) {
            self.send(Sound::Stop(voice));
            self.io.borrow_mut().playing.remove(&voice);
        }
    }
    fn pause(&mut self, voice: Voice, on: bool) {
        let Some(c) = self.channels.get_mut(&voice) else { return };
        c.paused = on;
        if !self.still {
            self.send(Sound::Pause(voice, on));
        }
    }
    fn volume(&mut self, voice: Voice, volume: i32) {
        let Some(c) = self.channels.get_mut(&voice) else { return };
        if std::mem::replace(&mut c.volume, volume) != volume {
            self.send(Sound::Gain(voice, gain(volume)));
        }
    }
    fn pan(&mut self, voice: Voice, pan: i32) {
        let Some(c) = self.channels.get_mut(&voice) else { return };
        c.pan = pan;
        self.send(Sound::Pan(voice, pan));
    }
    fn speed(&mut self, voice: Voice, speed: f32) {
        let Some(c) = self.channels.get_mut(&voice) else { return };
        c.speed = speed;
        self.send(Sound::Speed(voice, speed));
    }
    fn playing(&self, voice: Voice) -> bool {
        self.io.borrow().playing.get(&voice).copied().unwrap_or(false)
    }
    fn pause_all(&mut self, on: bool) {
        self.still = on;
        for (&voice, c) in &self.channels {
            if !c.paused && self.playing(voice) {
                self.send(Sound::Pause(voice, on));
            }
        }
    }
}

// Movies.

struct Projector {
    io: SharedIo,
    /// File and volume.
    films: HashMap<i32, (Arc<[u8]>, f32)>,
}

/// Picture size from the header of an MPEG, AVI or Windows Media file.
fn picture_size(file: &[u8]) -> Option<(i32, i32)> {
    let head = &file[..file.len().min(1 << 20)];
    let pair = |at: usize| {
        let word = |at: usize| Some(i32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?));
        Some((word(at)?, word(at + 4)?))
    };
    let size = if head.starts_with(b"RIFF") {
        let at = head.windows(4).position(|w| w == b"avih")?;
        pair(at + 40)?
    } else if head.starts_with(&[0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11]) {
        const VIDEO: [u8; 16] = [
            0xc0, 0xef, 0x19, 0xbc, 0x4d, 0x5b, 0xcf, 0x11, 0xa8, 0xfd, 0, 0x80, 0x5f, 0x5c, 0x44,
            0x2b,
        ];
        let at = head.windows(16).position(|w| w == VIDEO)?;
        // Behind it: correction type, offset, two lengths, flags, reserved.
        pair(at + 16 + 16 + 8 + 4 + 4 + 2 + 4)?
    } else {
        let h = find_sequence_header(head)?;
        (h.width.into(), h.height.into())
    };
    ((1..=8192).contains(&size.0) && (1..=8192).contains(&size.1)).then_some(size)
}

impl Player for Projector {
    fn open(&mut self, id: i32, file: Arc<[u8]>) -> Option<(i32, i32)> {
        let size = picture_size(&file)?;
        self.films.insert(id, (file, 1.));
        Some(size)
    }
    fn close(&mut self, id: i32) {
        self.stop(id);
        self.films.remove(&id);
    }
    fn play(&mut self, id: i32, from_ms: u32) {
        let Some((file, gain)) = self.films.get(&id) else { return };
        let mut io = self.io.borrow_mut();
        io.films.insert(id, Screening { position: from_ms, ..Default::default() });
        io.reels.push(Film::Play { id, file: file.clone(), from_ms, gain: *gain });
    }
    fn pause(&mut self, id: i32, on: bool) {
        self.io.borrow_mut().reels.push(Film::Pause(id, on));
    }
    fn stop(&mut self, id: i32) {
        let mut io = self.io.borrow_mut();
        if io.films.remove(&id).is_some() {
            io.reels.push(Film::Stop(id));
        }
    }
    fn volume(&mut self, id: i32, volume: i32) {
        let Some(film) = self.films.get_mut(&id) else { return };
        film.1 = gain(crate::vm::sound::decibels(volume));
        self.io.borrow_mut().reels.push(Film::Gain(id, film.1));
    }
    fn frame(&mut self, id: i32) -> Option<MovieFrame> {
        self.io.borrow_mut().films.get_mut(&id)?.frame.take()
    }
    fn progress(&self, id: i32) -> Progress {
        match self.io.borrow().films.get(&id) {
            Some(s) if s.failed => Progress::Failed,
            Some(s) if s.ended => Progress::Ended,
            Some(_) => Progress::Running,
            None => Progress::Ended,
        }
    }
    fn position(&self, id: i32) -> u32 {
        self.io.borrow().films.get(&id).map_or(0, |s| s.position)
    }
}

// Files, saves and everything else.

pub struct Bridge {
    pub io: SharedIo,
    pub game: Arc<Game>,
    pub storage: Arc<dyn ClientStorage>,
    pub client: ClientId,
    pub zone: Zone,
    pub pool: TaskPool,
    pub fonts: Fonts,
    loading: Option<Task<Option<Arc<[u8]>>>>,
    mixer: Mixer,
    projector: Projector,
}

impl Bridge {
    pub fn new(
        io: SharedIo,
        game: Arc<Game>,
        storage: Arc<dyn ClientStorage>,
        client: ClientId,
        zone: Zone,
        pool: TaskPool,
        fonts: Fonts,
    ) -> Self {
        Self {
            mixer: Mixer { io: io.clone(), channels: BTreeMap::new(), still: false },
            projector: Projector { io: io.clone(), films: HashMap::new() },
            io,
            game,
            storage,
            client,
            zone,
            pool,
            fonts,
            loading: None,
        }
    }
    fn say(&self, text: String) {
        self.io.borrow_mut().notes.push(text);
    }
    /// Windows does not tell names apart by case, so saves have one case.
    fn save_path(name: &str) -> Option<VfsPath> {
        VfsPath::new(Mount::Save, &format!("{ENGINE_ID}/{}", name.to_lowercase())).ok()
    }
    fn font_notes(&mut self) {
        for note in std::mem::take(&mut self.fonts.notes) {
            self.say(note);
        }
    }
}

impl Host for Bridge {
    fn read_file(&mut self, name: &str) -> Option<Arc<[u8]>> {
        match self.game.read(name)? {
            Ok(data) => Some(data),
            Err(e) => {
                self.say(format!("{e:#}"));
                None
            }
        }
    }
    fn file_size(&mut self, name: &str) -> Option<u64> {
        self.game.archives.find(name).map(|(_, e)| e.unpacked_size.into())
    }
    fn member_size(&mut self, archive: &str, name: &str) -> Option<u64> {
        self.game.archives.member(archive, name).map(|e| e.unpacked_size.into())
    }
    fn read_loose(&mut self, name: &str) -> Option<Arc<[u8]>> {
        self.game.folder.read(self.game.loose_name(name), FILE_LIMIT).map(Into::into)
    }
    fn loose_size(&mut self, name: &str) -> Option<u64> {
        self.game.folder.size(self.game.loose_name(name))
    }
    fn begin_load(&mut self, name: &str) -> bool {
        if self.game.archives.find(name).is_none() {
            return false;
        }
        let (game, name) = (self.game.clone(), name.to_owned());
        // A full queue reads the file at once.
        self.loading = self.pool.spawn(move |_| game.read(&name).transpose()).ok();
        self.loading.is_some()
    }
    fn poll_load(&mut self) -> Load {
        let Some(task) = &mut self.loading else { return Load::Ready(None) };
        let data = match task.poll_owner() {
            Ok(None) => return Load::Pending,
            Ok(Some(data)) => data,
            Err(e) => {
                self.say(format!("{e:#}"));
                None
            }
        };
        self.loading = None;
        Load::Ready(data)
    }

    fn read_save(&mut self, name: &str) -> Option<Vec<u8>> {
        self.storage.read(&Self::save_path(name)?).ok()
    }
    fn write_save(&mut self, name: &str, data: &[u8]) -> bool {
        let Some(path) = Self::save_path(name) else { return false };
        match self.storage.write_atomic(&path, data) {
            Ok(()) => true,
            Err(e) => {
                self.say(format!("save {name}: {e}"));
                false
            }
        }
    }
    fn delete_save(&mut self, name: &str) -> bool {
        Self::save_path(name).is_some_and(|p| self.storage.remove(&p).is_ok())
    }
    fn save_time(&mut self, name: &str) -> Option<LocalTime> {
        let path = Self::save_path(name)?;
        let ms = self.storage.metadata(Mount::Save, path.relative()).ok()??.modified_ms?;
        let time = match self.zone.borrow().as_ref() {
            Some(zone) => zone.crt_local_time(self.client, ms.div_euclid(1000)),
            None => CivilTime::from_unix_ms(self.client, ms, 0),
        };
        time.map(|t| local(&t))
    }

    fn program(&self) -> Option<String> {
        self.game.program.clone()
    }
    fn milliseconds(&self) -> u32 {
        self.io.borrow().now
    }
    fn local_time(&self) -> LocalTime {
        self.io.borrow().time
    }

    fn set_title(&mut self, title: &str) {
        self.io.borrow_mut().title = Some(title.into());
    }
    fn set_fullscreen(&mut self, on: bool) {
        self.io.borrow_mut().fullscreen = Some(on);
    }
    fn message_box(&mut self, text: &str, caption: &str, kind: i32) -> Option<i32> {
        let mut io = self.io.borrow_mut();
        if io.answer.is_some() {
            io.question = None;
            return io.answer.take();
        }
        io.question.get_or_insert_with(|| Question {
            text: text.into(),
            caption: caption.into(),
            kind,
        });
        None
    }

    fn key_down(&self, key: i32) -> bool {
        usize::try_from(key).ok().and_then(|k| self.io.borrow().keys.get(k).copied()).unwrap_or(false)
    }
    fn mouse_buttons(&self) -> i32 {
        self.io.borrow().mouse_buttons
    }
    fn active(&self) -> bool {
        self.io.borrow().active
    }
    fn mouse(&self) -> (i32, i32) {
        self.io.borrow().mouse
    }
    fn set_mouse(&mut self, x: i32, y: i32) {
        let mut io = self.io.borrow_mut();
        io.mouse = (x, y);
        io.warp = Some((x, y));
    }
    fn joystick(&self) -> Option<Joystick> {
        self.io.borrow().joystick
    }
    fn text_field(&mut self, area: Option<[i32; 4]>) {
        self.io.borrow_mut().text_field = area;
    }
    fn typed(&mut self) -> String {
        std::mem::take(&mut self.io.borrow_mut().typed)
    }

    fn text_extent(&mut self, font: Option<&FontRequest>, text: &[u8]) -> (i32, i32) {
        let size = self.fonts.extent(font, text);
        self.font_notes();
        size
    }
    fn ascent(&mut self, font: Option<&FontRequest>) -> i32 {
        self.fonts.ascent(font)
    }
    fn glyph(&mut self, font: Option<&FontRequest>, code: i32) -> Glyph {
        let glyph = self.fonts.glyph(font, code);
        self.font_notes();
        glyph
    }
    fn faces(&mut self) -> Vec<Vec<u8>> {
        self.fonts.names()
    }

    fn sound(&mut self) -> &mut dyn Output {
        &mut self.mixer
    }
    fn movies(&mut self) -> &mut dyn Player {
        &mut self.projector
    }
    fn note(&mut self, text: &str) {
        self.say(text.into());
    }
}

/// Length of a loop's start in sample frames of the file.
pub fn frames(file: &[u8], ms: u32) -> u64 {
    u64::from(ms) * audio::sample_rate(file).unwrap_or(44100) as u64 / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_of_message_boxes() {
        let ask = |kind| Question { text: String::new(), caption: String::new(), kind }.buttons();
        assert_eq!(ask(0x40), (&[1][..], 1, Some(1)));
        assert_eq!(ask(0x124), (&[6, 7][..], 7, None));
        assert_eq!(ask(0x223), (&[6, 7, 2][..], 2, Some(2)));
        assert_eq!(ask(0x301).1, 2);
    }

    #[test]
    fn sizes_of_movie_headers() {
        let mut avi = vec![0; 80];
        avi[..4].copy_from_slice(b"RIFF");
        avi[24..28].copy_from_slice(b"avih");
        avi[64..68].copy_from_slice(&640i32.to_le_bytes());
        avi[68..72].copy_from_slice(&480i32.to_le_bytes());
        assert_eq!(picture_size(&avi), Some((640, 480)));
        assert_eq!(picture_size(b"nothing"), None);
    }

    #[test]
    fn volumes() {
        assert_eq!((gain(0), gain(-10000)), (1., 0.));
        assert!((gain(-2000) - 0.1).abs() < 1e-6);
    }
}
