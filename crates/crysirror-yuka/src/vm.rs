// SPDX-License-Identifier: MPL-2.0
//! Frames, values and the stack of waits that suspends them.
use crate::{
    keys as key,
    assets::{self, Catalog, Found, Volumes},
    compose::{self, Composer},
    game, history, keywait,
    save::{self, Checkpoint, Slots},
    script::{Script, Slot, Token, Value, calculate},
    select,
    settings::{Profile, Settings},
    sound::Sounds,
    stage::Stage,
    text::Setter,
    wait::Wait,
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    service::{CivilTime, CivilTimeQuery, CivilTimeState, HostServices, InputFrame},
    state::ClientId,
    vm::VmYield,
};
use crysirror_tasks::TaskPool;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) type Bank = BTreeMap<Slot, Value>;

/// JSON has no maps with structured keys.
pub(crate) mod pairs {
    use super::{Bank, Slot, Value};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(bank: &Bank, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(bank.iter())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Bank, D::Error> {
        Ok(Vec::<(Slot, Value)>::deserialize(from)?.into_iter().collect())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Frame {
    pub name: String,
    #[serde(skip)]
    pub script: Arc<Script>,
    pub pc: usize,
    /// Where the next returned value goes.
    pub dest: Option<Slot>,
    #[serde(with = "pairs")]
    pub locals: Bank,
    /// 0 never skips, 1 hurries motion, 2 leaves the script at once.
    pub skip_mode: i32,
    pub menu_enabled: bool,
    /// Started from a wait of the story: a menu, not the story itself.
    pub sub: bool,
    pub select_id: Option<i32>,
    /// How far an interrupted text operation has come, per text.
    #[serde(default)]
    pub typed: Vec<usize>,
}
impl Frame {
    pub fn new(name: &str, script: Arc<Script>, pc: usize, skip_mode: i32) -> Self {
        Self {
            name: name.to_owned(),
            script,
            pc,
            dest: None,
            locals: Bank::new(),
            skip_mode,
            menu_enabled: true,
            sub: false,
            select_id: None,
            typed: vec![],
        }
    }
    fn end(&self) -> usize {
        self.script.code.len()
    }
    fn count(&self, pc: usize) -> Result<usize> {
        Ok(*self.script.code.get(pc + 1).context("missing YKS arguments")? as usize)
    }
    /// The end of the block that opens at `pc`, if one does.
    pub fn block(&self, pc: usize) -> Option<usize> {
        self.script.ends.get(&pc).copied()
    }
    pub fn skip_block(&mut self) {
        if let Some(end) = self.block(self.pc) {
            self.pc = end + 1;
        }
    }
    /// What the script wrote over the literal cell behind a word.
    fn cell(&self, pc: usize) -> Option<&Value> {
        self.locals.get(&self.script.cell(pc)?)
    }
    /// Where a value assigned to the word at `pc` goes. A script indexes an
    /// array by writing the index of the variable that follows.
    pub fn slot(&self, pc: usize) -> Result<Option<Slot>> {
        Ok(match self.script.token(pc)? {
            Token::Variable(Slot::Named(name, index, text)) => {
                let index = self.cell(pc).map_or(*index, Value::integer);
                Some(Slot::Named(name.clone(), index, *text))
            }
            Token::Variable(slot) => Some(slot.clone()),
            Token::Constant(_) => self.script.cell(pc),
            _ => None,
        })
    }
    pub fn value(&self, pc: usize, shared: &Bank) -> Result<Value> {
        let missing = |text: bool| {
            if text {
                Value::Text(String::new())
            } else {
                Value::Num(0)
            }
        };
        Ok(match self.script.token(pc)? {
            Token::Constant(value) => self.cell(pc).unwrap_or(value).clone(),
            Token::Variable(_) => match self.slot(pc)? {
                Some(slot @ Slot::Named(_, _, text)) => {
                    shared.get(&slot).cloned().unwrap_or_else(|| missing(text))
                }
                slot => slot
                    .and_then(|slot| self.locals.get(&slot).cloned())
                    .unwrap_or_else(|| missing(false)),
            },
            Token::Control(name, _) => Value::Text(name.clone()),
            Token::Function(name) => bail!("function {name} used as a value"),
        })
    }
}

/// Global banks belong to the installation, not to a saved game.
pub(crate) fn is_global(slot: &Slot) -> bool {
    matches!(slot, Slot::Named(name, _, _) if name == "GlobalFlag" || name == "GlobalString")
}

/// The modes that run the text on without the reader.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Modes {
    pub skip: bool,
    pub read_skip: bool,
    pub auto: bool,
    pub no_draw: bool,
    /// Clicks since the last wait hurry the text to the next one.
    pub left: bool,
    pub right: bool,
}

/// A block a selection runs while it waits.
pub(crate) struct Interrupt {
    pub waits: usize,
    pub frames: usize,
    pub end: usize,
    pub resume: usize,
}

pub(crate) enum Flow {
    Done(Option<Value>),
    Wait(Wait),
    /// Runs the operation again after the wait.
    Again(Wait),
}
impl Flow {
    pub const NONE: Self = Self::Done(None);
    pub fn number(n: impl Into<i32>) -> Self {
        Self::Done(Some(Value::Num(n.into())))
    }
}

/// What a wait does next.
pub(crate) enum Step {
    Pending,
    Done(Option<Value>),
    /// Another script runs now; nothing waits for a value.
    Resumed,
    /// Waits for something else first.
    Nest(Wait),
    Become(Wait),
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Input {
    pub down: key::Bits,
    pub pressed: key::Bits,
    pub at: [i32; 2],
}

pub(crate) struct Player {
    pub client: ClientId,
    pub entry: String,
    pub roots: Arc<[String]>,
    pub volumes: Option<Volumes>,
    pub catalog: Arc<Catalog>,
    pub pool: TaskPool,
    pub profile: Arc<Profile>,
    pub settings: Settings,
    pub scripts: BTreeMap<String, Arc<Script>>,
    pub frames: Vec<Frame>,
    pub shared: Bank,
    pub stage: Stage,
    pub composer: Composer,
    pub sounds: Sounds,
    pub text_window: i32,
    pub name_window: i32,
    pub waits: Vec<Wait>,
    pub interrupts: Vec<Interrupt>,
    /// Words that ran before, by script, and numbered selections.
    pub read: BTreeMap<String, Vec<u64>>,
    pub reading: bool,
    pub modes: Modes,
    pub input: Input,
    pub drawing_stopped: bool,
    /// Keeps the drawing of a loaded game until its script transition.
    pub loaded: bool,
    pub timers: [Option<u64>; 16],
    /// Time of the last timed wait, for `TTE`.
    pub elapsed: i32,
    /// A wait for the reader ended since the last voice began.
    pub key_waited: bool,
    pub auto_wait: i32,
    pub window_name: String,
    pub index: String,
    pub history: history::Book,
    pub autosave: Option<Arc<Checkpoint>>,
    pub slots: Slots,
    pub random: u32,
    pub clock: Option<CivilTime>,
    clock_query: Option<Box<dyn CivilTimeQuery>>,
    clock_at: u64,
    pub play_ms: u64,
    last_tick: u64,
    pub key_show: Vec<i32>,
    pub key_hide: Vec<i32>,
    pub icons: BTreeMap<crate::settings::Button, (i32, u64)>,
    pub swaps: BTreeMap<crate::settings::Button, Swap>,
    pub text_box: Option<crate::entry::TextBox>,
    pub typed: String,
    pub face: String,
    /// Half-width advances and the face they belong to.
    narrow: Option<(String, BTreeMap<char, f32>)>,
    pub shake: [i32; 2],
    pub messages: Vec<i32>,
    pub fullscreen: bool,
    pub window: [u32; 2],
    pub resizable: bool,
    pub system_dirty: bool,
    pointer_moved: u64,
    /// The further letters held at the last tick.
    further: u64,
    cursor_visible: bool,
    pub cursor_wanted: bool,
    pub steps: u64,
    pub halted: bool,
}

/// A picture shown on a layer while a mode is on.
#[derive(Clone, Debug)]
pub(crate) struct Swap {
    pub layer: i32,
    pub name: String,
    pub original: Option<crate::stage::Image>,
}

impl Player {
    pub fn new(client: ClientId, config: crate::Config) -> Result<Self> {
        let profile = Profile::parse(b"");
        Ok(Self {
            client,
            entry: config.entry,
            roots: config.roots.into(),
            volumes: None,
            catalog: Arc::default(),
            pool: TaskPool::new("yuka", 1, 4)?,
            settings: Settings::new(&profile),
            profile: Arc::new(profile),
            scripts: BTreeMap::new(),
            frames: vec![],
            shared: Bank::new(),
            stage: Stage::new(config.canvas),
            composer: Composer::default(),
            sounds: Sounds::new(client),
            text_window: 0,
            name_window: 0,
            waits: vec![Wait::Start],
            interrupts: vec![],
            read: BTreeMap::new(),
            reading: false,
            modes: Modes::default(),
            input: Input::default(),
            drawing_stopped: false,
            loaded: false,
            timers: [None; 16],
            elapsed: 0,
            key_waited: false,
            auto_wait: 0,
            window_name: String::new(),
            index: String::new(),
            history: history::Book::default(),
            autosave: None,
            slots: Slots::default(),
            random: 1,
            clock: None,
            clock_query: None,
            clock_at: 0,
            play_ms: 0,
            last_tick: 0,
            key_show: vec![],
            key_hide: vec![],
            icons: BTreeMap::new(),
            swaps: BTreeMap::new(),
            text_box: None,
            typed: String::new(),
            face: "default".into(),
            narrow: None,
            shake: [0; 2],
            messages: vec![],
            fullscreen: false,
            window: config.canvas,
            resizable: false,
            system_dirty: false,
            pointer_moved: 0,
            further: 0,
            cursor_visible: true,
            cursor_wanted: true,
            steps: 0,
            halted: false,
        })
    }

    /// The Microsoft C runtime generator the original draws from.
    pub fn rand(&mut self) -> u32 {
        next_random(&mut self.random)
    }
    pub fn frame(&mut self) -> Result<&mut Frame> {
        self.frames.last_mut().context("no Yuka script is running")
    }
    pub fn in_story(&self) -> bool {
        self.frames.last().is_some_and(|frame| !frame.sub)
    }
    pub fn skip_mode(&self) -> i32 {
        self.frames.last().map_or(0, |frame| frame.skip_mode)
    }
    /// Whether text is run through without waiting.
    pub fn skipping(&self) -> bool {
        let modes = &self.modes;
        self.skip_mode() != 0
            && (modes.skip
                || modes.read_skip && self.reading
                || modes.left
                || modes.right
                || modes.no_draw
                || self.input.down & self.settings.mask(crate::settings::Keys::Skip) != 0)
    }
    pub fn leaving(&self) -> bool {
        self.skipping() && self.skip_mode() == 2
    }
    pub fn setter<R>(&mut self, now: u64, run: impl FnOnce(&Setter, &mut Stage) -> R) -> R {
        let shared = &self.shared;
        let flag = |index: i32| {
            shared
                .get(&Slot::Named("GlobalFlag".into(), index, false))
                .map_or(0, Value::integer)
        };
        let setter = Setter {
            settings: &self.settings,
            profile: &self.profile,
            flag: &flag,
            now,
        };
        run(&setter, &mut self.stage)
    }
    /// Marks a word as run and says whether it had been before.
    pub fn mark(&mut self, name: &str, word: usize) -> bool {
        let bits = match self.read.get_mut(name) {
            Some(bits) => bits,
            None => self.read.entry(name.to_owned()).or_default(),
        };
        if bits.len() <= word / 64 {
            bits.resize(word / 64 + 1, 0);
        }
        let bit = 1 << (word % 64);
        let before = bits[word / 64] & bit != 0;
        bits[word / 64] |= bit;
        before
    }
    pub fn marked(&self, name: &str, word: usize) -> bool {
        self.read
            .get(name)
            .and_then(|bits| bits.get(word / 64))
            .is_some_and(|bits| bits >> (word % 64) & 1 != 0)
    }
    pub fn found(&self, name: &str) -> Option<Arc<Found>> {
        self.catalog.get(name).flatten()
    }
    pub fn volumes(&self) -> Result<Volumes> {
        self.volumes.clone().context("Yuka volumes are not open")
    }

    pub fn assign(&mut self, slot: Slot, value: Value) -> Result<()> {
        if is_global(&slot) {
            self.system_dirty = true;
        }
        let bank = if matches!(slot, Slot::Named(..)) {
            &mut self.shared
        } else {
            &mut self.frame()?.locals
        };
        ensure!(
            bank.len() < 1 << 18 || bank.contains_key(&slot),
            "Yuka variable limit"
        );
        bank.insert(slot, value);
        Ok(())
    }
    /// Gives a finished operation's value to the variable before it.
    pub fn finish(&mut self, value: Option<Value>) -> Result<()> {
        if let Some(frame) = self.frames.last_mut()
            && let Some(slot) = frame.dest.take()
            && let Some(value) = value
        {
            self.assign(slot, value)?;
        }
        Ok(())
    }
    /// The `=` operation: values alternate with operators.
    pub fn expression(&self, pc: usize) -> Result<Option<Value>> {
        let frame = self.frames.last().context("no Yuka script is running")?;
        let count = frame.count(pc)?;
        let mut values = Vec::with_capacity(count / 2 + 1);
        let mut operators = Vec::with_capacity(count / 2);
        for i in 0..count {
            let at = pc + 2 + i;
            if i % 2 == 0 {
                values.push(frame.value(at, &self.shared)?);
            } else {
                let Token::Control(name, _) = frame.script.token(at)? else {
                    bail!("missing YKS operator at word {at}");
                };
                operators.push(name.as_str());
            }
        }
        calculate(&values, &operators)
    }

    /// Enters a script, or a label of the running one.
    pub fn push(&mut self, name: &str, label: Option<&str>, sub: bool) -> Result<Flow> {
        self.call_script(name, label, sub, false)
    }
    /// A jump ends the running script; a call returns to it.
    pub fn call_script(
        &mut self,
        name: &str,
        label: Option<&str>,
        sub: bool,
        jump: bool,
    ) -> Result<Flow> {
        ensure!(self.frames.len() < 64, "Yuka script call limit");
        let key = assets::key(name);
        let Some(script) = self.scripts.get(&key).cloned() else {
            let volumes = self.volumes()?;
            let name = name.to_owned();
            return Ok(Flow::Wait(Wait::Script {
                name: name.clone(),
                label: label.map(str::to_owned),
                sub,
                jump,
                task: self
                    .pool
                    .spawn(move |cancel| volumes.script(&name, &cancel))?,
            }));
        };
        self.enter(name, script, label, sub, jump)?;
        Ok(Flow::NONE)
    }
    pub fn enter(
        &mut self,
        name: &str,
        script: Arc<Script>,
        label: Option<&str>,
        sub: bool,
        jump: bool,
    ) -> Result<()> {
        let pc = match label {
            Some(label) => *script
                .labels
                .get(label)
                .with_context(|| format!("no label {label} in {name}"))?,
            None => 0,
        };
        let key = assets::key(name);
        if self.scripts.len() >= 64 && !self.scripts.contains_key(&key) {
            self.scripts.clear();
        }
        self.scripts.insert(key.clone(), script.clone());
        let mut frame = Frame::new(&key, script, pc, 0);
        frame.sub = sub;
        if let Some(caller) = self.frames.last_mut() {
            frame.skip_mode = caller.skip_mode;
            frame.menu_enabled = caller.menu_enabled;
            frame.sub |= caller.sub;
            if jump {
                self.frames.pop();
            }
        }
        self.frames.push(frame);
        Ok(())
    }
    /// Starts a menu script over a wait; the wait begins again afterwards.
    pub fn shortcut(&mut self, script: &str, at: usize) -> Result<Flow> {
        self.autosave = Some(Arc::new(Checkpoint::take(self, at)?));
        self.frame()?.pc = at;
        // The operation the wait belongs to starts over as well.
        self.waits
            .truncate(self.interrupts.last().map_or(0, |i| i.waits));
        self.push(script, None, true)
    }

    /// The time of this tick.
    pub fn now(&self) -> u64 {
        self.last_tick
    }

    fn execute(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.steps += 1;
        let frame = self.frames.last().context("no Yuka script is running")?;
        let pc = frame.pc;
        if pc >= frame.end() {
            self.leave();
            return Ok(());
        }
        let name = frame.name.clone();
        self.reading = self.mark(&name, pc);
        if self.leaving() {
            self.leave();
            return Ok(());
        }
        let script = self.frame()?.script.clone();
        match script.token(pc)? {
            Token::Variable(_) | Token::Constant(_) => {
                let frame = self.frame()?;
                frame.dest = frame.slot(pc)?;
                frame.pc += 1;
            }
            Token::Control(label, _) => {
                let frame = self.frame()?;
                frame.dest = None;
                frame.pc += 1;
                if label == "else" {
                    frame.skip_block();
                }
            }
            Token::Function(op) => {
                let frame = self.frame()?;
                let count = frame.count(pc)?;
                frame.pc += count + 2;
                if op == "=" {
                    if count > 0 {
                        let value = self.expression(pc)?;
                        self.finish(value)?;
                    }
                    return Ok(());
                }
                if !self.interrupts.is_empty() && !crate::ops::INTERRUPT.contains(&op.as_str()) {
                    return Ok(());
                }
                let frame = &self.frames[self.frames.len() - 1];
                let args = (0..count)
                    .map(|i| frame.value(pc + 2 + i, &self.shared))
                    .collect::<Result<Vec<_>>>()?;
                let label = count > 0 && matches!(script.token(pc + 2)?, Token::Control(..));
                let depth = self.frames.len();
                let flow = self
                    .call(h, op, &args, pc, label)
                    .with_context(|| format!("{op}/{count} at word {pc}"))?;
                match flow {
                    Flow::Done(value) => {
                        // A call has entered another script by now.
                        if self.frames.len() == depth {
                            self.finish(value)?;
                        }
                    }
                    Flow::Wait(wait) => self.waits.push(wait),
                    Flow::Again(wait) => {
                        self.frame()?.pc = pc;
                        self.waits.push(wait);
                    }
                }
            }
        }
        Ok(())
    }
    /// Ends the running script and returns to its caller.
    fn leave(&mut self) {
        self.frames.pop();
        self.halted |= self.frames.is_empty();
    }

    fn settle_modes(&mut self) {
        let wheel = key::WHEEL_UP | key::WHEEL_DOWN | key::MOUSE_MIDDLE;
        let pressed = self.input.pressed;
        let interactive = self.waits.last().is_some_and(Wait::takes_input);
        if !interactive {
            let left = pressed & key::MOUSE_LEFT != 0;
            let right = pressed & key::MOUSE_RIGHT != 0;
            self.modes.left |= left;
            self.modes.right |= right;
            if left || right {
                self.cancel_modes(None);
            }
            if pressed & wheel != 0 {
                self.modes.auto = false;
                self.modes.skip = false;
                self.modes.read_skip = false;
            }
        }
        if self.settings.mode_exclusive {
            if self.modes.skip {
                self.modes.auto = false;
                self.modes.read_skip = false;
            } else if self.modes.read_skip {
                self.modes.auto = false;
            }
        }
    }
    /// A click leaves the modes scripts let it leave, except one toggled now.
    pub fn cancel_modes(&mut self, keep: Option<crate::settings::Button>) {
        use crate::settings::Button;
        let (modes, settings) = (&mut self.modes, &self.settings);
        if settings.cancel_auto && keep != Some(Button::Auto) {
            modes.auto = false;
        }
        if settings.cancel_read_skip && keep != Some(Button::AlreadySkip) {
            modes.read_skip = false;
        }
        if settings.cancel_skip && keep != Some(Button::Skip) {
            modes.skip = false;
        }
    }

    fn watch_clock(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        self.play_ms += now.saturating_sub(self.last_tick).min(1000);
        self.last_tick = now;
        if let Some(query) = &mut self.clock_query {
            match query.poll()? {
                CivilTimeState::Pending => {}
                CivilTimeState::Ready(time) => {
                    self.clock = Some(time);
                    self.clock_at = now;
                    self.clock_query = None;
                }
                _ => self.clock_query = None,
            }
        } else if self.clock.is_none() || now >= self.clock_at + 1000 {
            self.clock_query = Some(h.begin_civil_time(self.client)?);
        }
        Ok(())
    }
    /// The civil time now, from the last sample and the time since.
    pub fn civil(&self, now: u64) -> Option<CivilTime> {
        let sample = self.clock?;
        let ms = sample.unix_ms + now.saturating_sub(self.clock_at) as i64;
        CivilTime::from_unix_ms(self.client, ms, sample.utc_offset_seconds)
    }

    fn watch_window(&mut self, h: &mut dyn HostServices) -> Result<()> {
        const RESIZED: i32 = 5;
        if let Some(full) = h.window_fullscreen(self.client)?
            && full != self.fullscreen
        {
            self.fullscreen = full;
            self.messages.push(RESIZED);
        }
        let now = h.now_ms();
        let hide = self.settings.cursor_hide;
        let shown = self.cursor_wanted
            && (hide <= 0 || now.saturating_sub(self.pointer_moved) < hide as u64);
        if shown != self.cursor_visible {
            self.cursor_visible = shown;
            crate::entry::ui(
                h,
                self.client,
                json!([{"op": "set_cursor_visible", "visible": shown}]),
            )?;
        }
        Ok(())
    }

    pub fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        let now = h.now_ms();
        let at = [input.pointer_x, input.pointer_y];
        if at != self.input.at || input.buttons_pressed != 0 {
            self.pointer_moved = now;
        }
        let down = match h.input_sources(self.client) {
            Ok(sources) => sources.sources.extended_keys,
            Err(Error::Unsupported(_)) => 0,
            Err(error) => return Err(error.into()),
        };
        self.input = Input {
            down: key::join(input.buttons_down, down),
            pressed: key::join(input.buttons_pressed, down & !self.further),
            at,
        };
        self.further = down;
        self.watch_clock(h)?;
        self.sounds.poll(h)?;
        self.watch_window(h)?;
        self.poll_text_box(h)?;
        self.settle_modes();
        let rate = if self.skipping() && self.skip_mode() == 1 {
            f64::from(self.settings.skip_scroll_speed)
        } else {
            1.0
        };
        let mut random = self.random;
        self.stage
            .advance(now, rate, &mut || next_random(&mut random));
        self.random = random;
        self.watch_skip_silence(h)?;
        let mut left = budget.max(1);
        while left > 0 && !self.halted {
            left -= 1;
            let base = self.interrupts.last().map_or(0, |i| i.waits);
            if self.waits.len() > base {
                let mut wait = self.waits.pop().unwrap();
                match self.poll(h, &mut wait)? {
                    Step::Pending => {
                        self.waits.push(wait);
                        break;
                    }
                    Step::Done(value) => {
                        if self.waits.len() == base {
                            self.finish(value)?;
                        } else if let Some(parent) = self.waits.last_mut() {
                            parent.answer(value);
                        }
                    }
                    Step::Resumed => {}
                    Step::Nest(child) => {
                        self.waits.push(wait);
                        self.waits.push(child);
                    }
                    Step::Become(next) => self.waits.push(next),
                }
                continue;
            }
            if let Some(interrupt) = self.interrupts.last() {
                let depth = self.frames.len();
                let done = depth < interrupt.frames
                    || depth == interrupt.frames
                        && self.frames.last().is_some_and(|f| f.pc >= interrupt.end);
                if done {
                    let resume = interrupt.resume;
                    self.interrupts.pop();
                    self.frame()?.pc = resume;
                    continue;
                }
            }
            if self.frames.is_empty() {
                self.halted = true;
                break;
            }
            self.execute(h)?;
        }
        if self.halted {
            self.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        self.sync_modes(now);
        if !self.drawing_stopped {
            self.publish(h, vec![])?;
        }
        Ok(match self.waits.last() {
            Some(wait) if wait.takes_input() => VmYield::WaitForInput,
            _ => VmYield::BudgetExhausted,
        })
    }

    fn watch_skip_silence(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let Some(group) = self.profile.skip_silent_group else {
            return Ok(());
        };
        let held = self.input.down & self.settings.mask(crate::settings::Keys::Skip) != 0;
        let modes = &self.modes;
        let on = self.skip_mode() != 0
            && (modes.skip || modes.read_skip && self.reading || modes.no_draw || held);
        if on != self.sounds.skipping {
            self.sounds.skipping = on;
            let profile = self.profile.clone();
            self.sounds
                .refresh(h, &profile, 0, |sounds, id| sounds.in_group(id, group))?;
        }
        Ok(())
    }

    /// Draws the stage. `before` goes first in the same batch.
    pub fn publish(&mut self, h: &mut dyn HostServices, mut before: Vec<Json>) -> Result<()> {
        if !std::mem::take(&mut self.stage.dirty) && before.is_empty() {
            return Ok(());
        }
        if self.narrow.as_ref().is_none_or(|(face, _)| *face != self.face) {
            // Without measurements the face keeps its own widths.
            let advances = h.text_measurement(self.client).map_or_else(
                |_| BTreeMap::new(),
                |text| compose::narrow_advances(text.as_ref(), &self.face),
            );
            self.narrow = Some((self.face.clone(), advances));
        }
        let empty = BTreeMap::new();
        let look = compose::Look {
            narrow: self.narrow.as_ref().map_or(&empty, |(_, list)| list),
            profile: &self.profile,
            face: &self.face,
            offset: self.shake,
        };
        let scene = self.composer.scene(&self.stage, &look);
        before.extend(self.composer.change(scene));
        compose::submit(h, self.client, &before)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        let frame = self.frames.last();
        json!({
            "script": frame.map(|f| &f.name),
            "pc": frame.map(|f| f.pc),
            "depth": self.frames.len(),
            "steps": self.steps,
            "halted": self.halted,
            "wait": self.waits.last().map(Wait::name),
            "waiting_key": matches!(self.waits.last(), Some(Wait::Key(_))),
            "choices": match self.waits.last() {
                Some(Wait::Select(select)) => select.choices(),
                _ => 0,
            },
            "history": self.history.len(),
            "layers": self.stage.layers.len(),
            "text": self.stage.layers.values().any(|layer| layer.visible && layer.has_text()),
            "skipping": self.skipping(),
            "drawing_stopped": self.drawing_stopped,
        })
        .to_string()
        .into_bytes()
    }
    /// Runs one tick of the wait on top.
    fn poll(&mut self, h: &mut dyn HostServices, wait: &mut Wait) -> Result<Step> {
        match wait {
            Wait::Key(wait) => keywait::poll(self, h, wait),
            Wait::Select(wait) => select::poll(self, h, wait),
            Wait::History(wait) => history::poll(self, h, wait),
            Wait::Save(wait) => save::poll(self, h, wait),
            Wait::Load(wait) => save::poll_load(self, h, wait),
            Wait::Game(wait) => game::poll(self, h, wait),
            _ => self.poll_simple(h, wait),
        }
    }
}

pub(crate) fn next_random(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(214_013).wrapping_add(2_531_011);
    *state >> 16 & 0x7fff
}
