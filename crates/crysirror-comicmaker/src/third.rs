// SPDX-License-Identifier: MPL-2.0
//! The player of the third generation. Its menus are a script as well, which
//! the library of the runtime brings along.
use crate::{
    block::{Text, decode, encode},
    desk::{Desk, Input, Machine, cursor},
    effect::{Effect, Kind},
    files::{Answer, Halt, Key, Look},
    fonts::Style,
    list::{List, number, split},
    message::{Form, Show, Way},
    panel::Panel,
    sheet::{Art, Picture, Rect, Sheet},
    sound::{MUSIC, SOUND},
    stage::{Active, Anime, Area, BACKGROUND, Dynamic, Dynamics, Jump, Layer, Named, TEXT_LAYER, bitmap, blit, paint},
};
use crysirror_formats_arc::{cm3_files, cm3_save};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

/// Commands in one frame when none of them waits.
const BUDGET: usize = 512;
/// Commands on a page.
const LIMIT: usize = 500;
/// The program draws letters as fast as it can draw its window again.
const LETTER: u64 = 16;
/// Steps of animations.
const TICK: u64 = 500;
const SETTINGS: &str = "c_save00.svi";
/// Dynamic layers of a sign that waits for a key, and of a wait that ended.
const SIGN: i32 = 2002;
const ENDED: i32 = 2000;
const CHOICE: i32 = 2001;
/// Variables that hold how loud music and sounds are.
const VOLUMES: [&str; 2] = ["_musicvolume", "_soundvolume"];
const SYSTEM: &str = "_system";

struct Command {
    name: String,
    values: List,
    level: i32,
}

/// Commands with the lines between one and the one before it.
fn commands(lines: &[String]) -> Vec<Command> {
    let mut out = vec![];
    let mut values = vec![];
    let mut depth = 0;
    for line in lines {
        let Some(name) = line.trim().strip_prefix('@') else {
            values.push(line.as_str());
            continue;
        };
        let name = name.to_ascii_lowercase();
        let level = match name.as_str() {
            "if" => {
                depth += 1;
                depth - 1
            }
            "else" => depth - 1,
            "endif" => {
                depth -= 1;
                depth
            }
            _ => depth,
        };
        out.push(Command { name, values: List::parse(std::mem::take(&mut values)), level });
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Doing {
    #[default]
    Run,
    Wait,
    /// A text appears on a layer.
    Type,
}

/// What a call keeps to come back to.
#[derive(Clone, Debug, Default, PartialEq)]
struct Mode {
    doing: Doing,
    /// Clicks on layers, clicks anywhere or keys, and time end the wait.
    areas: bool,
    any: bool,
    timer: bool,
    time: i32,
    layer: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Place {
    book: String,
    page: String,
    index: usize,
    kept: Option<Mode>,
}

impl Place {
    fn save(&self) -> List {
        let mut own = List::default();
        if let Some(mode) = &self.kept {
            let doing = match mode.doing {
                Doing::Run => 0,
                Doing::Wait => 2,
                Doing::Type => 3,
            };
            own.set("Stack.PlayerMode", doing);
            own.set("Stack.WaitTime", mode.time);
            own.flag("Stack.WaitCancel.ActiveClick", mode.areas);
            own.flag("Stack.WaitCancel.AnykeyClick", mode.any);
            own.flag("Stack.WaitCancel.Timer", mode.timer);
            own.set("Stack.MessageEffect.WindowIndex", 0);
            own.set("Stack.MessageEffect.LayerName", &mode.layer);
        }
        own.set("Stack.BookName", &self.book);
        own.set("Stack.PageName", &self.page);
        own.set("Stack.CommandIndex", self.index);
        own
    }
    fn load(own: &List) -> Self {
        let kept = own.get("Stack.PlayerMode").map(|_| Mode {
            doing: match own.number("Stack.PlayerMode", 0) {
                2 => Doing::Wait,
                // A text that waited for a key begins its page again.
                3 | 4 => Doing::Type,
                _ => Doing::Run,
            },
            areas: own.on("Stack.WaitCancel.ActiveClick", false),
            any: own.on("Stack.WaitCancel.AnykeyClick", false),
            timer: own.on("Stack.WaitCancel.Timer", false),
            time: own.number("Stack.WaitTime", 0),
            layer: own.text("Stack.MessageEffect.LayerName"),
        });
        Self {
            book: own.text("Stack.BookName"),
            page: own.text("Stack.PageName"),
            index: own.number("Stack.CommandIndex", 0).max(0) as usize,
            kept,
        }
    }
}

/// Saves hold the stack from its top, each entry from its end.
fn write_stack(stack: &[Place]) -> String {
    let mut out = String::new();
    for place in stack.iter().rev() {
        let own = place.save().write();
        for line in own.lines().rev() {
            out += line;
            out += "\r\n";
        }
        out += "@StackBorder\r\n";
    }
    out
}
fn read_stack(text: &str) -> Vec<Place> {
    split(text, "@StackBorder").into_iter().rev().map(|lines| Place::load(&List::parse(lines))).collect()
}

enum Busy {
    No,
    Effect(Box<Effect>),
    Sound,
    Input(String),
    /// Whether to load a save of another build, and then the loading.
    Load { file: String, sure: bool },
    Exit,
}

/// A save that a script writes to.
struct Writing {
    name: String,
    files: BTreeMap<String, Vec<u8>>,
}

/// What the lowest layer holds of a game made for the generations before.
struct Stamp {
    art: Art,
    picture: Option<(Arc<Picture>, Rect, [i32; 2])>,
}

pub(crate) struct Third {
    script: Text,
    library: Option<Text>,
    canvas: [i32; 2],
    font: String,
    style: Style,
    legacy: bool,
    /// The library is an older one that keeps its own levels of volume in the
    /// variables for it.
    levels: bool,
    ground: Vec<Stamp>,
    layers: Vec<Layer>,
    dynamics: Dynamics,
    /// The layers and the dynamic layers when the screen was drawn last.
    base: Sheet,
    over: Sheet,
    place: Place,
    commands: Vec<Command>,
    loaded: bool,
    stack: Vec<Place>,
    mode: Mode,
    /// Begin of the last wait for time.
    since: u64,
    tick: u64,
    busy: Busy,
    /// The sign for a key is up.
    sign: bool,
    skip: bool,
    /// Texts are not seen while they are put together.
    direct: bool,
    protect: bool,
    settings: List,
    info: List,
    open: bool,
    writing: Option<Writing>,
    fullscreen: bool,
    begun: bool,
    last: String,
}

fn look(name: &str, transparent: bool, half: bool) -> Look {
    let png = name.to_ascii_lowercase().ends_with(".png");
    let key = if transparent && !png { Key::BottomLeft } else { Key::None };
    Look { key, half: half && !png, png: true }
}

impl Third {
    pub fn new(script: Text, library: Option<Text>, desk: &mut Desk) -> Self {
        let size = |name, default| script.number("Comic", name, default).clamp(1, 8192);
        let canvas = [size("ImageWidth", 640), size("ImageHeight", 480)];
        let settings = desk.store.get(SETTINGS).map(|bytes| decode(bytes)).unwrap_or_default();
        let settings = List::parse(settings.lines());
        for (n, enabled, volume) in
            [(MUSIC, "System.UseMusic", "System.MusicVolume"), (SOUND, "System.UseSound", "System.SoundVolume")]
        {
            desk.sounds.enable(n, settings.on(enabled, true));
            desk.sounds.set_volume(n, settings.number(volume, 100));
            desk.vars.set_value(VOLUMES[n], settings.number(volume, 100));
        }
        desk.vars.around.third = true;
        desk.vars.around.random_max = 1000;
        desk.vars.around.heads = script.heads.clone();
        desk.title = script.text("Comic", "Title", "");
        desk.ui.push(json!({"op": "set_title", "text": desk.title}));
        // From the lowest one up.
        let count = script.number("LayerList", "LayerCount", 1).clamp(1, 4096);
        let own = (1..count).map(|i| script.text("LayerList", &format!("Layer.{i}.LayerName"), "noname"));
        let layers = [String::new(), BACKGROUND.into()].into_iter().chain(own).chain([TEXT_LAYER.into()]);
        let on = |name| script.number("Comic", name, 0) != 0;
        let white = Sheet::filled(canvas, [255; 3]);
        Self {
            canvas,
            font: script.text("Comic", "FontName", "ＭＳ ゴシック"),
            style: Style {
                points: script.number("Comic", "FontSize", 16),
                dpi: script.number("Comic", "FontDPI", 96),
                bold: on("FontTypeBold"), italic: on("FontTypeItalic"),
                ..Style::default()
            },
            legacy: on("LegacyMode"),
            levels: library.as_ref().and_then(|own| own.page(SYSTEM, "_init")).is_some_and(|page| {
                page.iter().any(|line| line.trim() == "ValueCtrl.ValueVar=%_musicvolume%")
            }),
            ground: vec![],
            layers: layers.map(|name| Layer { name, ..Layer::default() }).collect(),
            dynamics: Dynamics::default(),
            base: white.clone(),
            over: Sheet { size: canvas, arts: vec![] },
            place: Place {
                book: script.text("Comic", "StartBook", "スタートブック"),
                page: script.text("Comic", "StartPage", "スタートページ"),
                ..Place::default()
            },
            commands: vec![],
            loaded: false,
            stack: vec![],
            mode: Mode::default(),
            since: desk.now,
            tick: 0,
            busy: Busy::No,
            sign: false,
            skip: false,
            direct: false,
            protect: false,
            settings,
            info: List::default(),
            open: false,
            writing: None,
            fullscreen: false,
            begun: false,
            last: String::new(),
            script,
            library,
        }
    }

    fn begin(&mut self, desk: &mut Desk) -> Answer {
        let opening = self.script.text("Comic", "Opening", "");
        if !opening.is_empty() && opening != "Default" {
            let picture = self.picture(desk, &opening, look(&opening, false, false))?;
            if let (Some(picture), Some(layer)) = (picture, self.layer(BACKGROUND, desk)) {
                (layer.file, layer.picture) = (opening, Some(picture));
            }
        }
        self.begun = true;
        if self.library.is_some() {
            self.call(SYSTEM, "_init", false);
        } else {
            desk.say("コミックライブラリが開けません\nCan't open - \"comicrt3.cml\"");
        }
        self.refresh(desk);
        Ok(())
    }

    fn write_settings(&mut self, desk: &mut Desk) {
        for (n, enabled, volume) in
            [(MUSIC, "System.UseMusic", "System.MusicVolume"), (SOUND, "System.UseSound", "System.SoundVolume")]
        {
            self.settings.flag(enabled, desk.sounds.enabled[n]);
            self.settings.set(volume, desk.sounds.volume(n));
        }
        desk.store.put(SETTINGS, encode(&self.settings.write()));
    }

    fn picture(&self, desk: &mut Desk, name: &str, look: Look) -> Answer<Option<Arc<Picture>>> {
        let picture = desk.files.picture(name, look)?;
        if picture.is_none() {
            desk.say(&format!(
                "画像ファイル「{name}」の読み込みに失敗しました\nこのファイルが存在しないか、このファイルを読み込むためのSusieプラグインが必要です。"
            ));
        }
        Ok(picture)
    }
    fn layer(&mut self, name: &str, desk: &mut Desk) -> Option<&mut Layer> {
        let found = self.layers.iter_mut().skip(1).find(|layer| layer.name == name);
        if found.is_none() {
            desk.say(&format!("debug - error:\n layername not found:{name}"));
        }
        found
    }

    fn refresh(&mut self, desk: &mut Desk) {
        let mut base = Sheet::filled(self.canvas, [255; 3]);
        self.ground.iter().for_each(|stamp| base.draw(stamp.art.clone()));
        for layer in self.layers.iter().filter(|layer| layer.visible) {
            if let Some(art) = layer.art(&mut desk.fonts, self.canvas) {
                base.draw(art);
            }
        }
        self.base = base;
        self.refresh_over(desk);
    }
    fn refresh_over(&mut self, desk: &mut Desk) {
        self.over = Sheet { size: self.canvas, arts: vec![] };
        self.dynamics.draw(&mut self.over, &mut desk.fonts);
    }
    /// The layer whose text has not appeared in full.
    fn typing(&self) -> Option<&str> {
        let kept = self.stack.iter().rev().filter_map(|place| place.kept.as_ref());
        std::iter::once(&self.mode).chain(kept).find(|mode| mode.doing == Doing::Type).map(|mode| mode.layer.as_str())
    }
    fn screen(&self, desk: &mut Desk) -> Sheet {
        let mut out = self.base.clone();
        let typing = self.typing().and_then(|name| self.layers.iter().find(|layer| layer.name == name));
        if let Some(art) = typing.filter(|_| !self.direct || self.sign).and_then(|l| l.art(&mut desk.fonts, self.canvas)) {
            out.draw(art);
        }
        self.over.arts.iter().for_each(|art| out.draw(art.clone()));
        out
    }
    /// The background becomes a part of what is under all layers.
    fn merge(&mut self, desk: &mut Desk) {
        let Some(layer) = self.layers.get(1) else { return };
        let Some(art) = layer.art(&mut desk.fonts, self.canvas) else { return };
        let picture = layer.picture.as_ref().map(|picture| {
            let (source, at) = blit(picture.size, layer.rect(), layer.view, self.canvas);
            (picture.clone(), source, at)
        });
        if art.opaque && art.rect == [0, 0, self.canvas[0], self.canvas[1]] {
            self.ground.clear();
        }
        self.ground.push(Stamp { art, picture });
    }

    fn go(&mut self, book: &str, page: &str) {
        self.place = Place { book: book.into(), page: page.into(), index: 0, kept: None };
        self.loaded = false;
    }
    fn call(&mut self, book: &str, page: &str, keep: bool) {
        let mode = std::mem::take(&mut self.mode);
        self.stack.push(Place { kept: keep.then_some(mode), ..self.place.clone() });
        self.go(book, page);
    }
    fn load_page(&mut self, desk: &mut Desk) {
        let find = |text: &Text| text.page(&self.place.book, &self.place.page).map(commands);
        let found = find(&self.script).or_else(|| self.library.as_ref().and_then(find));
        if found.is_none() {
            let Place { book, page, .. } = &self.place;
            desk.say(&format!("存在しないページへのアクセスが発生しました。\n「{book}」ブック、「{page}」ページ"));
        }
        self.commands = found.unwrap_or_default();
        if self.commands.len() > LIMIT {
            desk.say("１ページあたりのコマンド数が多すぎます");
            self.commands.truncate(LIMIT);
        }
        self.loaded = true;
    }
    /// Goes on after the next command of a block on this level.
    fn leave_block(&mut self, level: i32) -> bool {
        let from = self.place.index.min(self.commands.len());
        let at = self.commands[from..].iter().position(|own| own.level == level);
        if let Some(at) = at {
            self.place.index = from + at + 1;
        }
        at.is_some()
    }

    fn wait(&mut self, desk: &Desk, areas: bool, any: bool, time: Option<i32>) {
        self.mode = Mode { doing: Doing::Wait, areas, any, timer: time.is_some(), ..Mode::default() };
        if let Some(time) = time {
            (self.since, self.mode.time) = (desk.now, time);
        }
    }
    fn ends(&self) -> u64 {
        self.since + self.mode.time.max(0) as u64
    }

    /// Goes on for as long as nothing has to be waited for. False when it has.
    fn may_go_on(&mut self, desk: &mut Desk) -> Answer<bool> {
        match &self.busy {
            Busy::No => {}
            Busy::Exit => return Ok(false),
            Busy::Effect(effect) if !effect.done(desk.now) => return Ok(false),
            Busy::Sound if desk.sounds.playing(SOUND) => return Ok(false),
            Busy::Effect(_) | Busy::Sound => self.busy = Busy::No,
            Busy::Load { .. } => {}
            Busy::Input(name) => {
                let Some((panel, _)) = desk.answer.take() else { return Ok(false) };
                desk.vars.set_string(name, panel.field.unwrap_or_default());
                self.busy = Busy::No;
            }
        }
        if let Busy::Load { file, sure } = &mut self.busy {
            if !*sure {
                let Some((_, button)) = desk.answer.take() else { return Ok(false) };
                *sure = button == 1;
            }
            let (file, sure) = (file.clone(), *sure);
            self.busy = Busy::No;
            if sure {
                let done = self.auto_load(&file, true, desk);
                if matches!(done, Err(Halt::Wait)) {
                    self.busy = Busy::Load { file, sure };
                }
                done?;
            }
            return Ok(matches!(self.busy, Busy::No) && self.mode.doing == Doing::Run);
        }
        match self.mode.doing {
            Doing::Run => {}
            Doing::Wait => {
                if !self.mode.timer || desk.now < self.ends() {
                    return Ok(false);
                }
                self.mode = Mode::default();
                if self.dynamics.remove(ENDED) {
                    self.refresh_over(desk);
                }
            }
            Doing::Type => return self.type_on(desk),
        }
        Ok(true)
    }
    /// Lets the text appear. True when all of it is there.
    fn type_on(&mut self, desk: &mut Desk) -> Answer<bool> {
        let name = self.mode.layer.clone();
        let Some(i) = self.layers.iter().position(|layer| layer.name == name) else {
            self.mode = Mode::default();
            return Ok(true);
        };
        let skip = self.skip;
        let (mark, done) = match &mut self.layers[i].show {
            Some(show) => {
                show.advance(desk.now);
                while skip && !show.done() {
                    show.press(desk.now);
                }
                (show.mark(), show.done())
            }
            None => (None, true),
        };
        if done {
            self.clear_sign(desk);
            self.layers[i].visible = true;
            self.mode = Mode::default();
            self.refresh(desk);
            return Ok(true);
        }
        if let Some(mark) = mark.filter(|_| !self.sign) {
            let file = if mark.page { "_pagewait_char.png" } else { "_keywait_char.png" };
            if let Some(picture) = desk.files.picture(file, look(file, false, false))? {
                let [x, y] = self.layers[i].at;
                let mut own = Dynamic { id: SIGN, anime: Anime::Repeat, count: 2, file: file.into(), ..Dynamic::default() };
                own.set_picture(picture);
                (own.rect[0], own.rect[1]) = (x + mark.at[0], y + mark.at[1] + mark.height - own.rect[3]);
                self.dynamics.0.push(own);
                self.refresh_over(desk);
            }
            self.sign = true;
        }
        Ok(false)
    }
    fn clear_sign(&mut self, desk: &mut Desk) {
        self.sign = false;
        if self.dynamics.remove(SIGN) {
            self.refresh_over(desk);
        }
    }
    /// A click or a key goes on with a text or ends a wait.
    fn press(&mut self, desk: &mut Desk) {
        match self.mode.doing {
            Doing::Wait => self.mode = Mode::default(),
            Doing::Type if self.sign => {
                self.clear_sign(desk);
                let name = &self.mode.layer;
                if let Some(show) = self.layers.iter_mut().find(|l| l.name == *name).and_then(|l| l.show.as_mut()) {
                    show.press(desk.now);
                }
            }
            _ => {}
        }
    }

    fn listen(&mut self, desk: &mut Desk, input: &Input) {
        let idle = matches!(self.busy, Busy::No);
        // Layers for a wait take part only when it ends with a click on them.
        let areas = match self.mode.doing {
            Doing::Wait if idle => Some(self.mode.areas),
            Doing::Type if idle => Some(false),
            _ => None,
        };
        if let Some(waiting) = areas
            && (input.moved || input.click)
            && self.dynamics.hover(input.at, waiting)
        {
            self.refresh_over(desk);
        }
        let any = self.mode.doing == Doing::Type || self.mode.any;
        if input.click {
            self.skip = false;
            let under = self.dynamics.under().filter(|_| areas.is_some()).cloned();
            if let Some(own) = under {
                if own.clears {
                    self.dynamics.remove(own.id);
                }
                self.dynamics.leave();
                match own.jump {
                    Jump::Move => {
                        self.go(&own.book, &own.page);
                        self.press(desk);
                    }
                    Jump::Call => {
                        self.clear_sign(desk);
                        self.call(&own.book, &own.page, false);
                    }
                    Jump::Keep => self.call(&own.book, &own.page, true),
                }
                self.refresh_over(desk);
                return;
            }
        }
        if idle && any && (input.click || input.key) {
            self.press(desk);
        }
    }

    /// The next command. A `Wait` leaves everything as it was.
    fn next(&mut self, desk: &mut Desk) -> Answer {
        if !self.loaded {
            self.load_page(desk);
        }
        let at = self.place.index;
        let Some(command) = self.commands.get(at) else {
            self.busy = Busy::Exit;
            return Ok(());
        };
        let (name, own, level) = (command.name.clone(), command.values.clone(), command.level);
        self.last = name.clone();
        self.place.index = at + 1;
        let done = self.run(&name, &own, level, desk);
        if matches!(done, Err(Halt::Wait)) {
            self.place.index = at;
        }
        done
    }

    fn run(&mut self, name: &str, own: &List, level: i32, desk: &mut Desk) -> Answer {
        let named = |name: &str, default: &str| own.get(name).unwrap_or(default).to_owned();
        match name {
            // Commands that the program knows and passes over.
            "rem" | "endif" | "effect" | "graphicctrl" | "windowshow" => {}
            "if" => {
                if !holds(own, desk) && !self.leave_block(level) {
                    desk.say("ブロック構文エラー\nＩＦコマンドに対応するＥＮＤＩＦがありません");
                }
            }
            "else" => {
                if !self.leave_block(level) {
                    desk.say("ブロック構文エラー\nＥＬＳＥコマンドに対応するＥＮＤＩＦがありません");
                }
            }
            "messagedraw" => self.message(own, desk),
            "graphicdraw" => return self.graphic(own, desk),
            "music" => {
                let file = own.text("Music.FileName");
                if desk.files.names.find(&file)?.is_some() {
                    desk.sounds.play(MUSIC, &file, own.number("Music.Loop", 0));
                }
            }
            "musicstop" => desk.sounds.stop(MUSIC),
            "sound" => {
                let file = own.text("Sound.FileName");
                if desk.files.names.find(&file)?.is_some() && desk.sounds.enabled[SOUND] {
                    if self.protect && desk.sounds.playing(SOUND) {
                        self.place.index -= 1;
                        self.busy = Busy::Sound;
                        return Ok(());
                    }
                    let wait = own.on("Sound.Wait", false);
                    desk.sounds.play(SOUND, &file, 1);
                    self.protect = !wait && own.on("Sound.Protect", true);
                    if wait {
                        self.busy = Busy::Sound;
                    }
                }
            }
            "valuectrl" => {
                let left = value(&named("ValueCtrl.LeftValue", ""), desk);
                let right = value(&named("ValueCtrl.RightValue", ""), desk);
                let calc = own.text("ValueCtrl.Calc");
                let result = match calc.as_str() {
                    "Add" => left.wrapping_add(right),
                    "Sub" => left.wrapping_sub(right),
                    "Mul" => left.wrapping_mul(right),
                    "Div" | "Mod" if right == 0 => {
                        desk.say("debug: error report:\n ０で除算しました");
                        return Ok(());
                    }
                    "Div" => left.wrapping_div(right),
                    "Mod" => left.wrapping_rem(right),
                    _ => left,
                };
                set_value(&own.text("ValueCtrl.ValueVar"), result, desk);
            }
            "stringctrl" => {
                let text = desk.vars.expand_third(&own.text("StringCtrl.Text"));
                set_string(&own.text("StringCtrl.StringVar"), text, desk);
            }
            "layerctrl" => return self.layer_ctrl(own, desk),
            "wait" => {
                let time = own.on("Wait.TimeBreak", false).then(|| own.number("Wait.Time", 0));
                let input = own.on("Wait.InputBreak", false);
                let any = input && named("Wait.Input", "Keypress") != "Clickable";
                self.wait(desk, input, any, time);
            }
            "select" => self.select(own, desk),
            "move" => self.go(&own.text("Move.BookName"), &own.text("Move.PageName")),
            "call" => self.call(&own.text("Call.BookName"), &own.text("Call.PageName"), false),
            "return" => match self.stack.pop() {
                Some(mut place) => {
                    self.mode = place.kept.take().unwrap_or_default();
                    (self.place, self.loaded) = (place, false);
                }
                None => desk.say(
                    "スタックアンダーフローです。\nサブルーチンコールが行われていないのに\n復帰しようとしました。",
                ),
            },
            "dynamiclayer" => return self.dynamic(own, desk),
            "dynamiclayerclear" => {
                self.dynamics.remove(own.number("DynamicLayerClear.AttrID", 0));
                if own.on("DynamicLayerClear.ScrnRefresh", true) {
                    self.refresh_over(desk);
                }
            }
            "stringinput" => {
                let variable = own.text("StringInput.StringVar");
                let current = desk.vars.expand_third(&variable);
                desk.ask(Panel {
                    title: own.text("StringInput.Caption"),
                    message: own.text("StringInput.Text"),
                    field: Some(current),
                    buttons: vec!["OK".into()],
                    ..Panel::default()
                });
                self.busy = Busy::Input(variable.trim_matches('$').to_owned());
            }
            "savectrl" => return self.save_ctrl(own, desk),
            "system" => self.system(own, desk),
            _ => desk.say(&format!("debug error : unknown command - MainLoop_Step()\n@{name}")),
        }
        Ok(())
    }

    fn message(&mut self, own: &List, desk: &mut Desk) {
        let name = own.get("MessageDraw.Layer").unwrap_or(TEXT_LAYER);
        let effect = own.get("MessageDraw.Effect").unwrap_or("Auto") != "None";
        let moves = own.on("MessageDraw.Layer.Move", false);
        let area = |name: &str| own.number(&format!("MessageDraw.Area.{name}"), 0);
        if let Some(layer) = self.layers.last_mut() {
            layer.visible = false;
        }
        let text = desk.vars.expand_third(&own.text("MessageDraw.Text"));
        let (font, style, canvas) = (self.font.clone(), self.style, self.canvas);
        let (direct, merges) = (self.direct, self.legacy && name == BACKGROUND);
        let Some(layer) = self.layer(name, desk) else { return };
        if moves {
            layer.at = [area("Left"), area("Top")];
            layer.size = [area("Width"), area("Height")];
        } else if name == TEXT_LAYER {
            (layer.at, layer.size) = ([0; 2], [0; 2]);
        }
        for i in 0..2 {
            if layer.size[i] <= 0 {
                layer.size[i] = canvas[i];
            }
        }
        let pace = if direct { 0 } else { LETTER };
        let form = Form {
            font,
            style,
            size: layer.size,
            way: if effect { Way::CharPage } else { Way::Cut },
            speeds: [pace; 3],
            speed: pace,
            third: true,
            ..Form::default()
        };
        layer.file.clear();
        layer.picture = None;
        let mut show = Show::new(&text, form, &mut desk.fonts);
        if !effect || merges {
            finish(&mut show, desk.now);
        }
        layer.show = Some(show);
        layer.visible = !effect;
        if merges {
            self.merge(desk);
        }
        self.refresh(desk);
        if effect {
            self.mode = Mode { doing: Doing::Type, layer: name.into(), ..Mode::default() };
        }
    }

    fn graphic(&mut self, own: &List, desk: &mut Desk) -> Answer {
        let on = |name: &str, default| own.on(&format!("GraphicDraw.{name}"), default);
        let area = |name: &str| own.number(&format!("GraphicDraw.Area.{name}"), 0);
        let file = own.text("GraphicDraw.FileName");
        let look = look(&file, on("Transparent", false), on("Translucent", false));
        let picture = self.picture(desk, &file, look)?;
        let name = own.get("GraphicDraw.Layer").unwrap_or(BACKGROUND);
        let legacy = self.legacy;
        let Some(layer) = self.layer(name, desk) else { return Ok(()) };
        let Some(picture) = picture else { return Ok(()) };
        (layer.file, layer.picture, layer.show) = (file, Some(picture), None);
        let mut rect = [area("Left"), area("Top"), area("Width"), area("Height")];
        let moves = on("Layer.Move", false);
        if moves {
            if on("AutoSize", true) {
                (rect[2], rect[3]) = (0, 0);
            }
            (layer.at, layer.size) = ([rect[0], rect[1]], [rect[2], rect[3]]);
        } else {
            rect = layer.rect();
        }
        if !legacy {
            layer.visible = true;
        } else if name == BACKGROUND {
            self.merge(desk);
        }
        let kinds = ["Fadein", "LeftTo", "TopTo", "RndPanel", "Mosaic", "Wave", "Blind", "Square"];
        let effect = own.get("GraphicDraw.EffectType").filter(|effect| kinds.contains(effect)).and_then(Kind::named);
        if let Some(kind) = effect {
            let mut area = if on("EffectAreaLimit", false) { rect } else { [0; 4] };
            for i in 0..2 {
                if area[i + 2] <= 0 {
                    area[i + 2] = self.canvas[i];
                }
            }
            let old = self.screen(desk);
            self.refresh(desk);
            let new = self.screen(desk);
            self.busy = Busy::Effect(Box::new(Effect::new(kind, area, old, new, desk.now, true)));
        }
        if on("ScrnRefresh", true) {
            if let Some(layer) = self.layers.last_mut() {
                layer.visible = false;
            }
            self.refresh(desk);
        }
        Ok(())
    }

    fn layer_ctrl(&mut self, own: &List, desk: &mut Desk) -> Answer {
        let on = |name: &str, default| own.on(&format!("Layer.{name}"), default);
        let file = own.get("Layer.Image.FileName").unwrap_or("Clear").to_owned();
        let changes = on("Image.Change", false);
        let picture = if changes && file != "Clear" {
            self.picture(desk, &file, look(&file, false, false))?
        } else {
            None
        };
        let mut pair = |change: &str, names: [&str; 2]| {
            let of = |name: &str| own.text(&format!("Layer.{name}"));
            on(change, false).then(|| names.map(|name| value(&of(name), desk)))
        };
        let at = pair("Pos.Change", ["Pos.Left", "Pos.Top"]);
        let size = pair("Size.Change", ["Size.Width", "Size.Height"]);
        let view = pair("ViewPos.Change", ["ViewPos.Left", "ViewPos.Top"]);
        if let Some(layer) = self.layer(&own.text("Layer.Name"), desk) {
            if on("Visible.Change", false) {
                layer.visible = on("Visible.Show", true);
            }
            if changes && file == "Clear" {
                layer.file.clear();
                (layer.picture, layer.show) = (None, None);
            } else if picture.is_some() {
                (layer.file, layer.picture, layer.show, layer.size) = (file, picture, None, [0; 2]);
            }
            layer.at = at.unwrap_or(layer.at);
            layer.size = size.unwrap_or(layer.size);
            layer.view = view.map_or(layer.view, |view| view.map(|n| n.max(0)));
        }
        if on("ScrnRefresh", true) {
            if let Some(layer) = self.layers.last_mut() {
                layer.visible = false;
            }
            self.refresh(desk);
        }
        Ok(())
    }

    fn dynamic(&mut self, own: &List, desk: &mut Desk) -> Answer {
        let text = |name: &str| own.text(&format!("DynamicLayer.{name}"));
        let count = |name: &str, default| own.number(&format!("DynamicLayer.{name}"), default);
        let mut new = Dynamic { font: self.font.clone(), style: self.style, ..Dynamic::default() };
        let mut picture = None;
        match text("Type").as_str() {
            "Image" => {
                let file = text("Image.FileName");
                picture = desk.files.picture(&file, look(&file, false, false))?;
                if picture.is_some() {
                    new.file = file;
                    (new.count, new.divide) = (count("Image.AnimeCount", 1), count("Image.DivideCount", 1));
                    new.rows = ["Disable", "Enable", "Active"].map(|name| count(&format!("ImageIndex.{name}"), 0));
                    if new.count > 1 {
                        new.anime = Named::named(&text("Image.AnimeType"));
                        new.index = i32::from(matches!(new.anime, Anime::Once | Anime::Timer));
                    }
                } else {
                    log::warn!("Comic Maker: no picture {file} for a dynamic layer");
                    new.text = "Image load error - \"\"".into();
                    (new.font, new.style) = (Dynamic::default().font, Dynamic::default().style);
                }
            }
            "Text" => new.text = desk.vars.expand_third(&text("Text.Text")),
            _ => {}
        }
        new.area = Named::named(&text("Clickable.Mode"));
        if new.area != Area::None {
            (new.book, new.page) = (text("Clickable.BookName"), text("Clickable.PageName"));
            new.clears = own.on("DynamicLayer.Clickable.Clear", false);
            new.hand = own.on("DynamicLayer.Clickable.Cursor", true);
            new.jump = match text("Clickable.Move").as_str() {
                "Call" if own.on("DynamicLayer.Clickable.KeepExecuteMode", false) => Jump::Keep,
                "Call" => Jump::Call,
                _ => Jump::Move,
            };
        }
        new.rect = ["Left", "Top", "Width", "Height"].map(|name| value(&text(&format!("Area.{name}")), desk));
        for i in 0..2 {
            if new.rect[i + 2] <= 0 {
                new.rect[i + 2] = self.canvas[i];
            }
        }
        new.id = count("AttrID", 0);
        let active = text("ActiveMode");
        new.active = match active.as_str() {
            "Disable" | "Waiting" | "Always" => Named::named(&active),
            _ if new.area != Area::None => Active::Waiting,
            _ => Active::Disable,
        };
        match picture {
            Some(picture) => new.set_picture(picture),
            None if !new.text.is_empty() => new.set_text(&mut desk.fonts),
            None => {}
        }
        self.dynamics.0.push(new);
        if own.on("DynamicLayer.ScrnRefresh", true) {
            self.refresh_over(desk);
        }
        Ok(())
    }

    fn select(&mut self, own: &List, desk: &mut Desk) {
        let area = |name: &str| own.number(&format!("Select.Area.{name}"), 0);
        let mut rect = [area("Left"), area("Top"), area("Width"), 0];
        if own.on("Select.Area.Import", false)
            && let Some(layer) = self.layer(&own.text("Select.Area.ImportLayer"), desk)
        {
            rect = layer.rect();
        }
        if rect[2] <= 0 {
            rect[2] = self.canvas[0];
        }
        self.dynamics.remove(0);
        let time = own.on("Select.Timeout", false).then(|| own.number("Select.Time", 0)).filter(|time| *time > 0);
        for i in 1..=20 {
            let page = own.text(&format!("Select.Page{i}"));
            if page.is_empty() {
                break;
            }
            let text = desk.vars.expand_third(&own.text(&format!("Select.Text{i}")));
            if text.is_empty() {
                continue;
            }
            let mut new = Dynamic {
                id: CHOICE,
                rect,
                area: Area::All,
                active: Active::Waiting,
                book: self.place.book.clone(),
                page,
                clears: true,
                anime: if time.is_some() { Anime::Timer } else { Anime::None },
                text,
                ..Dynamic::default()
            };
            new.set_text(&mut desk.fonts);
            rect[1] += new.rect[3];
            self.dynamics.0.push(new);
        }
        self.refresh(desk);
        self.wait(desk, true, false, time);
        if time.is_some() && own.on("Select.TimerGauge", true) && self.library.is_some() {
            self.call(SYSTEM, "_timer", true);
        }
    }

    fn system(&mut self, own: &List, desk: &mut Desk) {
        let command = own.text("System.Command");
        let volume = own.number("System.Volume", 100);
        match command.as_str() {
            "MessageSkip" => self.skip = true,
            "MessageEffect" => self.direct = false,
            "MessageDirect" => self.direct = true,
            "MusicEnable" => desk.sounds.enable(MUSIC, true),
            "MusicDisable" => desk.sounds.enable(MUSIC, false),
            "SoundEnable" => desk.sounds.enable(SOUND, true),
            "SoundDisable" => desk.sounds.enable(SOUND, false),
            "MusicVolume" | "SoundVolume" => {
                let n = if command == "MusicVolume" { MUSIC } else { SOUND };
                desk.sounds.set_volume(n, volume);
                if !self.levels {
                    desk.vars.set_value(VOLUMES[n], volume);
                }
            }
            "FullScreen" | "WindowMode" => {
                let full = command == "FullScreen";
                if self.fullscreen != full {
                    self.fullscreen = full;
                    desk.ui.push(json!({"op": "set_fullscreen", "enabled": full}));
                    desk.vars.set_value("_fullscreen", full.into());
                }
            }
            _ => desk.say(&format!("debug: error report:\n不明なシステムコマンド「{command}」が発行されました")),
        }
        if command.starts_with("Music") || command.starts_with("Sound") {
            self.write_settings(desk);
        }
    }

    fn save_ctrl(&mut self, own: &List, desk: &mut Desk) -> Answer {
        let file = own.text("SaveCtrl.FileName");
        let key = own.text("SaveCtrl.Key");
        let read = |desk: &Desk| {
            let bytes = desk.store.get(&file)?;
            cm3_files(bytes).map_err(|error| log::warn!("Comic Maker: save {file}: {error:#}")).ok()
        };
        let info = |files: &BTreeMap<String, Vec<u8>>| {
            files.get("savefile.info").map(|bytes| List::parse(decode(bytes).lines())).unwrap_or_default()
        };
        match own.text("SaveCtrl.Command").as_str() {
            "Open" => {
                self.info = List::default();
                desk.files.set_open(BTreeMap::new());
                if let Some(files) = read(desk) {
                    self.info = info(&files);
                    desk.files.set_open(files.into_iter().map(|(name, bytes)| (name, bytes.into())).collect());
                    self.open = true;
                }
            }
            command @ ("Create" | "Append") => {
                let files = if command == "Append" { read(desk) } else { None }.unwrap_or_default();
                self.info = info(&files);
                desk.files.set_open(BTreeMap::new());
                self.writing = Some(Writing { name: file, files });
                self.open = true;
            }
            "Close" => self.close(desk)?,
            "LoadValue" => {
                let list = if self.open { &self.info } else { &self.settings };
                let (found, variable) = (list.text(&key), own.text("SaveCtrl.Variable"));
                match variable.chars().next() {
                    Some('%') => set_value(&variable, number(&found).unwrap_or(0), desk),
                    Some('$') => set_string(&variable, found, desk),
                    _ => desk.say("セーブコントロール：\n代入先の変数名が不正です"),
                }
            }
            "SaveValue" => {
                let value = desk.vars.expand_third(&own.text("SaveCtrl.Value"));
                if self.open {
                    self.info.set(&key, value);
                } else {
                    self.settings.set(&key, value);
                    self.write_settings(desk);
                }
            }
            "AutoSave" => self.auto_save(&file, desk)?,
            "AutoLoad" => return self.auto_load(&file, false, desk),
            command => log::warn!("Comic Maker: unknown save command {command}"),
        }
        Ok(())
    }
    fn close(&mut self, desk: &mut Desk) -> anyhow::Result<()> {
        desk.files.set_open(BTreeMap::new());
        if let Some(Writing { name, mut files }) = self.writing.take() {
            files.insert("savefile.info".into(), encode(&self.info.write()));
            let files: Vec<(&str, Vec<u8>)> = files.iter().map(|(name, bytes)| (name.as_str(), bytes.clone())).collect();
            desk.store.put(&name, cm3_save(&files)?);
        }
        (self.info, self.open) = (List::default(), false);
        Ok(())
    }

    /// The canvas without texts, without the uppermost layers left out.
    fn sketch(&self, size: [i32; 2], layers: &[Layer]) -> Vec<u8> {
        let mut out = vec![255; (size[0] * size[1] * 3) as usize];
        for (picture, source, at) in self.ground.iter().filter_map(|stamp| stamp.picture.as_ref()) {
            paint(&mut out, size, self.canvas, picture, *source, *at);
        }
        for layer in layers.iter().filter(|layer| layer.visible) {
            if let Some(picture) = &layer.picture {
                let (source, at) = blit(picture.size, layer.rect(), layer.view, self.canvas);
                paint(&mut out, size, self.canvas, picture, source, at);
            }
        }
        out
    }
    fn auto_save(&mut self, file: &str, desk: &mut Desk) -> anyhow::Result<()> {
        let small = [80, 60];
        let under = &self.layers[..self.layers.len() - 1];
        let typing = self.typing().map(str::to_owned);
        let join = |lists: Vec<List>| {
            encode(&lists.iter().map(|list| list.write() + "@LayerBorder\r\n").collect::<String>())
        };
        let layers = self.layers.iter().map(|layer| {
            let hidden = typing.as_deref() == Some(&layer.name) && !layer.name.is_empty();
            Layer { visible: layer.visible && !hidden, ..layer.clone() }.save()
        });
        let mut files = vec![
            ("_smallimage.bmp", bitmap(small, &self.sketch(small, under))),
            ("stack.info", encode(&write_stack(&self.stack))),
            ("layer.info", join(layers.collect())),
            ("dynamiclayer.info", join(self.dynamics.0.iter().rev().map(Dynamic::save).collect())),
        ];
        if self.legacy {
            files.push(("_background.bmp", bitmap(self.canvas, &self.sketch(self.canvas, &[]))));
        }
        if let Some((name, times)) = desk.sounds.music() {
            self.info.set("Music.FileName", name);
            self.info.set("Music.Loop", times);
            self.info.flag("Music.Playing", true);
        } else {
            self.info.set("Music.FileName", "");
            self.info.flag("Music.Playing", false);
        }
        self.info.set("Music.Volume", desk.sounds.volume(MUSIC));
        self.info.set("Sound.Volume", desk.sounds.volume(SOUND));
        let vars = &mut desk.vars;
        let values = vars.values.iter().map(|(name, value)| format!("{name}={value}\r\n")).collect::<String>();
        let strings = vars.strings.iter().map(|(name, value)| format!("{name}={value}\r\n")).collect::<String>();
        files.extend([("valuevar.info", encode(&values)), ("stringvar.info", encode(&strings))]);
        self.info.set("SaveSystem.Version", 1);
        for name in ["ComicID", "BuildID"] {
            self.info.set(&format!("SaveSystem.{name}"), self.script.text("Comic", name, ""));
        }
        let [year, month, day, hour, minute, second] =
            ["@年", "@月", "@日", "@時", "@分", "@秒"].map(|name| vars.value(name));
        let date = format!("{year}/{month:02}/{day:02} {hour}:{minute:02}:{second:02}");
        self.info.set("Supplement.SaveDate", date);
        files.push(("savefile.info", encode(&self.info.write())));
        desk.store.put(file, cm3_save(&files)?);
        Ok(())
    }

    /// `sure` when the player wants a save that another build wrote.
    fn auto_load(&mut self, file: &str, sure: bool, desk: &mut Desk) -> Answer {
        let Some(bytes) = desk.store.get(file).cloned() else { return Ok(()) };
        let files = match cm3_files(&bytes) {
            Ok(files) => files,
            Err(error) => {
                log::warn!("Comic Maker: save {file}: {error:#}");
                return Ok(());
            }
        };
        let text = |name: &str| files.get(name).map(|bytes| decode(bytes)).unwrap_or_default();
        let info = List::parse(text("savefile.info").lines());
        if !files.contains_key("savefile.info") || info.number("SaveSystem.Version", 1) > 1 {
            return Ok(());
        }
        if !sure && info.text("SaveSystem.BuildID") != self.script.text("Comic", "BuildID", "") {
            desk.ask(Panel {
                buttons: vec!["中止".into(), "無視".into()],
                ..Panel::message(
                    &desk.title,
                    "互換性のないセーブファイルを読み込むコマンドが実行されました。\nこのセーブファイルを読み込むと異常動作する場合があります。\n\n意図的にこの操作を行ったのなら継続すべきか判断してください。\nそうでなければ、読み込みを中止してください。",
                )
            });
            self.busy = Busy::Load { file: file.into(), sure: false };
            return Ok(());
        }
        let mut stack = read_stack(&text("stack.info"));
        let Some(mut place) = stack.pop() else {
            desk.say("セーブファイルが異常です。スタックの取得に失敗しました。\n処理を続けることができません。");
            self.busy = Busy::Exit;
            return Ok(());
        };
        // First everything that a worker has to read.
        let lists = |name: &str| -> Vec<List> {
            split(&text(name), "@LayerBorder").into_iter().map(|lines| List::parse(lines)).collect()
        };
        let mut layers = self.layers.clone();
        for (layer, own) in layers.iter_mut().zip(lists("layer.info")).skip(1) {
            layer.load(&own);
            if layer.file.is_empty() {
                let form = Form {
                    font: self.font.clone(),
                    style: self.style,
                    size: std::array::from_fn(|i| if layer.size[i] <= 0 { self.canvas[i] } else { layer.size[i] }),
                    way: Way::CharPage,
                    speeds: [LETTER; 3],
                    speed: LETTER,
                    third: true,
                    ..Form::default()
                };
                layer.size = form.size;
                layer.show = Some(Show::new(&own.text("Layer.Text"), form, &mut desk.fonts));
            } else {
                let name = layer.file.clone();
                layer.picture = self.picture(desk, &name, look(&name, false, false))?;
            }
        }
        let mut dynamics = Dynamics::default();
        for own in lists("dynamiclayer.info").iter().rev() {
            let mut own = Dynamic::load(own);
            if (1000..2000).contains(&own.id) || own.id == SIGN {
                continue;
            }
            if !own.file.is_empty() {
                match desk.files.picture(&own.file, look(&own.file, false, false))? {
                    Some(picture) => own.set_picture(picture),
                    None => own.text = "Image load error - \"\"".into(),
                }
            }
            if own.picture.is_none() && !own.text.is_empty() {
                own.set_text(&mut desk.fonts);
            }
            dynamics.0.push(own);
        }
        let mut ground = vec![];
        if self.legacy && let Some(bytes) = files.get("_background.bmp") {
            // Every background needs a name of its own.
            let sum = bytes.iter().fold(0u64, |sum, b| sum.wrapping_mul(1_099_511_628_211) ^ u64::from(*b));
            let name = format!(":background:{sum:x}");
            desk.files.open.entry(name.clone()).or_insert_with(|| bytes.as_slice().into());
            if let Some(picture) = desk.files.picture(&name, look(&name, false, false))? {
                let whole = [0, 0, picture.size[0], picture.size[1]];
                ground.push(Stamp { art: Art::picture(&picture, [0; 2]), picture: Some((picture, whole, [0; 2])) });
            }
        }
        let mode = place.kept.take().unwrap_or_default();
        for layer in layers.iter_mut().skip(1) {
            let types = mode.doing == Doing::Type && mode.layer == layer.name;
            layer.visible &= !types;
            if let Some(show) = layer.show.as_mut().filter(|_| !types) {
                // Only the page that was there comes back.
                show.advance(desk.now);
                while !show.done() && show.mark().is_none_or(|mark| !mark.page) {
                    show.press(desk.now);
                }
            }
        }
        (self.layers, self.dynamics, self.ground, self.stack) = (layers, dynamics, ground, stack);
        self.sign = false;
        self.since = desk.now;
        desk.sounds.stop(SOUND);
        desk.sounds.set_volume(MUSIC, info.number("Music.Volume", 100));
        desk.sounds.set_volume(SOUND, info.number("Sound.Volume", 100));
        let music = info.text("Music.FileName");
        let music = music.rsplit('\\').next().unwrap_or_default();
        if !music.is_empty() && info.on("Music.Playing", false) {
            desk.sounds.play(MUSIC, music, info.number("Music.Loop", 0));
        } else {
            desk.sounds.stop(MUSIC);
        }
        let values = List::parse(text("valuevar.info").lines());
        desk.vars.values = values.0.into_iter().map(|(name, value)| (name, number(&value).unwrap_or(0))).collect();
        desk.vars.strings = List::parse(text("stringvar.info").lines()).0.into_iter().collect();
        (self.place, self.mode, self.loaded) = (place, mode, false);
        self.info = List::default();
        if self.library.is_some() {
            self.call(SYSTEM, "_reload", true);
        }
        self.refresh(desk);
        Ok(())
    }
}

/// Shows all of the first page.
fn finish(show: &mut Show, now: u64) {
    show.advance(now);
    while !show.done() && show.mark().is_none() {
        show.press(now);
    }
}

/// A number, or a variable with a percent sign on both sides.
fn value(text: &str, desk: &mut Desk) -> i32 {
    if text.starts_with('%') { desk.vars.number(text) } else { number(text).unwrap_or(0) }
}
fn inner<'a>(name: &'a str, mark: char) -> Option<&'a str> {
    let rest = name.strip_prefix(mark)?;
    Some(rest.strip_suffix(mark).unwrap_or(rest))
}
fn set_value(name: &str, value: i32, desk: &mut Desk) {
    match inner(name, '%') {
        Some(own) => desk.vars.set_value(own, value),
        None => desk.say(&format!("debug - TVariableCtrl::Set_Value()\nsyntax error : VarName={name}")),
    }
}
fn set_string(name: &str, text: String, desk: &mut Desk) {
    match inner(name, '$') {
        Some(own) => desk.vars.set_string(own, text),
        None => desk.say(&format!("debug - TVariableCtrl::Set_Text()\nsyntax error : VarName={name}")),
    }
}

fn holds(own: &List, desk: &mut Desk) -> bool {
    let compare = own.get("if.Compare").unwrap_or("Equal");
    let (one, two) = (own.text("if.Variable1"), own.text("if.Variable2"));
    if own.get("if.VariableType").unwrap_or("Value") == "Value" {
        let (one, two) = (value(&one, desk), value(&two, desk));
        match compare {
            "Equal" => one == two,
            "Unequal" => one != two,
            "Up" => one < two,
            "Down" => one > two,
            "UpEqual" => one <= two,
            "DownEqual" => one >= two,
            _ => false,
        }
    } else {
        let (one, two) = (desk.vars.expand_third(&one), desk.vars.expand_third(&two));
        match compare {
            "Equal" => one == two,
            "Unequal" => one != two,
            "in" => !two.is_empty() && one.contains(&two),
            _ => false,
        }
    }
}

impl Machine for Third {
    fn canvas(&self) -> [i32; 2] {
        self.canvas
    }
    fn step(&mut self, desk: &mut Desk, input: &Input) -> Answer {
        if !self.begun {
            self.begin(desk)?;
        }
        self.listen(desk, input);
        for _ in 0..BUDGET {
            if desk.now > self.tick {
                self.tick = desk.now + TICK;
                let left = match self.mode.timer {
                    true if desk.now > self.ends() => i64::MAX,
                    true => (self.ends() - desk.now) as i64 / 1000,
                    false => 0,
                };
                if self.dynamics.tick(left) {
                    self.refresh_over(desk);
                }
            }
            if !desk.questions.is_empty() {
                break;
            }
            // What has been done stays done while a file is read.
            let done = match self.may_go_on(desk) {
                Ok(true) => self.next(desk).map(|()| true),
                other => other,
            };
            match done {
                Ok(true) => {}
                Ok(false) | Err(Halt::Wait) => break,
                Err(error) => return Err(error),
            }
        }
        let hand = self.dynamics.under().is_some_and(|own| own.hand);
        desk.set_cursor(if hand { cursor::AREA } else { cursor::NORMAL });
        Ok(())
    }
    fn effect(&mut self) -> Option<&mut Effect> {
        match &mut self.busy {
            Busy::Effect(effect) => Some(effect),
            _ => None,
        }
    }
    fn scene(&mut self, desk: &mut Desk) -> Sheet {
        match &self.busy {
            Busy::Effect(effect) => effect.frame(desk.now),
            _ => self.screen(desk),
        }
    }
    fn finished(&self) -> bool {
        matches!(self.busy, Busy::Exit)
    }
    fn describe(&self) -> Json {
        let state = match (&self.busy, self.mode.doing) {
            (Busy::Effect(_), _) => "effect",
            (Busy::Sound, _) => "sound",
            (Busy::Input(_) | Busy::Load { .. }, _) => "question",
            (Busy::Exit, _) => "exit",
            (Busy::No, Doing::Run) => "run",
            (Busy::No, Doing::Wait) => "wait",
            (Busy::No, Doing::Type) => "message",
        };
        json!({
            "book": self.place.book, "page": self.place.page, "index": self.place.index,
            "command": self.last, "state": state, "calls": self.stack.len(),
        })
    }
}

#[cfg(test)]
#[path = "third_tests.rs"]
mod tests;
