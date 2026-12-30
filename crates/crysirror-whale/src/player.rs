// SPDX-License-Identifier: MPL-2.0
//! The loop of the program: time and input, the scripts until they wait, and
//! the picture that comes out.
use crate::{
    Config,
    effects::Frozen,
    files::{Files, Halt, Names, VOLUMES},
    image::{Sheet, Want},
    letters::Pen,
    script::{Book, Line},
    sound::Sounds,
    squirrel::Guests,
    stage::numbered,
    store::Store,
    value::decode,
    world::{Boot, Build, Shot, Stop, World},
};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    image_processing::{ImageJob, ImageProcessState, ImageResource},
    path::{Mount, VfsPath},
    service::{CivilTimeQuery, CivilTimeState, DesktopRequest, EngineQuery, HostServices, InputFrame},
    state::ClientId,
    vm::VmYield,
};
use crysirror_image::cursor::{CursorFrame, CursorImage, decode_cursor};
use crysirror_resource::io::read_all_checked;
use crysirror_tasks::{Task, TaskPool};
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, config: Config, names: Arc<Names>, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    Ended,
}

/// Reads and parses all scripts.
fn boot(names: &Names, storage: Arc<dyn crysirror_core::service::ClientStorage>, cancel: &crysirror_tasks::Cancellation) -> Result<Boot> {
    let folder = format!("{VOLUMES}/0/_script");
    let mut files = storage.list(Mount::Asset, &folder).context("no scripts")?;
    files.sort();
    let (mut book, mut hashes) = (Book::default(), vec![]);
    for name in files {
        cancel.check()?;
        let hash = name.trim_end_matches(".txt").split_once('-').and_then(|(_, hash)| u64::from_str_radix(hash, 16).ok());
        let path = VfsPath::new(Mount::Asset, &format!("{folder}/{name}"))?;
        let bytes = read_all_checked(storage.open_asset(&path)?.as_ref(), 64 << 20, &|| Ok(()))?;
        book.add(&bytes).with_context(|| name.clone())?;
        hashes.push(hash.with_context(|| format!("{name} has no key"))?);
    }
    ensure!(!hashes.is_empty(), "there are no scripts");
    let store = Store::load(storage, names.written.clone(), cancel)?;
    let build = build(&book);
    Ok(Boot { book: Arc::new(book), hashes, build, store })
}
/// The commands the scripts use tell which build they were written for.
fn build(book: &Book) -> Build {
    let lines = book.scripts.iter().flat_map(|script| &script.lines);
    let commands = lines.filter_map(|line| if let Line::Commands(own) = line { Some(own) } else { None }).flatten();
    let (mut late, mut plain) = (0, 0);
    for command in commands {
        match (command.name.as_str(), command.args.len()) {
            ("sp.x" | "sp.xy" | "sp.a" | "sp.o", _) => return Build::Dotted,
            ("sp_aa", 6) | ("sp_axy" | "sp_awh", 7) => late += 1,
            ("sp_aa", 5) | ("sp_axy" | "sp_awh", 6) => plain += 1,
            _ => {}
        }
    }
    if late > plain { Build::Late } else { Build::Plain }
}

impl Vm {
    pub fn starting(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    /// Tells the scripts that the window is to close. False when they have not
    /// even heard of the last time.
    pub fn close(&mut self) -> bool {
        let Self::Running(player) = self else { return false };
        let closing = &mut player.world.borrow_mut().input.closing;
        !std::mem::replace(closing, true)
    }
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("whale", 3, 128)?;
                let names = Arc::new(Names::new(storage.clone(), config.volumes)?);
                let own = names.clone();
                let task = pool.spawn(move |cancel| boot(&own, storage, &cancel))?;
                *self = Self::Starting { client, config, names, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, config, names, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, config, names, pool, task },
                    Some(boot) => {
                        let files = Files::new(names, pool, 1.0);
                        let mut world = World::new(boot, config.canvas, files, Sounds::new(client), h.now_ms());
                        world.pen = Pen::new(h.text_measurement(client).ok().as_deref());
                        if world.old {
                            // Its scripts do not ask for them.
                            world.load_settings()?;
                        }
                        Self::Running(Box::new(Player::new(client, world)))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, &input).with_context(|| player.world.borrow().whereabouts());
                *self = Self::Running(player);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

#[derive(Debug)]
struct Pixels {
    client: ClientId,
    size: [u32; 2],
    rgba: Arc<[u8]>,
    opaque: bool,
}
impl ImageResource for Pixels {
    fn client(&self) -> ClientId {
        self.client
    }
    fn size(&self) -> [u32; 2] {
        self.size
    }
    fn rgba(&self) -> Arc<[u8]> {
        self.rgba.clone()
    }
    fn opaque(&self) -> bool {
        self.opaque
    }
}

const DIALOG: u32 = 1;
const CURSOR: u32 = 1;

pub(crate) struct Player {
    client: ClientId,
    pub world: Rc<RefCell<World>>,
    guests: Guests,
    clock: Option<Box<dyn CivilTimeQuery>>,
    published: Vec<(Weak<Sheet>, String)>,
    /// The picture for a save on its way, with what it shows.
    capture: Option<(ImageJob, Box<Frozen>)>,
    shown: Vec<Json>,
}

impl Player {
    fn new(client: ClientId, world: World) -> Self {
        let world = Rc::new(RefCell::new(world));
        Self { client, world, guests: Guests::default(), clock: None, published: vec![], capture: None, shown: vec![] }
    }
    pub fn diagnostics(&self) -> Vec<u8> {
        let w = self.world.borrow();
        let sprites = w.stage.sprites.len();
        json!({"place": w.whereabouts(), "build": format!("{:?}", w.build), "mode": w.mode(), "sprites": sprites}).to_string().into()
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

    fn tick(&mut self, h: &mut dyn HostServices, input: &InputFrame) -> Result<VmYield> {
        self.watch_clock(h)?;
        {
            let mut w = self.world.borrow_mut();
            let w = &mut *w;
            if w.halted {
                return Ok(VmYield::Halted);
            }
            // The scripts ask for the date before anything else.
            if w.civil.is_none() {
                return Ok(VmYield::BudgetExhausted);
            }
            w.frame += 1;
            w.now = h.now_ms();
            w.stage.now = w.now;
            w.sounds.poll(h, &w.settings, w.now)?;
            w.input.listen(input, w.stage.scale);
            w.store.poll()?;
            w.poll_films(h, self.client)?;
            self.answer_question(h, w)?;
            w.stage.advance(&mut w.files)?;
            let gone = w.stage.fallen();
            w.gone(gone);
        }
        self.photograph(h)?;
        self.run()?;
        self.send(h)?;
        let mut w = self.world.borrow_mut();
        if w.flow.ended {
            w.halted = true;
            w.films.close_all();
            w.drop_films(h, self.client, &[])?;
            w.store.flush()?;
            w.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }
    /// The scripts, until they wait or have had their time.
    fn run(&mut self) -> Result<()> {
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_millis(12) {
            let done = {
                let mut w = self.world.borrow_mut();
                if w.stop == Stop::No { w.run() } else { Ok(true) }
            };
            match done {
                Err(Halt::Fail(error)) => return Err(error),
                Err(Halt::Wait) if self.world.borrow().stop == Stop::No => return Ok(()),
                _ => {}
            }
            if self.world.borrow().flow.ended {
                return Ok(());
            }
            if self.world.borrow().stop == Stop::Squirrel && !self.guests.run(&self.world)? {
                return Ok(());
            }
        }
        Ok(())
    }
    fn answer_question(&self, h: &mut dyn HostServices, w: &mut World) -> Result<()> {
        let Some(question) = &mut w.question else { return Ok(()) };
        if !question.shown {
            question.shown = true;
            let buttons = if question.asks {
                json!([{"id": 1, "label": "はい"}, {"id": 2, "label": "いいえ"}])
            } else {
                json!([{"id": 2, "label": "OK"}])
            };
            w.out.ui.push(json!({"op": "open_dialog", "dialog": {
                "id": DIALOG, "title": "", "message": question.text, "buttons": buttons,
                "default": if question.asks { 1 } else { 2 }, "cancel": 2, "font": "default", "text_size": 18,
            }}));
        } else if question.answer.is_none() {
            let events: Vec<Json> = serde_json::from_slice(&h.query_engine(self.client, EngineQuery::DialogEvents)?)?;
            let answer = events.iter().find(|event| event["kind"] == "dialog_result" && event["widget"]["id"] == DIALOG);
            question.answer = answer.map(|event| event["value"] == 1);
            if question.answer.is_some() {
                w.input.forget();
            }
        }
        Ok(())
    }

    /// Draws the small picture of a save.
    fn photograph(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some((job, _)) = &mut self.capture {
            let shot = match job.poll()? {
                ImageProcessState::Pending => return Ok(()),
                ImageProcessState::Failed(message) => {
                    log::warn!("Whale: a picture of the screen: {message}");
                    Shot::None
                }
                ImageProcessState::Ready(image) => Shot::Ready(image.size(), image.rgba()),
            };
            let mut w = self.world.borrow_mut();
            if matches!(w.shot, Shot::Drawing) {
                w.shot = shot;
            }
            self.capture = None;
        }
        let wanted = {
            let mut w = self.world.borrow_mut();
            match std::mem::replace(&mut w.shot, Shot::Drawing) {
                Shot::Wanted(frozen, size) => Some((frozen, size)),
                other => {
                    w.shot = other;
                    None
                }
            }
        };
        if let Some((frozen, size)) = wanted {
            self.publish(h)?;
            let mut command = json!([{"op": "put", "layer": {
                "id": 1, "order": [0, 0], "rect": [0, 0, size[0], size[1]], "paint": frozen.paint(),
            }}]);
            self.world.borrow_mut().hold_films(h, self.client, &mut command)?;
            let bytes = serde_json::to_vec(&command)?;
            let job = h.begin_detached_layers_image(self.client, size.map(|n| n as u32), [i32::MAX; 2], &bytes)?;
            self.capture = Some((job, frozen));
        }
        Ok(())
    }
    /// Uploads pictures that are new and lets go of those nothing uses.
    fn publish(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let new = std::mem::take(&mut self.world.borrow_mut().files.fresh);
        for weak in new {
            let Some(sheet) = weak.upgrade() else { continue };
            let pixels = Pixels {
                client: self.client,
                size: sheet.pixels.map(|n| n as u32),
                rgba: sheet.take(),
                opaque: sheet.opaque,
            };
            let asset = h.publish_image_resource(self.client, 1, Arc::new(pixels))?.path.relative().to_owned();
            sheet.uploaded(asset.clone());
            self.published.push((weak, asset));
        }
        Ok(())
    }
    fn send(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.publish(h)?;
        let mut w = self.world.borrow_mut();
        let w = &mut *w;
        let mut batch = json!({});
        // While the story is passed over the last picture stays.
        if !w.stage.jump && !w.waking {
            let turning = w.turn.is_some();
            let mut layers = Json::Array(match &w.turn {
                Some(turn) => turn.frame(w.now),
                None => w.scene(),
            });
            w.hold_films(h, self.client, &mut layers)?;
            if !turning && self.capture.is_none() {
                w.free_films(h, self.client)?;
            }
            let Json::Array(layers) = layers else { return Ok(()) };
            let scene = numbered(layers);
            let changed = scene.iter().enumerate().filter(|(i, layer)| self.shown.get(*i) != Some(layer));
            let mut operations: Vec<Json> = changed.map(|(_, layer)| json!({"op": "put", "layer": layer})).collect();
            operations.extend((scene.len()..self.shown.len()).map(|i| json!({"op": "remove", "id": i as u32 + 1})));
            self.shown = scene;
            if !operations.is_empty() {
                batch["layers"] = json!(operations);
            }
        }
        Self::point(w)?;
        let ui = std::mem::take(&mut w.out.ui);
        if !ui.is_empty() {
            batch["ui"] = json!(ui);
        }
        if batch.as_object().is_some_and(|batch| !batch.is_empty()) {
            h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?)?;
        }
        let requests = std::mem::take(&mut w.out.addresses).into_iter().map(|url| DesktopRequest::OpenUrl { url });
        let text = w.out.clipboard.take().map(|text| DesktopRequest::ClipboardWrite { text });
        for request in requests.chain(text) {
            // The answer would only say whether it worked.
            if let Err(error) = h.begin_desktop_request(self.client, request) {
                log::warn!("Whale: {error}");
            }
        }
        if let Some(at) = w.input.warp.take() {
            let [x, y] = at.map(|n| (f64::from(n) * w.stage.scale) as i32);
            if let Err(error) = h.warp_pointer(self.client, x, y) {
                log::debug!("Whale: {error}");
            }
        }
        w.drop_films(h, self.client, &self.shown)?;
        w.sounds.send(h, &w.files, &w.settings)?;
        // What the engine showed until now can go only after the new scene.
        let mut kept = vec![];
        for (sheet, asset) in std::mem::take(&mut self.published) {
            if sheet.strong_count() > 0 {
                kept.push((sheet, asset));
            } else {
                h.release_image_resource(self.client, &asset)?;
            }
        }
        self.published = kept;
        Ok(())
    }
    /// The pointer the settings name.
    fn point(w: &mut World) -> Result<()> {
        let name = w.settings.text("CursorFile").to_vec();
        if name == w.shown_cursor {
            return Ok(());
        }
        let mut select = json!({"kind": "standard", "shape": "default"});
        if !name.is_empty() {
            let ending = name.rsplit(|b| *b == b'.').next().unwrap_or_default().to_ascii_lowercase();
            let cursor = if matches!(&ending[..], b"cur" | b"ani") {
                match w.bytes(&name) {
                    Err(Halt::Wait) => return Ok(()),
                    Err(Halt::Fail(error)) => return Err(error),
                    Ok(bytes) => bytes.map(|bytes| decode_cursor(&bytes)).transpose(),
                }
            } else {
                // Any other picture points with its corner.
                match w.files.sheet(Want::plain(&name)) {
                    Err(Halt::Wait) => return Ok(()),
                    Err(Halt::Fail(error)) => return Err(error),
                    Ok(sheet) => Ok(sheet.map(|sheet| {
                        let image = sheet.copy(sheet.pixels, sheet.pixels.map(|n| (0, n)));
                        CursorImage { frames: vec![CursorFrame { image, hotspot: [0; 2] }], steps: vec![(0, 0)] }
                    })),
                }
            };
            match cursor {
                Ok(None) => log::warn!("Whale: no pointer {}", decode(&name)),
                Err(error) => log::warn!("Whale: {}: {error:#}", decode(&name)),
                Ok(Some(cursor)) => {
                    let frame = |frame: &CursorFrame| {
                        json!({
                            "width": frame.image.width, "height": frame.image.height,
                            "hotspot": frame.hotspot, "rgba": frame.image.rgba,
                        })
                    };
                    let frames: Vec<Json> = cursor.frames.iter().map(frame).collect();
                    let steps: Vec<Json> = cursor.steps.iter().map(|(i, ms)| json!([i, ms])).collect();
                    w.out.ui.push(json!({"op": "define_cursor", "id": CURSOR, "cursor": {"frames": frames, "steps": steps}}));
                    select = json!({"kind": "custom", "id": CURSOR});
                }
            }
        }
        w.out.ui.push(json!({"op": "set_cursor", "cursor": select}));
        w.shown_cursor = name;
        Ok(())
    }
}
