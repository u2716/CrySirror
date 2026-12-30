// SPDX-License-Identifier: MPL-2.0
//! The loop of the program: runs the scripts of its tasks, does what they
//! ask for, and shows the picture of the task in front.
use super::{
    Config,
    adv::{Reel, State},
    block::{self, Block, Table, at, opt},
    film::{self, Film},
    natives::{self, Caller},
    object::Object,
    scene::{Look, Scene, Upload},
    sound::Sounds,
    world::{Boot, Order, Request, Task as Screen, Then, World, task},
};
use crate::{
    files::{Answer, Files, Halt, Names},
    player::Pixels,
    script::decode,
    stage::Composer,
    store::Store,
    text::Look as Pen,
};
use anyhow::{Context, Result, anyhow, bail};
use crysirror_core::{
    image_processing::{ImageJob, ImageProcessState},
    service::{CivilTimeQuery, CivilTimeState, DesktopRequest, HostServices, InputFrame, MediaPhase, buttons as b},
    state::ClientId,
    vm::VmYield,
};
use crysirror_image::bmp_encode::{BmpDepth, encode_bmp};
use crysirror_squirrel::{Argument, Callable, Export, Interpreter};
use crysirror_tasks::{Task, TaskPool};
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    rc::{Rc, Weak},
    sync::Arc,
};

/// Instructions a script may run in one go.
const BUDGET: u64 = 20_000_000;

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, config: Config, names: Arc<Names>, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    Ended,
}

impl Vm {
    pub fn starting(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("azsystem", 2, 64)?;
                let names = Arc::new(Names::among(storage.clone(), config.roots.clone()));
                let (source, folder) = (names.clone(), config.save.clone());
                let task = pool.spawn(move |cancel| {
                    let table = |name: &str| match source.read(name)? {
                        Some(bytes) => Table::parse(&bytes).with_context(|| name.to_owned()),
                        None => bail!("no {name}"),
                    };
                    let store = Store::load(storage, &cancel)?;
                    let found = store.get(&format!("{folder}/option.sav"));
                    let options = found.map(|bytes| Block::read(bytes, opt::MAGIC, opt::SIZE));
                    let options = options.unwrap_or_else(|| Ok(block::options())).unwrap_or_else(|error| {
                        log::warn!("AZ System: option.sav: {error:#}");
                        block::options()
                    });
                    Ok(Boot { store, options, pictures: table("list_cg.tbl")?, scripts: table("list_script.tbl")? })
                })?;
                *self = Self::Starting { client, config, names, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, config, names, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, config, names, pool, task },
                    Some(boot) => {
                        let world = World::new(&config, Files::new(names, pool), boot, Sounds::new(client));
                        Self::Running(Box::new(Player::new(client, &config, world)))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, &input).with_context(|| player.place());
                *self = Self::Running(player);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

struct Script {
    vm: Interpreter,
    /// Functions it has, by name, once they were looked for.
    functions: BTreeMap<&'static str, Option<u32>>,
    name: String,
    /// The picture an attached script moves, and its function that goes on
    /// over many frames.
    object: Option<((u8, usize), u32)>,
    moving: Option<u32>,
}

/// A function that has begun.
struct Job {
    vm: u32,
    job: u32,
    name: &'static str,
    after: After,
}
#[derive(Clone, Copy, PartialEq)]
enum After {
    Then(Then),
    /// Whether the script took the button of a choice.
    Took,
    /// An attached script that wants no picture as its argument.
    Again,
}

/// Steps between tasks, in order.
enum Step {
    Open { key: u32, script: String, object: Option<((u8, usize), u32)> },
    Call(u32, &'static str),
    /// The function of an attached script.
    Own(u32, &'static str),
    Story { loaded: bool, scene: bool },
    BeginStory,
    Suspend,
    Resume,
    Drop(u32),
    Detached((u8, usize), bool),
}

/// Where in a frame a wait for a file came.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Phase {
    Poll,
    Task,
    Objects,
    Update,
    Keys,
}

pub(crate) struct Player {
    client: ClientId,
    world: Rc<RefCell<World>>,
    scripts: BTreeMap<u32, Script>,
    job: Option<Job>,
    plan: VecDeque<Step>,
    phase: Phase,
    /// When attached scripts move again.
    pace: u64,
    clock: Option<Box<dyn CivilTimeQuery>>,
    composer: Composer,
    published: Vec<(Weak<Upload>, String)>,
    capture: Option<(String, Scene, ImageJob)>,
    /// Films on the stage of the story that have shown a picture.
    reels: BTreeMap<u32, (String, bool, bool)>,
    start: String,
    started: bool,
}

impl Player {
    fn new(client: ClientId, config: &Config, world: World) -> Self {
        Self {
            client,
            world: Rc::new(RefCell::new(world)),
            scripts: BTreeMap::new(),
            job: None,
            plan: VecDeque::new(),
            phase: Phase::Poll,
            pace: 0,
            clock: None,
            composer: Composer::default(),
            published: vec![],
            capture: None,
            reels: BTreeMap::new(),
            start: config.start.clone(),
            started: false,
        }
    }
    fn place(&self) -> String {
        let world = self.world.borrow();
        let task = world.tasks.last().map_or("no task", |task| &task.name);
        format!("{task} {}", world.story_place())
    }
    fn watch_clock(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut w = self.world.borrow_mut();
        if let Some(query) = &mut self.clock {
            match query.poll()? {
                CivilTimeState::Pending => {}
                CivilTimeState::Ready(time) => {
                    let now = w.now;
                    w.civil = Some((time, now));
                    self.clock = None;
                }
                _ => self.clock = None,
            }
        } else if w.civil.as_ref().is_none_or(|(_, at)| w.now >= at + 60_000) {
            self.clock = Some(h.begin_civil_time(self.client)?);
        }
        Ok(())
    }
    fn listen(&mut self, input: &InputFrame) {
        let mut w = self.world.borrow_mut();
        let keeps = self.phase != Phase::Poll;
        let own = &mut w.input;
        let struck = input.buttons_down & !own.down | input.buttons_pressed;
        let gone = own.down & !input.buttons_down | input.buttons_pressed & !input.buttons_down;
        if !keeps {
            (own.was, own.pressed, own.released) = (own.at, 0, 0);
        }
        own.at = [input.pointer_x, input.pointer_y];
        own.pressed |= struck;
        own.released |= gone;
        own.down = input.buttons_down;
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, input: &InputFrame) -> Result<VmYield> {
        if self.world.borrow().halted {
            return Ok(VmYield::Halted);
        }
        {
            let mut w = self.world.borrow_mut();
            w.now = h.now_ms();
            if !self.started {
                let measure = h.text_measurement(self.client).ok();
                w.pen = Pen::new("default", measure.as_deref());
                if w.options.on(opt::SCREEN) {
                    w.ui.push(json!({"op": "set_fullscreen", "enabled": true}));
                }
            }
            let now = w.now;
            w.sounds.poll(h, now)?;
            w.store.poll()?;
        }
        if !self.started {
            self.started = true;
            let start = self.start.clone();
            self.screen(0, 0, start);
        }
        self.watch_clock(h)?;
        self.listen(input);
        self.photograph(h)?;
        let whole = match self.advance(h) {
            Err(Halt::Wait) => false,
            Err(Halt::Fail(error)) => return Err(error),
            Ok(()) => true,
        };
        self.send(h, whole)?;
        let mut w = self.world.borrow_mut();
        if w.halted {
            w.save_options();
            w.store.flush()?;
            w.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    /// One frame of the task in front.
    fn advance(&mut self, h: &mut dyn HostServices) -> Answer {
        {
            let mut w = self.world.borrow_mut();
            let (now, hurries) = (w.now, w.input.up(b::MOUSE_LEFT | b::CTRL | b::SPACE | b::ENTER));
            if let Some(flip) = &mut w.flip {
                if !flip.advance(now) || hurries {
                    w.flip = None;
                }
                drop(w);
                // The rest of what brought the picture still goes on.
                return self.settle();
            }
            if w.sounds.hold > now {
                return Ok(());
            }
        }
        self.settle()?;
        if self.phase == Phase::Poll {
            let mut w = self.world.borrow_mut();
            if w.turning() {
                return Ok(());
            }
            w.heard = false;
            w.poll_objects();
            self.phase = Phase::Task;
        }
        // A picture that turns ends the frame of its task.
        let turning = |own: &Self| own.world.borrow().turning();
        if self.phase == Phase::Task {
            self.run_task(h)?;
            self.settle()?;
            self.phase = Phase::Objects;
        }
        let (top, tells) = {
            let w = self.world.borrow();
            (w.top(), w.adv.as_ref().is_some_and(|adv| adv.vm == w.top()))
        };
        if self.phase == Phase::Objects {
            if tells && !turning(self) {
                self.move_objects()?;
                self.settle()?;
            }
            self.phase = Phase::Update;
            if !turning(self) && self.scripts.contains_key(&top) {
                self.plan.push_back(Step::Call(top, "OnUpdate"));
            }
        }
        if self.phase == Phase::Update {
            self.settle()?;
            self.phase = Phase::Keys;
        }
        if tells && !turning(self) {
            let mut w = self.world.borrow_mut();
            if w.top() == top && !w.heard {
                w.story_keys()?;
                w.input.reset();
            }
        }
        self.settle()?;
        self.phase = Phase::Poll;
        Ok(())
    }
    fn run_task(&mut self, h: &mut dyn HostServices) -> Answer {
        self.reel(h)?;
        for _ in 0..256 {
            {
                let mut w = self.world.borrow_mut();
                if w.turning() {
                    return Ok(());
                }
                let top = w.top();
                if let Some(mut film) = w.tasks.last_mut().and_then(|task| task.film.take()) {
                    let done = film.tick(&mut w, h, self.client);
                    if let Some(task) = w.tasks.last_mut() {
                        task.film = Some(film);
                    }
                    return done;
                }
                if w.view.as_ref().is_some_and(|view| view.task == top) {
                    w.tick_log()?;
                }
                if w.adv.as_ref().is_none_or(|adv| adv.vm != top) {
                    return Ok(());
                }
                w.tick_story()?;
                if w.orders.is_empty() {
                    return Ok(());
                }
            }
            // The story goes on once the scripts it told something are done.
            self.settle()?;
            let w = self.world.borrow();
            let runs = w.adv.as_ref().is_some_and(|adv| adv.vm == w.top() && adv.state == State::Run);
            if !runs {
                return Ok(());
            }
        }
        Ok(())
    }
    /// Films on the stage of the story.
    fn reel(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut w = self.world.borrow_mut();
        let wanted = w.adv.as_mut().map(|adv| std::mem::take(&mut adv.reels));
        if wanted.is_none() {
            for slot in std::mem::take(&mut self.reels).into_keys() {
                film::close(&mut w, h, self.client, film::STORY + slot)?;
            }
        }
        for reel in wanted.into_iter().flatten() {
            match reel {
                Reel::Close { slot } => {
                    if self.reels.remove(&slot).is_some() {
                        film::close(&mut w, h, self.client, film::STORY + slot)?;
                    }
                }
                Reel::Open { slot, name, looping } => {
                    match film::open(&mut w, h, self.client, film::STORY + slot, &name, looping, 0.0)? {
                        Some(film) => {
                            self.reels.insert(slot, (film.asset, film.looping, false));
                        }
                        None => w.reel_ended(slot),
                    }
                }
            }
        }
        let mut over = vec![];
        for (slot, (asset, looping, shown)) in &mut self.reels {
            let info = h.media_info(self.client, film::STORY + slot)?;
            if !*shown && info.published_frames > 0 {
                *shown = true;
                w.show_reel(*slot, asset, info.size.unwrap_or([16; 2]).map(|n| n as i32));
            }
            let going = matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing);
            if !going && !(*looping && info.phase == MediaPhase::Ended) {
                over.push(*slot);
            }
        }
        for slot in over {
            self.reels.remove(&slot);
            film::close(&mut w, h, self.client, film::STORY + slot)?;
            w.reel_ended(slot);
        }
        Ok(())
    }
    /// Attached scripts have a rhythm of their own.
    fn move_objects(&mut self) -> Answer {
        let now = self.world.borrow().now;
        if self.pace > now {
            return Ok(());
        }
        self.pace = if self.pace + 17 > now { self.pace + 17 } else { now + 17 };
        let keys: Vec<u32> = self.scripts.iter().filter(|(_, own)| own.object.is_some()).map(|(key, _)| *key).collect();
        for key in keys {
            let Some(script) = self.scripts.get_mut(&key) else { continue };
            let Some((slot, ticket)) = script.object else { continue };
            let job = match script.moving.take() {
                Some(job) => job,
                None => {
                    let Some(function) = script.function("OnObjUpdate") else { continue };
                    script.start_own(function, ticket)?
                }
            };
            let done = match script.vm.step_typed(job, &Json::Null, BUDGET) {
                Err(error) if wants_none(&error) => {
                    let function = script.function("OnObjUpdate").context("a function went away")?;
                    let job = script.vm.fork_callable(Callable::Closure(function), &[])?;
                    script.vm.step_typed(job, &Json::Null, BUDGET).map(|done| (job, done))
                }
                done => done.map(|done| (job, done)),
            };
            let (job, (paused, value)) = done.with_context(|| format!("{} OnObjUpdate", script.name))?;
            if paused {
                script.moving = Some(job);
            } else if !truth(&value) {
                let stays = false;
                self.world.borrow_mut().orders.push_back(Order::Detach { slot, stays });
            }
        }
        Ok(())
    }

    // Tasks and what they ask for.

    /// Does everything that is due. Waits when a file is not there yet.
    fn settle(&mut self) -> Answer {
        for _ in 0..100_000 {
            if self.job.is_some() {
                self.run()?;
                self.give_back();
                continue;
            }
            let order = self.world.borrow_mut().orders.pop_front();
            if let Some(order) = order {
                self.order(order)?;
                continue;
            }
            if let Some(step) = self.plan.pop_front() {
                if let Err(halt) = self.step(&step) {
                    self.plan.push_front(step);
                    return Err(halt);
                }
                continue;
            }
            let (event, top) = {
                let w = self.world.borrow();
                if w.turning() || w.halted {
                    return Ok(());
                }
                (w.events.front().copied(), w.top())
            };
            if let Some((id, kind, first, second)) = event {
                let mut w = self.world.borrow_mut();
                let own = w.view.as_ref().is_some_and(|view| view.task == top) && w.hear_log(id, kind, first)?;
                w.events.pop_front();
                if !own && w.objects.contains_key(&id) {
                    w.call(top, "OnEvent", vec![json!(id), json!(kind), json!(first), json!(second)]);
                }
                continue;
            }
            let request = self.world.borrow_mut().requests.pop_front();
            match request {
                Some(request) => self.request(request)?,
                None => return Ok(()),
            }
        }
        Err(anyhow!("tasks call each other without end").into())
    }
    /// What scripts hold of objects that are gone is of no use to them.
    fn give_back(&mut self) {
        for (vm, id) in std::mem::take(&mut self.world.borrow_mut().given_back) {
            if let Some(script) = self.scripts.get_mut(&vm) {
                script.vm.release_receiver(id);
            }
        }
    }
    fn call(&mut self, vm: u32, name: &'static str, args: &[Argument], after: After) -> Answer {
        let Some(script) = self.scripts.get_mut(&vm) else { return Ok(()) };
        if let Some(function) = script.function(name) {
            let job = script.vm.fork_callable(Callable::Closure(function), args)?;
            self.job = Some(Job { vm, job, name, after });
        }
        Ok(())
    }
    fn run(&mut self) -> Answer {
        let Some(Job { vm, job, name, after }) = self.job.take() else { return Ok(()) };
        let script = self.scripts.get_mut(&vm).context("a script went away")?;
        let value = match script.vm.step_typed(job, &Json::Null, BUDGET) {
            Err(error) if after == After::Again && wants_none(&error) => {
                return self.call(vm, name, &[], After::Then(Then::Nothing));
            }
            Err(error) => return Err(error.context(format!("{} {name}", script.name)).into()),
            Ok((true, _)) if script.vm.waiting(job) => {
                self.job = Some(Job { vm, job, name, after });
                return Err(Halt::Wait);
            }
            Ok((true, _)) => {
                return Err(anyhow!("{} {name} does not come to an end", script.name).into());
            }
            Ok((false, value)) => value,
        };
        let mut w = self.world.borrow_mut();
        match after {
            After::Then(Then::Keep(place)) => {
                let number = match value {
                    Export::Integer(n) => n as i32,
                    Export::Float(n) => n as i32,
                    _ => 0,
                };
                w.story.set_int(place, number);
            }
            After::Then(Then::Mute(person)) => {
                if let Some(adv) = &mut w.adv {
                    adv.mute[person] = truth(&value);
                }
            }
            After::Took => {
                if let Some(adv) = &mut w.adv {
                    adv.taken |= truth(&value);
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn order(&mut self, order: Order) -> Answer {
        match order {
            Order::Call { vm, name, args, then } => {
                let args: Vec<Argument> = args.iter().map(Argument::Data).collect();
                self.call(vm, name, &args, After::Then(then))?;
            }
            Order::Offer { vm, name, object, args } => {
                let mut all = vec![natives::button(object)];
                all.extend(args.iter().map(Argument::Data));
                self.call(vm, name, &all, After::Took)?;
            }
            Order::Flip(turn) => {
                let done = self.world.borrow_mut().turn(turn.clone());
                if matches!(done, Err(Halt::Wait)) {
                    self.world.borrow_mut().orders.push_front(Order::Flip(turn));
                }
                done?;
            }
            Order::Chosen => self.world.borrow_mut().story_chosen(),
            Order::Speak => self.world.borrow_mut().story_speak()?,
            Order::Attach { slot, name, node } => {
                let key = self.world.borrow_mut().number();
                self.plan.push_back(Step::Open { key, script: block::named(&name, "nut"), object: Some((slot, node)) });
                self.plan.push_back(Step::Own(key, "OnObjCreate"));
            }
            Order::Detach { slot, stays } => {
                let own = |script: &Script| script.object.is_some_and(|(place, _)| place == slot);
                if let Some((key, _)) = self.scripts.iter().find(|(_, script)| own(script)) {
                    let key = *key;
                    self.plan.push_back(Step::Own(key, "OnObjRelease"));
                    self.plan.push_back(Step::Detached(slot, stays));
                    self.plan.push_back(Step::Drop(key));
                }
            }
        }
        Ok(())
    }
    fn step(&mut self, step: &Step) -> Answer {
        match step {
            Step::Open { key, script, object } => self.open(*key, script, *object)?,
            Step::Call(vm, name) => self.call(*vm, name, &[], After::Then(Then::Nothing))?,
            Step::Own(vm, name) => {
                let ticket = self.scripts.get(vm).and_then(|script| script.object).map(|(_, ticket)| ticket);
                if let Some(ticket) = ticket {
                    self.call(*vm, name, &[Argument::Receiver(ticket)], After::Again)?;
                }
            }
            Step::Story { loaded, scene } => {
                let mut w = self.world.borrow_mut();
                let top = w.top();
                w.open_story(top, *scene, *loaded);
            }
            Step::BeginStory => self.world.borrow_mut().begin_story()?,
            Step::Suspend => self.world.borrow_mut().suspend_story()?,
            Step::Resume => {
                let mut w = self.world.borrow_mut();
                let world = &mut *w;
                world.sounds.refresh(&world.options, super::sound::MUSIC..super::sound::SYSTEM);
                w.resume_story()?;
            }
            Step::Drop(vm) => {
                self.scripts.remove(vm);
                self.world.borrow_mut().release_all(*vm);
            }
            Step::Detached(slot, stays) => self.world.borrow_mut().detached(*slot, *stays),
        }
        Ok(())
    }
    /// Loads a script and runs its body, which leaves its functions behind.
    fn open(&mut self, key: u32, name: &str, object: Option<((u8, usize), u32)>) -> Answer {
        let bytes = self.world.borrow_mut().files.bytes(name)?.with_context(|| format!("no script {name}"))?;
        let world = self.world.clone();
        let task = if object.is_some() { world.borrow().top() } else { key };
        let by = Caller { vm: key, task };
        let mut vm = Interpreter::with_exports(move |id, args| {
            natives::answer(natives::call(&mut world.borrow_mut(), by, id, &args))
        })?
        .with_narrow_text(|bytes| Ok(decode(bytes)));
        natives::bind(&mut vm)?;
        if let Some((_, ticket)) = object {
            vm.bind("self", natives::sprite(ticket))?;
        }
        let body = vm.load_bytecode(&bytes).with_context(|| name.to_owned())?;
        let job = vm.fork_callable(Callable::Closure(body), &[])?;
        let script = Script { vm, functions: BTreeMap::new(), name: name.to_owned(), object, moving: None };
        self.scripts.insert(key, script);
        self.job = Some(Job { vm: key, job, name: "body", after: After::Then(Then::Nothing) });
        Ok(())
    }

    /// A task with a script of its own on top of the others.
    fn screen(&mut self, id: i32, caller: i32, name: String) {
        let name = block::named(&name, "nut");
        let key = {
            let mut w = self.world.borrow_mut();
            let key = w.number();
            w.tasks.push(Screen { key, id, caller, name: name.clone(), film: None });
            if matches!(id, task::LOAD | task::SAVE) {
                w.slots = Default::default();
            }
            key
        };
        log::debug!("AZ System task {id} {name}");
        self.plan.push_back(Step::Open { key, script: name, object: None });
        self.plan.push_back(Step::Call(key, "OnCreate"));
        self.plan.push_back(Step::Call(key, "OnInit"));
    }
    /// Takes the task in front away.
    fn close(&mut self) -> Option<Screen> {
        let (task, story, objects) = {
            let mut w = self.world.borrow_mut();
            let task = w.tasks.pop()?;
            let story = w.adv.as_ref().is_some_and(|adv| adv.vm == task.key);
            if story {
                w.adv = None;
            }
            w.events.clear();
            w.view.take_if(|view| view.task == task.key);
            let own = |script: &Script| script.object.is_some();
            let objects: Vec<u32> =
                self.scripts.iter().filter(|(_, script)| story && own(script)).map(|(key, _)| *key).collect();
            (task, story, objects)
        };
        for key in objects {
            self.plan.push_back(Step::Own(key, "OnObjRelease"));
            self.plan.push_back(Step::Drop(key));
        }
        debug_assert!(!story || task.film.is_none());
        if self.scripts.contains_key(&task.key) {
            self.plan.push_back(Step::Call(task.key, "OnRelease"));
        }
        self.plan.push_back(Step::Drop(task.key));
        Some(task)
    }
    fn close_all(&mut self) {
        while self.close().is_some() {}
        self.world.borrow_mut().requests.clear();
    }
    /// The task in front rests while another one is.
    fn suspend(&mut self) {
        let w = self.world.borrow();
        let top = w.top();
        if w.adv.as_ref().is_some_and(|adv| adv.vm == top) {
            self.plan.push_back(Step::Suspend);
        }
        if top != 0 {
            self.plan.push_back(Step::Call(top, "OnSuspend"));
        }
    }
    fn request(&mut self, request: Request) -> Answer {
        log::debug!("AZ System {request:?}");
        let front = self.world.borrow().front();
        match request {
            Request::ReleaseAll => self.close_all(),
            Request::End(id, name) => {
                let caller = self.close().map_or(0, |task| task.caller);
                self.screen(id, caller, name);
            }
            Request::Push(id, name) => {
                self.suspend();
                self.screen(id, front, name);
            }
            Request::Pop => {
                self.close();
                let w = self.world.borrow();
                let top = w.top();
                if top != 0 {
                    self.plan.push_back(Step::Call(top, "OnResume"));
                    if w.adv.as_ref().is_some_and(|adv| adv.vm == top) {
                        self.plan.push_back(Step::Resume);
                    }
                }
            }
            Request::Menu => {
                self.world.borrow_mut().sounds.stop_all();
                self.close_all();
                self.screen(task::MENU, 0, "sq_menu".into());
            }
            Request::Film { id, back, film, volume } => {
                self.suspend();
                let mut w = self.world.borrow_mut();
                let (key, name) = (w.number(), film.clone());
                let film = Some(Film::new(back, block::named(&film, "mpg"), volume));
                w.tasks.push(Screen { key, id, caller: front, name, film });
            }
            Request::Story { id, nut, asb, label, keep, scene } => {
                self.close_all();
                {
                    let mut w = self.world.borrow_mut();
                    w.sounds.stop_all();
                    w.log.clear();
                    if !keep {
                        w.story = block::story();
                        w.story.set_int(at::DEPTH, 1);
                        w.story.set_text(at::FRAMES + 9, 32, &block::named(&asb, "asb"));
                        w.story.set_text(at::NEXT_LABEL, block::TEXT_SIZE, &label);
                    }
                    w.kept = w.story.clone();
                }
                self.screen(id, 0, nut);
                // The stage of the story is there before its script runs.
                let from = self.plan.iter().rposition(|step| matches!(step, Step::Open { .. })).unwrap_or(0);
                self.plan.insert(from, Step::Story { loaded: keep, scene });
                self.plan.push_back(Step::BeginStory);
            }
            Request::Load => {
                let mut w = self.world.borrow_mut();
                let [page, slot] = w.position();
                match w.slot(page, slot) {
                    Some(Ok(block)) => {
                        w.story = block;
                        w.requests.push_front(Request::Story {
                            id: task::STORY,
                            nut: "sq_adv".into(),
                            asb: String::new(),
                            label: String::new(),
                            keep: true,
                            scene: false,
                        });
                    }
                    Some(Err(error)) => log::warn!("AZ System: save {page}-{slot}: {error:#}"),
                    None => log::warn!("AZ System: no save {page}-{slot}"),
                }
            }
            Request::Quit { asks } => {
                if asks && front < 70 && front != task::FILM && self.world.borrow().options.on(opt::ASK_QUIT) {
                    self.suspend();
                    self.screen(task::QUIT, front, "sq_confirm_quit".into());
                } else {
                    self.world.borrow_mut().halted = true;
                }
            }
        }
        Ok(())
    }

    // The picture.

    /// Has the small pictures of saves drawn.
    fn photograph(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some((name, _, job)) = &mut self.capture {
            let image = match job.poll()? {
                ImageProcessState::Pending => return Ok(()),
                ImageProcessState::Failed(message) => {
                    log::warn!("AZ System: {name}: {message}");
                    None
                }
                ImageProcessState::Ready(image) => Some(image),
            };
            let mut w = self.world.borrow_mut();
            if let Some(image) = image {
                let [width, height] = image.size();
                w.store.put(name, encode_bmp(width, height, &image.rgba(), BmpDepth::Bgr24)?);
            }
            w.capturing.remove(name);
            self.capture = None;
        }
        let next = self.world.borrow_mut().captures.pop_front();
        if let Some((name, scene, size)) = next {
            self.publish(h)?;
            let canvas = self.world.borrow().size;
            let mut command = json!([{"op": "put", "layer": {
                "id": 1, "rect": [0, 0, size[0], size[1]], "paint": scene.paint(canvas),
            }}]);
            {
                let stills = &mut self.world.borrow_mut().stills;
                stills.keep(h, self.client, true)?;
                stills.put(&mut command, false);
            }
            self.name(&mut command);
            let bytes = serde_json::to_vec(&command)?;
            let size = size.map(|n| n.max(1) as u32);
            let job = h.begin_detached_layers_image(self.client, size, [i32::MAX; 2], &bytes)?;
            self.capture = Some((name, scene, job));
        }
        Ok(())
    }
    /// Uploads pixels that are new.
    fn publish(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let new = std::mem::take(&mut self.world.borrow_mut().uploads);
        for weak in new {
            let Some(upload) = weak.upgrade() else { continue };
            let rgba = std::mem::take(&mut *upload.rgba.borrow_mut()).into();
            let pixels = Pixels { client: self.client, size: upload.size.map(|n| n as u32), rgba };
            let asset = h.publish_image_resource(self.client, 1, Arc::new(pixels))?.path.relative().to_owned();
            *upload.asset.borrow_mut() = Some(asset.clone());
            self.published.push((weak, asset));
        }
        Ok(())
    }
    /// Puts the names uploads got in the places of those they were made with.
    fn name(&self, value: &mut Json) {
        if self.published.is_empty() {
            return;
        }
        let live = self.published.iter().filter_map(|(weak, asset)| Some((weak.upgrade()?.name.clone(), asset.clone())));
        replace(value, &live.collect());
    }
    fn send(&mut self, h: &mut dyn HostServices, whole: bool) -> Result<()> {
        let mut batch = json!({});
        let mut films = false;
        if whole {
            let scene = {
                let mut w = self.world.borrow_mut();
                match &w.flip {
                    Some(flip) => flip.frame(),
                    None => {
                        let mut scene = w.scene();
                        if w.top() == 0 {
                            scene.layers = Look::solid(w.size, [0; 3]).paint_layers();
                        }
                        w.shown = scene.clone();
                        scene
                    }
                }
            };
            self.publish(h)?;
            let mut layers = Json::Array(scene.layers);
            self.name(&mut layers);
            let mut w = self.world.borrow_mut();
            if !w.stills.idle() {
                let turning = w.turning();
                films = w.stills.within(&layers, false);
                if films {
                    w.stills.keep(h, self.client, !turning)?;
                    w.stills.put(&mut layers, false);
                }
            }
            drop(w);
            let Json::Array(layers) = layers else { bail!("a scene without layers") };
            let operations = self.composer.change(layers);
            if !operations.is_empty() {
                batch["layers"] = json!(operations);
            }
        }
        let mut w = self.world.borrow_mut();
        let ui = std::mem::take(&mut w.ui);
        if !ui.is_empty() {
            batch["ui"] = json!(ui);
        }
        if batch.as_object().is_some_and(|batch| !batch.is_empty()) {
            h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?)?;
        }
        for url in std::mem::take(&mut w.addresses) {
            // The host answers only to say whether a browser came up.
            if let Err(error) = h.begin_desktop_request(self.client, DesktopRequest::OpenUrl { url }) {
                log::warn!("AZ System: {error}");
            }
        }
        if whole && !w.stills.idle() {
            let used = films || self.capture.is_some() || !w.captures.is_empty();
            w.stills.release(h, self.client, used)?;
        }
        if whole {
            let gone = self.published.extract_if(.., |(weak, _)| weak.strong_count() == 0);
            for (_, asset) in gone {
                h.release_image_resource(self.client, &asset)?;
            }
        }
        let World { sounds, files, .. } = &mut *w;
        sounds.send(h, files)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        let w = self.world.borrow();
        let tasks: Vec<Json> = w.tasks.iter().map(|task| json!([task.id, task.name])).collect();
        json!({
            "tasks": tasks,
            "story": w.adv.as_ref().map(|adv| format!("{:?} {:?} {}", adv.state, adv.mode, w.story_place())),
            "turning": w.turning(),
            "nodes": w.stage.nodes.len(),
            "objects": w.objects.len(),
            "uploads": self.published.len(),
            "waits": self.job.is_some(),
            "buttons": w.objects.iter().filter_map(|(id, object)| {
                let node = w.stage.nodes.get(id).filter(|node| node.registered && node.task == w.top())?;
                matches!(object, Object::Button(_) | Object::Slider(_)).then(|| json!([id, node.at, node.look.size]))
            }).collect::<Vec<_>>(),
        })
        .to_string()
        .into_bytes()
    }
}

impl Script {
    fn function(&mut self, name: &'static str) -> Option<u32> {
        *self.functions.entry(name).or_insert_with(|| self.vm.resolve(name).ok())
    }
    fn start_own(&mut self, function: u32, ticket: u32) -> Result<u32> {
        self.vm.fork_callable(Callable::Closure(function), &[Argument::Receiver(ticket)])
    }
}

fn truth(value: &Export) -> bool {
    !matches!(value, Export::Null | Export::Bool(false) | Export::Integer(0))
}
fn wants_none(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("argument count")
}
fn replace(value: &mut Json, names: &HashMap<String, String>) {
    match value {
        Json::String(text) => {
            if let Some(asset) = names.get(text) {
                asset.clone_into(text);
            }
        }
        Json::Array(list) => list.iter_mut().for_each(|one| replace(one, names)),
        Json::Object(map) => map.values_mut().for_each(|one| replace(one, names)),
        _ => {}
    }
}
