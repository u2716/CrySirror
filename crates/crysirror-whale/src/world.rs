// SPDX-License-Identifier: MPL-2.0
//! Everything a running game consists of, and how it reads its story: lines,
//! marks for what was read, skipping and going on by itself.
use crate::{
    effects::{Frozen, Turn},
    files::{Answer, Files, Halt},
    flow::{Flow, Spot},
    input::{Event, Input, event},
    letters::{Pen, Style},
    message::{Message, Pace, wait},
    movie::Films,
    save::Saves,
    script::Line,
    settings::Settings,
    sound::Sounds,
    squirrel::Screens,
    stage::{Body, Stage},
    store::Store,
    value::{Place, Value, Variables, decode},
};
use anyhow::{Context, Result};
use crysirror_core::service::CivilTime;
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

/// Why the script machine rests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stop {
    No,
    /// A function of the screens runs.
    Squirrel,
}

/// The builds of the engine whose commands differ.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Build {
    /// Names with dots; results come first.
    Dotted,
    Plain,
    /// Movements can have begun earlier.
    Late,
}

/// How the story goes on without the player.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Modes {
    pub auto: bool,
    pub skip: bool,
    /// Held keys or skipping: nothing waits.
    pub fast: bool,
    /// 1 to the next line that was not read, 2 back to a line of the log.
    pub jump: i32,
    /// What `eventWait` tells about it next.
    pub event: i32,
    /// Skipping that began by itself.
    pub by_itself: i32,
    /// The story is at a place where it may.
    pub ready: bool,
}
impl Modes {
    fn bits(&self) -> i32 {
        i32::from(self.auto) | i32::from(self.skip) << 1
    }
    fn off(&mut self) {
        (self.auto, self.skip, self.fast) = (false, false, false);
    }
    pub fn stop(&mut self) {
        if self.event == 0 {
            self.event = self.bits() << 4 | 1;
        }
        self.by_itself &= 1;
        self.off();
    }
    fn start_skip(&mut self) {
        self.event = i32::from(self.auto) << 4 | 3;
        (self.auto, self.skip, self.fast) = (false, true, true);
    }
}

/// A question the program asks in a window of its own.
#[derive(Clone, Debug)]
pub(crate) struct Question {
    pub text: String,
    pub asks: bool,
    pub shown: bool,
    pub answer: Option<bool>,
}

/// What the host is to do.
#[derive(Default)]
pub(crate) struct Outbox {
    pub ui: Vec<Json>,
    pub addresses: Vec<String>,
    pub clipboard: Option<String>,
}

/// The small picture of a save.
pub(crate) enum Shot {
    None,
    Wanted(Box<Frozen>, [i32; 2]),
    Drawing,
    Ready([u32; 2], Arc<[u8]>),
}

/// Scripts as the archive has them, with what their names add up to.
pub(crate) struct Library {
    pub hashes: Vec<u64>,
    pub places: HashMap<u64, usize>,
}

pub(crate) struct World {
    pub build: Build,
    pub old: bool,
    pub variables: Variables,
    pub library: Library,
    pub flow: Flow,
    pub stop: Stop,
    /// The machine was put elsewhere by a command.
    pub moved: bool,
    pub stage: Stage,
    pub files: Files,
    pub message: Message,
    pub settings: Settings,
    pub sounds: Sounds,
    pub input: Input,
    pub store: Store,
    pub saves: Saves,
    pub screens: Screens,
    pub pen: Pen,
    pub modes: Modes,
    pub films: Films,
    pub turn: Option<Turn>,
    pub shot: Shot,
    pub question: Option<Question>,
    pub out: Outbox,
    pub halted: bool,

    pub now: u64,
    pub frame: u64,
    pub begun: u64,
    pub civil: Option<(CivilTime, u64)>,
    held: Option<u64>,
    idled: Option<u64>,
    pub until: Option<u64>,

    /// Labels called before a text is laid out and when it waits.
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    /// The line whose text is about to be laid out.
    said: Option<Spot>,
    /// Hash and line of the text that is being told.
    pub talking: Option<(u64, i32)>,
    pub known: bool,
    pub read: BTreeMap<u64, BTreeSet<i32>>,
    /// The line of the log a jump leads to.
    pub target: Option<(u64, i32)>,
    /// Pictures have to be read again before the story goes on.
    pub waking: bool,
    /// Text of sprites: size and style.
    pub label: (i32, Style),
    pub label_font: Vec<u8>,
    pub found: Vec<Vec<u8>>,
    pub shown_cursor: Vec<u8>,
}

/// What a game brings along when it starts.
pub(crate) struct Boot {
    pub book: Arc<crate::script::Book>,
    pub hashes: Vec<u64>,
    pub build: Build,
    pub store: Store,
}

impl World {
    pub fn new(boot: Boot, canvas: [u32; 2], files: Files, sounds: Sounds, now: u64) -> Self {
        let Boot { book, hashes, build, store } = boot;
        let places = hashes.iter().enumerate().map(|(n, hash)| (*hash, n)).collect();
        let mut flow = Flow::new(book, (now as u32).wrapping_mul(2_654_435_761) | 1);
        flow.at.script = hashes.iter().position(|hash| *hash == crysirror_formats_arc::whale_hash(b"script/0.txt")).unwrap_or(0);
        let mut stage = Stage::new(canvas.map(|n| n as i32), 1.0);
        stage.now = now;
        Self {
            build,
            old: build == Build::Dotted,
            variables: Variables::default(),
            library: Library { hashes, places },
            flow,
            stop: Stop::No,
            moved: false,
            stage,
            files,
            message: Message::new(),
            settings: Settings::new(),
            sounds,
            input: Input::new(),
            store,
            saves: Saves::default(),
            screens: Screens::default(),
            pen: Pen::default(),
            modes: Modes::default(),
            films: Films::default(),
            turn: None,
            shot: Shot::None,
            question: None,
            out: Outbox::default(),
            halted: false,
            now,
            frame: 1,
            begun: now,
            civil: None,
            held: None,
            idled: None,
            until: None,
            before: vec![],
            after: vec![],
            said: None,
            talking: None,
            known: false,
            read: BTreeMap::new(),
            target: None,
            waking: false,
            label: (24, Style { bits: 0, colors: [0xff_ffff, 0xff_ffff, 0] }),
            label_font: vec![],
            found: vec![],
            shown_cursor: vec![],
        }
    }

    // Files.

    pub fn bytes(&mut self, name: &[u8]) -> Answer<Option<Arc<[u8]>>> {
        if let Some(own) = self.store.get(&decode(name)) {
            return Ok(Some(own));
        }
        self.files.bytes(name)
    }
    /// What a script wrote to a file before.
    pub fn saved(&self, name: &[u8]) -> Vec<u8> {
        self.store.get(&decode(name)).map_or_else(Vec::new, |own| own.to_vec())
    }
    pub fn put_file(&mut self, name: &[u8], bytes: Vec<u8>) {
        let time = self.unix_ms();
        self.files.forget_name(name);
        self.store.put(&decode(name), bytes, time);
    }
    pub fn delete_file(&mut self, name: &[u8]) -> bool {
        self.files.forget_name(name);
        self.store.remove(&decode(name))
    }
    pub fn has_file(&self, name: &[u8]) -> Result<bool> {
        self.files.exists(name)
    }
    pub fn copy_file(&mut self, from: &[u8], to: &[u8], moves: bool) -> bool {
        self.files.forget_name(from);
        self.files.forget_name(to);
        self.store.copy(&decode(from), &decode(to), moves)
    }

    // Time.

    pub fn unix_ms(&self) -> i64 {
        self.civil.as_ref().map_or(0, |(time, at)| time.unix_ms + self.now.saturating_sub(*at) as i64)
    }
    /// Year, month, day, hour, minute and second of a moment.
    pub fn date(&self, unix_ms: i64) -> [i32; 6] {
        let offset = self.civil.as_ref().map_or(0, |(time, _)| i64::from(time.utc_offset_seconds));
        let seconds = unix_ms.div_euclid(1000) + offset;
        let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400) as i32);
        // Days counted from the first of March of the year 0.
        let days = days + 719_468;
        let era = days.div_euclid(146_097);
        let of_era = days.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        let year = year + era * 400 + i64::from(month <= 2);
        [year as i32, month as i32, day as i32, rest / 3600, rest / 60 % 60, rest % 60]
    }
    /// Lets one picture be shown before a command is done.
    pub fn one_frame(&mut self) -> Answer {
        if self.modes.jump != 0 {
            return Ok(());
        }
        match self.held.take() {
            Some(at) if at < self.frame => Ok(()),
            _ => {
                self.held = Some(self.frame);
                Err(Halt::Wait)
            }
        }
    }

    // The picture.

    pub fn commit(&mut self) {
        let gone = self.stage.commit();
        self.gone(gone);
    }
    pub fn gone(&mut self, gone: Vec<i32>) {
        gone.into_iter().for_each(|n| self.films.close(n));
    }
    pub fn style(&self) -> Style {
        let color = |name| self.settings.get(name);
        Style { bits: self.settings.get("FontStyle"), colors: [color("FontColor1"), color("FontColor2"), color("FontColor3")] }
    }
    pub fn scene(&self) -> Vec<Json> {
        self.stage.scene(self.words())
    }
    pub fn words(&self) -> Vec<Json> {
        let fade = self.settings.on("MessageFade") && !self.modes.fast;
        self.message.layers(&self.pen, self.style(), self.stage.scale, self.now, fade)
    }
    /// The picture as it is now, to be drawn later.
    pub fn frozen(&self) -> Frozen {
        Frozen { stage: self.stage.clone(), words: self.words() }
    }

    // Modes.

    pub fn mode(&self) -> i32 {
        let Modes { auto, skip, fast, jump, .. } = self.modes;
        let bit = |on: bool, n: i32| i32::from(on) << n;
        bit(auto, 0) | bit(skip, 1) | bit(fast, 2) | bit(self.target.is_some(), 3) | jump << 4
    }
    pub fn set_auto(&mut self, n: i32) {
        let modes = &mut self.modes;
        let start = |modes: &mut Modes| {
            modes.event = i32::from(modes.skip) << 5 | 2;
            (modes.auto, modes.skip, modes.fast) = (true, false, false);
            modes.by_itself &= 1;
        };
        match n {
            0 => modes.stop(),
            1 if modes.ready => start(modes),
            1 => {}
            _ if modes.auto => modes.stop(),
            _ if modes.ready => start(modes),
            _ => {}
        }
    }
    pub fn set_skip(&mut self, n: i32) {
        let may = self.modes.ready && (self.known || self.settings.on("AlreadyReadSkip"));
        let modes = &mut self.modes;
        match n {
            0 => modes.stop(),
            1 if may => modes.start_skip(),
            1 => {}
            _ if modes.ready && modes.skip => modes.stop(),
            _ if may => modes.start_skip(),
            _ => {}
        }
    }
    pub fn set_jump(&mut self) {
        self.modes.off();
        self.modes.jump = 1;
        self.stage.jump = true;
        self.sounds.quiet = true;
    }
    pub fn stop_mode(&mut self) {
        let Self { modes, settings, .. } = self;
        if modes.skip && settings.on("SelectSkipMode") || modes.auto && settings.on("SelectAutoMode") {
            modes.stop();
        }
        if modes.jump != 0 {
            self.end_jump();
        }
    }
    pub fn end_jump(&mut self) {
        self.modes.off();
        (self.modes.jump, self.modes.event, self.modes.ready) = (0, 65, false);
        self.target = None;
        (self.stage.jump, self.waking) = (false, true);
    }

    // The story.

    /// Reads pictures again that were passed over, then tells the scripts.
    /// True when the machine has something else to do than it had.
    pub fn enter_story(&mut self) -> Answer<bool> {
        if !self.waking {
            return Ok(false);
        }
        let missing: Vec<i32> = self
            .stage
            .sprites
            .iter()
            .filter(|(_, own)| own.seen().is_some_and(|props| matches!(props.body, Body::Empty(_))))
            .map(|(n, _)| *n)
            .collect();
        for n in missing {
            self.redraw(n)?;
        }
        self.waking = false;
        self.sounds.wake();
        self.commit();
        if self.flow.book.label(b"load_lb").is_some() {
            self.flow.gosub(b"load_lb")?;
        }
        Ok(true)
    }

    fn pace(&self) -> Pace {
        let get = |name| self.settings.get(name);
        Pace {
            letter: get("TextSpeed"),
            auto: get("AutoWait"),
            auto_letter: get("AutoChar"),
            rest: get("PointWait"),
            fade: self.settings.on("MessageFade"),
            moment: self.known && self.settings.on("AlreadyReadMoment"),
            fast: self.modes.fast,
        }
    }
    /// Notes that a line was read. True when it had been before.
    fn mark(&mut self, (hash, line): (u64, i32)) -> bool {
        !self.read.entry(hash).or_default().insert(line)
    }
    /// What a new line does to skipping. True when a jump ended here.
    fn arrive(&mut self, at: (u64, i32)) -> bool {
        self.known = self.mark(at);
        if let Some(target) = self.target {
            if target.0 == at.0 && target.1 <= at.1 {
                self.end_jump();
                return true;
            }
            return false;
        }
        let modes = &mut self.modes;
        if self.known {
            if !modes.skip && !modes.auto && modes.jump == 0 && self.settings.on("AlreadyReadAutoSkip") {
                modes.start_skip();
                modes.by_itself = 3;
            }
            return false;
        }
        if modes.skip && (modes.by_itself & 2 != 0 || !self.settings.on("AlreadyReadSkip")) {
            if modes.by_itself & 2 != 0 {
                modes.by_itself = 1;
            }
            modes.event = 33;
            (modes.skip, modes.fast) = (false, false);
        }
        if modes.jump != 0 {
            self.end_jump();
            return true;
        }
        false
    }
    /// A line of the story.
    pub fn speak(&mut self, text: &[u8]) -> Answer {
        let at = self.flow.at;
        let hash = self.library.hashes[at.script];
        if self.said != Some(at) && !self.message.begun() {
            let fresh = self.message.rest == 0;
            if fresh
                && let Some(inside) = text.strip_prefix(b"\x81\x79")
            {
                let end = inside.windows(2).position(|two| two == b"\x81\x7a").unwrap_or(inside.len());
                self.message.page().tag = inside[..end].to_vec();
                self.message.rest = (end + 4).min(text.len());
                if self.message.rest == text.len() {
                    self.message.rest = 0;
                    self.flow.at.line += 1;
                    return Ok(());
                }
            }
            let place = (hash, at.line as i32);
            if fresh && self.arrive(place) {
                self.message.rest = 0;
                return Ok(());
            }
            let pushed = self.saves.count();
            let flag = self.message.flag;
            let page = self.message.page();
            (page.at, page.pushed, page.flag) = (place, pushed, flag);
            self.said = Some(at);
            self.talking = Some(place);
            if !self.before.is_empty() {
                let label = self.before.clone();
                self.flow.gosub(&label)?;
                return Ok(());
            }
        }
        self.said = None;
        self.talking = Some((hash, at.line as i32));
        let script = self.flow.script();
        let size = |n: usize| match script.lines.get(at.line + n) {
            None | Some(Line::Empty) => 0,
            Some(Line::Text(text)) => text.len(),
            Some(_) => 1,
        };
        self.message.waits = !self.after.is_empty();
        let (pace, jump, now) = (self.pace(), self.modes.jump != 0, self.now);
        let mut tags = vec![];
        self.message.lay(text, [size(1), size(2)], pace, jump, now, |name, args| {
            tags.push((name.to_owned(), args.to_vec()));
            Ok(())
        })?;
        for (name, args) in tags {
            let args = args.iter().map(|arg| self.value(arg)).collect::<Result<Vec<_>>>()?;
            // Commands inside a text cannot be waited for.
            match self.native(&name, &crate::flow::Args::values(args)) {
                Err(Halt::Fail(error)) => return Err(Halt::Fail(error.context(format!("[{name}]")))),
                Err(Halt::Wait) => log::warn!("Whale: [{name}] waits inside a text"),
                Ok(_) => {}
            }
        }
        let next = Spot { line: at.line + 1, command: 0, ..at };
        if self.message.wait == wait::NONE {
            self.flow.at = next;
            self.talking = None;
            return Ok(());
        }
        if self.message.rest == 0 {
            self.flow.at = next;
        }
        let label = self.after.clone();
        self.flow.gosub(&label)?;
        Ok(())
    }
    pub fn appear(&mut self) -> bool {
        let (now, pace) = (self.now, self.pace());
        self.message.appear(now, pace)
    }

    // Events.

    /// What scripts wait for. `story` is told with the text on the screen.
    pub fn wait_event(&mut self, story: bool) -> Answer<Event> {
        if self.input.closing {
            self.input.closing = false;
            return Ok([event::CLOSE, event::CLOSE, 0]);
        }
        if self.modes.event != 0 {
            let own = std::mem::take(&mut self.modes.event);
            return Ok([event::MODE, own >> 4, (own & 7) - 1]);
        }
        let hurries = story && self.input.hurries();
        if self.modes.skip && self.input.clicked() {
            self.input.forget();
            self.modes.stop();
            return self.wait_event(story);
        }
        if self.modes.skip || self.modes.jump != 0 || hurries {
            self.modes.fast = true;
            self.input.forget();
            return Ok([-1, 1, 3]);
        }
        self.modes.fast = false;
        if let Some(own) = self.input.next(&self.stage) {
            if story && own[1..] == [2, 3] && self.modes.auto {
                self.modes.stop();
                return self.wait_event(story);
            }
            return Ok(own);
        }
        let due = self.message.due;
        if self.modes.auto && due != 0 && self.now >= due && !(self.settings.on("VoiceWait") && self.sounds.speaking()) {
            self.message.due = 0;
            return Ok([event::AUTO, event::AUTO, 3]);
        }
        if self.idled == Some(self.frame) {
            return Err(Halt::Wait);
        }
        self.idled = Some(self.frame);
        Ok([event::IDLE; 3])
    }

    /// The line a page or a state belongs to: the one that is told, or that
    /// of the outermost call.
    pub fn position(&self) -> (u64, i32) {
        self.talking.unwrap_or_else(|| {
            let at = self.flow.outside();
            (self.library.hashes[at.script], at.line as i32)
        })
    }
    /// A text the scripts keep.
    pub fn text(&self, name: &str) -> Vec<u8> {
        let place = Place { text: true, name: name.as_bytes().to_vec() };
        self.variables.get(&place).map_or_else(|_| vec![], |value: Value| value.text())
    }
    /// The line that was begun is another one now.
    pub fn forget_said(&mut self) {
        self.said = None;
    }
    pub fn whereabouts(&self) -> String {
        self.flow.describe()
    }
    /// Where a script file is among the others.
    pub fn script_of(&self, hash: u64) -> Result<usize> {
        self.library.places.get(&hash).copied().with_context(|| format!("no script {hash:016x}"))
    }
}
