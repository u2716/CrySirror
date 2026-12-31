// SPDX-License-Identifier: MPL-2.0
//! Runs the scripts of the third version.
use super::{
    cells::{Cell, Values, compare, compute},
    controls::{Controls, Done, Kind},
    dust::Clouds,
    fades::Light,
    film::Films,
    snow::{Air, Fall},
    roll::{Course, sheet},
    scene::{Body, Change, Composition, Glow, Level, Looks, Pose, SIZE, Speech, Sway, Tint, Travel, Volley, rgb},
};
use super::hud::{Arm, Hud};
use super::more::{More, Trim};
use super::shots::{Gun, Guns};
use super::system::{Head, Settings, Shot};
use crate::{
    files::{Answer, Files, Halt},
    machine::Input,
    model::{Media, Object, Pointer},
    overlay::Overlay,
    paper::Paper,
    shape::Shape,
    sound::{FULL, Sounds, VOICE},
    third::{Message, Order, Script, Value},
    world::World,
};
use anyhow::{Context, Result, anyhow};
use crysirror_core::{service::{CivilTime, CivilTimeQuery, HostServices}, state::ClientId};
use crysirror_runtime::classic::{fonts::Fonts, store::Store};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Commands that a frame runs at most.
const BUDGET: usize = 4000;
/// Begins when the screen comes up.
pub(crate) const LATER: u64 = u64::MAX;
/// What the result of a choice is until something is chosen.
const PENDING: i32 = -2;
/// The key that calls the menu, or leaves one.
const MENU: i32 = 261;
/// The script for a save at once.
const KEEP: i32 = 107;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Call {
    pub script: String,
    pub line: usize,
    pub cells: Vec<Cell>,
    /// What is to be waited for when it has ended.
    pub then: Option<Wait>,
    /// The text that was there when something else came between.
    #[serde(default)]
    pub talk: Option<Talk>,
}

/// A box that has controls.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Board {
    pub place: [i32; 4],
    pub seen: bool,
    pub listens: bool,
    pub controls: Controls,
    /// Something is to be chosen, and what was.
    pub asks: bool,
    pub chosen: Option<i32>,
    /// The objects that get it at once, where the script does not wait.
    #[serde(default)]
    pub tells: Option<[Option<String>; 2]>,
    /// It can be left without a choice.
    pub leaves: bool,
    #[serde(default)]
    pub trim: Trim,
}
impl Default for Board {
    fn default() -> Self {
        let place = [0, 0, SIZE[0], SIZE[1]];
        Self { place, seen: true, listens: true, controls: Controls::default(), asks: false, chosen: None, tells: None, leaves: false, trim: Trim::default() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Wait {
    /// Until a text was read.
    Text,
    Time { until: Option<u64>, skip: bool },
    /// Until the screen and what moves on it is at rest.
    Rest,
    /// Until a film has ended, at the latest at a time.
    Film { until: Option<u64> },
    Media { key: String },
    Choice { board: String, result: Option<String>, detail: Option<String> },
    Controls { board: String, until: u64 },
}

/// The text that the window shows.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Talk {
    pub text: String,
    /// How many of its characters are there, and since when it comes.
    pub shown: usize,
    pub since: u64,
    /// It is all there since then.
    pub done: Option<u64>,
}

/// A place for the result of a message.
#[derive(Clone, Debug)]
pub(crate) enum Goal {
    Variable(usize, String),
    Object(String),
}

/// The members of a message as they are for this call.
pub(crate) struct Given {
    values: Vec<(&'static str, Cell, Option<Goal>)>,
}
impl Given {
    /// All of them, in their order.
    pub fn cells(&self) -> Vec<Cell> {
        self.values.iter().map(|(_, cell, _)| cell.clone()).collect()
    }
    pub fn cell(&self, name: &str) -> &Cell {
        self.values.iter().find(|(own, ..)| *own == name).map_or(&Cell::None, |(_, cell, _)| cell)
    }
    pub fn number(&self, name: &str) -> i32 {
        self.cell(name).number()
    }
    pub fn float(&self, name: &str) -> f32 {
        self.cell(name).float()
    }
    pub fn text(&self, name: &str) -> String {
        self.cell(name).text()
    }
    pub fn object(&self, name: &str) -> Option<String> {
        self.cell(name).object().cloned()
    }
    pub fn goal(&self, name: &str) -> Option<&Goal> {
        self.values.iter().find(|(own, ..)| *own == name).and_then(|(.., goal)| goal.as_ref())
    }
    /// The object itself, also when it holds a value.
    pub fn whole(&self, name: &str) -> Option<String> {
        match self.goal(name) {
            Some(Goal::Object(key)) => Some(key.clone()),
            _ => None,
        }
    }
    pub fn point(&self) -> [f32; 3] {
        ["３ＤＸ", "３ＤＹ", "３ＤＺ"].map(|name| self.float(name))
    }
    /// Angles come in sixteenths of what they are for figures.
    pub fn turn(&self, by: f32) -> [f32; 3] {
        ["ロール角", "ピッチ角", "バンク角"].map(|name| self.float(name) * by)
    }
}

/// All that a save keeps.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub calls: Vec<Call>,
    pub values: Values,
    pub wait: Option<Wait>,
    pub shown: Composition,
    pub next: Option<Composition>,
    pub boards: BTreeMap<String, Board>,
    pub talk: Talk,
    /// Lines that the user can read again, with what was heard.
    pub log: Vec<(String, Option<String>)>,
    /// How the box for them looks: its pictures and measures, by number.
    #[serde(default)]
    pub look: BTreeMap<i32, Cell>,
    /// What the game says it is at.
    pub chapter: String,
    pub timers: BTreeMap<String, u64>,
    /// Scripts for what the user does.
    pub callbacks: BTreeMap<i32, String>,
    /// Lights as they were described, before they are put over a screen.
    pub lights: BTreeMap<String, Light>,
    /// Guns as they were described, before they are put over a screen.
    #[serde(default)]
    pub guns: BTreeMap<String, Guns>,
    /// Boxes with a camera of their own.
    #[serde(default)]
    pub apart: BTreeSet<String>,
    /// Cameras for what falls: roll, pitch, bank and zoom.
    pub cameras: BTreeMap<String, [f32; 4]>,
    /// The user cannot call the menu.
    pub locked: bool,
    pub sounds: Vec<(String, String, bool, bool, i32)>,
    #[serde(default)]
    pub more: More,
    pub now: u64,
}

/// How the next screen comes.
#[derive(Clone, Debug)]
pub(crate) struct Coming {
    pub time: u64,
    pub fade: Option<Arc<Shape>>,
    pub rule: Option<String>,
}

pub(crate) struct Machine {
    pub client: ClientId,
    pub files: Files,
    pub world: Arc<World>,
    pub sounds: Sounds,
    pub fonts: Fonts,
    pub store: Store,
    pub settings: Settings,
    pub state: State,
    pub change: Option<Change>,
    /// The next screen, and how it comes; its pictures are still on their way.
    pub coming: Option<Coming>,
    /// What an old screen left when it went away, until the next one comes.
    pub left: Option<Change>,
    /// The picture of the next pattern, and how large the next place is.
    rule: Option<String>,
    fade: Option<Arc<Shape>>,
    scale: Option<f32>,
    pub films: Films,
    pub clouds: Clouds,
    /// Screens that were put aside, by their numbers.
    pub aside: BTreeMap<i32, Composition>,
    /// Texts that were read, by their scripts.
    pub seen: BTreeMap<String, BTreeSet<u32>>,
    pub learned: bool,
    /// Whether the text was read before.
    pub known: bool,
    pub returns: BTreeMap<i32, State>,
    pub input: Input,
    pub now: u64,
    pub finished: bool,
    pub place: String,
    pub window: String,
    /// What the program does not do here, each once.
    pub missing: BTreeSet<String>,
    pub serial: i32,
    /// Another state was put in place while a line ran.
    moved: bool,
    /// The program came here by loading.
    pub loaded: bool,
    /// Texts go by, or go on alone.
    pub skips: bool,
    pub auto: bool,
    /// How many texts back the user reads.
    pub back: Option<usize>,
    /// The next save, its words, and those that are there.
    pub shot: Option<Shot>,
    pub title: String,
    pub heads: BTreeMap<(i32, i32), Head>,
    /// The screen when a picture of it was taken.
    pub view: Composition,
    pub today: Option<(CivilTime, u64)>,
    pub asking: Option<Box<dyn CivilTimeQuery>>,
    pub wrote: u64,
    /// How long the next screen waits before it comes and after it is there.
    pace: [u64; 2],
    /// The set of pictures that got a face last, whose set belongs to whom,
    /// and which one speaks since when.
    faced: Option<String>,
    people: BTreeMap<String, String>,
    speaks: Option<(String, u64, Speech)>,
    /// What runs over the screen, a picture of it on its way into a file, and
    /// what random numbers come from.
    pub overlays: BTreeMap<i32, Overlay>,
    pub paper: Option<(Paper, Option<String>)>,
    pub dice: u64,
}

/// The class at the end of a path.
fn class(key: &str) -> &str {
    key.rsplit('/').next().and_then(|own| own.rsplit(':').next()).unwrap_or_default()
}
/// The set of pictures of one person that a picture belongs to.
fn set(key: &str) -> Option<&str> {
    key.split('/').nth(2)
}
fn holds(key: &str) -> bool {
    matches!(class(key), "CInt" | "CBool" | "CStrObj" | "CIntDefaultSaveLoad" | "CVmVarObj" | "CFloat")
}

impl Machine {
    pub fn new(client: ClientId, files: Files, fonts: Fonts, store: Store, now: u64) -> Result<Self> {
        let world = files.world.clone();
        let sole = |name: &str| world.sole(name).with_context(|| format!("the game has no {name}"));
        let process = world.read(&sole("CProcessOcean")?)?;
        let Object::Process { start: Some(start), .. } = &process else {
            return Err(anyhow!("the process has no script"));
        };
        let script = world.key(start);
        let boxes = [sole("CParseBgBox")?, sole("CMsgSelBox")?];
        Ok(Self::over(client, files, fonts, store, now, script, boxes))
    }
    /// One that begins with a script and has the screen and the window in
    /// these objects.
    pub fn over(client: ClientId, files: Files, fonts: Fonts, store: Store, now: u64, script: String, [place, window]: [String; 2]) -> Self {
        let world = files.world.clone();
        let mut out = Self {
            client,
            sounds: Sounds::new(client),
            fonts,
            store,
            settings: Settings::default(),
            state: State { calls: vec![Call { script, ..Call::default() }], ..State::default() },
            change: None,
            coming: None,
            left: None,
            rule: None,
            fade: None,
            scale: None,
            films: Films::default(),
            clouds: Clouds::default(),
            aside: BTreeMap::new(),
            seen: BTreeMap::new(),
            learned: false,
            known: false,
            returns: BTreeMap::new(),
            input: Input::default(),
            now,
            finished: false,
            place,
            window,
            missing: BTreeSet::new(),
            serial: 16,
            moved: false,
            loaded: false,
            skips: false,
            auto: false,
            back: None,
            shot: None,
            title: String::new(),
            heads: BTreeMap::new(),
            view: Composition::default(),
            today: None,
            asking: None,
            wrote: 0,
            pace: [0; 2],
            faced: None,
            people: BTreeMap::new(),
            speaks: None,
            overlays: BTreeMap::new(),
            paper: None,
            dice: now,
            files,
            world,
        };
        out.recall();
        out
    }

    // What stands for what.

    /// The number and the type of a variable, or the object.
    fn goal(&self, value: &Value) -> Option<Goal> {
        let Value::Link(Some(refer)) = value else { return None };
        if let Some(own) = refer.name.strip_prefix('#') {
            let (index, kind) = own.split_once(':')?;
            return Some(Goal::Variable(usize::from_str_radix(index, 16).ok()?, kind.to_owned()));
        }
        Some(Goal::Object(self.world.key(refer)))
    }
    /// What a value is: an object stays one.
    fn cell(&self, value: &Value) -> Cell {
        match value {
            Value::Number(n) => Cell::Number(*n),
            Value::Float(n) => Cell::Float(*n),
            Value::Text(text) => Cell::Text(text.clone()),
            Value::Typed(kind, bytes) => Cell::typed(kind, bytes),
            Value::Link(_) => match self.goal(value) {
                None => Cell::None,
                Some(Goal::Object(key)) => Cell::Object(key),
                Some(Goal::Variable(i, kind)) => {
                    let own = self.state.calls.last().and_then(|call| call.cells.get(i));
                    own.filter(|own| **own != Cell::None).cloned().unwrap_or_else(|| Cell::empty(&kind))
                }
            },
            Value::Argument(_) | Value::Message(_) => Cell::None,
        }
    }
    /// The value in an object that holds one.
    fn held(&self, cell: Cell) -> Cell {
        match &cell {
            Cell::Object(key) if holds(key) => self.state.values.get(&self.world, key).unwrap_or(cell),
            _ => cell,
        }
    }
    pub fn put(&mut self, goal: Option<&Goal>, value: Cell, whole: bool) {
        match goal {
            None => {}
            Some(Goal::Object(key)) => {
                let mut own = self.state.values.get(&self.world, key).unwrap_or_default();
                own.take(value);
                self.state.values.cells.insert(key.clone(), own);
            }
            Some(Goal::Variable(i, kind)) => {
                let Some(call) = self.state.calls.last_mut() else { return };
                if call.cells.len() <= *i {
                    call.cells.resize(i + 1, Cell::None);
                }
                let own = &mut call.cells[*i];
                if let Cell::Object(key) = own
                    && holds(key)
                    && !whole
                {
                    let key = key.clone();
                    return self.put(Some(&Goal::Object(key)), value, false);
                }
                if whole {
                    *own = value;
                } else {
                    if *own == Cell::None {
                        *own = Cell::empty(kind);
                    }
                    own.take(value);
                }
            }
        }
    }
    pub fn number_of(&mut self, key: Option<&String>, n: i32) {
        if let Some(key) = key {
            self.put(Some(&Goal::Object(key.clone())), Cell::Number(n), false);
        }
    }

    // Where the scripts are.

    fn script(&mut self) -> Answer<Option<(Arc<Object>, usize)>> {
        let Some(call) = self.state.calls.last() else { return Ok(None) };
        let (key, line) = (call.script.clone(), call.line);
        let object = self.files.object(&key)?.with_context(|| format!("no script {key}"))?;
        Ok(Some((object, line)))
    }
    pub fn position(&self) -> String {
        self.state.calls.iter().map(|call| {
            let name = call.script.rsplit('/').next().unwrap_or_default();
            format!("{}:{}", name.split(':').next().unwrap_or_default(), call.line)
        }).collect::<Vec<_>>().join(" ")
    }
    /// Another script, or a label in one.
    fn jump(&mut self, key: &str) -> Answer {
        let (script, line) = if class(key) == "CLabel" {
            let (script, _) = key.rsplit_once('/').context("a label without a script")?;
            let object = self.files.object(script)?.with_context(|| format!("no script {script}"))?;
            let Object::Orders(own) = &*object else { return Err(anyhow!("{script} is no script").into()) };
            let is = |order: &Order| matches!(order, Order::Label(Some(label)) if self.world.key(label) == key);
            let line = own.lines.iter().position(|line| is(&line.order)).with_context(|| format!("no label {key}"))?;
            (script.to_owned(), line)
        } else {
            (key.to_owned(), 0)
        };
        let Some(call) = self.state.calls.last_mut() else { return Ok(()) };
        if call.script != script {
            call.cells.clear();
        }
        (call.script, call.line) = (script, line);
        Ok(())
    }
    /// The line that lies at a place in the memory of the original.
    fn line_at(own: &Script, at: u32) -> usize {
        if at == 0 {
            return 0;
        }
        own.lines.iter().position(|line| line.next == at).map_or(own.lines.len(), |before| before + 1)
    }

    /// Runs until something is to be waited for.
    pub fn step(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = self.now;
        self.state.boards.values_mut().for_each(|own| own.controls.step(now));
        self.state.shown.settle(now);
        let loud = self.sounds.loudness(h)?;
        for (_, own) in &mut self.state.shown.bodies {
            let set = own.face[0].as_deref().and_then(set);
            let speaks = self.speaks.as_mut().filter(|(name, ..)| set == Some(name));
            own.talks = speaks.and_then(|(_, since, speech)| speech.step(own.lips, now.saturating_sub(*since), loud));
        }
        if self.change.as_ref().is_some_and(|own| now >= own.since + own.time + own.hold) {
            self.left = self.change.take().filter(|own| own.leaves && own.time > 0);
        }
        self.go_on(h)?;
        self.attend();
        for _ in 0..BUDGET {
            if self.finished {
                break;
            }
            let done = self.waited().and_then(|over| if over { self.line(h).map(|()| true) } else { Ok(false) });
            match done {
                Ok(true) => {}
                Ok(false) | Err(Halt::Wait) => break,
                Err(Halt::Fail(error)) => return Err(error.context(self.position())),
            }
        }
        Ok(())
    }

    fn line(&mut self, h: &mut dyn HostServices) -> Answer {
        let Some((object, at)) = self.script()? else {
            self.finished = true;
            return Ok(());
        };
        let Object::Orders(script) = &*object else { return Err(anyhow!("not a script").into()) };
        let Some(line) = script.lines.get(at) else {
            self.leave();
            return Ok(());
        };
        self.moved = false;
        let depth = self.state.calls.len();
        self.order(h, script, &line.order, line.flags)?;
        // Only one that stays where it was goes on to the next line.
        if !self.moved
            && let Some(call) = self.state.calls.get_mut(depth - 1)
            && call.line == at
            && !matches!(line.order, Order::Jump(_) | Order::Return)
        {
            call.line += 1;
        }
        Ok(())
    }

    fn leave(&mut self) {
        let Some(own) = self.state.calls.pop() else { return };
        self.state.wait = self.state.wait.take().or(own.then);
        if let Some(talk) = own.talk.filter(|_| matches!(self.state.wait, Some(Wait::Text))) {
            self.state.talk = talk;
        }
    }
    fn order(&mut self, h: &mut dyn HostServices, script: &Script, order: &Order, flags: u32) -> Answer {
        match order {
            Order::Parts { head, times, marks } => self.say(script, *head, times, marks, flags)?,
            Order::Say { text, voice, .. } => {
                let voice = voice.as_ref().map(|refer| self.world.key(refer));
                self.speak(text.clone(), voice, flags);
            }
            Order::Return => self.leave(),
            Order::Jump(to) => {
                if let Cell::Object(key) = self.cell(&Value::Link(to.clone())) {
                    self.jump(&key)?;
                }
            }
            Order::Call { to, values, .. } => {
                let Cell::Object(key) = self.cell(&Value::Link(to.clone())) else { return Ok(()) };
                let cells = values.iter().map(|value| self.cell(value)).collect();
                if self.state.calls.len() >= 256 {
                    return Err(anyhow!("scripts call each other without end").into());
                }
                self.state.calls.push(Call { script: key, line: 0, cells, then: None, talk: None });
            }
            Order::Label(_) => {}
            Order::Fade { fade, .. } => {
                // It tells how the next screen comes.
                self.fade = match fade {
                    None => None,
                    Some(refer) => match refer.inner.get() {
                        Some(Object::Fade(own)) => Some(Arc::new(Shape::new(own))),
                        _ => match self.files.object(&self.world.key(refer))?.as_deref() {
                            Some(Object::Fade(own)) => Some(Arc::new(Shape::new(own))),
                            _ => None,
                        },
                    },
                };
            }
            Order::Show { .. } => self.lacks("CVmImage"),
            Order::Send { to, message, instead } => {
                if let Some(message) = message {
                    self.send(h, to, message, instead)?;
                }
            }
            Order::Compute { from, to, label, operation, block, other } => {
                let whole = matches!(operation, 0x50..=0x52);
                let (mut value, mut own) = (self.cell(from), self.cell(to));
                if !whole {
                    (value, own) = (self.held(value), self.held(own));
                }
                match compare(*operation, &own, &value) {
                    Some(true) if !*block => {
                        if let Cell::Object(key) = self.cell(&Value::Link(label.clone())) {
                            self.jump(&key)?;
                        }
                    }
                    Some(false) if *block => {
                        if let Some(call) = self.state.calls.last_mut() {
                            call.line = Self::line_at(script, *other);
                        }
                    }
                    Some(_) => {}
                    None => {
                        if let Some(value) = compute(*operation, &own, &value) {
                            let goal = self.goal(to);
                            self.put(goal.as_ref(), value, whole);
                        }
                    }
                }
            }
            Order::Wait { media, kind, time } => {
                let until = (*time > 0).then(|| self.now + u64::from(*time));
                let key = media.as_ref().map(|refer| self.world.key(refer));
                self.state.wait = match key {
                    Some(key) if self.sounds.playing(&key) => Some(Wait::Media { key }),
                    Some(_) => None,
                    None if kind & 0x10 != 0 => Some(Wait::Time { until, skip: true }),
                    // The next picture at the earliest.
                    None => Some(Wait::Time { until: Some(until.unwrap_or(self.now + 1)), skip: false }),
                };
            }
            Order::Play { sound, operation, flags, more, other, .. } => self.play(sound, *operation, *flags, *more, other)?,
            Order::Together { flags, more, .. } => {
                self.state.wait = match more {
                    Some((u32::MAX, _)) => Some(Wait::Film { until: None }),
                    Some((time, value)) if matches!(value, Value::Number(0)) => {
                        Some(Wait::Film { until: Some(self.now + u64::from(*time)) })
                    }
                    Some((time, _)) => Some(Wait::Time { until: Some(self.now + u64::from(*time)), skip: true }),
                    None if flags & 0xF <= 2 => Some(Wait::Rest),
                    None => None,
                };
            }
        }
        Ok(())
    }

    // Sounds.

    fn play(&mut self, sound: &Pointer, operation: u8, flags: u8, more: [u16; 3], other: &Pointer) -> Answer {
        let now = self.now;
        let Cell::Object(key) = self.cell(&Value::Link(sound.clone())) else {
            match operation {
                0 | 254 => self.sounds.stop_kind(false),
                1 => self.sounds.stop_kind(true),
                _ => self.sounds.stop_all(),
            }
            return Ok(());
        };
        let more = more.map(i32::from);
        match operation {
            2 | 4 => {
                let object = self.files.object(&key)?;
                let Some(Object::Media(own)) = object.as_deref() else {
                    self.lacks(&format!("sound of {}", class(&key)));
                    return Ok(());
                };
                let file = other.as_ref().or(own.file.as_ref()).map(|refer| self.world.key(refer));
                let level = if operation == 4 { more } else { [more[0], more[0], 0] };
                let media = Media { music: own.music, looped: own.looped, file: None, track: None };
                if let Some(file) = &file {
                    self.state.sounds.retain(|(own, ..)| *own != key);
                    self.state.sounds.push((key.clone(), file.clone(), media.music, media.looped, level[1]));
                }
                self.sounds.play(&key, &media, file, level, now);
            }
            3 => self.sounds.stop(&key),
            5 => self.sounds.fade(&key, more, true, now),
            6 => self.sounds.fade(&key, more, false, now),
            // Reads it ahead of its time.
            7 => {}
            _ => self.sounds.stop(&key),
        }
        if flags & 1 != 0 && self.sounds.playing(&key) && !self.sounds.endless(&key) {
            self.state.wait = Some(Wait::Media { key });
        }
        Ok(())
    }

    // Texts.

    fn say(&mut self, script: &Script, _: [u16; 2], times: &[[u32; 3]], marks: &[([u16; 4], [u8; 2])], flags: u32) -> Answer {
        let Some([at, ..]) = times.first() else { return Ok(()) };
        let words = script.words.get(*at as usize..).unwrap_or_default();
        let end = words.iter().position(|own| *own == 0).unwrap_or(words.len());
        let text = String::from_utf16_lossy(&words[..end]);
        let voice = marks.first().and_then(|(own, _)| script.links.get(own[0] as usize)?.as_ref());
        let voice = voice.map(|refer| self.world.key(refer)).filter(|key| class(key) == "COptimizedObs");
        let person = marks.first().and_then(|(own, _)| script.links.get(own[1] as usize)?.as_ref());
        let person = person.map(|refer| self.world.key(refer));
        self.speaks = None;
        if let Some(person) = person.as_ref().filter(|_| voice.is_some()) {
            // Nothing in the scripts tells whose mouth moves: it is the one
            // that got a face for the text, and from then on all of its set.
            let faced = self.faced.take().filter(|own| !self.people.values().any(|other| other == own));
            if let Some(own) = faced.filter(|_| !self.people.contains_key(person)) {
                self.people.insert(person.clone(), own);
            }
            self.speaks = self.people.get(person).map(|own| (own.clone(), self.now, Speech::default()));
        }
        self.faced = None;
        self.speak(text, voice.filter(|_| self.settings.hears(person.as_ref())), flags);
        Ok(())
    }
    pub fn speak(&mut self, text: String, voice: Option<String>, flags: u32) {
        // A mark for the end, and one where the program breathes.
        let text: String = text.chars().filter(|c| !matches!(c, '\u{1}'..='\u{8}')).collect();
        if text.is_empty() {
            return;
        }
        let script = self.state.calls.last().map_or(String::new(), |call| call.script.clone());
        let new = self.seen.entry(script).or_default().insert(flags & 0xF_FFFF);
        self.learned |= new;
        self.known = !new;
        if !self.settings.lasting_voices() {
            self.sounds.stop(VOICE);
        }
        if let Some(voice) = &voice {
            self.sounds.speak(voice.clone(), self.now);
        }
        self.state.log.push((text.clone(), voice));
        let over = self.state.log.len().saturating_sub(200);
        self.state.log.drain(..over);
        self.state.talk = Talk { text, shown: 0, since: self.now, done: None };
        self.state.wait = Some(Wait::Text);
    }
    fn quick(&self) -> bool {
        self.input.fast || self.skips && (self.known || self.settings.unseen())
    }
    /// Nothing is worth waiting for.
    fn hurries(&self) -> bool {
        self.input.fast || self.skips
    }
    /// A key or a click that means to go on. It counts once.
    fn go(&mut self) -> bool {
        let own = &mut self.input;
        let go = own.press || own.enter || own.space || own.wheel < 0;
        (own.press, own.enter, own.space, own.wheel) = (false, false, false, own.wheel.max(0));
        go
    }

    /// Whether what was waited for has happened.
    fn waited(&mut self) -> Answer<bool> {
        if self.coming.is_some() && !self.commit()? {
            return Ok(false);
        }
        let Some(wait) = self.state.wait.take() else { return Ok(true) };
        let now = self.now;
        let over = match &wait {
            Wait::Text => self.back.is_none() && self.read(),
            Wait::Time { until, skip } => {
                until.is_some_and(|until| now >= until) || *skip && (self.hurries() || self.go())
            }
            Wait::Rest => {
                let hurry = self.hurries() || self.go();
                if hurry {
                    self.change = None;
                    self.state.shown.finish();
                    self.state.shown.settle(now);
                }
                self.change.is_none() && !self.state.shown.moving(now)
            }
            Wait::Film { until } => {
                until.is_some_and(|until| now >= until) || self.go() || self.film().is_none_or(|key| self.films.1.over(&key, now).unwrap_or_else(|| self.films.over(&key)))
            }
            Wait::Media { key } => !self.sounds.playing(key) || self.hurries(),
            Wait::Choice { board, result, detail } => {
                let chosen = self.state.boards.get_mut(board).and_then(|own| own.chosen.take());
                if let Some(n) = chosen {
                    if let Some(own) = self.state.boards.get_mut(board) {
                        own.asks = false;
                    }
                    self.number_of(result.as_ref(), n);
                    self.number_of(detail.as_ref(), if n < 0 { MENU } else { 0 });
                }
                chosen.is_some()
            }
            Wait::Controls { board, until } => {
                let own = self.state.boards.get_mut(board);
                own.is_none_or(|own| !own.controls.moving()) || now >= *until || self.hurries()
            }
        };
        if !over {
            self.state.wait = Some(wait);
        }
        Ok(over)
    }
    /// The film that the screen shows as its place.
    fn film(&self) -> Option<String> {
        let place = self.state.shown.place.as_ref()?.base.as_ref()?;
        match self.world.read(place).ok()? {
            Object::Showing { .. } if self.films.1.over(place, 0).is_some() => Some(place.clone()),
            Object::Showing { film: Some(film), .. } => Some(self.world.key(&film)),
            _ => None,
        }
    }
    fn read(&mut self) -> bool {
        let (now, quick, go) = (self.now, self.quick(), self.go());
        let talk = &mut self.state.talk;
        let whole = talk.text.chars().count();
        let came = (now.saturating_sub(talk.since).checked_div(self.state.more.letters.speed as u64).unwrap_or(u64::from(u32::MAX))) as usize;
        talk.shown = came.min(whole);
        if talk.done.is_none() && (go || quick) && talk.shown < whole {
            talk.since = 0;
            talk.shown = whole;
            talk.done = Some(now);
            return false;
        }
        if talk.shown < whole {
            return false;
        }
        let since = *talk.done.get_or_insert(now);
        let auto = self.auto && !self.sounds.playing(VOICE) && now >= since + self.settings.stay(whole);
        go || auto || quick && now >= since + 40
    }

    // Screens.

    /// The next screen; it begins as the one that is seen.
    pub fn next(&mut self) -> &mut Composition {
        let shown = &self.state.shown;
        self.state.next.get_or_insert_with(|| shown.clone())
    }
    /// Brings the next screen up once its pictures are there.
    fn commit(&mut self) -> Answer<bool> {
        let Some(Coming { time, fade, rule }) = self.coming.clone() else { return Ok(true) };
        if self.change.is_some() {
            if !(self.hurries() || self.go()) {
                return Ok(false);
            }
            self.change = None;
        }
        if let Some(own) = fade.as_ref().filter(|own| !super::fades::known(&own.kind)) {
            self.lacks(&format!("change {}", own.kind));
        }
        if let Some(key) = &rule {
            self.files.image(key)?;
        }
        if let Some(next) = &self.state.next {
            next.draw(&mut Looks { files: &mut self.files, films: &mut self.films, clouds: &mut self.clouds, fonts: &mut self.fonts, models: &self.state.more.models }, self.now)?;
        }
        self.coming = None;
        let now = self.now;
        let before = self.left.take().map(Box::new);
        let Some(mut next) = self.state.next.take() else {
            let from = self.state.shown.clone();
            let [wait, hold] = std::mem::take(&mut self.pace);
            let since = now + wait;
            self.change = (fade.is_some() && time > 0 && !self.hurries())
                .then_some(Change { from, since, time, hold, fade, rule, leaves: true, before });
            return Ok(true);
        };
        next.begin(now + if self.hurries() { 0 } else { self.pace[0] });
        let alike = |a: &Composition, b: &Composition| {
            let looks = |own: &Composition| {
                let body = |own: &Body| (own.base.clone(), own.face.clone(), own.shade, own.corners, own.opacity.to.to_bits(), own.size.to_bits());
                (own.place.as_ref().map(body), own.bodies.iter().map(|(key, own)| (key.clone(), body(own))).collect::<Vec<_>>())
            };
            a.fog.is_none() == b.fog.is_none() && looks(a) == looks(b)
        };
        let [wait, hold] = std::mem::take(&mut self.pace);
        let [time, wait, hold] = if self.hurries() { [0; 3] } else { [time, wait, hold] };
        // Where only the camera or a figure goes elsewhere there is nothing
        // to come through.
        let same = fade.is_none() && alike(&self.state.shown, &next) && (next.camera.travel.is_some() || next.bodies.iter().any(|(_, own)| own.travel.is_some()));
        let from = std::mem::replace(&mut self.state.shown, next);
        let time = if same { 0 } else { time };
        self.change = (time + wait + hold > 0).then_some(Change { from, since: now + wait, time, hold, fade, rule, leaves: false, before });
        Ok(true)
    }
    pub fn trigger(&mut self, time: i32) {
        let fade = self.fade.take();
        let time = if time < 0 { 1000 } else { time as u64 };
        if let Some(next) = &mut self.state.next {
            for own in next.bodies.iter_mut().map(|(_, own)| &mut own.travel).chain([&mut next.camera.travel]) {
                own.iter_mut().filter(|own| own.time == LATER).for_each(|own| own.time = time);
            }
        }
        self.coming = Some(Coming { time, fade, rule: self.rule.take() });
    }
    /// Something new in a box: of the place, or of a figure.
    fn hud(&mut self, key: &str) -> &mut Hud {
        self.next().huds.entry(key.to_owned()).or_default()
    }
    pub fn body(&mut self, key: &str) -> Option<&mut Body> {
        if key == self.place { self.next().place.as_mut() } else { self.next().body(key) }
    }

    // Messages.

    pub fn lacks(&mut self, what: &str) {
        if self.missing.insert(what.to_owned()) {
            log::warn!("rUGP: {what} is not known here, at {}", self.position());
        }
    }
    fn given(&self, message: &Message, instead: &[(&'static str, Value)]) -> Given {
        let values = message.values.iter().map(|(name, value)| {
            let value = instead.iter().find(|(own, _)| own == name).map_or(value, |(_, value)| value);
            (*name, self.held(self.cell(value)), self.goal(value))
        });
        Given { values: values.collect() }
    }
    pub fn send(&mut self, h: &mut dyn HostServices, to: &Value, message: &Message, instead: &[(&'static str, Value)]) -> Answer {
        let own = self.given(message, instead);
        let to = self.cell(to).object().cloned().unwrap_or_default();
        let name = message.name.trim_start_matches("OM_");
        match name {
            "ChangeNumCtrlExData" => {
                let value = own.cell("値").clone();
                let (command, now) = (own.number("コマンド"), self.now);
                let controls = &mut self.state.boards.entry(to).or_default().controls;
                match controls.command(command, own.number("リソースID"), &value, own.number("予約"), now) {
                    Done::Read(n) => self.put(own.goal("戻り値"), Cell::Number(n), false),
                    Done::Unknown => self.lacks(&format!("control command {command}")),
                    Done::Yes => {}
                }
            }
            "AddSelecterPicture" => {
                let rect = ["範囲X", "範囲Y", "範囲W", "範囲H"].map(|name| own.number(name));
                let shown = [own.number("表示オフセットX") - rect[0], own.number("表示オフセットY") - rect[1]];
                let pictures = ["標準画像", "選択画像", "押下画像", "禁止画像"].map(|name| own.cell(name).clone());
                let now = self.now;
                let controls = &mut self.state.boards.entry(to).or_default().controls;
                controls.add_pick(own.text("項目文章"), rect, shown, own.number("選択肢スタイル"), pictures, now);
            }
            "ChangeSelecterStatusEx" => {
                let board = self.state.boards.entry(to).or_default();
                if let Some(pick) = board.controls.pick(&own.text("選択肢指定子")) {
                    pick.flags = (pick.flags | own.number("付加スタイル")) & !own.number("除去スタイル");
                    pick.look = (pick.look | own.number("付加拡張スタイル")) & !own.number("除去拡張スタイル");
                    for (i, name) in ["X座標", "Y座標", "幅", "高さ"].into_iter().enumerate() {
                        if own.number("オペレーションマスク") >> i & 1 != 0 {
                            pick.second[i] = own.number(name);
                        }
                    }
                }
            }
            "ExecSelecterCommand" => self.exec(to, &own),
            "AskUserSelectEx" => self.ask(to, &own),
            "SetBoxPos" => {
                let place = ["Ｘ座標", "Ｙ座標", "幅", "高さ"].map(|name| own.number(name));
                self.state.boards.entry(to).or_default().place = place;
            }
            // The boxes of this version are as large as what they show.
            "SetBodySize" | "SetSprite" | "SetStyleOthers" | "SetMsgTextLayout" => {}
            "Visible" => self.state.boards.entry(to).or_default().seen = true,
            "Invisible" => {
                self.state.boards.entry(to.clone()).or_default().seen = false;
                if to == self.window {
                    self.state.talk = Talk::default();
                }
            }
            "InputEnable" => self.state.boards.entry(to).or_default().listens = true,
            "InputDisable" => self.state.boards.entry(to).or_default().listens = false,
            "GetObjectStateValue" => {
                let listens = self.state.boards.get(&to).is_none_or(|own| own.listens);
                match own.number("値種別コマンド") {
                    12 => self.put(own.goal("戻り値"), Cell::Number(listens.into()), false),
                    other => self.lacks(&format!("state value {other}")),
                }
            }
            "OperateTimerCounter2" => match own.number("操作") {
                1 => {
                    self.state.timers.insert(to, self.now);
                }
                10 => {
                    let past = self.now - self.state.timers.get(&to).copied().unwrap_or(self.now);
                    self.put(own.goal("戻り値"), Cell::Number(past as i32), false);
                }
                // Keeps the clocks of the program while it is held.
                20 => self.put(own.goal("戻り値"), Cell::None, true),
                other => self.lacks(&format!("timer operation {other}")),
            },
            "AccessWrite" => {
                self.state.values.enter(&to, &own.text("キー"), own.text("値"));
                self.learned = true;
            }
            "AccessGetValue" => {
                let value = self.state.values.entry(&self.world, &to, &own.text("キー")).unwrap_or_else(|| own.text("初期値"));
                self.put(own.goal("値の取得先"), Cell::Text(value), false);
            }
            "HighLevelRequestUuc2" => self.saves(h, &own)?,
            "OperateUucDevice" => self.device(&own),
            // Prizes and what friends see of consoles; one of them stops texts
            // that go on alone.
            "OperatePlatformDependence" => {
                if own.number("操作") == 364 && own.number("パラメータ") > 0 {
                    (self.skips, self.auto) = (false, false);
                }
            }
            "ChangeSetting" => self.change_setting(&own)?,
            "rUGPCommand" => self.program(&own)?,
            "CreateVramSnapshot" => {
                self.view = self.state.shown.clone();
                self.put(own.goal("戻り画像"), Cell::Object(super::system::picture(0, 0)), true);
            }
            // With what the program was started: nothing.
            "LoadThreadValue" => {
                self.number_of(own.whole("戻り値オブジェクト").as_ref(), 0);
                self.put(own.goal("戻り値"), Cell::Number(0), false);
            }
            // Values of another game, of which there are none.
            "ExternalAppAccessGetValue" => self.put(own.goal("値の取得先"), Cell::Text(own.text("初期値")), false),
            "SetUucNavigateString" => self.state.chapter = own.text("現在状況説明文"),
            "VmmFinishByUser" => self.finished = true,
            "SysSaveGame" => {
                let state = self.snapshot();
                self.returns.insert(own.number("システムベクタコード"), state);
            }
            "SysLoadGame" => {
                if let Some(state) = self.returns.get(&own.number("システムベクタコード")).cloned() {
                    self.restore(state);
                }
            }
            "InitUserSelectHistory" => self.state.log.clear(),
            "RegistrUAVMCallback" => {
                if let Some(script) = own.object("スクリプト") {
                    self.state.callbacks.insert(own.number("ID"), script);
                }
            }
            "SetVarData" | "GetVarData" => self.data(&to, name, &own),
            "SetColorData" => {
                let (n, colour) = (own.number("識別値"), own.number("データ"));
                let own = self.state.lights.entry(to.clone()).or_default();
                match n {
                    0 | 1 => own.colours[n as usize] = colour,
                    _ => self.lacks(&format!("colour {n} of {}", class(&to))),
                }
            }
            _ if self.more(h, &to, name, &own)? => {}
            _ => {
                // It may be meant for a screen that was put aside.
                let id = own.number("対象コンポジション");
                let Some(other) = self.aside.remove(&id) else { return self.scene(&to, name, &own) };
                let kept = self.state.next.replace(other);
                let done = self.scene(&to, name, &own);
                if let Some(other) = std::mem::replace(&mut self.state.next, kept) {
                    self.aside.insert(id, other);
                }
                done?;
            }
        }
        Ok(())
    }
    /// What a description of a light says.
    fn light(&mut self, to: &str, id: i32, own: &Given) {
        let n = own.number("データ");
        let light = self.state.lights.entry(to.to_owned()).or_default();
        match id {
            // The window that it is for, and what only the original draws by.
            0 | 5 => {}
            1 => light.length = n,
            2 => light.wait = n,
            3 => light.count = n,
            4 => light.strength = n,
            15 if matches!(n, 0 | 1) => light.mode = n,
            16 => light.period = n,
            32 => light.swing = n,
            _ => self.lacks(&format!("SetVarData {id} of CLayerSimpleFlush with {n}")),
        }
    }
    fn data(&mut self, to: &str, name: &str, own: &Given) {
        let id = own.number("識別値");
        match (name, id) {
            ("SetVarData", _) if class(to) == "CLayerSimpleFlush" => self.light(to, id, own),
            // Its place does not matter to what falls all around, and the
            // middle of its picture is always that of the screen.
            ("SetVarData", 1..=3 | 10 | 11) if class(to) == "CNormalCamera" => {}
            ("SetVarData", 4..=7) if class(to) == "CNormalCamera" => {
                let n = own.float("データ");
                self.state.cameras.entry(to.to_owned()).or_insert([0.0, 0.0, 0.0, 720.0])[id as usize - 4] = n;
            }
            ("GetVarData", 16) => self.put(own.goal("戻りデータ"), Cell::Text(self.state.chapter.clone()), false),
            ("SetVarData", 1) if class(to) == "CTWFRemainderBox" => self.hud(to).frame = own.object("データ"),
            ("SetVarData", 1000..=3999) if class(to) == "CImageArrayPropertyBox" => {
                let (picture, n) = (own.object("データ"), own.number("データ"));
                let item = self.hud(to).items.entry(id % 1000).or_default();
                match id / 1000 {
                    1 => item.picture = Some(picture),
                    2 => item.x = Some(n),
                    _ => item.y = Some(n),
                }
            }
            ("SetVarData", 100) => {
                let n = own.number("データ");
                if let Some(body) = self.body(to) {
                    body.behind = n;
                }
            }
            // The window forgets what it said.
            ("SetVarData", 399) => self.state.log.clear(),
            ("SetVarData", 10..=40) if to == self.window => {
                self.state.look.insert(id, own.cell("データ").clone());
            }
            // The words of the next save; then what becomes of the last state,
            // which stays here as long as the program runs.
            ("SetVarData", 19) => self.title = own.text("データ"),
            ("SetVarData", 20 | 21) => {}
            _ => self.lacks(&format!("{name} {id} of {}", class(to))),
        }
    }
    fn exec(&mut self, to: String, own: &Given) {
        let now = self.now;
        let board = self.state.boards.entry(to.clone()).or_default();
        let (command, n) = (own.number("コマンド"), own.number("パラメータ"));
        match command {
            1 => board.controls.clear_picks(),
            3 => board.controls.focus = board.controls.pick(&n.to_string()).map(|own| own.id),
            0x30 | 0x31 => {
                let until = now + if n <= 0 { 100 } else { n as u64 };
                self.state.wait = Some(Wait::Controls { board: to, until });
            }
            0x32 => board.controls.finish(),
            0x40 | 0x41 => board.controls.focus = board.controls.pick(&own.text("選択肢指定子")).map(|own| own.id),
            // How keys go from one to the other, and which do.
            0x100 | 0x101 | 0x110 | 0x120 => {}
            other => self.lacks(&format!("choice command {other}")),
        }
    }
    fn ask(&mut self, to: String, own: &Given) {
        let style = own.number("スタイル");
        let result = own.whole("結果の識別値");
        let detail = own.whole("結果を示すオブジェクト");
        let board = self.state.boards.entry(to.clone()).or_default();
        if style & 4 != 0 {
            (board.asks, board.chosen, board.tells) = (false, None, None);
            return;
        }
        if style & 0x20 != 0 {
            // The one that does not wait is open once more.
            board.chosen = None;
            return self.number_of(result.as_ref(), PENDING);
        }
        (board.asks, board.chosen, board.leaves, board.tells) = (true, None, style & 2 != 0, None);
        // One stands there from the beginning.
        let first = result.clone().filter(|_| style & 0x200 != 0);
        self.number_of(detail.as_ref(), 0);
        let first = first.map(|key| self.held(Cell::Object(key)).number());
        let board = self.state.boards.entry(to.clone()).or_default();
        if let Some(id) = first.and_then(|n| board.controls.pick(&n.to_string())).map(|own| own.id) {
            board.controls.look_at(Some(id));
        }
        if style & 1 != 0 {
            board.tells = Some([result.clone(), detail]);
            return self.number_of(result.as_ref(), PENDING);
        }
        self.state.wait = Some(Wait::Choice { board: to, result, detail });
    }

    /// Lets the user choose among the areas of the topmost box that asks.
    fn attend(&mut self) {
        let input = self.input;
        let boards = self.state.boards.values_mut().rev();
        let found = boards.into_iter().find(|own| own.asks && own.chosen.is_none() && own.seen && own.listens);
        let leaves = found.as_ref().is_some_and(|own| own.leaves);
        if input.keep && matches!(self.state.wait, Some(Wait::Text)) {
            self.input.keep = false;
            if !self.state.locked && self.coming.is_none() && self.back.is_none() {
                self.callback(KEEP, 0);
            }
            return;
        }
        if (input.right || input.escape) && !leaves {
            (self.input.right, self.input.escape) = (false, false);
            if !self.state.locked && self.coming.is_none() && self.back.is_none() {
                self.callback(MENU, 0);
            }
            return;
        }
        let Some(board) = found else { return };
        let at = [input.at[0] - board.place[0], input.at[1] - board.place[1]];
        let own = &mut board.controls;
        let mut focus = own.focus;
        if input.moved || input.press {
            focus = own.hit(at);
        }
        if input.up || input.down {
            focus = own.beside(input.down);
        }
        let old = own.focus;
        own.look_at(focus);
        let sounds: Vec<String> = match focus.filter(|_| focus != old).and_then(|id| own.get(id)) {
            Some(pick) => pick.friends.iter().filter_map(|id| own.get(*id).filter(|own| own.kind == Kind::Sound)?.pictures[0].object().cloned()).collect(),
            None => vec![],
        };
        let struck = input.press && own.hit(at).is_some() || input.enter;
        if let Some(id) = focus.filter(|_| struck) {
            own.pressed = true;
            board.chosen = Some(id - 0x8000);
        }
        if input.right || input.escape {
            board.chosen = Some(-1);
        }
        let told = board.chosen.zip(board.tells.clone());
        if board.chosen.is_some() || focus != old {
            (self.input.press, self.input.enter) = (false, false);
        }
        if let Some((n, [result, detail])) = told {
            self.number_of(result.as_ref(), n);
            self.number_of(detail.as_ref(), if n < 0 { MENU } else { 0 });
        }
        for key in sounds {
            if let Ok(Some(object)) = self.files.object(&key)
                && let Object::Media(own) = &*object
            {
                let file = own.file.as_ref().map(|refer| self.world.key(refer));
                let media = Media { music: false, looped: false, file: None, track: None };
                self.sounds.play(&key, &media, file, [FULL, FULL, 0], self.now);
            }
        }
    }

    fn scene(&mut self, to: &str, name: &str, own: &Given) -> Answer {
        let place = to == self.place;
        let now = self.now;
        match name {
            "HumanIn" | "HumanIn2" if place || name == "HumanIn2" => {
                let old = self.next();
                let mut fresh = Composition { camera: old.camera.clone(), course: old.course, ..Composition::default() };
                fresh.camera.sways.clear();
                if let Some(travel) = fresh.camera.travel.take() {
                    fresh.camera.pose = travel.to;
                }
                fresh.apart = own.number("スタイル") & 0x200 != 0;
                let mut body = Body::new(own.object("ベース画像"), own.point());
                body.size = self.scale.take().filter(|n| *n > 0.0).unwrap_or(1.0);
                fresh.place = Some(body);
                self.state.next = Some(fresh);
                if let Some(key) = own.object("ベース画像").filter(|key| class(key) == "CPmVideoRef") {
                    let object = self.files.object(&key)?;
                    if let Some(Object::Showing { sound: Some(sound), .. }) = object.as_deref() {
                        let file = self.world.key(sound);
                        let media = Media { music: false, looped: false, file: None, track: None };
                        self.sounds.play(&key, &media, Some(file), [FULL, FULL, 0], self.now);
                    }
                }
            }
            "HumanIn" => {
                let style = own.number("スタイル");
                let (base, face) = (own.object("ベース画像"), own.object("表情画像"));
                let mut body = Body::new(base, own.point());
                body.face[7] = face;
                body.fixed = style & 0x1_0000 != 0;
                body.apart = self.state.apart.contains(to);
                if ["CTWFGaugeBox", "CTWFRemainderBox", "CImageArrayPropertyBox"].contains(&class(to)) {
                    self.hud(to);
                }
                if let Some(old) = self.next().body(to) {
                    body.breathes = old.breathes;
                    if style & 0x400 != 0 {
                        let base = body.base.or(old.base.clone());
                        body = Body { base, pose: Pose { at: body.pose.at, ..old.pose }, ..old.clone() };
                    }
                    // It goes there while the screen changes.
                    if style & 0x3F != 0 && own.number("フェード方式") != 0 {
                        let from = old.pose;
                        body.travel = Some(Travel { from, to: body.pose, since: LATER, delay: 0, time: LATER, curve: (2, false) });
                    }
                }
                self.next().enter(to, body);
            }
            "HumanOut" => {
                let next = self.next();
                next.bodies.retain(|(own, _)| own != to);
                next.shots.retain(|own| own.on != to);
            }
            "QueueFace2Data" => {
                let mask = own.number("マスク");
                self.faced = own.object("口").as_deref().and_then(set).map(str::to_owned).or(self.faced.take());
                let names = ["口", "眼ベース", "左眼", "右眼", "眼", "眉", "頬", "その他"];
                let bits = [0x7F, 0x300, 0xC00, 0x3000, 0xF_0000, 0x30_0000, 0xC0_0000, 0x100_0000];
                if let Some(body) = self.body(to) {
                    for (i, (name, bits)) in names.into_iter().zip(bits).enumerate() {
                        match own.object(name) {
                            Some(key) => body.face[i] = Some(key),
                            None if mask & bits == 0 => {}
                            None => body.face[i] = None,
                        }
                    }
                }
            }
            "SetRmtInfoScaling" => {
                if let Some(body) = self.body(to) {
                    body.size = own.float("物理倍率");
                }
            }
            "SetCharBreath" => {
                let on = own.number("呼吸モード") != 0;
                if let Some(body) = self.body(to) {
                    body.breathes = on;
                }
            }
            "SetShading" => {
                let shade = Tint { colour: rgb(own.number("色")), amount: own.number("シェード濃度[.8]") as f32 / 256.0 };
                if let Some(body) = self.body(to) {
                    body.shade = shade;
                }
            }
            "SetDataCPostureMoment" => {
                let turn = ["ロール角量", "ピッチ角量", "バンク角量"].map(|name| own.float(name) * 16.0);
                if let Some(body) = self.body(to) {
                    body.pose.turn = turn;
                }
            }
            "SetCpsObProperty4" => match own.number("タイプ") {
                16 => {
                    let level = Level::fixed(own.float("値1") / 256.0);
                    if let Some(body) = self.body(to) {
                        body.opacity = level;
                    }
                }
                32 => {
                    let (kind, a, b) = (own.number("値1"), own.number("値2"), own.number("値3"));
                    if let Some(body) = self.body(to) {
                        // Bit 4 of the first word lets it glow.
                        body.glows = match kind {
                            1 => a & 0x10 != 0 && b & 1 != 0,
                            4 => true,
                            0 => false,
                            _ => body.glows,
                        };
                    }
                }
                other => self.lacks(&format!("property 4/{other} of {}", class(to))),
            },
            "SetCpsObPropertyEx4" => self.property(to, own),
            "SetCpsObProperty1" => match own.number("タイプ") {
                512..=514 => {}
                // What of the old screen stays; all of it does here.
                527..=529 | 542..=545 => {}
                560 => {
                    let other = own.object("値1");
                    if let Some(body) = self.body(to) {
                        body.with = other;
                    }
                }
                578 | 579 => {}
                other => self.lacks(&format!("property 1/{other} of {}", class(to))),
            },
            "SetWorldCameraAsScreen" | "SetWorldCamera" => {
                let (fade, style) = (own.number("フェード方式"), own.number("スタイル"));
                let flat = name == "SetWorldCameraAsScreen";
                let (zoom, turn, at) = (own.float("ズーム率"), own.turn(16.0), own.point());
                let camera = &mut self.next().camera;
                let from = camera.travel.as_ref().map_or(camera.pose, |own| own.to);
                let mut pose = from;
                if flat {
                    pose.zoom = if style & 0x1400 != 0 { from.zoom + zoom } else if zoom > 0.0 { zoom } else { from.zoom };
                } else {
                    (pose.turn, pose.at) = (turn, at);
                    if style & 0x400 != 0 {
                        pose.turn = std::array::from_fn(|i| from.turn[i] + turn[i]);
                    }
                }
                if matches!(fade, 0) || style & 0x800 != 0 {
                    (camera.pose, camera.travel) = (pose, None);
                } else {
                    let power = match style & 7 {
                        0 => 2,
                        n => n,
                    };
                    let old = camera.travel.as_ref().map_or(camera.pose, |own| own.from);
                    let curve = (power, style & 8 != 0);
                    camera.travel = Some(Travel { from: old, to: pose, since: LATER, delay: 0, time: LATER, curve });
                }
            }
            "SetExclusiveCamera" if place => {}
            "SetBBInfoForQueue" => self.scale = Some(own.float("倍率")),
            "PlayTextStaffrollVideo" => {
                let Some(key) = own.object("ロール画像") else { return Ok(()) };
                let object = self.files.object(&key)?;
                let course = Course {
                    height: own.number("指定矩形H"),
                    time: own.number("指定映像時間").max(0) as u64,
                    more: ["開始座標加算値", "終了範囲加算値"].map(|name| own.number(name)),
                };
                match object.as_deref().and_then(sheet) {
                    Some(roll) => self.films.1.play(&mut self.fonts, &self.world, to, roll, course),
                    None => self.lacks("a staff roll without lines"),
                }
            }
            "SetWeather" => {
                let [wind, angle, gusts] = ["風力", "風向ロール角", "風のゆらぎ強さ"].map(|name| own.float(name));
                self.next().wind = Air { wind, angle, gusts };
            }
            "SetWeatherRainSnow" => {
                let or = |name: &str, other: f32| match own.float(name) {
                    0.0 => other,
                    n => n,
                };
                let fall = Fall {
                    strength: own.number("粒の強さ[.8]"),
                    light: own.number("粒の明度[.8]"),
                    weight: own.float("密度（比重）"),
                    ground: own.float("地面高さ[mm]"),
                    near: or("Zレンジ近", 256.0),
                    far: or("Zレンジ遠", 5500.0),
                    cover: [or("マスク有効距離", 65535.0), or("飛沫マスク距離", 65535.0)],
                    camera: own.object("独立投影カメラ").map(|key| self.state.cameras.get(&key).copied().unwrap_or([0.0, 0.0, 0.0, 720.0])),
                    air: Air::default(),
                };
                if own.number("変化時間") > 0 {
                    self.lacks("weather that changes slowly");
                }
                self.next().fall = (fall.strength > 0).then_some(fall);
            }
            // The original answers this without doing anything.
            "PrepareCompositionRect" => {}
            "AttachDataToFade" => match own.number("モード") {
                0 => self.rule = own.object("データ"),
                1 if own.number("データ") == 256 => {}
                mode => self.lacks(&format!("fade data {mode} of {}", own.number("データ"))),
            },
            "SetSpecifyCmdLighting" => {
                let mode = own.number("カラーオペレーション");
                if mode != 1 || own.number("モード") != 0 || own.object("マスク画像").is_some() {
                    self.lacks(&format!("light {mode}"));
                }
                let colours = ["色1", "色2"].map(|name| own.number(name));
                let mut light = Light { mode: 1, colours, period: own.number("周期"), swing: own.number("振幅"), ..Light::default() };
                let lights = &mut self.next().lights;
                if let Some(old) = lights.iter().find(|own| Light { since: u64::MAX, ..(*own).clone() } == light) {
                    light.since = old.since;
                }
                lights.retain(|own| own.mode != 1);
                lights.push(light);
            }
            "AddLayerEffect" => {
                let key = own.object("エフェクト").unwrap_or_default();
                match class(&key) {
                    "CLayerSimpleFlush" => {
                        let light = self.state.lights.get(&key).cloned().unwrap_or_default();
                        self.next().lights.push(light);
                    }
                    "CLayer3dShooting" => {
                        self.serial += 1;
                        let run = self.serial;
                        let guns = self.state.guns.remove(&key).unwrap_or_default();
                        let shots = &mut self.next().shots;
                        shots.retain(|own| own.key != key || own.on != to);
                        shots.push(Volley { run, key, on: to.to_owned(), guns });
                    }
                    other => self.lacks(&format!("effect {other}")),
                }
            }
            "SetShootingEnviroment" => {
                let float = |name: &str| own.float(name);
                let (core, flare) = (rgb(own.number("粒色")), rgb(own.number("フレア色")));
                if own.object("独立投影カメラ").is_some() || own.number("スタイル") != 0 || own.number("粒種類") != 0 {
                    self.lacks("guns with a camera or a kind of their own");
                }
                let kept = self.state.guns.entry(to.to_owned()).or_default();
                *kept = Guns {
                    ground: float("地面高さ[mm]"),
                    near: float("Zレンジ近[mm]"),
                    far: float("Zレンジ遠[mm]"),
                    core,
                    flare,
                    size: float("粒物理サイズ[mm]"),
                    glare: float("フレア量"),
                    gravity: float("重力加速度[m/s2]"),
                    scale: float("空間スケールファクタ"),
                    guns: std::mem::take(&mut kept.guns),
                };
            }
            "SetShootingParam" => {
                let float = |name: &str| own.float(name);
                let line = own.number("射線番号");
                if !(0..24).contains(&line) {
                    return Ok(());
                }
                self.serial += 1;
                let gun = Gun {
                    run: self.serial,
                    from: own.object("始点座標系ウインドウ"),
                    to: own.object("対象座標系ウインドウ"),
                    rooms: [own.number("始点座標系フラグ"), own.number("終点座標系フラグ")],
                    start: ["始点X[Ap]", "始点Y[Ap]", "始点Z[Ap]"].map(float),
                    aim: ["対象X[Pa|Ap]", "対象Y[Pa|Ap]", "対象Z[Pa|Ap]"].map(float),
                    aimed: own.number("射撃基本制御値") == 2,
                    shakes: float("弾道ランダム揺動速度[m/s]"),
                    speed: float("弾速[m/s]"),
                    shots: own.number("射数"),
                    rate: float("連射速度[p/s]"),
                    rest: own.number("射撃サイクル休止時間[ms]"),
                    bursts: own.number("射撃反復数"),
                };
                self.state.guns.entry(to.to_owned()).or_default().guns.insert(line, gun);
            }
            "SetBaseAltitude" | "SetBaseCompassPoint" => {
                // The original changes neither slowly.
                if own.number("時間") > 0 {
                    self.lacks(&format!("{name} over a time"));
                }
                let course = &mut self.next().course;
                if name == "SetBaseAltitude" {
                    course[3] = own.float("高度");
                } else {
                    for (to, name) in course.iter_mut().zip(["ロール角", "ピッチ角", "バンク角"]) {
                        *to = own.float(name);
                    }
                }
            }
            "SetExclusiveCamera" => {
                let on = own.number("排他指定") & 0xFF != 0;
                if on {
                    self.state.apart.insert(to.to_owned());
                } else {
                    self.state.apart.remove(to);
                }
                if let Some(body) = self.body(to) {
                    body.apart = on;
                }
            }
            "SetRmtInfoForQueue" => {
                let place = ["X[mm]", "Y[mm]", "W[mm]", "H[mm]"].map(|name| own.float(name));
                self.hud(to).place = Some(place);
            }
            "TWF_SetGaugeSpeed" => {
                let (kind, n, time) = (own.number("スタイル"), own.float("速度[km/h]"), own.number("変化時間"));
                let hud = self.hud(to);
                let level = |old: Level| Level { from: old.at(now), to: n, since: now, time: time.max(0) as u64 };
                match kind {
                    0 => hud.speed = level(hud.speed),
                    2 => hud.height = level(hud.height),
                    4 => hud.metric = n >= 1.0,
                    _ => self.lacks(&format!("TWF_SetGaugeSpeed {kind}")),
                }
            }
            "TWF_SetArm" => {
                let (n, most) = (own.number("兵装番号"), own.number("最大装弾数"));
                let [icon, empty, other] = ["アイコン", "空アイコン", "その他アイコン"].map(|name| own.object(name));
                let words = own.text("兵装名");
                let hud = self.hud(to);
                match n {
                    0..=3 => hud.arms[n as usize] = Arm { name: words, most, count: Level::fixed(most as f32), icon, empty },
                    256 | 257 => hud.others[n as usize - 256] = other.or(icon),
                    _ => self.lacks(&format!("weapon {n}")),
                }
            }
            "TWF_SelectArm" => {
                let (n, time) = (own.number("兵装番号"), own.number("選択時間"));
                self.hud(to).choose(usize::try_from(n).unwrap_or(usize::MAX), time, now);
            }
            "TWF_ChangeArmCount" => {
                let (n, style, left, time) = (own.number("兵装番号"), own.number("スタイル"), own.number("残弾"), own.number("選択時間"));
                if time < 0 {
                    self.lacks("weapons that fire until they are empty");
                }
                let hud = self.hud(to);
                let n = if n == -1 { hud.chosen } else { n as usize };
                hud.load(n, (style & 4 == 0).then_some(left), style & 2 != 0, time, now);
            }
            "SetAgesObjectMotionable" => {
                let (time, delay) = (own.number("総処理時間基").max(0) as u64, own.number("プリウエイト").max(0) as u64);
                let (at, turn, zoom) = (own.point(), own.turn(1.0), own.float("ズーム率"));
                let travel = |from: Pose, to: Pose| Some(Travel { from, to, since: LATER, delay, time, curve: (1, false) });
                if place {
                    let camera = &mut self.next().camera;
                    let from = camera.travel.as_ref().map_or(camera.pose, |own| own.from);
                    let to = Pose { at, turn, zoom: if zoom > 0.0 { zoom } else { from.zoom } };
                    camera.travel = travel(from, to);
                } else if let Some(body) = self.body(to) {
                    body.travel = travel(body.pose, Pose { at, turn, zoom: body.pose.zoom });
                }
            }
            "AddPostureMomentum" | "AddPostureMomentumEx" | "AddPostureMomentumEx2" => {
                let Some(key) = own.object("姿勢運動メディア") else { return Ok(()) };
                let scale = ["時間スケール", "速度スケール", "角度スケール"].map(|name| match own.float(name) {
                    0.0 => 1.0,
                    n => n,
                });
                let sway = Sway { key, since: LATER, skip: own.number("時間オフセット").max(0) as u64, scale };
                if place {
                    self.next().camera.sways.push(sway);
                } else if let Some(body) = self.body(to) {
                    body.sways.push(sway);
                }
            }
            "SetLuminanceFog" => {
                let (colour, strong, light) = (rgb(own.number("フォグ色")), own.float("フォグ濃度"), own.float("輝度"));
                let next = self.next();
                next.fog = (strong > 0.0).then_some((Level::fixed(strong), colour));
                next.light = (light != 0.0).then_some(Level::fixed(light));
            }
            "SetAirDepth" => {
                let strong = ["近濃度[.8]", "遠濃度[.8]"].map(|name| own.float(name) / 256.0);
                let reach = ["近Z", "遠Z"].map(|name| own.float(name));
                self.next().air = Some((rgb(own.number("色")), strong, reach));
            }
            "ParseScreenTrigger" => self.trigger(own.number("総処理時間基")),
            "ParseImageToComposition" => {
                self.serial += 1;
                let id = self.serial;
                let next = self.state.next.take().unwrap_or_else(|| self.state.shown.clone());
                self.aside.insert(id, next);
                self.put(own.goal("戻りコンポジションハンドル"), Cell::Number(id), true);
            }
            "BecomeCompositionToCurrent" => {
                if let Some(next) = self.aside.remove(&own.number("指定コンポジション識別子")) {
                    self.state.next = Some(next);
                }
                self.trigger(own.number("総処理時間基"));
            }
            _ => self.lacks(name),
        }
        Ok(())
    }
    fn property(&mut self, to: &str, own: &Given) {
        let kind = own.number("タイプ");
        let float = |name: &str| own.float(name);
        let index = own.number("値1");
        match kind {
            15 | 16 => {
                let n = own.cell("値1");
                let n = if let Cell::Float(n) = n { *n } else { n.number() as f32 / 256.0 };
                if let Some(body) = self.body(to) {
                    body.opacity = Level::fixed(n.clamp(0.0, 1.0));
                }
            }
            17 | 18 => {
                let (colour, amount) = (rgb(own.number("値1")), float("値2"));
                if to == self.place {
                    self.next().fog = (amount > 0.0).then_some((Level::fixed(amount), colour));
                } else if let Some(body) = self.body(to) {
                    body.shade = Tint { colour, amount };
                }
            }
            592..=595 => {
                let point = [float("値1"), float("値2"), float("値3")];
                if let Some(body) = self.body(to) {
                    body.corners.get_or_insert([[0.0; 3]; 4])[(kind - 592) as usize] = point;
                }
            }
            607 => {
                let colours = ["値1", "値2", "値3", "値4"].map(|name| own.number(name).to_le_bytes()).map(|[b, g, r, a]| [r, g, b, a]);
                if let Some(body) = self.body(to) {
                    body.colours = Some(colours);
                }
            }
            1025 if to == self.place => self.pace = ["値1", "値2"].map(|name| own.number(name).max(0) as u64),
            2084 => {
                let from = own.object("値2").filter(|key| key != to);
                if let Some(body) = self.body(to) {
                    body.emitters.entry(index).or_default().from = from;
                }
            }
            // It runs from now on.
            2100 => {
                self.serial += 1;
                let (run, mode) = (self.serial, own.number("値3"));
                if let Some(body) = self.body(to) {
                    let own = body.emitters.entry(index).or_default();
                    (own.run, own.mode) = (Some(run), mode);
                }
            }
            2050..=2115 => {
                let names = ["値2", "値3", "値4"];
                let (numbers, floats) = (names.map(|name| own.number(name)), names.map(float));
                let known = self.body(to).is_none_or(|body| body.emitters.entry(index).or_default().set(kind, numbers, floats));
                if !known {
                    self.lacks(&format!("particle property {kind} with {numbers:?}"));
                }
            }
            1040..=1042 => {
                let place = to == self.place;
                let old = if place { self.next().glow } else { self.body(to).and_then(|own| own.glow) }.unwrap_or_default();
                let numbers = ["値1", "値2", "値3"].map(|name| own.number(name) as f32 / 255.0);
                let floats = ["値1", "値2", "値3"].map(float);
                let glow = Some(match kind {
                    1040 => Glow { over: numbers, ..old },
                    1041 => Glow { strength: floats, ..old },
                    _ => Glow { stays: floats[1].clamp(0.0, 1.0), ..old },
                });
                if place {
                    self.next().glow = glow;
                } else if let Some(body) = self.body(to) {
                    body.glow = glow;
                }
            }
            4097 if class(to) == "CImageArrayPropertyBox" => {
                if own.number("マイムスタイル") != 0 {
                    self.lacks("colours of an instrument over a time");
                }
                let (colour, amount) = (rgb(own.number("値2")), float("値3"));
                let item = self.hud(to).items.entry(index).or_default();
                (item.colour, item.amount) = (colour, amount);
            }
            other => self.lacks(&format!("property ex4/{other} of {}", class(to))),
        }
    }

    // What lasts.

    pub fn keep(&self) -> State {
        let playing = |key: &String| self.sounds.playing(key);
        let mut state = State { now: self.now, ..self.state.clone() };
        state.sounds.retain(|(key, ..)| playing(key) && self.sounds.endless(key));
        state
    }
    pub fn restore(&mut self, mut state: State) {
        // Times go on from now.
        let by = self.now.wrapping_sub(state.now);
        state.shown.shift(by);
        for own in state.calls.iter_mut().map(|call| &mut call.then).chain([&mut state.wait]) {
            if let Some(Wait::Time { until: Some(until), .. } | Wait::Film { until: Some(until) } | Wait::Controls { until, .. }) = own {
                *until = until.wrapping_add(by);
            }
        }
        state.talk.since = state.talk.since.min(state.now).wrapping_add(by);
        state.talk.done = state.talk.done.map(|_| self.now);
        state.timers.values_mut().for_each(|own| *own = own.wrapping_add(by));
        self.sounds.stop_all();
        for (key, file, music, looped, level) in &state.sounds {
            let media = Media { music: *music, looped: *looped, file: None, track: None };
            self.sounds.play(key, &media, Some(file.clone()), [*level, *level, 0], self.now);
        }
        // What was reached and seen stays reached and seen.
        for (table, own) in &self.state.values.tables {
            let kept = state.values.tables.entry(table.clone()).or_default();
            own.iter().for_each(|(name, value)| drop(kept.insert(name.clone(), value.clone())));
        }
        (self.change, self.coming, self.left) = (None, None, None);
        (self.rule, self.fade, self.scale) = (None, None, None);
        self.aside.clear();
        (self.back, self.skips, self.auto, self.moved) = (None, false, false, true);
        state.callbacks = std::mem::take(&mut self.state.callbacks);
        self.state = state;
    }
}
