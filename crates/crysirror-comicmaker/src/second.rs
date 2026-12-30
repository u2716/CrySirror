// SPDX-License-Identifier: MPL-2.0
//! The player of the first two generations: windows with two bitmaps each,
//! command lines, and what they leave behind for a save.
use crate::{
    block::{Book, Page, Text, decode, encode},
    csf::{BORDER, CAPTION, Command, GAUGE, Place, bare, layout},
    desk::{Desk, Input, Machine, cursor},
    effect::{Effect, Kind},
    files::{Answer, Halt, Key, Look},
    fonts::Style,
    message::{Form, Show, Way},
    panel::{Entry, Panel},
    sheet::{Art, Rect, Sheet},
    sound::{MUSIC, SOUND},
};
use anyhow::anyhow;
use serde_json::{Value as Json, json};
use std::collections::VecDeque;

/// Commands in one frame when none of them waits.
const BUDGET: usize = 256;
const EFFECTS: [&str; 10] =
    ["FadeIn", "LeftTo", "TopTo", "RndPanel", "Mosaic", "Wave", "ZoomUp", "ZoomDown", "Blind", "Square"];
const SAVES: usize = 10;

/// A part of a window that can be clicked.
#[derive(Clone, Debug)]
struct Area {
    command: Command,
    book: String,
    page: String,
    /// Left, top, right and bottom, all inside.
    place: [i32; 4],
    clears: bool,
    hand: bool,
    calls: bool,
    /// How it looks by itself, under the mouse and when it is clicked.
    looks: [Option<Art>; 3],
    under: bool,
}

struct Window {
    place: Place,
    title: String,
    font: String,
    style: Style,
    shadow: Option<[u8; 3]>,
    /// What shows, and what stays when a message goes.
    front: Sheet,
    back: Sheet,
    old: Sheet,
    /// The back has something that does not show yet.
    ahead: bool,
    visible: bool,
    areas: Vec<Area>,
    /// The areas are answers to a question.
    asks: bool,
    record: Vec<Command>,
}

impl Window {
    /// Shows what was drawn without being shown.
    fn settle(&mut self) {
        if self.ahead {
            self.front = self.back.clone();
        }
    }
    fn restore(&mut self) {
        self.front = self.back.clone();
        self.ahead = false;
    }
    fn draw_areas(&mut self) {
        for area in &mut self.areas {
            area.under = false;
            if let Some(look) = &area.looks[0] {
                self.front.draw(look.clone());
            }
        }
    }
    fn clear_areas(&mut self) {
        self.areas.clear();
        self.asks = false;
        self.restore();
    }
    fn hit(&self, [x, y]: [i32; 2]) -> Option<usize> {
        let inside = |area: &Area| {
            let [x1, y1, x2, y2] = area.place;
            (x1..=x2).contains(&x) && (y1..=y2).contains(&y)
        };
        self.areas.iter().rposition(inside)
    }
    /// Drops what later pictures cover.
    fn prune(&mut self) {
        let covers = |over: &Command, under: &Command| {
            let ([a, b, c, d], [x1, y1, x2, y2]) = (over.place(), under.place());
            over.is("Graphic") && !over.on(3, false) && !over.on(7, false) && a <= x1 && b <= y1 && c >= x2 && d >= y2
        };
        let old = std::mem::take(&mut self.record);
        let kept = |i: usize| !old[i + 1..].iter().any(|over| covers(over, &old[i]));
        self.record = (0..old.len()).filter(|i| kept(*i)).map(|i| old[i].clone()).collect();
    }
}

struct Message {
    window: usize,
    at: [i32; 2],
    show: Show,
    /// A click on an area ends it as well.
    areas: bool,
    record: Option<Command>,
}

enum State {
    Run,
    /// For any click, or only one on an area.
    Click { areas: bool },
    Message(Box<Message>),
    Effect(usize, Box<Effect>),
    Until(u64),
    Sound,
    Save,
    Load,
    Input(String),
    Config,
    Replay(VecDeque<Command>),
    Exit,
}

mod entry {
    pub const SAVE: u32 = 1;
    pub const LOAD: u32 = 2;
    pub const DOCUMENT: u32 = 3;
    pub const CONFIG: u32 = 4;
    pub const HELP: u32 = 5;
    pub const VERSION: u32 = 6;
    pub const EXIT: u32 = 7;
}

pub(crate) struct Second {
    script: Text,
    windows: Vec<Window>,
    /// Windows in the order they were shown.
    order: Vec<usize>,
    canvas: [i32; 2],
    gauge: [i32; 2],
    book: String,
    page: String,
    index: usize,
    stack: Vec<Command>,
    state: State,
    /// Begin, seconds, and whether it shows.
    timer: Option<(u64, i32, bool)>,
    /// Text and list of a save.
    saves: Text,
    save_file: String,
    save_name: String,
    config_file: String,
    file: String,
    speeds: [[u64; 3]; 2],
    /// What blinks where a key is waited for.
    sign: Option<String>,
    select_change: bool,
    default_font: String,
    fullscreen: bool,
    begun: bool,
    /// What went on when the menu was opened.
    before: Option<State>,
    /// The last command, for errors.
    last: String,
}

impl Second {
    pub fn new(script: Text, file: &str, desk: &mut Desk) -> Self {
        let (places, gauge, canvas) = layout(&script);
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let own = script.text("Comic", "SaveFile", "Default");
        // Its folder is not kept, and its extension always is this one.
        let own = own.rsplit(['\\', '/']).next().unwrap_or_default();
        let save_stem = if own == "Default" || own.is_empty() {
            stem
        } else {
            own.rsplit_once('.').map_or(own, |(stem, _)| stem)
        };
        let save_file = format!("{save_stem}.sav");
        let config_file = format!("{stem}.cfg");
        let read = |name: &str| desk.store.get(name).map(|bytes| decode(bytes)).unwrap_or_default();
        let saves = Text::parse(&read(&save_file));
        let config = read(&config_file);
        let setting = |name: &str, default: &str| {
            let line = config.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
            line.unwrap_or(default).trim().to_owned()
        };
        let default_font = setting("System.DefaultFont", "ＭＳ Ｐゴシック");
        let windows = places
            .into_iter()
            .enumerate()
            .map(|(i, place)| {
                let on = |name: &str, default| script.number(place.head, name, default) == 1;
                let size = [place.rect[2], place.rect[3]];
                let white = Sheet::filled(size, [255; 3]);
                let shade = crate::fonts::colour(&script.text(place.head, "FontTypeShadowColor", "clSilver"));
                Window {
                    title: script.text(place.head, "Title", ""),
                    font: script.text(place.head, "FontName", "ＭＳ Ｐゴシック"),
                    style: Style { bold: on("FontTypeBold", 1), italic: on("FontTypeItalic", 0), ..Style::default() },
                    shadow: on("FontTypeShadow", 1).then_some(shade.unwrap_or([192; 3])),
                    front: white.clone(),
                    back: white.clone(),
                    old: white,
                    ahead: false,
                    visible: i == 0,
                    areas: vec![],
                    asks: false,
                    record: vec![],
                    place,
                }
            })
            .collect();
        for (name, value) in script.head("ValueFlag").iter().flat_map(|head| &head.values) {
            desk.vars.values.insert(name.clone(), value.trim().parse().unwrap_or(0));
        }
        for (name, value) in script.head("StringFlag").iter().flat_map(|head| &head.values) {
            desk.vars.strings.insert(name.clone(), value.clone());
        }
        desk.vars.around.random_max = script.number("Comic", "RandomFlagMax", 1000);
        desk.vars.around.heads = script.heads.clone();
        desk.sounds.enable(MUSIC, setting("System.UseMusic", "1") != "0");
        desk.sounds.enable(SOUND, setting("System.UseSound", "1") != "0");
        let fullscreen = setting("System.DisplayChange", "0") == "1";
        if fullscreen {
            desk.ui.push(json!({"op": "set_fullscreen", "enabled": true}));
        }
        desk.title = script.text("Comic", "Title", "コミックプレーヤー２");
        desk.ui.push(json!({"op": "set_title", "text": desk.title}));
        let wait = |name: &str, default| script.number("Comic", name, default).max(0) as u64;
        let sign = script.number("Comic", "ShowKeyWaitChar", 0) == 1;
        Self {
            windows,
            order: vec![],
            canvas,
            gauge,
            book: script.text("Comic", "StartBook", "スタートブック"),
            page: script.text("Comic", "StartPage", "スタートページ"),
            index: 0,
            stack: vec![],
            state: State::Run,
            timer: None,
            saves,
            save_file,
            save_name: String::new(),
            config_file,
            file: file.to_owned(),
            speeds: [
                [wait("MsgLineWaitNormal", 300), wait("MsgLineWaitFast", 60), wait("MsgLineWaitSlow", 500)],
                [wait("MsgCharWaitNormal", 60), wait("MsgCharWaitFast", 20), wait("MsgCharWaitSlow", 120)],
            ],
            sign: sign.then(|| script.text("Comic", "KeyWaitChar", "▼")),
            select_change: script.number("Comic", "SelectChange", 0) == 1,
            default_font,
            fullscreen,
            begun: false,
            before: None,
            last: String::new(),
            script,
        }
    }

    fn write_config(&self, desk: &mut Desk) {
        let flag = |on: bool| i32::from(on);
        let text = format!(
            "System.UseMusic={}\r\nSystem.UseSound={}\r\nSystem.DisplayChange={}\r\nSystem.DefaultFont={}\r\n",
            flag(desk.sounds.enabled[MUSIC]),
            flag(desk.sounds.enabled[SOUND]),
            flag(self.fullscreen),
            self.default_font
        );
        desk.store.put(&self.config_file, encode(&text));
    }
    fn write_saves(&self, desk: &mut Desk) {
        desk.store.put(&self.save_file, encode(&self.saves.write()));
    }

    /// Cursors and the first picture.
    fn begin(&mut self, desk: &mut Desk) -> Answer {
        let named = [
            ("MouseCursorNormal", cursor::NORMAL),
            ("MouseCursorKeyWait", cursor::KEY),
            ("MouseCursorTimeCount", cursor::TIME),
            ("MouseCursorClickAble", cursor::AREA),
        ];
        for (name, cursor) in named {
            let file = self.script.text("Comic", name, "Default");
            if file != "Default" && !file.is_empty() && !desk.cursors[cursor] {
                desk.define_cursor(cursor, &file)?;
            }
        }
        let opening = self.script.text("Comic", "Opening", "Default");
        if opening != "Default" && !opening.is_empty() {
            if let Some(picture) = desk.files.picture(&opening, Look::default())? {
                let [w, h] = picture.size;
                let window = &mut self.windows[0];
                window.back.draw(Art::picture(&picture, [0; 2]));
                window.restore();
                let mut command = Command::new("Graphic", &[&opening, "0", "0", "0", "1", "None", "0", "0", "0"]);
                command.set_option("POS", format!("0,0,{},{}", w - 1, h - 1));
                window.record.push(command);
            }
        }
        self.begun = true;
        Ok(())
    }

    fn window(&mut self, command: &Command) -> Result<usize, Halt> {
        let window = command.size("WIN");
        usize::try_from(window)
            .ok()
            .filter(|i| *i < self.windows.len())
            .ok_or_else(|| Halt::Fail(anyhow!("window {window} in {}", self.place())))
    }
    pub fn place(&self) -> String {
        format!("book {}, page {}, command {}: {}", self.book, self.page, self.index, self.last)
    }

    fn here(&self, back: usize) -> Command {
        let index = self.index.saturating_sub(back).to_string();
        Command::new("PageJump", &[&self.book, &self.page, &index])
    }
    fn go(&mut self, book: &str, page: &str, index: usize) {
        (self.book, self.page, self.index) = (book.into(), page.into(), index);
    }

    /// Takes the next command from the page and does it.
    fn next(&mut self, desk: &mut Desk) -> Answer {
        let line = self.script.page(&self.book, &self.page).and_then(|page| page.get(self.index));
        let Some(line) = line.cloned() else {
            log::info!("Comic Maker: the end of book {}, page {}", self.book, self.page);
            self.state = State::Exit;
            return Ok(());
        };
        let command = Command::parse(&line);
        self.timer = None;
        let (before, at) = ((self.book.clone(), self.page.clone()), self.index);
        self.last = line;
        self.index += 1;
        let Some(command) = command else { return Ok(()) };
        if command.allowed(&mut desk.vars) {
            let done = self.run(&command, desk);
            if matches!(done, Err(Halt::Wait)) {
                ((self.book, self.page), self.index) = (before, at);
            }
            done?;
        }
        let (shown, hidden) = (command.size("TIME"), command.size("TIMEHIDE"));
        if shown > 0 || hidden > 0 {
            let seconds = if shown > 0 { shown } else { hidden };
            self.timer = Some((desk.now, seconds, shown > 0));
        }
        Ok(())
    }

    fn run(&mut self, command: &Command, desk: &mut Desk) -> Answer {
        match command.name.to_ascii_lowercase().as_str() {
            "msgdlg" => self.message(command, desk, false)?,
            "graphic" => self.graphic(command, desk, false)?,
            "music" => {
                let name = command.text(0);
                if desk.files.names.find(name)?.is_some() {
                    desk.sounds.play(MUSIC, name, command.number(1, 0));
                } else if desk.sounds.enabled[MUSIC] {
                    desk.say(&format!("{name}が見つかりません\nこの行を無視して実行します"));
                }
            }
            "sound" => {
                let name = command.text(0);
                if desk.sounds.enabled[SOUND] {
                    if desk.files.names.find(name)?.is_none() {
                        desk.say(&format!("{name}が見つかりません\nこの行を無視して実行します"));
                    } else {
                        desk.sounds.play(SOUND, name, 1);
                        if command.on(1, false) {
                            self.state = State::Sound;
                        }
                    }
                }
            }
            "musicstop" => desk.sounds.stop(MUSIC),
            "waittime" => self.state = State::Until(desk.now + command.number(0, 0).max(0) as u64),
            "flagctrl" => {
                let name = bare(command.text(0));
                let value = match command.number(1, 0) {
                    0 => 1,
                    1 => 0,
                    _ => i32::from(desk.vars.value(name) <= 0),
                };
                desk.vars.set_value(name, value);
            }
            "selectdlg" => self.select(command, desk)?,
            "pagejump" => self.go(command.text(0), command.text(1), command.number(2, 0).max(0) as usize),
            "mouseclick" => self.state = State::Click { areas: command.on(0, false) },
            "valuectrl" => {
                let (a, b) = (desk.vars.number(command.text(2)), desk.vars.number(command.text(3)));
                let value = match command.number(1, 1) {
                    1 => a.wrapping_add(b),
                    2 => a.wrapping_sub(b),
                    3 => a.wrapping_mul(b),
                    4 | 5 if b == 0 => {
                        desk.say("０で除算しました。\nこの行を無視して続行します。");
                        return Ok(());
                    }
                    4 => a.wrapping_div(b),
                    5 => a.wrapping_rem(b),
                    _ => return Ok(()),
                };
                desk.vars.set_value(bare(command.text(0)), value);
            }
            "stringctrl" => {
                let text = desk.vars.expand(command.text(1), '&');
                desk.vars.set_string(bare(command.text(0)), text);
            }
            "clickable" => self.area(command, desk)?,
            "clickableclear" => {
                let window = self.window(command)?;
                self.windows[window].clear_areas();
            }
            "strinput" => {
                let name = bare(command.text(2)).to_owned();
                let field = Some(desk.vars.string(&name));
                let title = command.text(0).to_owned();
                let message = command.text(1).to_owned();
                desk.ask(Panel { title, message, field, buttons: vec!["OK".into(), "ｷｬﾝｾﾙ".into()], ..Panel::default() });
                self.state = State::Input(name);
            }
            "windowshow" => {
                let window = self.window(command)?;
                let on = command.on(0, true);
                self.windows[window].visible = on;
                if window > 0 {
                    self.order.retain(|own| *own != window);
                    self.order.extend(on.then_some(window));
                }
            }
            "system" => self.system(command, desk)?,
            _ => log::warn!("Comic Maker: no command {}", command.name),
        }
        Ok(())
    }

    fn system(&mut self, command: &Command, desk: &mut Desk) -> Answer {
        let (first, second) = (command.text(1).to_owned(), command.text(2).to_owned());
        // A variable is kept under its own name unless another is given.
        let kept = if second.is_empty() { bare(&first) } else { bare(&second) }.to_owned();
        match command.text(0).to_ascii_lowercase().as_str() {
            "alldatasave" => self.save(&first, desk),
            "alldataload" => {
                if self.saves.book(&first).is_some() {
                    self.load(&first, desk);
                }
            }
            "valdatasave" => {
                let value = desk.vars.value(bare(&first)).to_string();
                self.saves.set("ValueFlag", &kept, &value);
                self.write_saves(desk);
            }
            "valdataload" => desk.vars.set_value(bare(&first), self.saves.number("ValueFlag", &kept, 0)),
            "strdatasave" => {
                let value = desk.vars.string(bare(&first));
                self.saves.set("StringFlag", &kept, &value);
                self.write_saves(desk);
            }
            "strdataload" => desk.vars.set_string(bare(&first), self.saves.text("StringFlag", &kept, "")),
            "call" => {
                self.stack.push(self.here(0));
                self.go(&first, &second, 0);
            }
            "return" => match self.stack.pop() {
                Some(back) => self.go(back.text(0), back.text(1), back.number(2, 0).max(0) as usize),
                None => desk.say(
                    "スタックアンダーフローです。\nサブルーチンコールが行われていないのに\n復帰しようとしました。",
                ),
            },
            "menuctrl" => match first.to_ascii_lowercase().as_str() {
                "datasave" => self.choose(entry::SAVE, desk)?,
                "dataload" => self.choose(entry::LOAD, desk)?,
                "document" => self.choose(entry::DOCUMENT, desk)?,
                "config" => self.choose(entry::CONFIG, desk)?,
                "help" => self.choose(entry::HELP, desk)?,
                "version" => self.choose(entry::VERSION, desk)?,
                "exit" => self.choose(entry::EXIT, desk)?,
                other => log::warn!("Comic Maker: no menu entry {other}"),
            },
            "savenameset" => self.save_name = desk.vars.expand(&first, '&'),
            other => log::warn!("Comic Maker: no system command {other}"),
        }
        Ok(())
    }

    fn list(&self, title: &str, button: &str) -> Panel {
        let rows = (0..SAVES).map(|i| self.saves.text("SaveList", &format!("SaveData{i}"), "未使用")).collect();
        Panel {
            title: title.into(),
            rows,
            buttons: vec![button.into(), "やめる".into()],
            ..Panel::default()
        }
    }
    /// An entry of the menu, or the command that does the same.
    fn choose(&mut self, chosen: u32, desk: &mut Desk) -> Answer {
        match chosen {
            entry::SAVE => {
                desk.ask(self.list("セーブリスト", "保存"));
                self.state = State::Save;
            }
            entry::LOAD => {
                desk.ask(self.list("ロードリスト", "読込"));
                self.state = State::Load;
            }
            entry::DOCUMENT | entry::HELP => {
                let own = self.script.text("Comic", "Document", "");
                let name = if chosen == entry::HELP { "ComicPly.hlp".to_owned() } else { own };
                let text = if name.is_empty() { None } else { desk.files.bytes(&name)? };
                match text {
                    Some(text) if chosen == entry::DOCUMENT => {
                        let text = decode(&text);
                        let lines: Vec<&str> = text.lines().collect();
                        let room = (self.canvas[1] / 22 - 6).max(4) as usize;
                        for part in lines.chunks(room) {
                            desk.questions.push_back(Panel::message(&name, &part.join("\n")));
                        }
                    }
                    _ => desk.say(&format!("{name}が見つかりません")),
                }
            }
            entry::CONFIG => {
                desk.ask(Panel {
                    title: "環境設定".into(),
                    message: "指定フォントがないときの代替フォント".into(),
                    field: Some(self.default_font.clone()),
                    switches: vec![
                        ("画面解像度の変更をする".into(), self.fullscreen),
                        ("ＢＧＭの演奏をする".into(), desk.sounds.enabled[MUSIC]),
                        ("効果音の再生をする".into(), desk.sounds.enabled[SOUND]),
                    ],
                    buttons: vec!["OK".into(), "Cancel".into()],
                    ..Panel::default()
                });
                self.state = State::Config;
            }
            entry::VERSION => {
                let copyright = self.script.text("Comic", "Copyright", "Comic Maker User");
                let text = format!("ComicScriptFile : {}\nCopyright (c) {copyright}", self.file);
                desk.questions.push_back(Panel::message("バージョン情報", &text));
            }
            _ => self.state = State::Exit,
        }
        Ok(())
    }

    fn message(&mut self, command: &Command, desk: &mut Desk, quick: bool) -> Answer {
        let i = self.window(command)?;
        let window = &mut self.windows[i];
        let [w, h] = window.front.size;
        let [x1, y1, mut x2, mut y2] = command.place();
        x2 = if x1 >= x2 { w - 1 } else { x2 };
        y2 = if y1 >= y2 { h - 1 } else { y2 };
        let way = Way::NAMES.iter().find(|(name, _)| *name == command.text(2)).map_or(Way::Page, |(_, way)| *way);
        let speeds = self.speeds[usize::from(way.by_char())];
        let speed = match command.text(3) {
            "Fast" => speeds[1],
            "Slow" => speeds[2],
            _ => speeds[0],
        };
        let (waits, areas) = (command.on(5, false), command.on(6, true));
        let points = match command.size("SIZE") {
            0 => 16,
            points => points,
        };
        let form = Form {
            font: window.font.clone(),
            style: Style { points, colour: command.colour(), ..window.style },
            shadow: window.shadow,
            size: [x2 - x1, y2 - y1],
            way,
            speeds,
            speed,
            wait_breaks: command.on(4, false),
            wait_end: waits && !areas,
            third: false,
        };
        window.restore();
        let text = desk.vars.expand(command.text(0), '&');
        let mut show = Show::new(&text, form, &mut desk.fonts);
        // Only the last page has to come back with a save.
        let record = command.on(1, false).then(|| {
            let mut own = command.clone();
            let from = if way.scrolls() { 0 } else { show.last_page };
            if let Some(text_of) = own.args.first_mut() {
                *text_of = text.chars().filter(|c| !matches!(c, '\r' | '\n')).skip(from).collect();
            }
            own
        });
        if quick {
            while !show.done() {
                show.press(desk.now);
            }
        }
        show.advance(desk.now);
        let message = Message { window: i, at: [x1, y1], show, areas: waits && areas, record };
        if message.show.done() {
            self.end_message(message, desk);
        } else {
            self.state = State::Message(Box::new(message));
        }
        Ok(())
    }
    fn end_message(&mut self, message: Message, desk: &mut Desk) {
        let window = &mut self.windows[message.window];
        if let Some(art) = message.show.art(&mut desk.fonts, message.at, window.front.size) {
            window.front.draw(art);
        }
        if let Some(record) = message.record {
            window.back = window.front.clone();
            window.record.push(record);
        }
        window.draw_areas();
        self.state = if message.areas { State::Click { areas: false } } else { State::Run };
    }

    fn graphic(&mut self, command: &Command, desk: &mut Desk, quick: bool) -> Answer {
        let i = self.window(command)?;
        let name = command.text(0);
        let [sx, sy] = [command.number(1, 0), command.number(2, 0)];
        let fit = command.on(6, false);
        let key = match (command.on(3, false), command.on(8, false)) {
            (false, _) => Key::None,
            (true, true) => Key::At(if fit { [0; 2] } else { [sx, sy] }),
            (true, false) => Key::Colour(command.colour()),
        };
        let look = Look { key, half: command.on(7, false), png: false };
        let Some(picture) = desk.files.picture(name, look)? else {
            desk.say(&format!(
                "画像ファイル「{name}」の読み込みに失敗しました\nこのファイルが存在しないか、このファイルを読み込むためのSusieプラグインが必要です。"
            ));
            return Ok(());
        };
        let [x1, y1, mut x2, mut y2] = command.place();
        let [w, h] = picture.size;
        if x2 <= x1 || w - 1 < sx + x2 - x1 {
            x2 = x1 - sx + w - 1;
        }
        if y2 <= y1 || h - 1 < sy + y2 - y1 {
            y2 = y1 - sy + h - 1;
        }
        let place: Rect = [x1, y1, x2 - x1 + 1, y2 - y1 + 1];
        let art = if fit {
            Some(Art { rect: place, ..Art::picture(&picture, [0; 2]) })
        } else {
            Art::part(&picture, [sx, sy, place[2], place[3]], [x1, y1])
        };
        let window = &mut self.windows[i];
        // Effects begin from what was there before the first picture that does
        // not show yet.
        if !window.ahead {
            window.old = window.back.clone();
        }
        if let Some(art) = art {
            window.back.draw(art);
        }
        let mut record = command.clone();
        record.set_option("POS", format!("{x1},{y1},{x2},{y2}"));
        window.record.push(record);
        if window.record.len() > 64 {
            window.prune();
        }
        let effect = command.text(5);
        let (effect, part) = effect.strip_suffix("Sect").map_or((effect, false), |effect| (effect, true));
        let known = EFFECTS.contains(&effect).then(|| Kind::named(effect)).flatten();
        if let Some(kind) = known.filter(|_| !quick) {
            let area = if part { place } else { window.back.whole() };
            let effect = Effect::new(kind, area, window.old.clone(), window.back.clone(), desk.now, false);
            window.ahead = false;
            self.state = State::Effect(i, Box::new(effect));
        } else if known.is_some() || command.on(4, true) {
            window.restore();
            window.draw_areas();
        } else {
            window.ahead = true;
        }
        Ok(())
    }

    fn select(&mut self, command: &Command, desk: &mut Desk) -> Answer {
        let i = self.window(command)?;
        let window = &mut self.windows[i];
        let [w, _] = window.front.size;
        let [x1, y1, mut x2, _] = command.place();
        x2 = if x1 >= x2 { w - 1 } else { x2 };
        window.clear_areas();
        let points = match command.size("SIZE") {
            0 => 16,
            points => points,
        };
        let (font, colour) = (window.font.clone(), command.colour());
        let style = Style { points, colour, ..window.style };
        let height = desk.fonts.height(&font, style);
        let mut y = y1;
        for pair in command.args.chunks(2) {
            let page = pair.get(1).map_or("", String::as_str);
            if pair[0].starts_with('$') || page.is_empty() {
                break;
            }
            let text = desk.vars.expand(&pair[0], '&');
            let letters = desk.fonts.letters(&font, style, &text, [x1, y]);
            let whole = window.front.whole();
            if let Some(art) = desk.fonts.draw(&font, &letters, whole, window.shadow) {
                window.front.draw(art);
            }
            let cell: Rect = [x1, y, x2 - x1, height];
            let mut looks = [None, None, None];
            let mut divisions = 1;
            if self.select_change {
                divisions = 2;
                // Under the mouse the line is filled and the letters are cut
                // out of it.
                let own = |sheet: &Sheet| Sheet {
                    size: [cell[2], cell[3]],
                    arts: sheet
                        .arts
                        .iter()
                        .filter_map(|art| art.clone().cut(cell).map(|art| art.moved([-x1, -y])))
                        .collect(),
                };
                looks[0] = Some(own(&window.front).snapshot([x1, y]));
                let mut plate = Sheet::filled([cell[2], cell[3]], colour);
                let inner = desk.fonts.letters(&font, style, &text, [0, 0]);
                if let Some(art) = desk.fonts.draw(&font, &inner, plate.whole(), None) {
                    plate.arts.push(art.with("blend", json!("destination_out")));
                }
                let mut over = own(&window.back);
                over.arts.push(plate.snapshot([0; 2]));
                looks[1] = Some(over.snapshot([x1, y]));
            }
            let place = [x1, y, x2, y + height];
            let page = bare(page).to_owned();
            let mut own = Command::new("ClickAble", &[&self.book, &page, "", &divisions.to_string(), "1", "0", "0"]);
            own.options = vec![("POS".into(), place.map(|n| n.to_string()).join(","))];
            own.options.extend((i > 0).then(|| ("WIN".into(), i.to_string())));
            let book = self.book.clone();
            window.areas.push(Area {
                command: own,
                book,
                page,
                place,
                clears: true,
                hand: false,
                calls: false,
                looks,
                under: false,
            });
            y += height;
        }
        window.asks = true;
        self.state = State::Click { areas: true };
        Ok(())
    }

    fn area(&mut self, command: &Command, desk: &mut Desk) -> Answer {
        let i = self.window(command)?;
        if self.windows[i].areas.len() >= 20 {
            desk.say("クリッカブル領域の定義数が多すぎます");
            return Ok(());
        }
        let picture = desk.files.picture(command.text(2), Look::default())?;
        let place = command.place();
        let divisions = command.number(3, 1).max(1);
        let looks = std::array::from_fn(|n| {
            let picture = picture.as_ref().filter(|_| (n as i32) < divisions)?;
            let height = picture.size[1] / divisions;
            Art::part(picture, [0, n as i32 * height, place[2] - place[0], height], [place[0], place[1]])
        });
        let window = &mut self.windows[i];
        window.settle();
        if let Some(look) = &looks[0] {
            window.front.draw(look.clone());
        }
        window.areas.push(Area {
            command: command.clone(),
            book: command.text(0).into(),
            page: command.text(1).into(),
            place,
            clears: command.on(4, false),
            hand: command.on(5, false),
            calls: command.on(6, false),
            looks,
            under: false,
        });
        Ok(())
    }

    fn save(&mut self, name: &str, desk: &mut Desk) {
        let mut pages = vec![];
        for window in &mut self.windows {
            window.prune();
            let name = if window.place.head == "Comic" { "MainWindow" } else { window.place.head };
            pages.push(Page { name: name.into(), lines: window.record.iter().map(Command::write).collect() });
        }
        // A message that still shows is shown again.
        let mut settings = vec![self.here(usize::from(matches!(self.before, Some(State::Message(_)))))];
        if !self.save_name.is_empty() {
            settings.push(Command::new("System", &["SaveNameSet", &self.save_name, ""]));
        }
        if let Some((name, times)) = desk.sounds.music() {
            settings.push(Command::new("Music", &[name, &times.to_string()]));
        }
        for (i, window) in self.windows.iter().enumerate().skip(1) {
            let mut command = Command::new("WindowShow", &[if window.visible { "1" } else { "0" }]);
            command.set_option("WIN", i.to_string());
            settings.push(command);
        }
        let write = |commands: Vec<Command>| commands.iter().map(Command::write).collect::<Vec<_>>();
        let areas = self.windows.iter().flat_map(|window| window.areas.iter().map(|area| area.command.clone()));
        let own = [
            ("SettingList", write(settings)),
            ("ValueFlagList", desk.vars.values.iter().map(|(name, value)| format!("{name}={value}")).collect()),
            ("StringFlagList", desk.vars.strings.iter().map(|(name, value)| format!("{name}={value}")).collect()),
            ("StackList", write(self.stack.clone())),
            ("ClickAbleList", write(areas.collect())),
        ];
        pages.extend(own.map(|(name, lines)| Page { name: name.into(), lines }));
        self.saves.set("Comic", "FileType", "ICM95SAVE");
        let title = if self.save_name.is_empty() { &self.page } else { &self.save_name };
        self.saves.set("SaveList", name, title);
        self.saves.put_book(Book { name: name.into(), pages });
        self.write_saves(desk);
    }
    fn load(&mut self, name: &str, desk: &mut Desk) {
        let Some(book) = self.saves.book(name).cloned() else {
            desk.say("ロードブロックが見つかりません");
            return;
        };
        let lines = |name: &str| book.page(name).unwrap_or_default().to_vec();
        for (name, value) in lines("ValueFlagList").iter().filter_map(|line| line.split_once('=')) {
            desk.vars.set_value(name, value.trim().parse().unwrap_or(0));
        }
        for (name, value) in lines("StringFlagList").iter().filter_map(|line| line.split_once('=')) {
            desk.vars.set_string(name, value.into());
        }
        self.stack = lines("StackList").iter().filter_map(|line| Command::parse(line)).collect();
        for window in &mut self.windows {
            window.back = Sheet::filled(window.back.size, [255; 3]);
            window.clear_areas();
            window.record.clear();
        }
        desk.sounds.stop(MUSIC);
        desk.sounds.stop(SOUND);
        self.save_name.clear();
        self.timer = None;
        let heads = self.windows.iter().map(|w| if w.place.head == "Comic" { "MainWindow" } else { w.place.head });
        let replay = heads.chain(["ClickAbleList", "SettingList"]).flat_map(lines);
        self.state = State::Replay(replay.filter_map(|line| Command::parse(&line)).collect());
    }
    /// One command of a save.
    fn replay(&mut self, command: &Command, desk: &mut Desk) -> Answer {
        match command.name.to_ascii_lowercase().as_str() {
            "msgdlg" => {
                // Its text was put together when it was saved.
                self.message(command, desk, true)
            }
            "graphic" => self.graphic(command, desk, true),
            "system" if command.text(0).eq_ignore_ascii_case("SaveNameSet") => {
                self.save_name = command.text(1).into();
                Ok(())
            }
            "music" | "flagctrl" | "pagejump" | "clickable" | "windowshow" => self.run(command, desk),
            _ => Ok(()),
        }
    }

    /// The window under a point and the point in it.
    fn at(&self, [x, y]: [i32; 2]) -> Option<(usize, [i32; 2])> {
        self.order.iter().rev().copied().chain([0]).find_map(|i| {
            let window = &self.windows[i];
            let [left, top, w, h] = window.place.rect;
            let inside = (left..left + w).contains(&x) && (top..top + h).contains(&y);
            (window.visible && inside).then_some((i, [x - left, y - top]))
        })
    }
    fn hover(&mut self, at: Option<(usize, [i32; 2])>) {
        for (i, window) in self.windows.iter_mut().enumerate() {
            let under = at.filter(|(own, _)| *own == i).and_then(|(_, at)| window.hit(at));
            if window.areas.iter().enumerate().all(|(n, area)| area.under == (Some(n) == under)) {
                continue;
            }
            window.settle();
            let Window { areas, front, .. } = window;
            // Those that are left are drawn before the new one.
            for new in [false, true] {
                for (n, area) in areas.iter_mut().enumerate() {
                    if area.under != (Some(n) == under) && area.under != new {
                        area.under = new;
                        if let Some(look) = &area.looks[usize::from(new)] {
                            front.draw(look.clone());
                        }
                    }
                }
            }
        }
    }
    /// A click while areas can be clicked. True when it was on one.
    fn click(&mut self, at: Option<(usize, [i32; 2])>) -> bool {
        let Some((i, at)) = at else { return false };
        let Some(n) = self.windows[i].hit(at) else { return false };
        let area = self.windows[i].areas[n].clone();
        if area.calls {
            self.stack.push(self.here(0));
        }
        self.go(&area.book, &area.page, 0);
        self.timer = None;
        let window = &mut self.windows[i];
        if let Some(look) = &area.looks[2] {
            window.settle();
            window.front.draw(look.clone());
        }
        if window.asks || area.clears {
            window.clear_areas();
        }
        self.state = State::Run;
        true
    }

    fn menu(&self) -> Vec<Entry> {
        let shows = |name: &str| self.script.text("Menu", name, "Auto").trim() != "0";
        let timed = self.timer.is_some();
        let waits = matches!(self.state, State::Click { areas: false }) && !timed;
        let saves = waits || matches!(self.state, State::Message(_)) && !timed;
        let mut entries: Vec<Entry> = vec![];
        if shows("Save") {
            entries.push((entry::SAVE, "現在の状況をセーブする", saves));
        }
        if shows("Load") {
            entries.push((entry::LOAD, "セーブ内容をロードする", waits));
        }
        if !self.script.text("Comic", "Document", "").is_empty() {
            entries.push((entry::DOCUMENT, "ドキュメントの表示", true));
        }
        if shows("Config") {
            entries.push((entry::CONFIG, "環境設定", waits));
        }
        entries.push((entry::VERSION, "バージョン情報", true));
        entries.push((entry::EXIT, "終了", true));
        entries
    }

    /// Goes on with what takes time. True when the next command may follow.
    fn wait(&mut self, desk: &mut Desk, input: &Input) -> Result<bool, Halt> {
        let press = input.click || input.key;
        match &mut self.state {
            State::Run => return Ok(true),
            State::Exit => return Ok(false),
            State::Click { areas } => {
                let areas = *areas;
                if let Some((from, seconds, _)) = self.timer {
                    if desk.now > from + seconds.max(0) as u64 * 1000 {
                        self.timer = None;
                        for window in self.windows.iter_mut().filter(|window| window.asks) {
                            window.clear_areas();
                        }
                        self.state = State::Run;
                        return Ok(true);
                    }
                }
                let at = self.at(input.at);
                if input.click && self.click(at) {
                    return Ok(true);
                }
                self.hover(at);
                if press && !areas {
                    self.state = State::Run;
                }
                return Ok(press && !areas);
            }
            State::Message(message) => {
                if press {
                    message.show.press(desk.now);
                }
                message.show.advance(desk.now);
                if message.show.done() {
                    if let State::Message(message) = std::mem::replace(&mut self.state, State::Run) {
                        self.end_message(*message, desk);
                    }
                }
            }
            State::Effect(window, effect) => {
                if !effect.done(desk.now) {
                    return Ok(false);
                }
                let window = &mut self.windows[*window];
                window.restore();
                window.draw_areas();
                self.state = State::Run;
            }
            State::Until(until) if *until <= desk.now => self.state = State::Run,
            State::Until(_) => {}
            State::Sound if !desk.sounds.playing(SOUND) => self.state = State::Run,
            State::Sound => {}
            State::Replay(queue) => {
                let mut queue = std::mem::take(queue);
                while let Some(command) = queue.front().cloned() {
                    if let Err(halt) = self.replay(&command, desk) {
                        self.state = State::Replay(queue);
                        return Err(halt);
                    }
                    queue.pop_front();
                }
                self.state = State::Run;
            }
            State::Save | State::Load | State::Input(_) | State::Config => {
                let Some((panel, button)) = desk.answer.take() else { return Ok(false) };
                let state = std::mem::replace(&mut self.state, State::Run);
                let yes = button == 0;
                let slot = format!("SaveData{}", panel.row);
                match state {
                    State::Save if yes => self.save(&slot, desk),
                    State::Load if yes => self.load(&slot, desk),
                    State::Input(name) if yes => {
                        desk.vars.set_string(&name, panel.field.unwrap_or_default().trim_end().into());
                    }
                    State::Config if yes => {
                        self.default_font = panel.field.unwrap_or_default();
                        desk.sounds.enable(MUSIC, panel.switches[1].1);
                        desk.sounds.enable(SOUND, panel.switches[2].1);
                        if self.fullscreen != panel.switches[0].1 {
                            self.fullscreen = panel.switches[0].1;
                            desk.ui.push(json!({"op": "set_fullscreen", "enabled": self.fullscreen}));
                        }
                        self.write_config(desk);
                    }
                    _ => {}
                }
                let before = self.before.take();
                if matches!(self.state, State::Run) {
                    self.state = before.unwrap_or(State::Run);
                }
            }
        }
        Ok(matches!(self.state, State::Run))
    }

    fn gauge(&self, now: u64, sheet: &mut Sheet) {
        let Some((from, seconds, true)) = self.timer else { return };
        // A step for each degree is more than the eye can tell.
        let part = (now.saturating_sub(from) as f64 / (f64::from(seconds) * 1000.0) * 360.0).floor() / 360.0;
        let [x, y] = self.gauge;
        let rect = [x, y, GAUGE, GAUGE];
        frame(sheet, rect);
        sheet.draw(Art::solid(rect, [255; 3], 255));
        sheet.draw(pie(rect, part.clamp(0.0, 1.0)));
    }
}

/// A round of the time: red for what is gone, white for what is left.
fn pie(rect: Rect, part: f64) -> Art {
    let half = f64::from(rect[2]) / 2.0;
    let mut round = Sheet { size: [rect[2], rect[3]], arts: vec![] };
    let colour = |x: i32, y: i32| {
        let (dx, dy) = (f64::from(x) + 0.5 - half, f64::from(y) + 0.5 - half);
        let far = dx.hypot(dy);
        let turn = dx.atan2(-dy).rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU;
        match far {
            _ if far > half => None,
            _ if far > half - 1.0 => Some([0; 3]),
            _ if turn < part => Some([255, 0, 0]),
            _ => Some([255; 3]),
        }
    };
    for y in 0..rect[3] {
        let mut from = 0;
        for x in 1..=rect[2] {
            let own = colour(from, y);
            if x == rect[2] || colour(x, y) != own {
                if let Some(colour) = own {
                    round.arts.push(Art::solid([from, y, x - from, 1], colour, 255));
                }
                from = x;
            }
        }
    }
    round.snapshot([rect[0], rect[1]])
}

/// The border and the caption around a window.
fn frame(sheet: &mut Sheet, [x, y, w, h]: Rect) {
    let edge = [212, 208, 200];
    let top = y - CAPTION - BORDER;
    sheet.draw(Art::solid([x - BORDER, top, w + 2 * BORDER, h + CAPTION + 2 * BORDER], edge, 255));
    sheet.draw(Art::solid([x, top + BORDER, w, CAPTION - 1], [10, 36, 106], 255));
}

impl Machine for Second {
    fn canvas(&self) -> [i32; 2] {
        self.canvas
    }
    fn step(&mut self, desk: &mut Desk, input: &Input) -> Answer {
        if !self.begun {
            self.begin(desk)?;
        }
        if let Some(chosen) = desk.chosen.take() {
            let before = std::mem::replace(&mut self.state, State::Run);
            let done = self.choose(chosen, desk);
            match self.state {
                State::Run => self.state = before,
                State::Exit => {}
                _ => self.before = Some(before),
            }
            if matches!(done, Err(Halt::Wait)) {
                desk.chosen = Some(chosen);
            }
            return done;
        }
        if input.back {
            desk.open_menu(&self.menu(), input.at);
        }
        let mut input = *input;
        for _ in 0..BUDGET {
            for fault in std::mem::take(&mut desk.vars.faults) {
                desk.say(&fault);
            }
            if !desk.questions.is_empty() {
                break;
            }
            if !self.wait(desk, &input)? {
                break;
            }
            // One click does one thing.
            (input.click, input.key) = (false, false);
            self.next(desk)?;
        }
        let at = self.at(input.at);
        let hand = at.is_some_and(|(i, at)| {
            let window = &self.windows[i];
            window.hit(at).is_some_and(|n| window.areas[n].hand)
        });
        desk.set_cursor(match &self.state {
            State::Click { .. } if hand => cursor::AREA,
            _ if self.timer.is_some() => cursor::TIME,
            State::Click { areas: false } | State::Message(_) => cursor::KEY,
            _ => cursor::NORMAL,
        });
        Ok(())
    }
    fn effect(&mut self) -> Option<&mut Effect> {
        match &mut self.state {
            State::Effect(_, effect) => Some(effect),
            _ => None,
        }
    }
    fn scene(&mut self, desk: &mut Desk) -> Sheet {
        let mut sheet = Sheet::filled(self.canvas, [0; 3]);
        let state = self.before.as_ref().unwrap_or(&self.state);
        for i in std::iter::once(0).chain(self.order.iter().copied()) {
            let window = &self.windows[i];
            if !window.visible {
                continue;
            }
            let mut own = match state {
                State::Effect(at, effect) if *at == i => effect.frame(desk.now),
                _ => window.front.clone(),
            };
            if let State::Message(message) = state
                && message.window == i
            {
                let size = own.size;
                if let Some(art) = message.show.art(&mut desk.fonts, message.at, size) {
                    own.draw(art);
                }
                if let Some(sign) = self.sign.as_deref().filter(|_| desk.now / 200 % 2 == 0)
                    && let Some(art) = message.show.sign(&mut desk.fonts, sign, message.at, size)
                {
                    own.draw(art);
                }
            }
            let rect = window.place.rect;
            if window.place.framed {
                frame(&mut sheet, rect);
                let style = Style { points: 9, colour: [255; 3], ..Style::default() };
                let at = [rect[0] + 2, rect[1] - CAPTION + 1];
                let letters = desk.fonts.letters("ＭＳ Ｐゴシック", style, &window.title, at);
                let bar = [rect[0], rect[1] - CAPTION, rect[2], CAPTION];
                sheet.arts.extend(desk.fonts.draw("ＭＳ Ｐゴシック", &letters, bar, None));
            }
            own.arts.into_iter().filter_map(|art| art.moved([rect[0], rect[1]]).cut(rect)).for_each(|art| sheet.draw(art));
        }
        self.gauge(desk.now, &mut sheet);
        sheet
    }
    fn finished(&self) -> bool {
        matches!(self.state, State::Exit)
    }
    fn describe(&self) -> Json {
        let state = match &self.state {
            State::Run => "run",
            State::Click { areas: false } => "click",
            State::Click { areas: true } => "area",
            State::Message(_) => "message",
            State::Effect(..) => "effect",
            State::Until(_) => "time",
            State::Sound => "sound",
            State::Replay(_) => "replay",
            State::Exit => "exit",
            _ => "question",
        };
        json!({"book": self.book, "page": self.page, "index": self.index, "command": self.last, "state": state})
    }
}

#[cfg(test)]
#[path = "second_tests.rs"]
mod tests;
