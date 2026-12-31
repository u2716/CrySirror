// SPDX-License-Identifier: MPL-2.0
//! Runs the scripts: their commands, what they wait for and what goes on
//! beside them.
use crate::{
    areas::Pick,
    extra::Extra,
    files::{Answer, Files, Halt},
    keyboard::Keyboard,
    kn,
    model::{Command, Given, Kind, Object, Pointer, Script, Value},
    overlay::Overlay,
    paper::Paper,
    shape::{ONE, Shape},
    sound::Sounds,
    stage::{HIDDEN, Job, LOCKED, Period, Stage},
    talk::{Caret, Manner, Talk},
    vars::{Held, Slot, Vars, compare, compute, pairs},
    world::World,
};
use anyhow::{Context, Result, anyhow};
use crysirror_core::{service::HostServices, state::ClientId};
use crysirror_runtime::classic::{fonts::Fonts, sheet::Art, store::Store};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

/// Commands that a frame runs at most.
const BUDGET: usize = 4000;
/// The database that knows which pictures were seen.
pub(crate) const PROGRESS: &str = "ゲーム進行度";

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Input {
    pub at: [i32; 2],
    pub moved: bool,
    /// The left button went down, or came up.
    pub press: bool,
    pub release: bool,
    pub right: bool,
    pub enter: bool,
    pub space: bool,
    pub up: bool,
    pub down: bool,
    pub escape: bool,
    pub wheel: i32,
    /// Held to read fast.
    pub fast: bool,
    /// Asks for a save at once, and for what was read.
    pub keep: bool,
    pub back: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub music: bool,
    pub effects: bool,
    pub voices: bool,
    /// Milliseconds for a letter.
    pub speed: i32,
    /// Runs through messages that were read before, or waits for no key.
    pub seen: bool,
    pub auto: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { music: true, effects: true, voices: true, speed: 60, seen: true, auto: false }
    }
}

/// A script that runs, or waits for the one that it called.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Call {
    pub script: String,
    /// The next command.
    pub line: usize,
    pub values: Vec<Slot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Wait {
    /// Until all of a message was read. A voice begins at a time.
    Talk { voice: Option<(String, u64)>, keep: bool },
    /// Until one is chosen. The answer goes to an object, or it is a jump.
    Choice { result: Option<String>, cancel: bool, jump: bool },
    Areas { board: usize, result: Option<String>, cancel: bool },
    Keys { key: Option<String>, letter: Option<String> },
    /// Until a time, or a key.
    Time { until: Option<u64>, skip: bool },
    Media { key: String, until: Option<u64>, skip: bool, stop: bool },
    Job(u64),
    Move(u64),
    /// Until pictures that follow each other have ended.
    Reel(u64),
    #[serde(skip)]
    Own(kn::Scene),
    /// The user looks for a save.
    Browse,
    /// The pictures of a save.
    #[serde(skip)]
    Load(Box<crate::save::State>),
}

/// A box, or what is in it, on its way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Move {
    pub board: usize,
    pub body: bool,
    pub from: [i32; 2],
    pub by: [i32; 2],
    pub since: u64,
    /// Less than nothing goes the other way and never ends.
    pub length: i64,
    pub spring: bool,
}

/// Where a value goes.
enum Place {
    Object(String),
    Argument(usize),
}

pub(crate) struct Machine {
    pub client: ClientId,
    pub files: Files,
    pub world: Arc<World>,
    pub sounds: Sounds,
    pub fonts: Fonts,
    pub store: Store,
    pub settings: Settings,
    pub first: bool,
    pub start: String,
    pub stage: Stage,
    pub talk: Talk,
    pub vars: Vars,
    pub calls: Vec<Call>,
    pub wait: Option<Wait>,
    pub jobs: Vec<(u64, Job)>,
    pub moves: Vec<(u64, Move)>,
    pub serial: u64,
    /// Boxes with areas to choose, and the flags of the areas.
    pub picks: BTreeMap<usize, Pick>,
    pub flags: BTreeMap<String, Vec<u8>>,
    /// How fast the script goes on because a message was read before.
    pub quick: i32,
    /// What an effect lays over the screen.
    pub over: Vec<Art>,
    pub caption: String,
    /// The frame of the window.
    pub edges: Option<String>,
    /// Messages that were read, by their script.
    pub seen: BTreeMap<String, BTreeSet<u32>>,
    pub learned: bool,
    /// What the clock shows and what is under its hands.
    pub dial: (Option<[i32; 3]>, Vec<Art>),
    /// Codes of keys and of characters that came in.
    pub keys: VecDeque<[i32; 2]>,
    pub keyboard: Option<Keyboard>,
    pub input: Input,
    pub now: u64,
    /// How far that is from the clock of the host.
    pub skew: u64,
    /// The window was hidden by the user.
    pub hidden: bool,
    pub finished: bool,
    pub ui: Vec<Json>,
    pub rain: kn::Rain,
    pub eye: kn::Eye,
    pub extra: Extra,
    pub overlays: BTreeMap<i32, Overlay>,
    pub papers: Vec<(Paper, Option<String>)>,
    /// Saves that a script protects.
    pub locked: BTreeSet<i32>,
}

impl Machine {
    pub fn new(client: ClientId, files: Files, fonts: Fonts, store: Store, now: u64) -> Result<Self> {
        let world = files.world.clone();
        let Some(Object::Process { start, .. }) = world.object("Process") else {
            return Err(anyhow!("no process to run"));
        };
        let start = start.as_ref().map(|refer| world.key(refer)).context("the process has no script")?;
        let first = world.first();
        let mut out = Self {
            client,
            sounds: Sounds::new(client),
            fonts,
            store,
            settings: Settings::default(),
            first,
            start: String::new(),
            stage: Stage::new(&world, first),
            talk: Talk::new(if first { Manner::First } else { Manner::Second }),
            vars: Vars::default(),
            calls: vec![Call { script: start.clone(), ..Call::default() }],
            wait: None,
            jobs: vec![],
            moves: vec![],
            serial: 0,
            picks: BTreeMap::new(),
            flags: BTreeMap::new(),
            quick: 0,
            over: vec![],
            caption: String::new(),
            edges: None,
            seen: BTreeMap::new(),
            learned: false,
            dial: (None, vec![]),
            keys: VecDeque::new(),
            keyboard: None,
            input: Input::default(),
            now,
            skew: 0,
            hidden: false,
            finished: false,
            ui: vec![],
            rain: kn::Rain::default(),
            eye: kn::Eye::default(),
            extra: Extra::default(),
            overlays: BTreeMap::new(),
            papers: vec![],
            locked: BTreeSet::new(),
            files,
            world,
        };
        out.start = start;
        out.edges = out.first_edges();
        out.recall();
        Ok(out)
    }
    pub fn number(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    // What stands for what.

    fn values(&self) -> &[Slot] {
        self.calls.last().map_or(&[], |call| &call.values)
    }
    fn object_slot(&self, key: String) -> Slot {
        match self.world.argument(&key) {
            Some(i) => self.values().get(i as usize).cloned().unwrap_or_default(),
            None => Slot::Object(key),
        }
    }
    pub fn slot(&self, value: &Value) -> Slot {
        match value {
            Value::Number(n) => Slot::Number(*n),
            Value::Text(text) => Slot::Text(text.clone()),
            Value::Argument(i) => self.values().get((*i as usize).wrapping_sub(1)).cloned().unwrap_or_default(),
            Value::Link(pointer) => self.link(pointer),
        }
    }
    pub fn link(&self, pointer: &Pointer) -> Slot {
        pointer.as_ref().map_or(Slot::None, |refer| self.object_slot(self.world.key(refer)))
    }
    pub fn object(&self, pointer: &Pointer) -> Option<String> {
        match self.link(pointer) {
            Slot::Object(key) => Some(key),
            _ => None,
        }
    }
    fn place(&self, value: &Value) -> Option<Place> {
        let argument = match value {
            Value::Argument(i) => (*i as usize).checked_sub(1),
            Value::Link(pointer) => pointer.as_ref().and_then(|refer| {
                self.world.argument(&self.world.key(refer)).map(|i| i as usize)
            }),
            _ => return None,
        };
        match (self.slot(value), argument) {
            (Slot::Object(key), _) => Some(Place::Object(key)),
            (_, Some(i)) => Some(Place::Argument(i)),
            _ => None,
        }
    }
    /// What a message was given under a name.
    pub fn given(&self, given: &Given, name: &str) -> Slot {
        if let Some((_, value)) = given.instead.iter().find(|(own, _)| &**own == name) {
            return self.slot(value);
        }
        match pairs(&given.text).into_iter().find(|(own, _)| own == name) {
            Some((_, value)) if value != "なし" => Slot::Text(value),
            _ => Slot::None,
        }
    }
    pub fn given_object(&self, given: &Given, name: &str) -> Option<String> {
        let slot = match self.given(given, name) {
            Slot::Text(text) => self.object_slot(self.world.named(&text)?),
            slot => slot,
        };
        match slot {
            Slot::Object(key) => Some(key),
            _ => None,
        }
    }
    pub fn given_number(&self, given: &Given, name: &str) -> i32 {
        let slot = match self.given(given, name) {
            Slot::Text(text) => match self.world.named(&text) {
                Some(key) => self.object_slot(key),
                None => Slot::Text(text),
            },
            slot => slot,
        };
        self.vars.value(&self.world, &slot).map_or(0, |held| held.number())
    }
    pub fn given_text(&self, given: &Given, name: &str) -> String {
        match self.given(given, name) {
            Slot::Text(text) => text,
            slot => self.vars.value(&self.world, &slot).map_or(String::new(), |held| held.text()),
        }
    }
    /// Gives an object a value.
    pub fn set(&mut self, key: Option<&String>, value: Held) {
        let Some(key) = key else { return };
        match self.vars.change(&self.world, key) {
            Some(held) => held.set(&value),
            None => log::warn!("rUGP: {key} holds no value"),
        }
    }
    /// A text with the names of objects in it replaced by theirs.
    pub fn expand(&self, text: &str) -> String {
        self.expand_within(text, 0)
    }
    fn expand_within(&self, text: &str, depth: u32) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('[') {
            out.push_str(before);
            let Some((name, behind)) = after.split_once(']') else {
                out.push('[');
                rest = after;
                continue;
            };
            let held = self.world.named(name).and_then(|key| self.vars.get(&self.world, &key));
            match held {
                Some(held) if depth < 8 => out.push_str(&self.expand_within(&held.text(), depth + 1)),
                Some(_) => {}
                None if name.is_empty() => {}
                None => out.extend(["[", name, "]"]),
            }
            rest = behind;
        }
        out.push_str(rest);
        out
    }

    // Running.

    pub fn quick(&self) -> i32 {
        if self.input.fast { self.quick.max(2) } else { self.quick }
    }
    /// A key that goes on, taken once.
    pub fn go(&mut self) -> bool {
        let input = &mut self.input;
        let go = input.press || input.enter || input.down || input.wheel < 0;
        (input.press, input.enter, input.down) = (false, false, false);
        input.wheel = input.wheel.max(0);
        go
    }
    pub fn step(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.stage.now = self.now;
        if self.hidden {
            let own = self.input;
            if own.press || own.right || own.enter || own.space || own.escape {
                self.hide(false);
            }
            return Ok(());
        }
        if self.input.space && matches!(self.wait, Some(Wait::Talk { .. } | Wait::Choice { .. })) {
            self.hide(true);
            return Ok(());
        }
        self.beside();
        self.turn_pages(h)?;
        if !matches!(self.wait, Some(Wait::Keys { .. })) {
            self.keys.clear();
        }
        for _ in 0..BUDGET {
            if self.finished {
                break;
            }
            let answer = if self.wait.is_some() {
                self.waited(h).map(|over| {
                    if over {
                        self.wait = None;
                    }
                    over
                })
            } else {
                self.run(h).map(|()| true)
            };
            match answer {
                Ok(true) => {}
                Ok(false) | Err(Halt::Wait) => break,
                Err(Halt::Fail(error)) => return Err(error.context(self.position())),
            }
        }
        Ok(())
    }
    pub fn position(&self) -> String {
        self.calls.last().map_or(String::new(), |call| format!("{} line {}", call.script, call.line))
    }
    /// Takes the window of the messages away until the next key.
    pub fn hide(&mut self, hide: bool) {
        if let Some(i) = self.stage.talk() {
            self.hidden = hide;
            if hide { self.stage.restyle(i, HIDDEN, 0) } else { self.stage.restyle(i, 0, HIDDEN) }
        }
    }
    /// Changes and moves that nothing waits for, and also those.
    fn beside(&mut self) {
        let quick = self.quick() >= 2;
        for (id, mut job) in std::mem::take(&mut self.jobs) {
            let time = if quick && job.period != Period::Forever { ONE } else { job.time(self.now) };
            self.stage.show(&mut job, time);
            if time >= ONE {
                self.finish(&job);
            } else {
                self.jobs.push((id, job));
            }
        }
        for (id, own) in std::mem::take(&mut self.moves) {
            if !self.go_on(&own, quick) {
                self.moves.push((id, own));
            }
        }
    }
    /// True when it has arrived.
    fn go_on(&mut self, own: &Move, quick: bool) -> bool {
        const SPRING: [i32; 33] = [
            0, 12, 24, 34, 44, 54, 62, 70, 76, 82, 87, 92, 96, 100, 104, 108, 111, 114, 117, 120, 122, 124, 126, 127,
            128, 129, 130, 132, 132, 131, 130, 129, 128,
        ];
        let past = self.now.saturating_sub(own.since) as i64;
        let part = match own.length {
            0 => 0x1_0000,
            _ if quick && own.length > 0 => 0x1_0000,
            all => (past * 0x1_0000 / all).min(0x1_0000),
        };
        let at = [0, 1].map(|n| {
            let by = i64::from(own.by[n]);
            let by = if own.spring && part >= 0 { i64::from(SPRING[(part >> 11) as usize]) * by / 128 } else { part * by / 0x1_0000 };
            own.from[n] + by as i32
        });
        if own.body {
            self.stage.scroll(own.board, at);
        } else {
            let old = self.stage.boards[own.board].place;
            self.put_box(own.board, [at[0], at[1], old[2], old[3]]);
        }
        part >= 0x1_0000
    }
    fn finish(&mut self, job: &Job) {
        let stays = matches!(&*job.shape.kind, "XsRatio" | "XsMergeBlack");
        if job.shape.hooks() && !stays && !job.lasting {
            self.stage.unhook(job.boxes[0], true);
        }
    }

    fn script(&self) -> Option<Arc<Object>> {
        self.world.shared(&self.calls.last()?.script)
    }
    fn run(&mut self, h: &mut dyn HostServices) -> Answer {
        let Some(object) = self.script() else {
            return Err(anyhow!("no script to run").into());
        };
        let Object::Script(script) = &*object else { return Err(anyhow!("not a script").into()) };
        let call = self.calls.last_mut().context("nothing runs")?;
        let line = call.line;
        let Some(own) = script.lines.get(line) else {
            self.back();
            return Ok(());
        };
        call.line += 1;
        let depth = self.calls.len();
        let done = self.command(h, script, line, &own.command, own.flags);
        if matches!(done, Err(Halt::Wait))
            && let Some(call) = self.calls.get_mut(depth - 1)
        {
            call.line = line;
        }
        done
    }
    fn back(&mut self) {
        self.calls.pop();
        if self.calls.is_empty() {
            self.calls.push(Call { script: self.start.clone(), ..Call::default() });
        }
    }
    /// Goes to a script or to a place in one.
    pub fn jump(&mut self, key: &str) -> Result<()> {
        let (script, line) = match self.world.class(key) {
            Some("CLabel") => {
                let script = format!("{}.rsa", key.rsplit_once('/').context("a label without a script")?.0);
                let Some(Object::Script(own)) = self.world.object(&script) else {
                    return Err(anyhow!("no script {script}"));
                };
                let line = own.lines.iter().position(|line| match &line.command {
                    Command::Label(label) => label.as_ref().is_some_and(|refer| self.world.key(refer) == key),
                    _ => false,
                });
                (script, line.with_context(|| format!("no place for {key}"))?)
            }
            Some("CRso") => (format!("{key}.rsa"), 0),
            _ => (key.to_owned(), 0),
        };
        if !matches!(self.world.object(&script), Some(Object::Script(_))) {
            return Err(anyhow!("no script {script}"));
        }
        let call = self.calls.last_mut().context("nothing runs")?;
        (call.script, call.line) = (script, line);
        Ok(())
    }
    /// Goes to the command that lay at an address in the original.
    fn skip(&mut self, script: &Script, address: u32) -> Result<()> {
        let line = match address {
            0 => 0,
            u32::MAX => script.lines.len(),
            _ => 1 + script.lines.iter().position(|own| own.next == address).with_context(|| format!("no line at {address:#x}"))?,
        };
        self.calls.last_mut().context("nothing runs")?.line = line;
        Ok(())
    }

    fn command(&mut self, h: &mut dyn HostServices, script: &Script, line: usize, command: &Command, flags: u32) -> Answer {
        match command {
            Command::Label(_) => {}
            Command::Return => self.back(),
            Command::Jump(to) => {
                if let Some(key) = self.object(to) {
                    self.jump(&key)?;
                }
            }
            Command::Call(to, values) => {
                let key = self.object(to).context("a call to nothing")?;
                let values = values.iter().map(|value| self.slot(value)).collect();
                if self.calls.len() >= 256 {
                    return Err(anyhow!("calls are too deep").into());
                }
                self.calls.push(Call { values, ..Call::default() });
                self.jump(&key)?;
            }
            Command::Say { place, text, voice } => self.say(h, place, text, voice, flags)?,
            Command::Show { at, now, mode, picture, place } => {
                let Some(i) = self.board(&self.slot(place)) else { return Ok(()) };
                let picture = self.slot(picture);
                self.show(h, i, &picture, at.map(i32::from), *now, *mode)?;
                if let Slot::Object(key) = &picture {
                    self.saw(key);
                }
            }
            Command::Fade { fade, time, modal, mode, speed } => {
                let world = self.world.clone();
                let Some(Object::Fade(fade)) = world.at(fade) else { return Ok(()) };
                self.turn_dial(h)?;
                let boxes = [0, 1, 2].map(|n| self.object(&fade.boxes[n]).and_then(|key| self.stage.find(&key)));
                let Some(from) = boxes[0] else { return Ok(()) };
                let to = boxes[2].unwrap_or(0);
                let boxes = [from, boxes[1].unwrap_or(to), to];
                let shape = Arc::new(Shape::new(fade));
                let period = match speed {
                    Value::Number(n) if *n < 0 => Period::Forever,
                    Value::Number(_) => Period::Time((*time).into()),
                    value => {
                        let value = self.vars.value(&self.world, &self.slot(value)).map_or(0, |held| held.number());
                        if value < 0 { Period::Forever } else { Period::Time(value as u64) }
                    }
                };
                let origin = (self.calls.last().map_or(String::new(), |call| call.script.clone()), line);
                let mut job = self.stage.start(origin, shape, boxes, period, *mode != 0);
                if job.shape.hooks() {
                    self.jobs.retain(|(_, own)| !(own.shape.hooks() && own.boxes[0] == from));
                }
                let at_once = period == Period::Time(0) || self.quick() >= 2 && period != Period::Forever;
                self.stage.show(&mut job, if at_once { ONE } else { 0 });
                if at_once {
                    self.finish(&job);
                } else {
                    let id = self.number();
                    self.jobs.push((id, job));
                    if *modal && period != Period::Forever {
                        self.wait = Some(Wait::Job(id));
                    }
                }
            }
            Command::Send { to, name, given } => self.send(h, to, name.split('/').next().unwrap_or(name), given)?,
            Command::Compute { from, to, label, operation, block, other } => {
                let other_value = self.vars.value(&self.world, &self.slot(from)).map_or(0, |held| held.number());
                let own = self.vars.value(&self.world, &self.slot(to)).unwrap_or(Held::Number(0));
                if let Some(is) = compare(*operation, own.number(), other_value) {
                    match (is, block) {
                        (true, true) => {}
                        (true, false) => {
                            if let Some(key) = self.object(label) {
                                self.jump(&key)?;
                            }
                        }
                        (false, true) => self.skip(script, *other)?,
                        (false, false) => {}
                    }
                } else {
                    // A switch turns off what it is.
                    let value = match own {
                        Held::Switch(on) if *operation == 2 => Some((i32::from(on) != other_value).into()),
                        _ => compute(*operation, own.number(), other_value),
                    };
                    let place = self.place(to);
                    match (value, place) {
                        (Some(value), Some(Place::Object(key))) => {
                            if *operation == 0 && matches!(own, Held::Text(_)) {
                                let text = self.vars.value(&self.world, &self.slot(from));
                                self.set(Some(&key), text.unwrap_or(Held::Number(0)));
                            } else {
                                self.set(Some(&key), Held::Number(value));
                            }
                        }
                        (Some(value), Some(Place::Argument(i))) => {
                            if let Some(own) = self.calls.last_mut().and_then(|call| call.values.get_mut(i)) {
                                *own = Slot::Number(value);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Command::Wait { media, kind, time } => {
                self.turn_dial(h)?;
                let skip = matches!(kind, 2 | 3);
                let until = (*time > 0).then(|| self.now + u64::from(*time));
                match self.object(media) {
                    Some(key) => {
                        let stop = matches!(kind, 0 | 2);
                        if self.sounds.playing(&key) {
                            self.wait = Some(Wait::Media { key, until, skip, stop });
                        }
                    }
                    None if until.is_some() || skip => self.wait = Some(Wait::Time { until, skip }),
                    None => {}
                }
            }
            Command::Play { sound, operation, modal, more } => self.play(sound, *operation, *modal, *more),
        }
        Ok(())
    }
    fn play(&mut self, sound: &Pointer, operation: u8, modal: bool, more: [u16; 3]) {
        let now = self.now;
        let full = [crate::sound::FULL, crate::sound::FULL, 0];
        let more = more.map(i32::from);
        let Some(key) = self.object(sound) else {
            match operation {
                0 => self.sounds.stop_kind(false),
                1 => self.sounds.stop_kind(true),
                _ => self.sounds.stop_all(),
            }
            return;
        };
        let world = self.world.clone();
        match operation {
            2 | 4 => match world.object(&key) {
                Some(Object::Media(media)) => {
                    let file = media.file.as_ref().map(|refer| world.key(refer));
                    let level = if operation == 4 { more } else if self.first { full } else { [more[0], more[0], 0] };
                    self.sounds.play(&key, media, file, level, now);
                }
                _ => log::warn!("rUGP: {key} is no sound"),
            },
            3 => self.sounds.stop(&key),
            5 => self.sounds.fade(&key, [more[0], more[1], more[2]], true, now),
            6 => self.sounds.fade(&key, more, false, now),
            0 => self.sounds.stop_kind(false),
            1 => self.sounds.stop_kind(true),
            _ => self.sounds.stop_all(),
        }
        if modal && matches!(operation, 2 | 4 | 5) && self.sounds.playing(&key) && !self.sounds.endless(&key) {
            self.wait = Some(Wait::Media { key, until: None, skip: true, stop: false });
        }
    }

    fn say(&mut self, h: &mut dyn HostServices, place: &Pointer, text: &str, voice: &Pointer, flags: u32) -> Answer {
        let Some(i) = self.object(place).and_then(|key| self.stage.find(&key)) else { return Ok(()) };
        self.turn_dial(h)?;
        self.dress(h, None)?;
        self.stage.restyle(i, 0, HIDDEN);
        self.quick = 0;
        if !self.first {
            let script = self.calls.last().map_or(String::new(), |call| call.script.clone());
            let new = self.seen.entry(script).or_default().insert(flags & 0xF_FFFF);
            self.learned |= new;
            if !new && self.settings.seen && flags & 0x10_0000 == 0 {
                self.quick = 3;
            }
        }
        let text = self.expand(text);
        self.talk.say(&text);
        let voice = self.object(voice).map(|key| (key, self.now + 80));
        self.wait = Some(Wait::Talk { voice, keep: flags & 0x100_0000 != 0 });
        Ok(())
    }

    /// Goes on with what the script waits for. True when that is over.
    fn waited(&mut self, h: &mut dyn HostServices) -> Answer<bool> {
        let Some(mut wait) = self.wait.take() else { return Ok(true) };
        let load = matches!(wait, Wait::Load(_));
        let over = self.wait_for(h, &mut wait);
        // A save that was loaded brings its own.
        if load && over.is_ok() {
            return Ok(self.wait.is_none());
        }
        if self.wait.is_none() {
            self.wait = Some(wait);
        }
        over
    }
    fn wait_for(&mut self, h: &mut dyn HostServices, wait: &mut Wait) -> Answer<bool> {
        let now = self.now;
        Ok(match wait {
            Wait::Talk { voice, keep } => {
                let key = self.go();
                let (quick, auto) = (self.quick(), self.settings.auto);
                self.talk.step(&mut self.fonts, now, key, self.settings.speed, quick, auto);
                let done = self.talk.done();
                if let Some((key, _)) = voice.take_if(|(_, at)| now >= *at || self.talk.caret.is_some() || done) {
                    self.sounds.speak(key, now);
                }
                self.show_talk(h)?;
                if done && !*keep {
                    self.sounds.stop(crate::sound::VOICE);
                }
                done
            }
            Wait::Choice { result, cancel, jump } => {
                let chosen = self.choose();
                let back = *cancel && (self.input.right || self.input.escape);
                self.show_talk(h)?;
                if chosen.is_none() && !back {
                    return Ok(false);
                }
                let (answer, target) = match chosen.and_then(|i| self.talk.items.get(i)) {
                    Some(item) => (item.answer, item.target.clone()),
                    None => (-1, None),
                };
                self.input = Input { at: self.input.at, fast: self.input.fast, ..Input::default() };
                self.set(result.as_ref(), Held::Number(answer));
                self.talk.answered();
                self.show_talk(h)?;
                if !self.first
                    && let Some(i) = self.stage.talk()
                {
                    self.stage.restyle(i, HIDDEN, 0);
                }
                if let Some(target) = target.filter(|_| *jump) {
                    self.jump(&target)?;
                }
                true
            }
            Wait::Areas { board, result, cancel } => {
                let board = *board;
                let back = *cancel && (self.input.right || self.input.escape);
                let chosen = if back { Some(-1) } else { self.pick(h, board)? };
                let Some(chosen) = chosen else { return Ok(false) };
                self.input = Input { at: self.input.at, fast: self.input.fast, ..Input::default() };
                self.set(result.as_ref(), Held::Number(chosen));
                self.picks.remove(&board);
                self.stage.boards[board].over.clear();
                true
            }
            Wait::Keys { key, letter } => {
                let mut chosen = false;
                let standing: Vec<usize> =
                    self.picks.iter().filter(|(_, pick)| pick.standing.is_some()).map(|(board, _)| *board).collect();
                if !self.type_keys(h)? {
                    for board in standing {
                        if let Some(id) = self.pick(h, board)? {
                            let result = self.picks.get(&board).and_then(|pick| pick.standing.clone());
                            self.set(result.as_ref(), Held::Number(id));
                            chosen = true;
                        }
                    }
                }
                let [code, char] = match self.keys.pop_front() {
                    Some(keys) => keys,
                    None if chosen => [0; 2],
                    None => return Ok(false),
                };
                self.set(key.as_ref(), Held::Number(code));
                self.set(letter.as_ref(), Held::Number(char));
                true
            }
            Wait::Time { until, skip } => {
                until.is_some_and(|until| now >= until) || *skip && (self.quick() >= 2 || self.go())
            }
            Wait::Media { key, until, skip, stop } => {
                let over = until.is_some_and(|until| now >= until)
                    || *skip && (self.quick() >= 2 || self.go())
                    || self.sounds.endless(key);
                if over && *stop {
                    self.sounds.stop(key);
                }
                over || !self.sounds.playing(key)
            }
            Wait::Job(id) => !self.jobs.iter().any(|(own, _)| own == id),
            Wait::Reel(id) => !self.extra.runs.iter().any(|own| own.id == *id),
            Wait::Move(id) => !self.moves.iter().any(|(own, _)| own == id),
            Wait::Own(scene) => self.scene(h, scene)?,
            Wait::Browse => false,
            Wait::Load(state) => {
                self.restore(h, state)?;
                // It brought what it waits for, or nothing.
                return Ok(self.wait.is_none());
            }
        })
    }
    /// The item of the text that was chosen now.
    fn choose(&mut self) -> Option<usize> {
        let i = self.stage.talk()?;
        let place = self.stage.boards[i].place;
        let edge = self.inner();
        let at = [self.input.at[0] - place[0] - edge[0], self.input.at[1] - place[1] - edge[1]];
        let under = self.talk.under(at, self.now);
        if self.input.moved || self.input.press {
            self.talk.chosen = under;
        }
        let count = self.talk.items.len();
        let by = i32::from(self.input.down || self.input.wheel < 0) - i32::from(self.input.up || self.input.wheel > 0);
        if by != 0 && count > 0 {
            let mut to = self.talk.chosen.map_or(if by > 0 { count - 1 } else { 0 }, |own| own);
            for _ in 0..count {
                to = (to as i32 + by).rem_euclid(count as i32) as usize;
                if self.talk.items[to].style & 0xB == 0 {
                    self.talk.chosen = Some(to);
                    break;
                }
            }
        }
        if self.input.enter { self.talk.chosen } else { under.filter(|_| self.input.press) }
    }
    /// Whether the game may be saved now.
    pub fn at_rest(&self) -> bool {
        match &self.wait {
            Some(Wait::Talk { .. }) => matches!(self.talk.caret, Some(Caret::More | Caret::Page | Caret::Full)),
            Some(Wait::Choice { .. } | Wait::Areas { .. }) => true,
            Some(Wait::Time { until: None, .. }) => true,
            _ => false,
        }
    }

    // Boxes.

    pub fn board(&self, slot: &Slot) -> Option<usize> {
        match slot {
            Slot::Object(key) => self.stage.find(key),
            _ => None,
        }
    }
    /// Remembers that a picture was seen.
    fn saw(&mut self, key: &str) {
        let name = key.rsplit('/').next().unwrap_or(key);
        if self.vars.entry(&self.world, PROGRESS, name).as_deref() != Some("1") {
            self.vars.enter(&self.world, PROGRESS, name, "1");
            self.learned = true;
        }
    }
    pub fn show(&mut self, h: &mut dyn HostServices, i: usize, picture: &Slot, at: [i32; 2], now: bool, mode: u8) -> Answer {
        self.turn_dial(h)?;
        if let Slot::Object(key) = picture
            && let Some(all) = self.extra.sorted.get(key).cloned()
        {
            let mut arts = vec![];
            for (by, key) in &all {
                if let Some(image) = self.files.image(key)? {
                    arts.push(Art::picture(&image.picture, [at[0] + by[0] + image.at[0], at[1] + by[1] + image.at[1]]));
                }
            }
            self.stage.draw(i, arts);
            return Ok(());
        }
        let image = self.files.slot(picture)?;
        if mode == 1 {
            if let Some(image) = image {
                let at = [at[0] + image.at[0], at[1] + image.at[1]];
                let old = self.stage.boards[i].style;
                if !now {
                    self.stage.boards[i].style |= LOCKED;
                }
                self.stage.draw(i, vec![Art::picture(&image.picture, at)]);
                self.stage.boards[i].style = old;
            }
            return Ok(());
        }
        if self.stage.boards[i].kind == Kind::Clock {
            // The hands are put on again after it.
            self.stage.boards[i].sheet.arts = std::mem::take(&mut self.dial.1);
            self.stage.load(i, image.as_ref(), at, false, mode == 2);
            self.dial = (None, self.stage.boards[i].sheet.arts.clone());
            if now {
                self.turn_dial(h)?;
                self.stage.refresh(i);
            }
            return Ok(());
        }
        self.stage.load(i, image.as_ref(), at, now, mode == 2);
        Ok(())
    }
    /// Puts a box somewhere, with the window of the messages in its new size.
    pub fn put_box(&mut self, i: usize, rect: [i32; 4]) {
        let old = self.stage.boards[i].place;
        if self.stage.boards[i].kind == Kind::Talk {
            let by = [rect[0] - old[0], rect[1] - old[1]];
            for art in &mut self.stage.window {
                *art = art.clone().moved(by);
            }
        }
        self.stage.place(i, rect);
    }
    /// Shows the date and the time of the game on its clock.
    pub fn turn_dial(&mut self, _: &mut dyn HostServices) -> Answer {
        let Some(i) = self.stage.boards.iter().position(|own| own.kind == Kind::Clock) else { return Ok(()) };
        let world = self.world.clone();
        let Some(Object::Frame(own)) = world.object(&self.stage.boards[i].key) else { return Ok(()) };
        let value = |n: usize| {
            let key = own.clock.get(n).and_then(|pointer| self.object(pointer));
            key.and_then(|key| self.vars.get(&world, &key)).map_or(0, |held| held.number())
        };
        let values = [value(0), value(1), value(2)];
        if self.dial.0 == Some(values) {
            return Ok(());
        }
        let mut arts = self.dial.1.clone();
        for name in crate::window::dial(values) {
            let key = format!("DataOcean/Watch/{name}.rip");
            if world.class(&key).is_none() {
                continue;
            }
            if let Some(image) = self.files.image(&key)? {
                arts.push(Art::picture(&image.picture, image.at));
            }
        }
        self.stage.boards[i].sheet.arts = arts;
        self.dial.0 = Some(values);
        Ok(())
    }
}
