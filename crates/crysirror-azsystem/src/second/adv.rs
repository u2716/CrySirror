// SPDX-License-Identifier: MPL-2.0
//! The story: runs an ASB script over a stage of pictures, a window with
//! text, choices and sounds. Its state is the block that is saved.
use super::{
    block::{self, TEXT_SIZE, at, audio, layer, named, opt},
    film::Strip,
    flip::Turn,
    object::{Button, Object},
    scene::{FAR, Filter, Look, Node},
    script::{Memory, Record, Script, Value, evaluate},
    sound::{MUSIC, SOUND, SYSTEM, Tune, VOICE, VSOUND},
    text::{self, Area, Mark, swapped},
    world::{Order, Request, Then, World, task},
};
use crate::{
    files::{Answer, Halt},
    text::Edge,
};
use anyhow::{Context, Result, anyhow, bail};
use crysirror_core::service::buttons as b;
use serde_json::{Value as Json, json};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Run,
    /// Letters appear one by one.
    Text,
    Select,
    /// Waits for the reader.
    Key,
    /// The reader took the window away.
    Hidden,
    Wait,
    /// Waits for pictures that move.
    Moves,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Normal,
    Auto,
    Skip,
}

/// What buttons and keys ask of the story.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Advance,
    Hide,
    Select(i32),
    Exit,
    Setting,
    QuickSave,
    QuickLoad,
    Save,
    Load,
    Log,
    Auto,
    Skip,
    Voice,
}

/// How buttons of choices with words look.
#[derive(Clone)]
pub(crate) struct Style {
    pub image: String,
    pub size: i32,
    pub edge: Edge,
    /// Usual, under the pointer, taken before, not to be taken.
    pub colours: [i32; 4],
}

/// The kinds of pictures on the stage.
const BACK: u8 = 0;
const PERSON: u8 = 1;
const KINDS: [(usize, usize, i32); 3] = [(at::BACKS, 4, 917_504), (at::PEOPLE, 16, 786_432), (at::FRONTS, 16, 655_360)];
const FACE: i32 = 327_680;
const WINDOW: i32 = 458_752;
const PANEL: i32 = 720_896;
const FILM: i32 = 851_968;
const ICON: i32 = 393_216;
const TEXT: i32 = 262_144;

/// A picture on its way.
struct Move {
    node: u32,
    /// The picture that a new one covers.
    under: Option<u32>,
    begin: Option<u64>,
    delay: i32,
    time: i32,
    curve: i32,
    from: Pose,
    to: Pose,
}
#[derive(Clone, Copy)]
struct Pose {
    at: [f32; 2],
    z: f32,
    alpha: f32,
    rotate: f32,
    scale: f32,
}

/// Cells of one picture, one under the other.
#[derive(Clone)]
struct Panel {
    node: u32,
    look: Look,
    cell: i32,
    /// Returns to the first cell after the last; else it goes away.
    looping: bool,
    /// Runs back from the last cell.
    swings: bool,
    pace: u64,
    begin: Option<u64>,
}
impl Panel {
    fn count(&self) -> i32 {
        (self.look.size[1] / self.cell.max(1)).max(1)
    }
    /// The cell to show, or nothing once it is over.
    fn frame(&self, now: u64) -> Option<i32> {
        let Some(begin) = self.begin else { return Some(0) };
        let (count, step) = (self.count(), (now.saturating_sub(begin) / self.pace.max(1)) as i32);
        if self.swings {
            let round = (2 * count - 2).max(1);
            let step = step % round;
            return Some(if step < count { step } else { round - step });
        }
        if self.looping { Some(step % count) } else { (step < count).then_some(step) }
    }
    fn cut(&self, frame: i32) -> Look {
        self.look.cut([0, frame * self.cell], [self.look.size[0], self.cell])
    }
}

/// A film among the pictures: one file of frames, or one the host plays.
struct Clip {
    node: u32,
    name: String,
    looping: bool,
    strip: Option<Strip>,
    begin: Option<u64>,
    frame: usize,
    /// The host has been asked for it.
    pub asked: bool,
}

/// Host films that are to begin or end.
pub(crate) enum Reel {
    Open { slot: u32, name: String, looping: bool },
    Close { slot: u32 },
}

enum Wait {
    Until(u64),
    Sound(usize),
}

pub(crate) struct Adv {
    pub vm: u32,
    pub scene: bool,
    pub loaded: bool,
    pub icon: (String, [i32; 7]),
    pub choice: Style,
    pub mode: Mode,
    pub state: State,
    script: Option<Arc<Script>>,
    step: usize,
    /// An instruction whose values are known but which is not done.
    begun: Option<(Record, Vec<Value>)>,
    nodes: [Vec<u32>; 3],
    dirty: [u32; 3],
    face: u32,
    window: u32,
    names: [u32; 2],
    letters: u32,
    window_dirty: bool,
    window_shown: bool,
    marks: Vec<Mark>,
    shown: usize,
    /// When the next letter comes.
    next: u64,
    was_read: bool,
    moves: Vec<Move>,
    panels: Vec<Option<Panel>>,
    clips: Vec<Option<Clip>>,
    pub reels: Vec<Reel>,
    keys: Option<Panel>,
    keys_wanted: bool,
    wait: Option<Wait>,
    /// Input counts for nothing while it waits.
    blocked: bool,
    skip_at: u64,
    auto_at: u64,
    /// Someone's voice is what the automatic reading waits for.
    speaking: bool,
    queued: bool,
    pub mute: [bool; 32],
    /// Where a choice goes and what it sets.
    pick: (u32, i32),
    /// A script took at least one of the choices.
    pub taken: bool,
    attached: Vec<((u8, usize), String)>,
    ctrl: bool,
}

fn record(kind: u8, slot: usize) -> usize {
    let (from, count, _) = KINDS[usize::from(kind)];
    from + slot.min(count - 1) * layer::SIZE
}
fn sound(channel: usize) -> usize {
    at::MUSIC + channel * at::SOUND_SIZE
}
fn frame(w: &World) -> usize {
    at::FRAMES + at::FRAME_SIZE * (w.story.int(at::DEPTH) - 1).clamp(0, 15) as usize
}

/// The values of an instruction. What is missing is nothing, as natively.
struct Values<'a>(&'a [Value]);
impl Values<'_> {
    fn on(&self, n: usize) -> bool {
        self.0.get(n).is_some_and(Value::truth)
    }
    fn int(&self, n: usize) -> i32 {
        self.0.get(n).map_or(0, Value::int)
    }
    fn text(&self, n: usize) -> String {
        self.0.get(n).map_or(String::new(), Value::text)
    }
    /// The slots a number names; -1 is all of them.
    fn slots(&self, count: usize) -> Range<usize> {
        match self.int(0) {
            -1 => 0..count,
            n => usize::try_from(n).ok().filter(|n| *n < count).map_or(0..0, |n| n..n + 1),
        }
    }
}

impl World {
    /// Puts an empty stage up for a story task.
    pub fn open_story(&mut self, vm: u32, scene: bool, loaded: bool) {
        let mut many = |count: usize| (0..count).map(|_| self.node(vm, Look::default())).collect::<Vec<_>>();
        let nodes = [many(4), many(16), many(16)];
        let [face, window, back, name, letters] = std::array::from_fn(|_| self.node(vm, Look::default()));
        self.adv = Some(Adv {
            vm,
            scene,
            loaded,
            icon: Default::default(),
            choice: Style { image: String::new(), size: 24, edge: Edge::Plain, colours: [0xff_ffff; 4] },
            mode: Mode::Normal,
            state: State::Run,
            script: None,
            step: 0,
            begun: None,
            nodes,
            dirty: [0; 3],
            face,
            window,
            names: [back, name],
            letters,
            window_dirty: false,
            window_shown: false,
            marks: vec![],
            shown: 0,
            next: 0,
            was_read: false,
            moves: vec![],
            panels: vec![None; 16],
            clips: (0..4).map(|_| None).collect(),
            reels: vec![],
            keys: None,
            keys_wanted: true,
            wait: None,
            blocked: false,
            skip_at: 0,
            auto_at: 0,
            speaking: false,
            queued: false,
            mute: [false; 32],
            pick: (0, 0),
            taken: false,
            attached: vec![],
            ctrl: false,
        });
        let ground = self.put(vm, Look::solid(self.size, [0; 3]), [0; 2], FAR);
        debug_assert!(ground > letters);
    }
    fn with_story<T>(&mut self, run: impl FnOnce(&mut Adv, &mut Self) -> Answer<T>) -> Answer<Option<T>> {
        let Some(mut adv) = self.adv.take() else { return Ok(None) };
        let done = run(&mut adv, self);
        self.adv = Some(adv);
        done.map(Some)
    }
    pub fn command(&mut self, command: Command) -> Answer {
        self.with_story(|adv, w| adv.obey(w, command)).map(drop)
    }
    /// The task's script has run; the story itself begins.
    pub fn begin_story(&mut self) -> Answer {
        self.with_story(Adv::begin).map(drop)
    }
    pub fn tick_story(&mut self) -> Answer {
        self.with_story(Adv::tick).map(drop)
    }
    pub fn story_keys(&mut self) -> Answer {
        self.with_story(Adv::listen).map(drop)
    }
    pub fn suspend_story(&mut self) -> Answer {
        self.with_story(|adv, w| {
            adv.finish_text(w);
            Ok(())
        })
        .map(drop)
    }
    pub fn resume_story(&mut self) -> Answer {
        self.with_story(|adv, w| {
            adv.window_dirty = true;
            adv.apply_window(w)?;
            adv.menu(w);
            Ok(())
        })
        .map(drop)
    }
    pub fn story_chosen(&mut self) {
        if let Some(adv) = &mut self.adv {
            if adv.taken {
                adv.state = State::Select;
                let (vm, args) = (adv.vm, vec![json!(false)]);
                self.call(vm, "OnSelectButtonRelease", args);
            } else {
                clear_choices(self);
            }
        }
    }
    pub fn story_speak(&mut self) -> Answer {
        self.with_story(|adv, w| {
            adv.speak(w);
            Ok(())
        })
        .map(drop)
    }
    /// The picture an attached script moves, and where it belongs.
    pub fn detached(&mut self, (kind, slot): (u8, usize), stays: bool) {
        let from = record(kind, slot);
        self.story.clear(from + layer::OBJECT, 32);
        let Some(adv) = &mut self.adv else { return };
        adv.attached.retain(|(own, _)| *own != (kind, slot));
        let id = adv.nodes[usize::from(kind)][slot];
        if let Some(node) = self.stage.nodes.get_mut(&id) {
            if stays || std::mem::take(&mut node.stays) {
                let [x, y] = place_back(kind, node, self.size);
                self.story.set_ints(from + layer::X, &[x, y]);
            } else {
                node.at = place(kind, [self.story.int(from + layer::X), self.story.int(from + layer::Y)], node.look.size, self.size);
            }
        }
    }
    pub fn story_place(&self) -> String {
        let Some(adv) = &self.adv else { return String::new() };
        let name = self.story.text(frame(self) + 9, 32);
        let line = adv.script.as_ref().and_then(|script| script.record(adv.step).ok()).map_or(0, |record| record.line);
        format!("{name} line {line}")
    }
    /// The picture of a film the host plays for the story.
    pub fn show_reel(&mut self, slot: u32, asset: &str, size: [i32; 2]) {
        let Some(Some(clip)) = self.adv.as_ref().map(|adv| adv.clips[slot as usize].as_ref()) else { return };
        if let Some(node) = self.stage.nodes.get_mut(&clip.node) {
            let mut look = Look::solid(size, [0; 3]);
            look.art[0].paint = json!({"kind": "image", "asset": asset});
            node.look = look;
        }
    }
    pub fn reel_ended(&mut self, slot: u32) {
        let clip = self.adv.as_mut().and_then(|adv| adv.clips.get_mut(slot as usize)?.take());
        if let Some(clip) = clip {
            self.stage.nodes.remove(&clip.node);
        }
    }
}

/// Where the corner of a picture is that a script places: people stand on
/// the bottom of the screen, with their middle on the given column.
fn place(kind: u8, [x, y]: [i32; 2], [w, h]: [i32; 2], screen: [i32; 2]) -> [i32; 2] {
    if kind == PERSON { [x - w / 2, screen[1] - h - y] } else { [x, y] }
}
fn place_back(kind: u8, node: &Node, screen: [i32; 2]) -> [i32; 2] {
    let ([x, y], [w, h]) = (node.at, node.look.size);
    if kind == PERSON { [x + w / 2, screen[1] - h - y] } else { [x, y] }
}

fn clear_choices(w: &mut World) {
    w.story.clear(at::CHOICES, 32 * at::CHOICE_SIZE);
}

/// The filter over all pictures wins over a picture's own.
fn filter(w: &World, from: usize) -> Option<Json> {
    let whole: [i32; 5] = w.story.ints(at::FILTER);
    let own = if whole[0] != 0 { whole } else { w.story.ints(from + layer::FILTER) };
    Filter::of_record(own).map(Filter::json)
}

impl Adv {
    // The script.

    fn enter(&mut self, w: &mut World, name: &str) -> Answer {
        let file = named(name, "asb");
        let bytes = w.files.bytes(&file)?.with_context(|| format!("no script {file}"))?;
        let script = Script::open(&bytes).with_context(|| file.clone())?;
        self.script = Some(Arc::new(script));
        Ok(())
    }
    /// Begins another script, one level further in or in place of this one.
    fn start(&mut self, w: &mut World, name: &str, label: &str, deeper: bool) -> Answer {
        self.enter(w, name)?;
        let depth = w.story.int(at::DEPTH);
        if deeper && depth >= 16 {
            return Err(anyhow!("scripts call each other too deeply").into());
        }
        let depth = if deeper { depth + 1 } else { depth.max(1) };
        w.story.set_int(at::DEPTH, depth);
        let frame = frame(w);
        w.story.clear(frame, at::FRAME_SIZE);
        w.story.set_text(frame + 9, 32, &named(name, "asb"));
        self.step = 0;
        if !label.is_empty() {
            let script = self.script.as_ref().context("no script")?;
            match script.label(label) {
                Some(step) => {
                    self.step = step;
                    let number = script.record(step)?.jump as i32;
                    w.story.set_int(frame + 4, number);
                }
                None => log::warn!("AZ System: no label {label} in {name}"),
            }
        }
        Ok(())
    }
    fn begin(&mut self, w: &mut World) -> Answer {
        let name = w.story.text(frame(w) + 9, 32);
        if self.loaded {
            self.enter(w, &name)?;
            self.step = w.story.int(frame(w)).max(0) as usize;
            self.restore(w)?;
        } else {
            let label = w.story.text(at::NEXT_LABEL, TEXT_SIZE);
            self.start(w, &name, &label, false)?;
            w.story.clear(at::NEXT_LABEL, TEXT_SIZE);
        }
        self.state = State::Run;
        self.was_read = w.seen(&name, w.story.int(frame(w) + 4));
        self.menu(w);
        w.orders.push_back(Order::Flip(Turn { kind: 1, time: 500, ..Turn::default() }));
        Ok(())
    }
    /// Puts back what a save says is there.
    fn restore(&mut self, w: &mut World) -> Answer {
        self.dirty = [0xf, 0xffff, 0xffff];
        self.window_dirty = true;
        self.apply(w)?;
        self.apply_window(w)?;
        w.sounds.stop_all();
        self.clear_text(w);
        for (kind, (_, count, _)) in KINDS.into_iter().enumerate() {
            for slot in 0..count {
                let name = w.story.text(record(kind as u8, slot) + layer::OBJECT, 32);
                if !name.is_empty() {
                    self.attach(w, (kind as u8, slot), &name);
                }
            }
        }
        for channel in MUSIC..SYSTEM {
            let from = sound(channel);
            if w.story.byte(from + audio::NAME) == 0 {
            } else if w.story.on(from + audio::LOOP) {
                self.sound(w, channel, 0, true);
            } else if channel >= VOICE {
                self.queued = true;
            }
        }
        for slot in 0..16 {
            self.set_panel(w, slot)?;
            if w.story.on(at::PANELS + slot * at::PANEL_SIZE) {
                self.play_panel(w, slot);
            }
        }
        Ok(())
    }

    fn tick(&mut self, w: &mut World) -> Answer {
        self.run_moves(w);
        self.run_panels(w)?;
        if self.speaking && !w.sounds.any(VOICE..SYSTEM) && !self.queued {
            self.speaking = false;
            self.auto_at = w.now + 100;
        }
        if w.sounds.lowered && !w.sounds.any(VOICE..SYSTEM) && !self.speaking {
            w.sounds.lower(&w.options, false);
        }
        let mut count = 0;
        while w.orders.is_empty() && w.requests.is_empty() && !w.turning() && w.sounds.hold <= w.now {
            let before = self.state;
            match self.state {
                State::Run => self.instruction(w)?,
                State::Text => self.text_tick(w),
                State::Key => {
                    let ready = match self.mode {
                        Mode::Skip => self.skip_at <= w.now,
                        Mode::Auto => self.auto_ready(w.now),
                        Mode::Normal => {
                            !w.story.on(at::MOUSE) && !w.story.on(at::KEYS) && self.auto_ready(w.now)
                        }
                    };
                    if ready {
                        self.state = State::Run;
                    }
                }
                State::Wait => {
                    let done = match self.wait {
                        Some(Wait::Until(time)) => time <= w.now,
                        Some(Wait::Sound(channel)) => !w.sounds.playing(channel),
                        None => true,
                    };
                    if done || self.mode == Mode::Skip {
                        (self.wait, self.blocked, self.state) = (None, false, State::Run);
                    }
                }
                State::Moves if self.moves.iter().all(|one| one.begin.is_none()) => self.state = State::Run,
                State::Moves | State::Select | State::Hidden => {}
            }
            count += 1;
            if self.state != State::Run && self.state == before {
                break;
            }
            if count > 100_000 {
                return Err(anyhow!("a script runs without end").into());
            }
        }
        let waits = self.state == State::Key && self.keys_wanted && self.window_shown;
        self.show_keys(w, waits)
    }
    fn auto_ready(&self, now: u64) -> bool {
        !self.speaking && self.auto_at <= now
    }
    fn wait_keys(&mut self, w: &World) {
        self.state = State::Key;
        let open = w.story.on(at::MOUSE) || w.story.on(at::KEYS);
        if self.mode == Mode::Skip {
            self.skip_at = w.now + w.options.int(opt::SPEED_SKIP).max(0) as u64;
        } else if (self.mode == Mode::Auto || !open) && self.auto_ready(w.now) {
            self.auto_at = w.now + w.options.int(opt::SPEED_AUTO).max(0) as u64;
        }
    }

    fn instruction(&mut self, w: &mut World) -> Answer {
        let script = self.script.clone().context("the story has no script")?;
        if self.begun.is_none() {
            let record = script.record(self.step)?;
            let mut functions = Functions {
                scene: self.scene,
                now: w.now,
                files: &mut w.files,
                scripts: &w.scripts,
                pictures: &w.pictures,
            };
            let mut memory = Memory { story: &mut w.story, options: &mut w.options };
            let values = evaluate(&script, record, &mut memory, &mut |memory, code, given| {
                functions.answer(memory, code, given)
            });
            let values = values.with_context(|| format!("instruction {} on line {}", record.code, record.line))?;
            // The program passes over an instruction with values left over.
            let Some(values) = values else {
                log::debug!("AZ System: line {} has a wrong number of values", record.line);
                self.step = (self.step + 1).min(script.len() - 1);
                return Ok(());
            };
            self.begun = Some((record, values));
        }
        let Some((record, values)) = self.begun.take() else { return Ok(()) };
        // Natively the script stands on the next record while one is done.
        let own = self.step;
        self.step = (own + 1).min(script.len() - 1);
        match self.act(w, &script, record, &Values(&values)) {
            Err(Halt::Wait) => {
                self.step = own;
                self.begun = Some((record, values));
                Err(Halt::Wait)
            }
            Err(Halt::Fail(error)) => {
                Err(error.context(format!("instruction {} on line {}", record.code, record.line)).into())
            }
            Ok(()) => Ok(()),
        }
    }
    fn jump(&mut self, script: &Script, record: Record) -> bool {
        if record.jump >= 12 {
            self.step = script.at_offset(record.jump);
        }
        record.jump != 0
    }
    /// What the state of reading does to skipping: 1 at a label, 2 and 3
    /// where the way divides.
    fn passed(&mut self, w: &mut World, number: i32) {
        let ends = match number {
            1 => self.mode == Mode::Skip && !self.was_read && !w.options.on(opt::SKIP_UNREAD),
            2 => self.mode == Mode::Skip && !w.options.on(opt::KEEP_SKIP),
            _ => self.mode == Mode::Auto && !w.options.on(opt::KEEP_AUTO),
        };
        if ends {
            self.set_mode(w, Mode::Normal);
        }
    }
    fn menu(&mut self, w: &mut World) {
        w.story.set(at::SKIP, self.was_read || w.options.on(opt::SKIP_UNREAD));
        let flags = [at::QUICK_SAVE, at::QUICK_LOAD, at::SAVE, at::LOAD, at::SKIP, at::LOG, at::AUTO];
        w.call(self.vm, "OnUpdateMenu", flags.iter().map(|flag| json!(w.story.on(*flag))).collect());
    }
    fn leave(&mut self, w: &mut World) {
        w.sounds.stop(SYSTEM, 0, true);
        w.sounds.stop_range(SOUND..SYSTEM, 0, true);
        w.sounds.stop_range(MUSIC..SOUND, 500, true);
        self.state = State::Select;
        w.call(self.vm, "OnAdvTaskQuit", vec![]);
    }
    fn end_script(&mut self, w: &mut World) -> Answer {
        let frame_now = frame(w);
        let name = w.story.text(frame_now + 9, 32);
        let next = w.story.text(at::NEXT, 32);
        if !next.is_empty() {
            let label = w.story.text(at::NEXT_LABEL, TEXT_SIZE);
            self.start(w, &next, &label, false)?;
            w.story.clear(at::NEXT, 32 + TEXT_SIZE);
        } else {
            let depth = w.story.int(at::DEPTH) - 1;
            if depth > 0 {
                let caller = w.story.text(at::FRAMES + at::FRAME_SIZE * (depth as usize - 1) + 9, 32);
                self.enter(w, &caller)?;
                w.story.set_int(at::DEPTH, depth);
                self.step = w.story.int(frame(w)).max(0) as usize;
            } else {
                self.leave(w);
            }
        }
        // Everything could be done, so the script counts as read.
        let label = w.story.int(frame_now + 4);
        w.see(&name, label, true);
        w.see(&name, 0, true);
        self.menu(w);
        Ok(())
    }
    fn act(&mut self, w: &mut World, script: &Script, record: Record, v: &Values) -> Answer {
        let frame_now = frame(w);
        w.story.set_int(frame_now, self.step as i32);
        let name = w.story.text(frame_now + 9, 32);
        let vm = self.vm;
        match record.code {
            0 => self.end_script(w)?,
            // The first is a remark; the other only works out its values.
            1 | 14 => {}
            2 => {
                let last = w.story.int(frame_now + 4);
                if last > 0 {
                    w.see(&name, last, true);
                }
                w.story.set_int(frame_now + 4, record.jump as i32);
                self.was_read = w.seen(&name, record.jump as i32);
                self.passed(w, 1);
                self.menu(w);
            }
            3 => w.kept = w.story.clone(),
            4 | 6 => {
                if !v.on(0) {
                    self.jump(script, record);
                }
            }
            5 => {
                self.jump(script, record);
            }
            7 => {
                if !self.jump(script, record) {
                    self.passed(w, 3);
                    self.passed(w, 2);
                }
            }
            8 => {
                w.story.set_int(at::VARIABLES, v.int(0));
                self.end_script(w)?;
            }
            9 => {
                w.see(&name, w.story.int(frame_now + 4), true);
                w.see(&name, 0, true);
                self.leave(w);
            }
            10 => {
                self.start(w, &v.text(0), &v.text(1), true)?;
                self.was_read = w.seen(&v.text(0), w.story.int(frame(w) + 4));
                self.passed(w, 1);
                self.menu(w);
            }
            11 => {
                if !self.jump(script, record) {
                    let label = v.text(0);
                    match script.label(&label) {
                        Some(step) => self.step = step,
                        None => log::warn!("AZ System: no label {label} in {name}"),
                    }
                }
            }
            12 => {
                w.story.set_text(at::NEXT, 32, &named(&v.text(0), "asb"));
                w.story.set_text(at::NEXT_LABEL, TEXT_SIZE, &v.text(1));
            }
            13 if self.mode != Mode::Skip => {
                self.blocked = v.on(1);
                self.wait = Some(Wait::Until(w.now + v.int(0).max(0) as u64));
                self.state = State::Wait;
            }
            13 => {}
            15..=17 => {
                let n = usize::try_from(v.int(0)).ok().filter(|n| *n < 100).unwrap_or(0);
                let (block, places) = if v.on(2) {
                    (&mut w.options, [opt::FLAGS, opt::VARIABLES, opt::TEXTS])
                } else {
                    (&mut w.story, [at::FLAGS, at::VARIABLES, at::TEXTS])
                };
                match record.code {
                    15 => block.set(places[0] + n, v.on(1)),
                    16 => block.set_int(places[1] + 4 * n, v.int(1)),
                    _ => block.set_text(places[2] + TEXT_SIZE * n, TEXT_SIZE, &v.text(1)),
                }
            }
            18 => w.see_picture(&v.text(0), true),
            19 => w.see(&v.text(0), 0, true),
            20 => w.options.set(opt::ENDINGS + (v.int(0) as usize & 31), true),
            21 => {
                w.story.set_text(at::CAPTION, TEXT_SIZE, &v.text(0));
                self.menu(w);
            }
            22 => (0..2).for_each(|n| w.story.set(at::MOUSE + n, v.on(n))),
            23 => {
                for (n, flag) in [at::SAVE, at::LOAD, at::SKIP, at::LOG, at::AUTO].into_iter().enumerate() {
                    w.story.set(flag, v.on(n));
                }
                w.story.set(at::QUICK_SAVE, v.on(0));
                w.story.set(at::QUICK_LOAD, v.on(1));
                self.menu(w);
            }
            24 => w.story.set(at::LOGGED, v.on(0)),
            25 if self.mode != Mode::Skip => {
                self.keys_wanted = v.on(0);
                self.wait_keys(w);
            }
            // While skipping the text still stands for a moment.
            25 if w.options.int(opt::SPEED_SKIP) > 0 => {
                self.keys_wanted = false;
                self.wait_keys(w);
            }
            25 => {}
            26 => self.offer(w, record.jump, v.int(0))?,
            27 => w.story.set_ints(at::SELECT, &[v.int(0), v.int(1), v.int(2)]),
            28 | 29 => {
                let n = v.int(0) as usize & 31;
                let from = at::CHOICES + n * at::CHOICE_SIZE;
                w.story.clear(from, at::CHOICE_SIZE);
                if record.code == 28 {
                    w.story.set_text(from + 41, TEXT_SIZE, &v.text(1));
                    w.story.set(from + 8, v.on(2));
                } else {
                    w.story.set_text(from + 9, 32, &v.text(1));
                    w.story.set_ints(from, &[v.int(2), v.int(3)]);
                    w.story.set_text(from + 41, TEXT_SIZE, &v.text(4));
                    w.story.set(from + 8, v.on(5));
                }
            }
            30 => {
                self.clear_text(w);
                self.forget_sounds(w);
                w.story.clear(at::MESSAGE, TEXT_SIZE);
                if w.story.on(at::LOGGED) {
                    w.log.close();
                }
            }
            31 => self.say(w, &v.text(0), &v.text(1))?,
            32 => w.story.set_int(at::TEXT_SPEED, v.int(0).max(-1)),
            33 => {
                let values: [i32; 4] = std::array::from_fn(|n| v.int(n));
                if values.iter().any(|n| *n <= -1) {
                    const NAMES: [&str; 8] = [
                        "DefaultTextWindowX", "DefaultTextWindowY", "DefaultTextWindowWidth",
                        "DefaultTextWindowHeight", "DefaultTextWindowFaceX", "DefaultTextWindowFaceY",
                        "DefaultTextWindowFaceWidth", "DefaultTextWindowFaceHeight",
                    ];
                    NAMES.into_iter().enumerate().for_each(|(n, name)| self.ask(w, name, at::TEXT + 4 * n));
                } else {
                    w.story.set_ints(at::TEXT, &values);
                    w.story.set_ints(at::TEXT_FACE, &values);
                }
            }
            34 => {
                if v.int(0) <= -1 || v.int(1) <= -1 {
                    self.ask(w, "DefaultTextSizeFont", at::TEXT_SIZE);
                    self.ask(w, "DefaultTextSizePitch", at::TEXT_PITCH);
                } else {
                    w.story.set_ints(at::TEXT_SIZE, &[v.int(0), v.int(1)]);
                }
            }
            35 => {
                let defaults = ["DefaultTextColorText", "DefaultTextColorShadow"];
                for (n, name) in defaults.into_iter().enumerate() {
                    let place = at::TEXT_COLOUR + 4 * n;
                    match v.int(n) {
                        -1 => self.ask(w, name, place),
                        colour => w.story.set_int(place, swapped(colour)),
                    }
                }
            }
            36 => self.note(w, v),
            37 => {
                self.apply(w)?;
                self.apply_window(w)?;
                let values = [v.int(2), v.int(3)];
                let turn = Turn { kind: v.int(0), time: v.int(1), values, map: v.text(4) };
                w.orders.push_back(Order::Flip(turn));
            }
            38 => {
                w.story.set_ints(at::FILTER, &std::array::from_fn::<i32, 5, _>(|n| v.int(n)));
                self.dirty = [0xf, 0xffff, 0xffff];
                self.window_dirty = true;
            }
            39..=74 => self.picture(w, ((record.code - 39) / 12) as u8, (record.code - 39) % 12, v)?,
            75 => {
                block::clear_layer(&mut w.story, at::FACE);
                w.story.set(at::FACE + layer::SHOWN, true);
                w.story.set_text(at::FACE + layer::NAME, 32, &named(&v.text(0), "cpb"));
                let [x, y]: [i32; 2] = w.story.ints(at::WINDOW + 13);
                w.story.set_ints(at::FACE + layer::X, &[x + v.int(1), y + v.int(2)]);
                self.window_dirty = true;
            }
            76 => {
                block::clear_layer(&mut w.story, at::FACE);
                self.window_dirty = true;
            }
            77 => {
                if self.mode == Mode::Skip || !w.options.on(opt::EFFECTS) {
                    self.finish_moves(w, true);
                } else if !self.moves.is_empty() {
                    self.moves.iter_mut().for_each(|one| {
                        one.begin.get_or_insert(w.now + one.delay.max(0) as u64);
                    });
                    self.state = if v.on(0) { State::Run } else { State::Moves };
                }
            }
            78 => self.state = State::Moves,
            79 => self.finish_moves(w, v.on(0)),
            80 | 81 => {
                w.story.set(at::WINDOW, record.code == 80);
                self.window_dirty = true;
            }
            82 => {
                let slot = v.int(0) as usize & 15;
                let from = at::PANELS + slot * at::PANEL_SIZE;
                w.story.clear(from, at::PANEL_SIZE);
                w.story.set(from + 1, v.on(5));
                w.story.set_ints(from + 3, &[v.int(7), v.int(2), v.int(3), v.int(4), v.int(6)]);
                w.story.set_text(from + 23, 32, &named(&v.text(1), "cpb"));
                self.set_panel(w, slot)?;
            }
            83 => {
                let slot = v.int(0) as usize & 15;
                w.story.set(at::PANELS + slot * at::PANEL_SIZE, true);
                self.play_panel(w, slot);
            }
            84 => {
                for slot in v.slots(16) {
                    w.story.clear(at::PANELS + slot * at::PANEL_SIZE, at::PANEL_SIZE);
                    if let Some(panel) = self.panels[slot].take() {
                        w.stage.nodes.remove(&panel.node);
                    }
                }
            }
            85 => self.set_clip(w, v)?,
            86 => {
                let slot = v.int(0) as usize & 3;
                if let Some(clip) = &mut self.clips[slot] {
                    clip.begin = Some(w.now);
                    if clip.strip.is_none() && !clip.asked {
                        clip.asked = true;
                        self.reels.push(Reel::Open { slot: slot as u32, name: clip.name.clone(), looping: clip.looping });
                    }
                    let place: [i32; 3] = w.story.ints(at::FILMS + slot * at::PANEL_SIZE + 7);
                    w.stage.show(clip.node, [place[0], place[1]], FILM + place[2]);
                    w.story.set(at::FILMS + slot * at::PANEL_SIZE, true);
                }
            }
            87 => {
                for slot in v.slots(4) {
                    w.story.clear(at::FILMS + slot * at::PANEL_SIZE, at::PANEL_SIZE);
                    if let Some(clip) = self.clips[slot].take() {
                        w.stage.nodes.remove(&clip.node);
                        if clip.asked {
                            self.reels.push(Reel::Close { slot: slot as u32 });
                        }
                    }
                }
            }
            88..=102 => self.hear(w, record.code, v),
            103 => w.requests.push_back(Request::Film {
                id: task::FILM,
                back: v.text(0),
                film: v.text(1),
                volume: v.int(2),
            }),
            104 => {
                self.set_mode(w, Mode::Normal);
                w.requests.push_back(Request::Push(0, v.text(0)));
            }
            code => return Err(anyhow!("opcode {code} does not exist").into()),
        }
        debug_assert!(vm == self.vm);
        Ok(())
    }
    fn ask(&self, w: &mut World, name: &'static str, place: usize) {
        w.orders.push_back(Order::Call { vm: self.vm, name, args: vec![], then: Then::Keep(place) });
    }

    // Pictures.

    fn picture(&mut self, w: &mut World, kind: u8, what: u16, v: &Values) -> Answer {
        let (_, count, _) = KINDS[usize::from(kind)];
        let k = usize::from(kind);
        // The backs count their rows upwards, the others as they are told.
        let up = |y: i32| if kind == BACK { -y } else { y };
        let percent = |n: i32| 255 * n / 100;
        match what {
            0 => {
                let Some(slot) = v.slots(count).next() else { return Ok(()) };
                let (from, name) = (record(kind, slot), named(&v.text(1), "cpb"));
                w.story.set(from + layer::SHOWN, true);
                w.story.set_text(from + layer::NAME, 32, &name);
                w.story.set_ints(from + layer::X, &[v.int(2), up(v.int(3)), slot as i32 + 16 * v.int(4)]);
                w.story.set_int(from + layer::ALPHA, percent(v.int(5)));
                w.story.set_float(from + layer::ROTATE, v.int(6) as f32 / 10.0);
                w.story.set_float(from + layer::SCALE, v.int(7) as f32 / 1000.0);
                w.see_picture(&name, true);
                self.dirty[k] |= 1 << slot;
            }
            1 => {
                for slot in v.slots(count) {
                    self.detach(w, (kind, slot), true);
                    block::clear_layer(&mut w.story, record(kind, slot));
                    self.dirty[k] |= 1 << slot;
                }
            }
            2 => {
                let Some(slot) = v.slots(count).next() else { return Ok(()) };
                let (from, name) = (record(kind, slot), named(&v.text(2), "cpb"));
                let Some(look) = w.picture(&name)? else {
                    log::warn!("AZ System: no picture {name}");
                    return Ok(());
                };
                let look = filter(w, from).map_or(look.clone(), |filter| look.filtered(filter));
                w.story.set(from + layer::SHOWN, true);
                w.story.set_text(from + layer::NAME, 32, &name);
                w.see_picture(&name, true);
                self.exchange(w, kind, slot, look, v.int(1));
            }
            3 => {
                let Some(slot) = v.slots(count).next() else { return Ok(()) };
                self.set_out(w, kind, slot, v)?;
            }
            4..=9 => {
                for slot in v.slots(count) {
                    let from = record(kind, slot);
                    match what {
                        4 => w.story.set_int(from + layer::METHOD, v.int(1)),
                        5 => w.story.set_ints(from + layer::FILTER, &std::array::from_fn::<i32, 5, _>(|n| v.int(n + 1))),
                        6 => w.story.set_int(from + layer::ALPHA, percent(v.int(1))),
                        7 => w.story.set_float(from + layer::ROTATE, v.int(1) as f32 / 10.0),
                        8 => w.story.set_float(from + layer::SCALE, v.int(1) as f32 / 1000.0),
                        _ => w.story.set_int(from + layer::Z, slot as i32 + 16 * v.int(1)),
                    }
                    self.dirty[k] |= 1 << slot;
                }
            }
            10 => {
                let Some(slot) = v.slots(count).next() else { return Ok(()) };
                let name = v.text(1);
                self.detach(w, (kind, slot), false);
                w.story.set_text(record(kind, slot) + layer::OBJECT, 32, &name);
                self.attach(w, (kind, slot), &name);
            }
            _ => {
                for slot in v.slots(count) {
                    self.detach(w, (kind, slot), v.on(1));
                }
            }
        }
        Ok(())
    }
    fn attach(&mut self, w: &mut World, slot: (u8, usize), name: &str) {
        self.attached.push((slot, name.to_owned()));
        let node = self.nodes[usize::from(slot.0)][slot.1];
        w.orders.push_back(Order::Attach { slot, name: name.to_owned(), node });
    }
    fn detach(&mut self, w: &mut World, slot: (u8, usize), stays: bool) {
        if self.attached.iter().any(|(own, _)| *own == slot) {
            w.orders.push_back(Order::Detach { slot, stays });
        }
    }
    /// The drawing a record names. Nothing when it shows none.
    fn drawing(&self, w: &mut World, from: usize) -> Answer<Option<Look>> {
        if !w.story.on(from + layer::SHOWN) {
            return Ok(None);
        }
        let name = w.story.text(from + layer::NAME, 32);
        let Some(look) = w.picture(&name)? else {
            log::warn!("AZ System: no picture {name}");
            return Ok(None);
        };
        Ok(Some(filter(w, from).map_or(look.clone(), |filter| look.filtered(filter))))
    }
    /// Shows a drawing the way its record says.
    fn settle(&self, w: &mut World, id: u32, from: usize, kind: u8, base: i32, look: Look) {
        let at = place(kind, w.story.ints(from + layer::X), look.size, w.size);
        w.stage.show(id, at, base + w.story.int(from + layer::Z));
        if let Some(node) = w.stage.nodes.get_mut(&id) {
            node.look = look;
            node.diffuse = [w.story.int(from + layer::ALPHA), 255, 255, 255];
            node.rotate = w.story.float(from + layer::ROTATE);
            node.scale = [w.story.float(from + layer::SCALE); 2];
            node.method = w.story.int(from + layer::METHOD);
        }
    }
    /// Brings the pictures that changed to the stage.
    fn apply(&mut self, w: &mut World) -> Answer {
        let mut looks = vec![];
        let mut waits = false;
        for (kind, (_, count, _)) in KINDS.into_iter().enumerate() {
            for slot in (0..count).filter(|slot| self.dirty[kind] >> slot & 1 != 0) {
                match self.drawing(w, record(kind as u8, slot)) {
                    Err(Halt::Wait) => waits = true,
                    look => looks.push((kind, slot, look?)),
                }
            }
        }
        if waits {
            return Err(Halt::Wait);
        }
        for (kind, slot, look) in looks {
            let id = self.nodes[kind][slot];
            match look {
                Some(look) => self.settle(w, id, record(kind as u8, slot), kind as u8, KINDS[kind].2, look),
                None => w.stage.hide(id),
            }
        }
        self.dirty = [0; 3];
        Ok(())
    }
    fn pose(node: &Node) -> Pose {
        Pose {
            at: node.at.map(|n| n as f32),
            z: node.z as f32,
            alpha: node.diffuse[0] as f32,
            rotate: node.rotate,
            scale: node.scale[0],
        }
    }
    /// A picture leaves for another place.
    fn set_out(&mut self, w: &mut World, kind: u8, slot: usize, v: &Values) -> Answer {
        let from = record(kind, slot);
        let id = self.nodes[usize::from(kind)][slot];
        let shown = w.stage.nodes.get(&id).is_some_and(|node| node.registered);
        let look = if shown { None } else { self.drawing(w, from)? };
        if let Some(look) = look {
            self.settle(w, id, from, kind, KINDS[usize::from(kind)].2, look);
            if let Some(node) = w.stage.nodes.get_mut(&id) {
                node.diffuse[0] = 0;
            }
        }
        let y = if kind == BACK { -v.int(3) } else { v.int(3) };
        let (goal, z) = ([v.int(2), y], slot as i32 + 16 * v.int(4));
        let (alpha, rotate) = (255 * v.int(5) / 100, v.int(6) as f32 / 10.0);
        let scale = v.int(7) as f32 / 1000.0;
        let Some(node) = w.stage.nodes.get(&id) else { return Ok(()) };
        let to = Pose {
            at: place(kind, goal, node.look.size, w.size).map(|n| n as f32),
            z: (KINDS[usize::from(kind)].2 + z) as f32,
            alpha: alpha as f32,
            rotate,
            scale,
        };
        let (from_pose, delay, curve) = (Self::pose(node), v.int(8), v.int(9));
        self.moves.retain(|one| one.node != id || one.begin.is_none() && one.under.is_some());
        self.moves.push(Move {
            node: id,
            under: None,
            begin: None,
            delay,
            time: v.int(1),
            curve,
            from: from_pose,
            to,
        });
        if alpha <= 0 {
            block::clear_layer(&mut w.story, from);
        } else {
            w.story.set_ints(from + layer::X, &[goal[0], goal[1], z]);
            w.story.set_int(from + layer::ALPHA, alpha);
            w.story.set_float(from + layer::ROTATE, rotate);
            w.story.set_float(from + layer::SCALE, scale);
        }
        Ok(())
    }
    /// Another picture comes in over the one that is there.
    fn exchange(&mut self, w: &mut World, kind: u8, slot: usize, look: Look, time: i32) {
        let id = self.nodes[usize::from(kind)][slot];
        let from = record(kind, slot);
        let Some(old) = w.stage.nodes.get(&id).cloned() else { return };
        let under = w.number();
        self.settle(w, id, from, kind, KINDS[usize::from(kind)].2, look);
        let Some(node) = w.stage.nodes.get_mut(&id) else { return };
        let to = Self::pose(node);
        node.diffuse[0] = 0;
        w.stage.nodes.insert(under, old);
        let start = Pose { alpha: 0.0, ..to };
        self.moves.push(Move { node: id, under: Some(under), begin: None, delay: 0, time, curve: 0, from: start, to });
    }
    fn run_moves(&mut self, w: &mut World) {
        if self.mode == Mode::Skip && self.moves.iter().any(|one| one.begin.is_some()) {
            self.finish_moves(w, true);
            return;
        }
        let now = w.now;
        self.moves.retain(|one| {
            let Some(begin) = one.begin else { return true };
            let t = if one.time > 0 { now.saturating_sub(begin) as f32 / one.time as f32 } else { 1.0 };
            let (going, t) = (t < 1.0, t.min(1.0));
            let eased = match one.curve {
                1 => (1.0 - (t * std::f32::consts::PI).cos()) / 2.0,
                2 => 1.0 - (1.0 - t).powi(3),
                3 => t.powi(3),
                _ => t,
            };
            if now >= begin {
                set_pose(w, one, eased, t);
            }
            if !going {
                end_move(w, one);
            }
            going
        });
    }
    fn finish_moves(&mut self, w: &mut World, jumps: bool) {
        for one in std::mem::take(&mut self.moves) {
            if jumps || one.under.is_some() {
                set_pose(w, &one, 1.0, 1.0);
            }
            end_move(w, &one);
        }
        if self.state == State::Moves {
            self.state = State::Run;
        }
    }

    // Moving panels, films and the sign that the reader is waited for.

    fn set_panel(&mut self, w: &mut World, slot: usize) -> Answer {
        let from = at::PANELS + slot * at::PANEL_SIZE;
        let name = w.story.text(from + 23, 32);
        let look = w.picture(&name)?;
        if let Some(old) = self.panels[slot].take() {
            w.stage.nodes.remove(&old.node);
        }
        let Some(look) = look else { return Ok(()) };
        let [cell, .., pace]: [i32; 5] = w.story.ints(from + 3);
        let cell = if cell > 0 { cell } else { look.size[1] };
        let node = w.node(self.vm, Look::default());
        let looping = w.story.on(from + 1);
        self.panels[slot] =
            Some(Panel { node, look, cell, looping, swings: false, pace: pace.max(1) as u64, begin: None });
        Ok(())
    }
    fn play_panel(&mut self, w: &mut World, slot: usize) {
        let [_, x, y, z]: [i32; 4] = w.story.ints(at::PANELS + slot * at::PANEL_SIZE + 3);
        if let Some(panel) = &mut self.panels[slot] {
            panel.begin = Some(w.now);
            w.stage.show(panel.node, [x, y], PANEL + z);
        }
    }
    fn run_panels(&mut self, w: &mut World) -> Answer {
        for slot in 0..16 {
            let Some(panel) = self.panels[slot].as_ref().filter(|panel| panel.begin.is_some()) else { continue };
            match (panel.frame(w.now), w.stage.nodes.get_mut(&panel.node)) {
                (Some(frame), Some(node)) => node.look = panel.cut(frame),
                _ => {
                    w.stage.nodes.remove(&panel.node);
                    self.panels[slot] = None;
                    w.story.clear(at::PANELS + slot * at::PANEL_SIZE, at::PANEL_SIZE);
                }
            }
        }
        for slot in 0..4 {
            let Some(clip) = &mut self.clips[slot] else { continue };
            let (Some(strip), Some(begin)) = (&clip.strip, clip.begin) else { continue };
            let step = ((w.now - begin) / strip.pace) as usize;
            if !clip.looping && step >= strip.count() {
                w.stage.nodes.remove(&clip.node);
                self.clips[slot] = None;
                w.story.clear(at::FILMS + slot * at::PANEL_SIZE, at::PANEL_SIZE);
                continue;
            }
            let frame = step % strip.count();
            if frame != clip.frame {
                clip.frame = frame;
                let (size, rgba, node) = (strip.size, strip.picture(frame)?, clip.node);
                let upload = w.upload(size, rgba);
                if let Some(node) = w.stage.nodes.get_mut(&node) {
                    node.look = Look::upload(&upload);
                }
            }
        }
        Ok(())
    }
    fn set_clip(&mut self, w: &mut World, v: &Values) -> Answer {
        let slot = v.int(0) as usize & 3;
        let from = at::FILMS + slot * at::PANEL_SIZE;
        let stem = v.text(1);
        let strip = super::film::strip(w, &named(&stem, "mpp"))?;
        if let Some(old) = self.clips[slot].take() {
            w.stage.nodes.remove(&old.node);
            if old.asked {
                self.reels.push(Reel::Close { slot: slot as u32 });
            }
        }
        w.story.clear(from, at::PANEL_SIZE);
        w.story.set(from + 1, v.on(5));
        w.story.set_ints(from + 7, &[v.int(2), v.int(3), v.int(4)]);
        w.story.set_text(from + 23, 32, &stem);
        let node = w.node(self.vm, Look::default());
        let name = named(&stem, "mpg");
        let looping = v.on(5);
        self.clips[slot] = Some(Clip { node, name, looping, strip, begin: None, frame: usize::MAX, asked: false });
        Ok(())
    }
    fn show_keys(&mut self, w: &mut World, on: bool) -> Answer {
        let (name, [width, height, pace, x, y, dx, dy]) = self.icon.clone();
        if self.keys.is_none() && on {
            let Some(look) = w.picture(&name)? else { return Ok(()) };
            let node = w.node(self.vm, Look::default());
            let cell = if height > 0 { height } else { look.size[1] };
            let mut panel =
                Panel { node, look, cell, looping: true, swings: false, pace: pace.max(1) as u64, begin: None };
            panel.look.size[0] = panel.look.size[0].min(width.max(1));
            self.keys = Some(panel);
        }
        let Some(panel) = &mut self.keys else { return Ok(()) };
        if !on {
            panel.begin = None;
            w.stage.hide(panel.node);
            return Ok(());
        }
        if panel.begin.is_none() {
            panel.begin = Some(w.now);
            let last = self.marks.last().map_or([0; 2], |mark| [mark.glyph.at[0] + mark.glyph.size, mark.glyph.at[1]]);
            let at = [if x < 0 { last[0] + dx } else { x }, if y < 0 { last[1] + dy } else { y }];
            w.stage.show(panel.node, at, ICON);
        }
        if let (Some(frame), Some(node)) = (panel.frame(w.now), w.stage.nodes.get_mut(&panel.node)) {
            node.look = panel.cut(frame);
        }
        Ok(())
    }

    // The window and its text.

    pub fn set_window(&mut self, story: &mut block::Block, names: [&str; 3], places: [i32; 4]) {
        if self.loaded {
            return;
        }
        story.set_ints(at::WINDOW + 1, &places[..2]);
        story.set_int(at::WINDOW + 9, 0);
        story.set_ints(at::WINDOW + 13, &places[2..]);
        for (n, name) in names.into_iter().enumerate() {
            story.set_text(at::WINDOW + 29 + 32 * n, 32, &named(name, "cpb"));
        }
    }
    fn apply_window(&mut self, w: &mut World) -> Answer {
        if !self.window_dirty {
            return Ok(());
        }
        let face = self.drawing(w, at::FACE)?;
        let with_face = w.story.byte(at::FACE + layer::NAME) != 0;
        let name = w.story.text(at::WINDOW + if with_face { 93 } else { 29 }, 32);
        let look = w.picture(&name)?;
        self.window_dirty = false;
        match face {
            Some(face) if self.state != State::Hidden => self.settle(w, self.face, at::FACE, 2, FACE, face),
            _ => w.stage.hide(self.face),
        }
        let shows = w.story.on(at::WINDOW) && self.state != State::Hidden;
        if shows {
            let alpha = 255 * w.options.int(opt::WINDOW_OPACITY).clamp(0, 100) / 100;
            w.story.set_int(at::WINDOW + 25, alpha);
            if let Some(look) = look {
                let place: [i32; 3] = w.story.ints(at::WINDOW + 1);
                w.stage.show(self.window, [place[0], place[1]], WINDOW + place[2]);
                if let Some(node) = w.stage.nodes.get_mut(&self.window) {
                    (node.look, node.diffuse[0]) = (look, alpha);
                }
            }
            if let Some(node) = w.stage.nodes.get_mut(&self.names[0]) {
                node.diffuse[0] = alpha;
            }
        } else {
            w.stage.hide(self.window);
        }
        if shows != self.window_shown {
            self.window_shown = shows;
            w.call(self.vm, "OnChangeWindowState", vec![json!(shows)]);
        }
        Ok(())
    }
    /// Takes the window away and brings it back, with all that is on it.
    fn cover(&mut self, w: &mut World, on: bool) -> Answer {
        self.state = if on { State::Hidden } else { State::Key };
        self.window_dirty = true;
        self.apply_window(w)?;
        let shows = !on && w.story.on(at::WINDOW);
        for id in [self.names[0], self.names[1], self.letters] {
            if let Some(node) = w.stage.nodes.get_mut(&id) {
                node.registered = shows && !node.look.art.is_empty();
            }
        }
        Ok(())
    }
    fn clear_text(&mut self, w: &mut World) {
        for id in [self.names[0], self.names[1], self.letters] {
            w.stage.hide(id);
            if let Some(node) = w.stage.nodes.get_mut(&id) {
                node.look = Look::default();
            }
        }
        (self.marks, self.shown) = (vec![], 0);
    }
    fn say(&mut self, w: &mut World, name: &str, words: &str) -> Answer {
        let back = w.picture(&w.story.text(at::WINDOW + 61, 32))?;
        self.window_dirty = true;
        self.apply_window(w)?;
        self.clear_text(w);
        w.story.set_text(at::MESSAGE, TEXT_SIZE, words);
        self.log(w, name, words, self.voices(w), false);
        let shows = w.story.on(at::WINDOW);
        let edge = text::edge(w.options.on(opt::TEXT_SHADOW), w.options.on(opt::TEXT_EDGE));
        if !name.is_empty() {
            let [x, y, width, height, size, colour, shade]: [i32; 7] = w.story.ints(at::NAME);
            let name = text::speaker(name);
            let whole = [size * text::cells(&name) / 2, size];
            let area = Area { at: [0; 2], columns: 64, rows: 1, size, pitch: 0, ruby: 0 };
            let art = text::draw(&w.pen, &text::plain(area, &name), whole, [colour, shade], edge);
            let alpha = 255 * w.options.int(opt::WINDOW_OPACITY).clamp(0, 100) / 100;
            if let Some(back) = back.filter(|_| shows) {
                self.lay(w, self.names[0], back, [x, y], WINDOW, alpha);
            }
            if shows {
                let at = [x + (width - whole[0]) / 2, y + (height - whole[1]) / 2];
                self.lay(w, self.names[1], Look { size: whole, art, ..Look::default() }, at, TEXT, 255);
            }
        }
        let face = w.story.byte(at::FACE + layer::NAME) != 0;
        let [x, y, columns, rows]: [i32; 4] = w.story.ints(if face { at::TEXT_FACE } else { at::TEXT });
        let [size, pitch]: [i32; 2] = w.story.ints(at::TEXT_SIZE);
        let area = Area { at: [x, y], columns, rows, size, pitch, ruby: size / 2 };
        self.marks = text::place(area, words, true);
        (self.shown, self.next, self.state) = (0, w.now, State::Text);
        Ok(())
    }
    fn lay(&self, w: &mut World, id: u32, look: Look, at: [i32; 2], z: i32, alpha: i32) {
        w.stage.show(id, at, z);
        if let Some(node) = w.stage.nodes.get_mut(&id) {
            (node.look, node.diffuse[0]) = (look, alpha);
        }
    }
    fn draw_text(&mut self, w: &mut World, count: usize) {
        let count = count.min(self.marks.len());
        if self.shown == count {
            return;
        }
        self.shown = count;
        if !w.story.on(at::WINDOW) {
            return;
        }
        let read = self.was_read && w.options.on(opt::CHANGE_TEXT);
        let colour = w.story.int(if read { at::TEXT_READ } else { at::TEXT_COLOUR });
        let colours = [colour, w.story.int(at::TEXT_SHADOW)];
        let edge = text::edge(w.options.on(opt::TEXT_SHADOW), w.options.on(opt::TEXT_EDGE));
        let art = text::draw(&w.pen, &self.marks[..count], w.size, colours, edge);
        self.lay(w, self.letters, Look { size: w.size, art, ..Look::default() }, [0; 2], TEXT, 255);
    }
    fn finish_text(&mut self, w: &mut World) {
        if self.state == State::Text {
            self.draw_text(w, usize::MAX);
            self.state = State::Run;
        }
    }
    fn text_tick(&mut self, w: &mut World) {
        let own = w.story.int(at::TEXT_SPEED);
        let usual = w.options.int(opt::SPEED_TEXT);
        let fast = self.was_read && w.options.on(opt::TEXT_FAST);
        if self.queued {
            self.ask_voices(w);
            if !w.orders.is_empty() {
                return;
            }
        }
        if own == -1 && (self.mode == Mode::Skip || usual <= 0 || fast) {
            self.finish_text(w);
            return;
        }
        let pace = if own == -1 { usual } else { own }.max(0) as u64;
        let mut count = self.shown;
        while self.next <= w.now && count < self.marks.len() {
            count += 1;
            self.next += pace;
            if pace == 0 {
                count = self.marks.len();
            }
        }
        self.draw_text(w, count);
        if count == self.marks.len() {
            self.state = State::Run;
        }
    }
    fn log(&self, w: &mut World, name: &str, words: &str, voices: Vec<(i32, String)>, in_turn: bool) {
        if w.story.on(at::LOGGED) {
            let name = if name.is_empty() { String::new() } else { format!("【{name}】") };
            w.log.add(&name, words, voices, in_turn);
        }
    }
    /// The voices that are to sound with the text.
    fn voices(&self, w: &World) -> Vec<(i32, String)> {
        if !self.queued {
            return vec![];
        }
        let name = |n: usize| w.story.text(sound(VOICE + n) + audio::NAME, 32);
        (0..32).map(|n| (n as i32, name(n))).filter(|(_, name)| !name.is_empty()).take(8).collect()
    }
    /// A line that is only for the log.
    fn note(&self, w: &mut World, v: &Values) {
        let voices = (2..v.0.len()).map(|n| v.text(n)).take_while(|voice| !voice.is_empty()).filter_map(|voice| {
            let (person, name) = voice.split_once('@')?;
            let person = super::script::number(person);
            (0..32).contains(&person).then(|| (person, name.to_owned()))
        });
        let voices = voices.take(8).collect();
        self.log(w, &v.text(0), &v.text(1), voices, true);
        if w.story.on(at::LOGGED) {
            w.log.close();
        }
        w.story.set_text(at::MESSAGE, TEXT_SIZE, &v.text(1));
    }

    // Sounds.

    /// Plays what a record says.
    fn sound(&self, w: &mut World, channel: usize, fade: i32, free: bool) {
        let from = sound(channel);
        let name = w.story.text(from + audio::NAME, 32);
        let person = channel >= VOICE && self.goes_on(w);
        let tune = Tune {
            name: &name,
            looping: w.story.on(from + audio::LOOP) || person,
            volume: w.story.int(from + audio::VOLUME),
            fade: if self.mode == Mode::Skip { 0 } else { fade },
            free,
        };
        w.sounds.play(&w.options, channel, tune);
    }
    /// Voices repeat while a certain flag is up, if the reader wants them to.
    fn goes_on(&self, w: &World) -> bool {
        w.options.on(opt::VOICE_LOOP) && w.story.on(at::FLAGS + 11)
    }
    /// Sounds that end by themselves are not part of a save any more.
    fn forget_sounds(&mut self, w: &mut World) {
        for channel in SOUND..SYSTEM {
            if !w.story.on(sound(channel) + audio::LOOP) {
                block::clear_sound(&mut w.story, sound(channel));
            }
        }
    }
    fn hear(&mut self, w: &mut World, code: u16, v: &Values) {
        // Music, sounds, sounds among voices: four instructions each; voices
        // have three.
        let (base, count, what) = match code {
            88..=91 => (MUSIC, 4, [0, 1, 4, 2][usize::from(code - 88)]),
            92..=95 => (SOUND, 8, [0, 1, 3, 2][usize::from(code - 92)]),
            96..=99 => (VSOUND, 8, [0, 1, 3, 2][usize::from(code - 96)]),
            _ => (VOICE, 32, [0, 1, 3][usize::from(code - 100)]),
        };
        let skips = self.mode == Mode::Skip;
        let calm = |time: i32| if skips { 0 } else { time };
        for channel in v.slots(count).map(|n| base + n) {
            let from = sound(channel);
            match what {
                0 | 4 => {
                    let (looping, volume, fade) =
                        if what == 0 { (v.on(2), v.int(3), v.int(4)) } else { (v.on(4), v.int(2), v.int(3)) };
                    let was = w.story.on(from + audio::ON);
                    w.story.set(from + audio::ON, true);
                    w.story.set(from + audio::LOOP, looping);
                    w.story.set_ints(from + audio::VOLUME, &[volume, fade]);
                    w.story.set_text(from + audio::NAME, 32, &v.text(1));
                    let free = what == 4 || v.on(5);
                    if base == VOICE && !free {
                        self.queued = true;
                        continue;
                    }
                    if what == 4 && was {
                        let name = v.text(1);
                        let tune = Tune { name: &name, looping, volume, fade: calm(fade), free };
                        w.sounds.cross(&w.options, channel, tune);
                    } else {
                        if base != MUSIC {
                            w.sounds.stop(channel, 0, true);
                        }
                        if !skips || looping || base == MUSIC {
                            self.sound(w, channel, fade, free);
                        }
                    }
                    if !looping {
                        block::clear_sound(&mut w.story, from);
                    }
                }
                1 => {
                    block::clear_sound(&mut w.story, from);
                    w.sounds.stop(channel, calm(v.int(1)), v.on(2));
                }
                2 => {
                    w.story.set_int(from + audio::VOLUME, v.int(1));
                    w.sounds.fade(&w.options, channel, v.int(1), calm(v.int(2)), v.on(3));
                }
                _ if !skips && w.sounds.playing(channel) => {
                    self.blocked = v.on(1);
                    self.wait = Some(Wait::Sound(channel));
                    self.state = State::Wait;
                }
                _ => {}
            }
        }
    }
    /// Asks the script who is to keep silent, then lets the others speak.
    fn ask_voices(&mut self, w: &mut World) {
        self.queued = false;
        self.mute = [false; 32];
        w.sounds.stop_range(VOICE..SYSTEM, 0, true);
        if self.mode == Mode::Skip || !w.options.on(opt::USE) || !w.options.on(opt::USE + 5) {
            return;
        }
        let there = |w: &World, n: usize| w.story.byte(sound(VOICE + n) + audio::NAME) != 0;
        if !(0..32).any(|n| there(w, n)) {
            return;
        }
        if w.options.on(opt::VOICE_OFF_MAN) {
            for n in (0..32).filter(|n| there(w, *n)).collect::<Vec<_>>() {
                let (args, then) = (vec![json!(n)], Then::Mute(n));
                w.orders.push_back(Order::Call { vm: self.vm, name: "OnPlayVoiceChMan", args, then });
            }
        }
        w.orders.push_back(Order::Speak);
    }
    fn speak(&mut self, w: &mut World) {
        w.sounds.lower(&w.options, true);
        for n in (0..32).filter(|n| !self.mute[*n]) {
            if w.story.byte(sound(VOICE + n) + audio::NAME) != 0 {
                self.sound(w, VOICE + n, 0, true);
                self.speaking |= w.sounds.playing(VOICE + n);
            }
        }
    }

    // Choices.

    fn offer(&mut self, w: &mut World, jump: u32, variable: i32) -> Answer {
        let from = |n: usize| at::CHOICES + n * at::CHOICE_SIZE;
        let image = |w: &World, n: usize| w.story.text(from(n) + 9, 32);
        let words = |w: &World, n: usize| w.story.text(from(n) + 41, TEXT_SIZE);
        let drawn: Vec<usize> = (0..32).filter(|n| !image(w, *n).is_empty()).collect();
        let written: Vec<usize> = (0..32).filter(|n| image(w, *n).is_empty() && !words(w, *n).is_empty()).collect();
        let mut loaded = vec![];
        for n in &drawn {
            loaded.push((*n, Button::load(w, block::stem(&image(w, *n)), false)?));
        }
        let style = self.choice.clone();
        let plain = if written.is_empty() { None } else { Button::load(w, &style.image, false)? };
        self.taken = false;
        self.pick = (jump, variable);
        for (n, button) in loaded {
            let Some((button, look)) = button else { continue };
            let id = w.object(self.vm, Some((self.vm, look)), Object::Button(button));
            self.finish_choice(w, id, n, w.story.on(from(n) + 8));
            let args = w.story.ints::<2>(from(n)).map(|n| json!(n)).to_vec();
            w.orders.push_back(Order::Offer { vm: self.vm, name: "OnSelectButtonGraphicRegister", object: id, args });
        }
        let script = w.story.text(frame(w) + 9, 32);
        for (row, n) in written.iter().enumerate() {
            let Some((button, look)) = plain.clone() else { break };
            let id = w.object(self.vm, Some((self.vm, look)), Object::Button(button));
            let on = w.story.on(from(*n) + 8);
            let before = w.options.on(opt::CHANGE_SELECT) && w.selected(&script, variable, *n as i32);
            let [usual, over, taken, never] = style.colours;
            let colour = match (on, before) {
                (false, _) => never,
                (_, true) => taken,
                _ => usual,
            };
            w.write_label(id, &words(w, *n), style.size, [colour, over], [0; 2], style.edge);
            self.finish_choice(w, id, *n, on);
            let args = vec![json!(row), json!(written.len())];
            w.orders.push_back(Order::Offer { vm: self.vm, name: "OnSelectButtonTextRegister", object: id, args });
        }
        let auto = self.mode == Mode::Auto;
        self.passed(w, if auto { 3 } else { 2 });
        w.orders.push_back(Order::Chosen);
        Ok(())
    }
    fn finish_choice(&self, w: &mut World, id: u32, n: usize, on: bool) {
        if let Some(Object::Button(button)) = w.objects.get_mut(&id) {
            button.tag = n as i32;
        }
        w.enable(id, on);
    }
    fn choose(&mut self, w: &mut World, choice: i32) -> Answer {
        if self.state != State::Select {
            return Ok(());
        }
        let (jump, variable) = self.pick;
        let n = choice as usize & 31;
        let words = w.story.text(at::CHOICES + n * at::CHOICE_SIZE + 41, TEXT_SIZE);
        if w.story.on(at::LOGGED) {
            w.log.close();
            w.log.add("【選択肢】", &format!("\u{3000}{words}\\n"), vec![], false);
            w.log.close();
        }
        let script = w.story.text(frame(w) + 9, 32);
        w.select(&script, variable, choice, true);
        let variable = usize::try_from(variable).ok().filter(|n| *n < 100).unwrap_or(0);
        w.story.set_int(at::VARIABLES + 4 * variable, choice);
        if let Some(script) = &self.script
            && jump >= 12
        {
            self.step = script.at_offset(jump);
        }
        clear_choices(w);
        self.state = State::Run;
        w.call(self.vm, "OnSelectButtonRelease", vec![json!(true)]);
        Ok(())
    }

    // The reader.

    fn set_mode(&mut self, w: &mut World, mode: Mode) {
        if self.state == State::Select {
            return;
        }
        w.call(self.vm, "OnChangeButtonStateAuto", vec![json!(false)]);
        w.call(self.vm, "OnChangeButtonStateSkip", vec![json!(false)]);
        if self.mode != mode {
            self.mode = mode;
            match mode {
                Mode::Auto => w.call(self.vm, "OnChangeButtonStateAuto", vec![json!(true)]),
                Mode::Skip => w.call(self.vm, "OnChangeButtonStateSkip", vec![json!(true)]),
                Mode::Normal => {}
            }
            if self.state == State::Key {
                self.wait_keys(w);
            }
        }
    }
    fn skip(&mut self, w: &mut World) {
        if w.story.on(at::SKIP) && self.mode != Mode::Skip {
            w.sounds.stop_single(SOUND..SYSTEM);
            self.set_mode(w, Mode::Skip);
        }
    }
    fn obey(&mut self, w: &mut World, command: Command) -> Answer {
        let push = |w: &mut World, id: i32, name: &str| w.requests.push_back(Request::Push(id, name.to_owned()));
        match command {
            Command::Advance if self.mode != Mode::Normal => self.set_mode(w, Mode::Normal),
            Command::Advance => match self.state {
                State::Text => self.finish_text(w),
                State::Key => {
                    if !w.options.on(opt::VOICE_NEXT) {
                        w.sounds.stop_single(VOICE..SYSTEM);
                        self.speaking = false;
                    }
                    self.state = State::Run;
                }
                State::Hidden => self.cover(w, false)?,
                State::Wait => (self.wait, self.state) = (None, State::Run),
                State::Moves => self.finish_moves(w, true),
                State::Run | State::Select => {}
            },
            Command::Hide if self.mode != Mode::Normal => self.set_mode(w, Mode::Normal),
            Command::Hide => match self.state {
                State::Text => self.finish_text(w),
                State::Key => self.cover(w, true)?,
                State::Hidden => self.cover(w, false)?,
                _ => {}
            },
            Command::Select(choice) => self.choose(w, choice)?,
            Command::Exit => self.leave(w),
            Command::Setting => push(w, task::SETTING, "sq_setting.nut"),
            Command::QuickSave if !self.scene && w.story.on(at::QUICK_SAVE) => {
                push(w, task::QUICK_SAVE, "sq_confirm_qsave.nut");
            }
            Command::QuickLoad if !self.scene && w.story.on(at::QUICK_LOAD) => {
                push(w, task::QUICK_LOAD, "sq_confirm_qload.nut");
            }
            Command::Save if !self.scene && w.story.on(at::SAVE) => push(w, task::SAVE, "sq_save.nut"),
            Command::Load if !self.scene && w.story.on(at::LOAD) => push(w, task::LOAD, "sq_load.nut"),
            Command::Log if matches!(self.state, State::Key | State::Select) && w.story.on(at::LOG) => {
                w.sounds.stop_range(VOICE..SYSTEM, 0, true);
                self.set_mode(w, Mode::Normal);
                w.shoot(524_288, FAR);
                push(w, task::LOG, "sq_backlog.nut");
            }
            Command::Auto if w.story.on(at::AUTO) => {
                let mode = if self.mode == Mode::Auto { Mode::Normal } else { Mode::Auto };
                self.set_mode(w, mode);
            }
            Command::Skip if self.mode == Mode::Skip => self.set_mode(w, Mode::Normal),
            Command::Skip => self.skip(w),
            Command::Voice => {
                self.queued = true;
                self.ask_voices(w);
            }
            _ => {}
        }
        Ok(())
    }
    fn listen(&mut self, w: &mut World) -> Answer {
        if self.blocked {
            return Ok(());
        }
        let input = (w.input.pressed, w.input.released, w.input.down, w.input.wheel());
        let up = |key: u64| input.1 & key != 0;
        let mut commands = vec![];
        if w.story.on(at::MOUSE) {
            if up(b::MOUSE_LEFT) || input.3 < 0 {
                commands.push(Command::Advance);
            } else if up(b::MOUSE_RIGHT) {
                commands.push(Command::Hide);
            } else if input.3 > 0 {
                commands.push(Command::Log);
            }
        }
        if w.story.on(at::KEYS) {
            let ctrl = input.2 & b::CTRL != 0;
            if ctrl && self.state != State::Select {
                self.ctrl = true;
                self.skip(w);
            } else if !ctrl && std::mem::take(&mut self.ctrl) {
                self.set_mode(w, Mode::Normal);
            }
            let keys = [
                (b::ENTER, Command::Advance),
                (b::SPACE, Command::Hide),
                (b::F2, Command::Save),
                (b::F3, Command::Load),
                (b::F5, Command::Skip),
                (b::F7, Command::Log),
                (b::F8, Command::Auto),
            ];
            commands.extend(keys.into_iter().filter(|(key, _)| up(*key)).map(|(_, command)| command));
        }
        for command in commands {
            if command == Command::Save {
                w.shoot(TEXT, FAR);
            }
            self.obey(w, command)?;
        }
        Ok(())
    }
}

fn set_pose(w: &mut World, one: &Move, eased: f32, t: f32) {
    let Some(node) = w.stage.nodes.get_mut(&one.node) else { return };
    let mix = |from: f32, to: f32, t: f32| from + (to - from) * t;
    let (from, to) = (&one.from, &one.to);
    node.at = std::array::from_fn(|i| mix(from.at[i], to.at[i], eased).round() as i32);
    node.z = mix(from.z, to.z, t).round() as i32;
    node.diffuse[0] = mix(from.alpha, to.alpha, t).round() as i32;
    node.rotate = mix(from.rotate, to.rotate, t);
    node.scale = [mix(from.scale, to.scale, t); 2];
}
fn end_move(w: &mut World, one: &Move) {
    if let Some(under) = one.under {
        w.stage.nodes.remove(&under);
    } else if one.to.alpha <= 0.0 {
        w.stage.hide(one.node);
    }
}

/// Functions inside expressions.
struct Functions<'a> {
    scene: bool,
    now: u64,
    files: &'a mut crate::files::Files,
    scripts: &'a block::Table,
    pictures: &'a block::Table,
}
impl Functions<'_> {
    fn answer(&mut self, memory: &mut Memory, code: u16, given: &[Value]) -> Result<Value> {
        let int = |n: usize| given.get(n).map_or(0, Value::int);
        let text = given.first().map_or(String::new(), Value::text);
        let there = |extension: &str| anyhow::Ok(Value::Bool(self.files.path(&named(&text, extension))?.is_some()));
        Ok(match code {
            105 => there("nut")?,
            106 => there("asb")?,
            107 => there("cpb")?,
            108 => there("ogg")?,
            109 => Value::Bool(false),
            110 => Value::Bool(self.scene),
            111 => Value::Bool(self.scripts.row(&text).is_some_and(|row| {
                memory.options.on(opt::LABELS + (row % opt::SCRIPT_COUNT) * opt::LABEL_COUNT)
            })),
            112 => Value::Bool(
                self.pictures.row(&text).is_some_and(|row| memory.options.on(opt::PICTURES + row % opt::PICTURE_COUNT)),
            ),
            113 => {
                let mut n = self.now.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ self.now >> 7;
                n = (n ^ n >> 31).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                Value::Int((n >> 33) as i32 & i32::MAX)
            }
            114 => Value::Int(int(0).min(int(1))),
            115 => Value::Int(int(0).max(int(1))),
            116 => Value::Int(int(0).max(int(1)).min(int(2))),
            117 => Value::Text(printed(&text, int(1))),
            118 => Value::Text(char::from(b'a' + int(0).clamp(0, 25) as u8).to_string()),
            code => bail!("ASB function {code} does not exist"),
        })
    }
}

/// `printf` with one whole number.
fn printed(frame: &str, value: i32) -> String {
    let Some((before, rest)) = frame.split_once('%') else { return frame.to_owned() };
    let Some(end) = rest.find(['d', 'i', 'u', 'x', 'X', 's']) else { return frame.to_owned() };
    let (flags, after) = (&rest[..end], &rest[end + 1..]);
    let flags = flags.trim_end_matches('l');
    let width = super::script::number(flags.trim_start_matches('-')).clamp(0, 64) as usize;
    let digits = match &rest[end..=end] {
        "x" => format!("{value:x}"),
        "X" => format!("{value:X}"),
        _ => value.to_string(),
    };
    let digits = match (flags.starts_with('0'), flags.starts_with('-')) {
        (true, _) => format!("{digits:0>width$}"),
        (_, true) => format!("{digits:<width$}"),
        _ => format!("{digits:>width$}"),
    };
    format!("{before}{digits}{after}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_printed_into_names() {
        assert_eq!(printed("bgm_%02d", 7), "bgm_07");
        assert_eq!(printed("a%ldb", -3), "a-3b");
        assert_eq!(printed("plain", 1), "plain");
    }
    #[test]
    fn people_stand_on_the_bottom() {
        assert_eq!(place(PERSON, [640, 10], [200, 500], [1280, 720]), [540, 210]);
    }
}
