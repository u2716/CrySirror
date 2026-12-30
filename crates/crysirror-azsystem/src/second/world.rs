// SPDX-License-Identifier: MPL-2.0
//! Everything the scripts of all tasks and the program itself share.
use super::{
    adv::Adv,
    block::{self, Block, Table, named, opt},
    flip::{Flip, Turn},
    log::{Log, View},
    object::Object,
    scene::{FAR, Look, Node, Scene, Stage, Upload},
    slots::Slots,
    sound::Sounds,
};
use crate::{
    files::{Answer, Files, Hits},
    store::Store,
    text::Look as Pen,
};
use crysirror_core::service::{CivilTime, buttons};
use serde_json::Value as Json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::{Rc, Weak},
    sync::Arc,
};

/// Numbers of tasks the program itself knows.
pub(crate) mod task {
    pub const MENU: i32 = 11;
    pub const SETTING: i32 = 12;
    pub const LOAD: i32 = 21;
    pub const SAVE: i32 = 22;
    pub const STORY: i32 = 41;
    pub const LOG: i32 = 51;
    pub const FILM: i32 = 61;
    pub const QUICK_SAVE: i32 = 71;
    pub const QUICK_LOAD: i32 = 72;
    pub const QUIT: i32 = 77;
}

/// What a task is told about its buttons.
pub(crate) mod event {
    pub const REFUSED: i32 = -1;
    pub const ENTER: i32 = 0;
    pub const LEAVE: i32 = 1;
    pub const DOWN: i32 = 2;
    pub const UP: i32 = 3;
    pub const CLICK: i32 = 4;
    pub const RIGHT: i32 = 5;
    pub const SCROLL: i32 = 8;
}

/// What tasks ask of the program. They follow in order once every task has
/// had its turn.
#[derive(Clone, Debug)]
pub(crate) enum Request {
    ReleaseAll,
    End(i32, String),
    Push(i32, String),
    Pop,
    Menu,
    Film { id: i32, back: String, film: String, volume: i32 },
    Story { id: i32, nut: String, asb: String, label: String, keep: bool, scene: bool },
    Quit { asks: bool },
    /// Reads the save the position names and goes on with it.
    Load,
}

/// What is left to do, in the order the program would have called it.
pub(crate) enum Order {
    /// Calls a function of a script when it has it.
    Call { vm: u32, name: &'static str, args: Vec<Json>, then: Then },
    /// Tells a task's function about an object of the program.
    Offer { vm: u32, name: &'static str, object: u32, args: Vec<Json> },
    Flip(Turn),
    /// The choices are all there, or none was taken.
    Chosen,
    /// Voices that were waiting for the scripts' permission.
    Speak,
    Attach { slot: (u8, usize), name: String, node: u32 },
    Detach { slot: (u8, usize), stays: bool },
}

/// Where the answer of a call goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Then {
    Nothing,
    /// A number of the story's block.
    Keep(usize),
    /// Whether a person keeps silent.
    Mute(usize),
}

pub(crate) struct Task {
    /// Its number among all tasks so far; its nodes carry it.
    pub key: u32,
    pub id: i32,
    /// The task that was there when it was pushed.
    pub caller: i32,
    pub name: String,
    pub film: Option<super::film::Film>,
}

/// Pointer and keys of the present frame.
#[derive(Default)]
pub(crate) struct Input {
    pub at: [i32; 2],
    pub was: [i32; 2],
    pub down: u64,
    /// Pressed and let go since the last frame.
    pub pressed: u64,
    pub released: u64,
}
impl Input {
    pub fn held(&self, bit: u64) -> bool {
        self.down & bit != 0
    }
    pub fn up(&self, bit: u64) -> bool {
        self.released & bit != 0
    }
    pub fn wheel(&self) -> i32 {
        i32::from(self.pressed & buttons::WHEEL_UP != 0) - i32::from(self.pressed & buttons::WHEEL_DOWN != 0)
    }
    /// Forgets what was struck, so that nothing else hears of it.
    pub fn reset(&mut self) {
        (self.pressed, self.released) = (0, 0);
        self.was = self.at;
    }
}

/// Positions the extra pages keep between tasks.
#[derive(Default)]
pub(crate) struct Gallery {
    pub music: String,
    pub picture: [i32; 2],
    pub pictures: Vec<String>,
    pub scene: [i32; 2],
    pub script: String,
    pub label: String,
    pub thumbnail: [i32; 2],
}

pub(crate) struct World {
    pub now: u64,
    pub size: [i32; 2],
    pub story: Block,
    /// The state as it was at the last place a save goes back to.
    pub kept: Block,
    pub options: Block,
    pub pictures: Table,
    pub scripts: Table,
    pub files: Files,
    pub store: Store,
    pub folder: String,
    pub address: String,
    pub pen: Pen,
    pub sounds: Sounds,
    pub stage: Stage,
    pub objects: BTreeMap<u32, Object>,
    /// Which script an object belongs to, for giving it back.
    pub owners: BTreeMap<u32, u32>,
    pub given_back: Vec<(u32, u32)>,
    next: u32,
    pub tasks: Vec<Task>,
    pub orders: VecDeque<Order>,
    pub events: VecDeque<(u32, i32, i32, i32)>,
    pub requests: VecDeque<Request>,
    /// An object had something to say in this frame.
    pub heard: bool,
    pub flip: Option<Flip>,
    pub stills: super::film::Stills,
    /// The scene as it was last shown.
    pub shown: Scene,
    pub shot: Option<Scene>,
    pub captures: VecDeque<(String, Scene, [i32; 2])>,
    pub capturing: BTreeSet<String>,
    pub input: Input,
    pub adv: Option<Adv>,
    pub log: Log,
    pub view: Option<View>,
    pub slots: Slots,
    pub gallery: Gallery,
    pub uploads: Vec<Weak<Upload>>,
    pub ui: Vec<Json>,
    /// Pages the player is to be shown in a browser.
    pub addresses: Vec<String>,
    pub civil: Option<(CivilTime, u64)>,
    pub halted: bool,
}

/// What a worker read before the first task.
pub(crate) struct Boot {
    pub store: Store,
    pub options: Block,
    pub pictures: Table,
    pub scripts: Table,
}

/// Numbers below this name the program's own groups of functions.
const FIRST: u32 = 100;

impl World {
    pub fn new(config: &super::Config, files: Files, boot: Boot, sounds: Sounds) -> Self {
        Self {
            now: 0,
            size: config.size,
            story: block::story(),
            kept: block::story(),
            options: boot.options,
            pictures: boot.pictures,
            scripts: boot.scripts,
            files,
            store: boot.store,
            folder: config.save.clone(),
            address: config.url.clone(),
            pen: Pen::new("default", None),
            sounds,
            stage: Stage::default(),
            objects: BTreeMap::new(),
            owners: BTreeMap::new(),
            given_back: vec![],
            next: FIRST,
            tasks: vec![],
            orders: VecDeque::new(),
            events: VecDeque::new(),
            requests: VecDeque::new(),
            heard: false,
            flip: None,
            stills: Default::default(),
            shown: Scene::default(),
            shot: None,
            captures: VecDeque::new(),
            capturing: BTreeSet::new(),
            input: Input::default(),
            adv: None,
            log: Log::default(),
            view: None,
            slots: Slots::default(),
            gallery: Gallery { thumbnail: [160, 120], ..Gallery::default() },
            uploads: vec![],
            ui: vec![],
            addresses: vec![],
            civil: None,
            halted: false,
        }
    }
    pub fn number(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
    pub fn top(&self) -> u32 {
        self.tasks.last().map_or(0, |task| task.key)
    }
    /// The number of the task in front.
    pub fn front(&self) -> i32 {
        self.tasks.last().map_or(0, |task| task.id)
    }
    pub fn call(&mut self, vm: u32, name: &'static str, args: Vec<Json>) {
        self.orders.push_back(Order::Call { vm, name, args, then: Then::Nothing });
    }

    /// Adds a thing that is not shown yet.
    pub fn node(&mut self, task: u32, look: Look) -> u32 {
        let id = self.number();
        self.stage.nodes.insert(id, Node::new(task, look));
        id
    }
    /// Adds a thing and shows it.
    pub fn put(&mut self, task: u32, look: Look, at: [i32; 2], z: i32) -> u32 {
        let id = self.node(task, look);
        self.stage.show(id, at, z);
        id
    }
    pub fn object(&mut self, vm: u32, node: Option<(u32, Look)>, object: Object) -> u32 {
        let id = match node {
            Some((task, look)) => self.node(task, look),
            None => self.number(),
        };
        self.objects.insert(id, object);
        self.owners.insert(id, vm);
        id
    }
    pub fn release(&mut self, id: u32) {
        self.stage.nodes.remove(&id);
        if self.objects.remove(&id).is_some()
            && let Some(vm) = self.owners.remove(&id)
        {
            self.given_back.push((vm, id));
        }
    }
    /// Drops everything a task or an attached script made.
    pub fn release_all(&mut self, vm: u32) {
        let own: Vec<u32> = self.owners.iter().filter(|(_, owner)| **owner == vm).map(|(id, _)| *id).collect();
        own.into_iter().for_each(|id| self.release(id));
        self.stage.nodes.retain(|_, node| node.task != vm);
    }

    /// A picture as a drawing. Nothing when there is none of the name.
    pub fn picture(&mut self, name: &str) -> Answer<Option<Look>> {
        if name.is_empty() {
            return Ok(None);
        }
        let picture = self.files.picture(&named(name, "cpb"))?;
        Ok(picture.map(|picture| Look::picture(&picture)))
    }
    pub fn mask(&mut self, name: &str) -> Answer<Option<Arc<Hits>>> {
        self.files.hits(&named(name, "cpb"))
    }
    pub fn upload(&mut self, size: [i32; 2], rgba: Vec<u8>) -> Rc<Upload> {
        let name = format!("azsystem-upload-{}", self.number());
        let upload = Rc::new(Upload { name, size, rgba: RefCell::new(rgba), asset: RefCell::default() });
        self.uploads.push(Rc::downgrade(&upload));
        upload
    }

    pub fn scene(&self) -> Scene {
        self.stage.scene(self.top(), [i32::MIN, i32::MAX])
    }
    pub fn turning(&self) -> bool {
        self.flip.is_some()
    }
    /// Shows the scene as it is now, by a change from the one before.
    pub fn turn(&mut self, turn: Turn) -> Answer {
        if self.flip.is_some() {
            return Ok(());
        }
        let map = match &turn.map {
            name if name.is_empty() || !(18..=19).contains(&turn.kind) => None,
            name => self.files.picture(&named(name, "cpb"))?.map(|picture| picture.asset.clone()),
        };
        let mut flip = Flip::new(turn, map, self.shown.clone(), self.scene(), self.size, self.now);
        if let Some(flip) = &mut flip
            && let Some(levels) = flip.levels()
        {
            flip.set_levels(self.upload(self.size, levels));
        }
        self.flip = flip;
        Ok(())
    }
    pub fn shoot(&mut self, near: i32, far: i32) {
        self.shot = Some(self.stage.scene(self.top(), [near, far.min(FAR)]));
    }

    pub fn play_test(&mut self, name: &str, like: usize, volume: i32) {
        use super::sound::{SYSTEM, Tune};
        let tune = Tune { name, looping: false, volume, fade: 0, free: true };
        self.sounds.play_as(&self.options, SYSTEM, like, tune);
    }

    pub fn save_options(&mut self) {
        let bytes = self.options.write(opt::MAGIC);
        self.store.put(&format!("{}/option.sav", self.folder), bytes);
    }
    /// Label 0 stands for the whole script.
    fn label(&self, script: &str, label: i32) -> Option<(usize, usize)> {
        let row = self.scripts.row(script)?;
        let row = if row < opt::SCRIPT_COUNT { row } else { 0 };
        let label = usize::try_from(label).ok().filter(|n| *n < opt::LABEL_COUNT).unwrap_or(0);
        Some((opt::LABELS + row * opt::LABEL_COUNT + label, row))
    }
    pub fn seen(&self, script: &str, label: i32) -> bool {
        self.label(script, label).is_some_and(|(at, _)| self.options.on(at))
    }
    pub fn see(&mut self, script: &str, label: i32, on: bool) {
        if let Some((at, _)) = self.label(script, label) {
            self.options.set(at, on);
        }
    }
    pub fn selected(&self, script: &str, variable: i32, bit: i32) -> bool {
        self.selection(script, variable).is_some_and(|at| self.options.bit(at, bit as usize & 31))
    }
    pub fn select(&mut self, script: &str, variable: i32, bit: i32, on: bool) {
        if let Some(at) = self.selection(script, variable) {
            self.options.set_bit(at, bit as usize & 31, on);
        }
    }
    fn selection(&self, script: &str, variable: i32) -> Option<usize> {
        let (_, row) = self.label(script, 0)?;
        let variable = usize::try_from(variable).ok().filter(|n| *n < opt::VARIABLE_COUNT).unwrap_or(0);
        Some(opt::SELECTED + 4 * (row * opt::VARIABLE_COUNT + variable))
    }
    pub fn picture_seen(&self, name: &str) -> bool {
        self.pictures.row(name).is_some_and(|row| self.options.on(opt::PICTURES + row % opt::PICTURE_COUNT))
    }
    pub fn see_picture(&mut self, name: &str, on: bool) {
        if let Some(row) = self.pictures.row(name) {
            self.options.set(opt::PICTURES + row % opt::PICTURE_COUNT, on);
        }
    }
    /// The present time as a save file keeps it.
    pub fn stamp(&self) -> [u8; 16] {
        let Some((civil, at)) = &self.civil else { return [0; 16] };
        super::slots::stamp(civil, self.now.saturating_sub(*at))
    }
}
