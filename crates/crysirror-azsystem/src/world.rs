// SPDX-License-Identifier: MPL-2.0
//! What all screens of the program share, and the interface they fill.
use crate::{
    Config,
    button::{Button, Buttons, Event, Faces},
    data::{Data, at},
    files::{Answer, Files, Picture},
    log::Log,
    script::encode,
    sound::{MUSIC, Sounds},
    stage::{Art, Composer, Stage},
    store::Store,
    text::Look,
    transition::{Request, Transition},
};
use anyhow::Result;
use crysirror_core::service::CivilTime;
use serde_json::{Value as Json, json};
use std::sync::Arc;

/// Numbers the program gives its screens.
pub(crate) mod screen {
    pub const LOGO: i32 = 1;
    pub const OPENING: i32 = 2;
    pub const OPENING_AGAIN: i32 = 3;
    pub const ENDING: i32 = 5;
    pub const PAGES: i32 = 7;
    pub const POEM: i32 = 8;
    pub const LAST_POEM: i32 = 9;
    pub const EYECATCH: i32 = 10;
    pub const TITLE: i32 = 11;
    pub const LOAD: i32 = 12;
    pub const SAVE: i32 = 13;
    pub const GALLERY: i32 = 15;
    pub const VIEWER: i32 = 16;
    pub const MUSIC: i32 = 17;
    pub const EVENTS: i32 = 18;
    pub const EVENT: i32 = 19;
    pub const ROUTES: i32 = 20;
    pub const DIARY: i32 = 21;
    pub const DIARY_PAGES: i32 = 22;
    pub const TALES: i32 = 23;
    pub const TALE: i32 = 24;
    pub const FIT: i32 = 25;
    pub const EXTRA: i32 = 26;
    pub const EXTRA_TALE: i32 = 27;
    pub const STORY: i32 = 28;
    pub const LOG: i32 = 29;
}

/// What a screen asks of the program.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ask {
    /// It is done; two values say how.
    Leave([i32; 2]),
    Quit,
    Title,
    Version,
}

/// Keys, by the numbers Windows gives them.
pub(crate) mod key {
    pub const ENTER: i32 = 13;
    pub const CTRL: i32 = 17;
    pub const ESCAPE: i32 = 27;
    pub const SPACE: i32 = 32;
    pub const PAGE_UP: i32 = 33;
    pub const PAGE_DOWN: i32 = 34;
    pub const LEFT: i32 = 37;
    pub const UP: i32 = 38;
    pub const RIGHT: i32 = 39;
    pub const DOWN: i32 = 40;
    pub const F1: i32 = 112;
    pub const F2: i32 = 113;
    pub const F3: i32 = 114;
    pub const F4: i32 = 115;
    pub const F5: i32 = 116;
    pub const F7: i32 = 118;
    pub const F8: i32 = 119;
    pub const F9: i32 = 120;
}

pub(crate) type Drawing = (String, [i32; 2], Vec<u8>, Option<String>);

pub(crate) struct World {
    pub config: Config,
    pub files: Files,
    pub store: Store,
    pub data: Data,
    pub log: Log,
    pub stage: Stage,
    pub buttons: Buttons,
    pub sounds: Sounds,
    pub look: Look,
    pub composer: Composer,
    pub transition: Option<Transition>,
    /// The next transition, which begins from what is on the screen.
    pub request: Option<Request>,
    pub now: u64,
    /// The time of day in ms, once it is known.
    pub civil: Option<CivilTime>,
    pub civil_at: u64,
    seed: u32,
    /// Number of the present screen, the one before it, and its two values.
    pub id: i32,
    pub before: i32,
    pub with: [i32; 2],
    pub ask: Option<Ask>,
    /// Numbers the picture viewer goes through.
    pub shown: Vec<i32>,
    /// Pages of the gallery and of the scenes that were open last.
    pub pages: [i32; 2],
    /// Pictures made here: name, size, pixels until they are uploaded, and
    /// the name they got then.
    pub drawings: Vec<Drawing>,
    /// Operations for the shared interface.
    pub ui: Vec<Json>,
}

impl World {
    pub fn new(config: Config, files: Files, store: Store, data: Data, sounds: Sounds) -> Self {
        Self {
            config,
            files,
            store,
            data,
            log: Log::default(),
            stage: Stage::default(),
            buttons: Buttons::default(),
            sounds,
            look: Look::new("default", None),
            composer: Composer::default(),
            transition: None,
            request: None,
            now: 0,
            civil: None,
            civil_at: 0,
            seed: 0x2545_f491,
            id: 0,
            before: 0,
            with: [0; 2],
            ask: None,
            shown: vec![],
            pages: [0; 2],
            drawings: vec![],
            ui: vec![],
        }
    }
    /// Fifteen random bits, as the C library gives them.
    pub fn random(&mut self) -> i32 {
        self.seed = self.seed.wrapping_mul(214_013).wrapping_add(2_531_011);
        (self.seed >> 16 & 0x7fff) as i32
    }
    pub fn stir(&mut self, with: u32) {
        self.seed ^= with;
    }
    pub fn leave(&mut self, a: i32, b: i32) {
        self.ask = Some(Ask::Leave([a, b]));
    }
    pub fn picture(&mut self, name: &str) -> Answer<Option<Arc<Picture>>> {
        let picture = self.files.picture(name)?;
        if picture.is_none() {
            log::warn!("AZ System: no picture {name}");
        }
        Ok(picture)
    }
    /// Asks for many pictures; waits until all are described.
    pub fn need(&mut self, names: &[&str]) -> Answer {
        self.files.pictures(names.iter().copied())
    }
    /// A picture that is made once and kept under a name.
    pub fn made(&mut self, name: &str, size: [i32; 2], pixels: impl FnOnce() -> Vec<u8>) -> Art {
        let name = format!("drawn/{name}");
        if !self.drawings.iter().any(|(known, ..)| *known == name) {
            self.drawings.push((name.clone(), size, pixels(), None));
        }
        Art::picture(&Picture { asset: name, size, alpha: true })
    }
    /// A picture of the numbered list.
    pub fn numbered(&mut self, number: i32) -> Answer<Option<Arc<Picture>>> {
        match self.data.pictures.name(number).map(str::to_owned) {
            Some(name) => self.picture(&name),
            None => Ok(None),
        }
    }
    pub fn button(&mut self, name: &str, at: [i32; 2]) -> Answer<Button> {
        Ok(Button::new(Faces::load(&mut self.files, name)?, at))
    }
    /// Loads a button and shows it.
    pub fn put_button(&mut self, id: i32, name: &str, at: [i32; 2]) -> Answer {
        let button = self.button(name, at)?;
        self.buttons.add(&mut self.stage, id, button);
        Ok(())
    }
    /// Buttons work from now on; one under the pointer notices.
    pub fn enable(&mut self, id: i32, enabled: bool) {
        self.buttons.enable(id, enabled);
        if enabled {
            let at = self.buttons.pointer;
            self.buttons.moved(&mut self.stage, at);
        }
    }

    /// Fades to what the stage holds now.
    pub fn turn(&mut self, request: Request) {
        self.request = Some(request);
    }
    pub fn fade(&mut self, interval: i32, steps: i32) {
        self.turn(Request::new(2, [interval, steps, 0, 0]));
    }
    /// Whether the step at hand has to wait for a transition.
    pub fn turning(&self) -> bool {
        self.transition.is_some() || self.request.is_some()
    }

    pub fn play_track(&mut self, channel: usize, track: i32, looping: bool, fade: bool) {
        let Some(name) = self.data.tracks.name(track).map(str::to_owned) else { return };
        let (on, volume) = (self.data.on(at::MUSIC_ON), self.data.byte(at::MUSIC_VOLUME));
        self.sounds.play(channel, on, &name, looping, 0, volume, fade);
    }
    /// A song by its file, from the start and once.
    pub fn play_song(&mut self, name: &str) {
        let (on, volume) = (self.data.on(at::MUSIC_ON), self.data.byte(at::MUSIC_VOLUME));
        self.sounds.play(MUSIC, on, name, false, 0, volume, false);
    }
    /// The song of the title and the screens around it, which grows with the
    /// chapters that are done.
    pub fn play_theme(&mut self) {
        let done = (1..=8).chain(11..=18).filter(|n| self.data.chapter(*n)).count();
        let track = match done {
            0 => 23,
            1..=3 => 24,
            4..=8 => 25,
            9..=15 => 26,
            _ => 27,
        };
        self.play_track(MUSIC, track, true, false);
    }
    pub fn play_sound(&mut self, channel: usize, name: &str) {
        let (on, volume) = (self.data.on(at::SOUND_ON), self.data.byte(at::SOUND_VOLUME));
        self.sounds.play(channel, on, name, false, 0, volume, false);
    }

    pub fn set_title(&mut self, part: &[u8]) {
        let title = &self.config.identity.title;
        let title = if part.is_empty() {
            title.clone()
        } else {
            format!("{title} [{}]", crate::script::decode(part))
        };
        self.ui.push(json!({"op": "set_title", "text": title}));
    }
    pub fn title(&self) -> Vec<u8> {
        encode(&self.config.identity.title)
    }
    pub fn unix_ms(&self) -> i64 {
        self.civil.map_or(0, |time| time.unix_ms + self.now.saturating_sub(self.civil_at) as i64)
    }
    /// Now, as saves show it.
    pub fn date(&self) -> String {
        let parts = self.civil.and_then(|time| {
            CivilTime::from_unix_ms(time.client, self.unix_ms(), time.utc_offset_seconds)
        });
        parts.map_or(String::new(), |t| {
            format!("{:4}/{:02}/{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute)
        })
    }

    pub fn save_options(&mut self) -> Result<()> {
        let file = self.data.options_file()?;
        self.store.put("option.sav", file);
        Ok(())
    }
    pub fn new_game(&mut self) {
        self.log.clear();
        let title = self.config.identity.title.clone();
        self.data.new_game(&title);
    }
    pub fn end_game(&mut self) -> Result<()> {
        self.data.end_game();
        self.save_options()
    }
}

/// One screen of the program. A call that waits for a file starts over.
pub(crate) trait Screen {
    /// Fills the stage.
    fn create(&mut self, w: &mut World) -> Answer;
    /// The screen has faded in.
    fn begin(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    fn tick(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    fn button(&mut self, _: &mut World, _id: i32, _event: Event) -> Answer {
        Ok(())
    }
    fn key(&mut self, _: &mut World, _key: i32) -> Answer {
        Ok(())
    }
    fn key_up(&mut self, _: &mut World, _key: i32) {}
    /// Left button up anywhere.
    fn click(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    /// Right button up anywhere.
    fn back(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    fn moved(&mut self, _: &mut World, _at: [i32; 2]) {}
    /// Notches away from the user are positive.
    fn wheel(&mut self, _: &mut World, _turn: i32) -> Answer {
        Ok(())
    }
    /// What it leaves playing when it goes.
    fn leave(&mut self, _: &mut World) {}
    fn describe(&self) -> Json {
        Json::Null
    }
}
