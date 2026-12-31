// SPDX-License-Identifier: MPL-2.0
//! Messages of the third version that no script of a known game sends, or
//! hardly any: boxes, choices by number, fonts, tables, models, effects and
//! sequences.
use super::{
    cells::{Cell, Values},
    controls::Controls,
    flares::{Breath, Lines},
    machine::{Board, Call, Given, Machine, Wait},
    model::Model,
    tunnel::{Builder, Tube},
    scene::{Level, Lips, Pose, SIZE, Travel, rgb},
};
use crate::{
    files::{Answer, Halt, Wink},
    model::{Media, Object},
    overlay::Overlay,
    paper::Paper,
    sound::{FULL, VOICE},
    third::Order,
};
use anyhow::Result;
use crysirror_core::service::HostServices;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Flags of areas to choose.
const FORBIDDEN: i32 = 2;
const HIDDEN: i32 = 8;
/// The tables for what was chosen and for what belongs to the program.
const CHOICES: &str = "@choices";
/// What the picture of a box does in it.
pub(crate) const FITS: i32 = 0x10;
pub(crate) const UNBOUND: i32 = 0x200;
pub(crate) const LOOPS: i32 = 0x400;
const FEWEST: i32 = i32::MIN;
const PAGES: usize = 256;
const TELLS: usize = 20;

/// Letters that a script chose for the window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Letters {
    pub points: i32,
    pub bold: bool,
    pub italic: bool,
    pub colour: [u8; 3],
    pub shadow: [u8; 3],
    /// Milliseconds for one letter.
    pub speed: i32,
}
impl Default for Letters {
    fn default() -> Self {
        Self { points: 30, bold: false, italic: false, colour: [255; 3], shadow: [0; 3], speed: 20 }
    }
}

/// What a box has besides its controls.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Trim {
    /// Its own flags.
    pub flags: i32,
    pub style: i32,
    /// Pictures that were drawn into it, by what they are, and where.
    pub pictures: Vec<(i32, String, [i32; 2])>,
    pub frame: Option<(String, Option<[i32; 4]>)>,
    /// How far its contents are moved, and what moves it or them.
    pub scroll: [i32; 2],
    pub glides: Vec<Glide>,
}
/// Something moves by so much, evenly.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Glide {
    pub contents: bool,
    pub by: [i32; 2],
    pub since: u64,
    pub time: u64,
    pub done: [i32; 2],
}
impl Board {
    /// Moves on; at no time everything comes to its end.
    pub fn glide(&mut self, now: Option<u64>) {
        let mut glides = std::mem::take(&mut self.trim.glides);
        glides.retain_mut(|own| {
            let past = now.map_or(own.time, |now| now.saturating_sub(own.since).min(own.time));
            let part = |n: i32| if own.time == 0 { n } else { (i64::from(n) * past as i64 / own.time as i64) as i32 };
            let done = own.by.map(part);
            for i in 0..2 {
                let to = if own.contents { &mut self.trim.scroll[i] } else { &mut self.place[i] };
                *to += done[i] - own.done[i];
            }
            own.done = done;
            past < own.time
        });
        self.trim.glides = glides;
    }
}

/// Pictures that a script put one after the other.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Sequence {
    pub frames: Vec<(String, i32)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Running {
    pub key: String,
    /// The box that it is shown in, and which frame comes next when.
    pub on: String,
    pub next: usize,
    pub at: u64,
    /// How often it begins again; below nothing means always.
    pub loops: i32,
    pub id: i32,
}

/// All of it that a save keeps.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct More {
    pub models: BTreeMap<String, Model>,
    pub letters: Letters,
    /// Effects over the screen, by their numbers.
    pub effects: Vec<i32>,
    pub sequences: BTreeMap<String, Sequence>,
    pub running: Vec<Running>,
    /// What the last box with a message or the last script told.
    pub answer: i32,
    /// Events that something may wait for, with what they tell.
    pub events: Vec<(i32, Vec<Cell>)>,
    /// Values of the program that only it reads, by the message that set them.
    pub kept: BTreeMap<String, Vec<Cell>>,
    /// Animations of boxes that were loaded.
    pub reels: BTreeMap<String, String>,
    pub chat: Vec<(String, i32)>,
    /// Sounds that begin later: their object and file, how loud and how long,
    /// and when.
    pub sounds: Vec<(String, [i32; 3], u64)>,
}

/// A key of the original as the host tells it.
fn held(input: &crate::machine::Input, code: i32) -> Option<bool> {
    Some(match code {
        1 => input.press,
        2 => input.right,
        0x0D => input.enter,
        0x11 => input.fast,
        0x1B => input.escape,
        0x20 => input.space,
        0x26 => input.up,
        0x28 => input.down,
        _ => return None,
    })
}

/// The number of a choice in a text that begins with it, and the choice.
fn numbered(controls: &Controls, name: &str) -> Option<i32> {
    let n = name.strip_prefix('#').unwrap_or(name).parse::<i32>().ok();
    let all: Vec<_> = controls.all.iter().filter(|own| own.kind == super::controls::Kind::Pick).collect();
    match n {
        Some(n) => all.iter().find(|own| own.id - 0x8000 == n).map(|own| own.id),
        None => all.iter().find(|own| own.text == name || own.text.split_once(". ").is_some_and(|(_, own)| own == name)).map(|own| own.id),
    }
}

impl Machine {
    fn board(&mut self, key: &str) -> &mut Board {
        self.state.boards.entry(key.to_owned()).or_default()
    }
    fn keep_values(&mut self, name: &str, cells: Vec<Cell>) {
        self.state.more.kept.insert(name.to_owned(), cells);
    }
    /// Adds a choice that is only a text, one under the other.
    fn add_text(&mut self, to: &str, text: String, id: i32) {
        let (points, now, window) = (self.state.more.letters.points, self.now, to == self.window);
        let board = self.board(to);
        let count = board.controls.picks().count() as i32;
        let high = points * 3 / 2;
        let text = if window { format!("{}. {text}", count + 1) } else { text };
        let rect = [0, count * high, board.place[2], high];
        board.controls.add_pick(text, rect, [0; 2], 0, Default::default(), now);
        if let Some(own) = board.controls.pick("") {
            own.size = points;
            own.font = id;
        }
    }
    fn mark(&mut self, to: &str, name: Option<&str>, set: i32, clear: i32) {
        let controls = &mut self.board(to).controls;
        let found = match name {
            Some(name) => match numbered(controls, name) {
                Some(id) => Some(id),
                None => return,
            },
            None => None,
        };
        let own = controls.all.iter_mut().filter(|own| own.kind == super::controls::Kind::Pick && found.is_none_or(|id| own.id == id));
        own.for_each(|own| own.flags = own.flags & !clear | set);
    }
    /// The areas of a picture as choices.
    fn enter_areas(&mut self, to: &str, key: &str, at: [i32; 2]) -> Answer {
        let object = self.files.object(key)?;
        let Some(Object::Areas(own)) = object.as_deref() else {
            self.draw_into(to, 0, key.to_owned(), at);
            return Ok(());
        };
        let world = self.world.clone();
        let mut entries = vec![];
        for refer in own.areas.iter().flatten() {
            let object = self.files.object(&world.key(refer))?;
            let Some(Object::Area(area)) = object.as_deref() else { continue };
            let mut place = [0, 0, 0, 0];
            let mut looks: [Cell; 4] = Default::default();
            for (i, look) in area.looks.iter().enumerate() {
                let Some(look) = look else { continue };
                let name = world.key(look);
                if let Some(image) = self.files.image(&name)?
                    && place[2] == 0
                {
                    place = [image.at[0], image.at[1], image.picture.size[0], image.picture.size[1]];
                }
                // They are kept as it is, forbidden, chosen and pressed.
                looks[[0, 3, 1, 2][i]] = Cell::Object(name);
            }
            entries.push((area.name.clone(), place, looks, area.flags));
        }
        if let Some(refer) = &own.picture {
            self.draw_into(to, 0, world.key(refer), at);
        }
        let now = self.now;
        let controls = &mut self.board(to).controls;
        controls.clear_picks();
        for (name, [x, y, w, h], looks, flags) in entries {
            // Their pictures know where they lie in the box themselves.
            controls.add_pick(name, [x + at[0], y + at[1], w, h], [-x, -y], 0, looks, now);
            if let Some(own) = controls.pick("") {
                own.flags |= if flags & 1 == 0 { FORBIDDEN } else { 0 } | if flags & 4 != 0 && flags & 1 == 0 { HIDDEN } else { 0 };
            }
        }
        Ok(())
    }
    fn draw_into(&mut self, to: &str, id: i32, key: String, at: [i32; 2]) {
        let own = &mut self.board(to).trim.pictures;
        own.retain(|(other, ..)| *other != id);
        own.push((id, key, at));
    }
    fn glide(&mut self, to: &str, own: &Given, contents: bool) {
        let by = [own.number("水平距離"), own.number("垂直距離")];
        let (time, now) = (own.number("時間基").max(0) as u64, self.now);
        let quick = self.input.fast || self.skips;
        let board = self.board(to);
        board.trim.glides.push(Glide { contents, by, since: now, time: if quick { 0 } else { time }, done: [0; 2] });
        if time == 0 || quick {
            board.glide(None);
        } else if own.number("同期属性") != 0 {
            self.state.wait = Some(Wait::Time { until: Some(now + time), skip: true });
        }
    }
    /// Plays a sound object at once or after a while.
    fn sound(&mut self, key: &str, level: [i32; 3]) -> Answer {
        let object = self.files.object(key)?;
        let Some(Object::Media(own)) = object.as_deref() else {
            self.lacks("a sound that is no medium");
            return Ok(());
        };
        let file = own.file.as_ref().map(|refer| self.world.key(refer));
        let media = Media { music: own.music, looped: own.looped, file: None, track: None };
        self.sounds.play(key, &media, file, level, self.now);
        Ok(())
    }
    /// Shows a film as the whole of a box or of the screen.
    fn film_in(&mut self, to: &str, key: Option<String>, waits: bool) {
        let Some(key) = key else { return };
        let mut body = super::scene::Body::new(Some(key), [0.0; 3]);
        if to == self.place || to.is_empty() {
            self.next().place = Some(body);
        } else {
            body.fixed = true;
            self.next().enter(to, body);
        }
        self.trigger(0);
        if waits {
            self.state.wait = Some(Wait::Film { until: None });
        }
    }
    fn run_script(&mut self, script: String, cells: Vec<Cell>) {
        let then = self.state.wait.take();
        self.state.calls.push(Call { script, line: 0, cells, then, talk: Some(self.state.talk.clone()) });
    }
    /// What goes on by itself: boxes, sequences, sounds and pictures of the
    /// screen for files.
    pub fn go_on(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = self.now;
        self.state.boards.values_mut().for_each(|own| own.glide(Some(now)));
        let (due, later) = std::mem::take(&mut self.state.more.sounds).into_iter().partition(|(.., at)| *at <= now);
        self.state.more.sounds = later;
        for (key, level, at) in due {
            match self.sound(&key, level) {
                Err(Halt::Wait) => self.state.more.sounds.push((key, level, at)),
                Err(Halt::Fail(error)) => return Err(error),
                Ok(()) => {}
            }
        }
        let mut running = std::mem::take(&mut self.state.more.running);
        running.retain_mut(|own| {
            let Some(all) = self.state.more.sequences.get(&own.key).filter(|all| !all.frames.is_empty()) else { return false };
            while own.at <= now {
                if own.next == all.frames.len() {
                    if own.loops == 0 {
                        return false;
                    }
                    own.loops -= i32::from(own.loops > 0);
                    own.next = 0;
                }
                let (picture, time) = &all.frames[own.next];
                let pictures = &mut self.state.boards.entry(own.on.clone()).or_default().trim.pictures;
                pictures.retain(|(id, ..)| *id != FEWEST);
                pictures.push((FEWEST, picture.clone(), [0; 2]));
                own.next += 1;
                // The time goes on even where none is given.
                own.at += (*time).max(1) as u64;
            }
            true
        });
        self.state.more.running = running;
        if let Some((mut paper, goal)) = self.paper.take() {
            match paper.poll(h, self.client)? {
                None => self.paper = Some((paper, goal)),
                Some(done) => self.number_of(goal.as_ref(), done.into()),
            }
        }
        Ok(())
    }
    /// The value of a picture in the table for what was seen.
    fn registered(&self, table: Option<&String>, key: Option<&String>) -> String {
        let name = key.map(|key| key.rsplit('/').next().unwrap_or(key).split(':').next().unwrap_or_default().to_owned());
        let Some((table, name)) = table.zip(name) else { return "0".into() };
        self.state.values.entry(&self.world, table, &name).unwrap_or_else(|| "0".into())
    }
    /// How many texts were read, and how many there are in all scripts.
    fn read_counts(&mut self) -> Answer<[i32; 2]> {
        let read = self.seen.values().map(|own| own.len()).sum::<usize>();
        let mut all = 0;
        for key in self.world.clone().keys_of("CRsa") {
            let object = self.files.object(&key)?;
            let Some(Object::Orders(script)) = object.as_deref() else { continue };
            all += script.lines.iter().filter(|line| matches!(line.order, Order::Say { .. } | Order::Parts { .. })).count();
        }
        Ok([read as i32, all.max(read) as i32])
    }

    /// Handles what is only here; false for a message that is not.
    pub fn more(&mut self, h: &mut dyn HostServices, to: &str, name: &str, own: &Given) -> Answer<bool> {
        let now = self.now;
        let text = |name: &str| own.text(name);
        let number = |name: &str| own.number(name);
        match name {
            // Messages without anything behind them. Nothing in the program
            // takes these.
            "AddImage" | "AnswerUserSelect" | "AskUserSelect" | "AskUserSelectObject" | "BeginLoadedrUGPProcess"
            | "BeginrUGPProcess" | "BltAgesCache" | "CacheGameDatabase" | "CloseSoftKeyboard" | "ConvertTo"
            | "CreateFromAObject" | "DeleteUucFile" | "ExtractToByUser" | "GetEntryCount" | "GetSceneCommandStatus"
            | "IUGCallback" | "ImageASyncFadeinout" | "InstallStatCommand" | "InstallUICommand" | "KeyDown"
            | "MenuCommand" | "Null" | "ObjectOwnAddImage" | "OpenSoftKeyboard" | "OperateRandom" | "OperateSound"
            | "OperateSync" | "OperateTimerCounter" | "OperateTimerCounterEx" | "PaintObject" | "RALoadDeck"
            | "RAMakeDeck" | "RASetString" | "RAStartMatch" | "ReadGalleryDBInt" | "ReciveExchangeMail"
            | "RemoveReferencedImage" | "SSTimeDynamicStart" | "SetCalendar" | "SetDrawRatioMime"
            | "SetPDMOVoiceBasePath" | "SetRefData" | "SetSsSyncData" | "SetWorldCameraChar" | "SndManWaveDone"
            | "SsMessage" | "StoreFitImage" | "WriteGalleryDBInt" => {}
            name if name.starts_with("EXCL_") => {}
            // These are taken and nothing is done.
            "AddSwingMomentum" | "ConvertFrom" | "CopyImage" | "CopyVram" | "DrawRect" | "DrawTextObj" | "DrawTextObj2"
            | "ExecVramAnimation" | "LoadImage" | "LoadVramAnimation" | "NewObjectByUser" | "SetAcsEarPositon"
            | "SetAcsEarVector" | "SetBasicRendering" | "SetCacheExtra" | "SetDrawRatioAsParseWnd" | "StopLayerEffect"
            | "TryBrowseAndLoadUuc" | "UpdateAllView" | "VramAgesImageIn" | "AddSimpleModel" | "ChangeBoxLink"
            | "InitializeAllFlush" => {}
            // The program sends these to itself, with places in its memory.
            "StreamWaveFinished" | "DbgSetCaretOnEnterModal" | "ICQ_BecomeCompositionToCurrent" | "AddQueueDrawPin"
            | "BoxScrolling" | "Resize" | "Blt" | "SerializeUserCondition" | "GenericTimer" => {}
            // Only the speed of the original depends on these.
            "SpecifyPrefetchCommand" | "AgesRecalc" | "ParseImageBuild" | "UpdateCaret" | "RvmmSettingChanged"
            | "OffAutoUpdate" | "RemoveOffAutoUpdate" | "FrameBufferSizeChanged" | "SetFullScreen" | "VRChangeing" => {}
            // Values that the program keeps.
            "SetAutoAgesToAcsBridge" | "SetAcsRoomSize" | "SetAcsRoomReflection" | "SetAcsRoomRefRatio" | "SetAcsBaseDistance"
            | "SetPcmPlaySync" | "SetUucSaveSwitch" | "SetSettingQuickLevel" | "SetPlayerSideFps" | "SetTargetXY"
            | "SetTargetRect" | "SetTimeInterval" | "SetLayerData2D" | "SetScrollBarState" | "rUGPCustomize" | "SetTextLayout" => {
                self.keep_values(name, own.cells());
            }
            "TWF_ExclusiveCommand" | "TWF_ExclusiveCommand2" => {
                self.tunnel(to, name, own)?;
            }

            // Boxes.
            "Enable" => self.board(to).listens = true,
            "Disable" => self.board(to).listens = false,
            "ChangeAllBoxVisibility" => {
                let seen = number("可視") != 0;
                let window = self.window.clone();
                self.board(&window).seen = seen;
                let place = self.place.clone();
                self.state.boards.iter_mut().filter(|(key, _)| **key != place).for_each(|(_, own)| own.seen = seen);
            }
            "ChangeBoxStyleOthers" => {
                let own = [number("除去"), number("追加")];
                let trim = &mut self.board(to).trim;
                trim.style = trim.style & !own[0] | own[1];
            }
            "RemoveStyleOthers" => {
                let style = number("スタイル");
                self.board(to).trim.style &= !style;
            }
            "ExtraBoxStyleCmd" => {
                let (n, bit) = (number("第1値"), number("命令") - 40);
                if number("値ID") == 1 && (0..6).contains(&bit) {
                    let style = &mut self.board(to).trim.style;
                    *style = *style & !(1 << bit) | i32::from(n != 0) << bit;
                }
            }
            "SetFitImage" => self.board(to).trim.flags |= FITS,
            "RemoveFitImage" => self.board(to).trim.flags &= !FITS,
            "SetBodyLoop" => self.board(to).trim.flags |= LOOPS,
            "RemoveBodyLoop" => self.board(to).trim.flags &= !LOOPS,
            "SetNoBodyLimit" => self.board(to).trim.flags |= UNBOUND,
            "RemoveNoBodyLimit" => self.board(to).trim.flags &= !UNBOUND,
            "RemoveSprite" => self.board(to).trim.style &= !1,
            "GlidSetPos" => {
                let parts = [number("水平グリッド割合"), number("垂直グリッド割合")];
                let place = &mut self.board(to).place;
                for (i, part) in parts.into_iter().enumerate() {
                    place[i] = match part {
                        0 => 0,
                        100 => SIZE[i] - place[i + 2],
                        n => n * SIZE[i] / 100 - place[i + 2] / 2,
                    };
                }
            }
            "BodyScroll" => self.glide(to, own, true),
            "BoxScroll" => self.glide(to, own, false),
            "OwnerDrawSbm" => {
                if let Some(key) = own.object("画像") {
                    self.draw_into(to, 0, key, [number("Ｘ座標"), number("Ｙ座標")]);
                }
            }
            "LoadImageArea" => {
                if let Some(key) = own.object("画像") {
                    self.enter_areas(to, &key, [number("Ｘ座標"), number("Ｙ座標")])?;
                }
            }
            "StoreFrameImage" => self.board(to).trim.frame = own.object("識別子").map(|key| (key, None)),
            "StoreFixedFrameImage" => {
                let edges = ["左マージン", "上マージン", "右マージン", "下マージン"].map(number);
                self.board(to).trim.frame = own.object("識別子").map(|key| (key, Some(edges)));
            }
            "EmbedAlpherChannel" => {
                let style = number("スタイル");
                if style & 0x100 != 0
                    && let Some(body) = self.body(to)
                {
                    // All of it is there, or nothing.
                    body.opacity = Level::fixed((style & 1) as f32);
                }
            }

            // Choices.
            "AddSelecter" => self.add_text(to, text("項目文章"), number("選択肢ＩＤ")),
            "SetSelecterEx" => {
                let (kind, words) = (number("パラメータ1"), text("パラメータ2"));
                match kind {
                    0 => self.add_text(to, words, number("選択肢ＩＤ")),
                    1 => {
                        let n = number("パラメータ2");
                        let words = text("パラメータ3");
                        if let Some(own) = self.board(to).controls.pick(&n.to_string()) {
                            own.text = format!("{}. {words}", n + 1);
                        }
                    }
                    _ => {}
                }
            }
            "AddSelecterUserDataFace" => {
                let slot = number("ファイル番号");
                let title = self.head(16, slot).map(|own| own.title().to_owned()).unwrap_or_default();
                self.add_text(to, title, slot);
            }
            "ChangeSelecterStatus" => {
                let (which, set, clear) = (text("選択肢指定子"), number("付加スタイル"), number("除去スタイル"));
                self.mark(to, Some(&which), set, clear);
            }
            "AllEnableSelecter" => self.mark(to, None, 0, FORBIDDEN | HIDDEN),
            "AllDisableSelecter" => self.mark(to, None, FORBIDDEN, HIDDEN),
            "AllIgnoreSelecter" => self.mark(to, None, FORBIDDEN | HIDDEN, 0),
            "EnableSelecter" => self.mark(to, Some(&text("選択肢名")), 0, FORBIDDEN | HIDDEN),
            "SetSelecterByDatabase" => {
                let value = self.registered(own.object("データベース").as_ref(), own.object("キー名となるオブジェクト").as_ref());
                let on = Cell::Text(value).number() != 0;
                let which = text("選択肢名");
                let (set, clear) = if on { (0, FORBIDDEN | HIDDEN) } else { (FORBIDDEN, 0) };
                self.mark(to, Some(&which), set, clear);
            }
            "GetUserSelectValue" => {
                let from = own.object("対象ウインドウ").unwrap_or_else(|| to.to_owned());
                let n = self.state.boards.get(&from).and_then(|own| own.chosen.or(own.controls.focus.map(|id| id - 0x8000)));
                self.put(own.goal("値"), Cell::Number(n.unwrap_or(-1)), false);
            }
            "SetUserSelectHistory" => {
                self.state.values.enter(CHOICES, &text("選択肢ＩＤ"), number("値").to_string());
                self.learned = true;
            }
            "GetUserSelectHistory" => {
                let value = self.state.values.tables.get(CHOICES).and_then(|all| all.get(&text("選択肢ＩＤ"))).cloned();
                let n = value.map_or(number("初期値"), |own| Cell::Text(own).number());
                self.put(own.goal("結果の識別値"), Cell::Number(n), false);
            }

            // The window and its letters.
            "DispMessage" | "DispMessageEx" | "DispValueAsMessage" => {
                let words = if name == "DispValueAsMessage" { text("値") } else { text("メッセージ") };
                let window = self.window.clone();
                self.board(&window).seen = true;
                let voice = own.object("音声");
                self.speak(words, voice, number("ID") as u32);
            }
            "PlayVoice" => {
                if let Some(voice) = own.object("音声") {
                    self.sounds.speak(voice, now);
                    self.number_of(own.whole("結果受信オブジェクト").as_ref(), 0);
                }
            }
            "SetMsgOutputSpeed" => self.state.more.letters.speed = number("速度").max(0),
            "SetFont" => {
                let letters = &mut self.state.more.letters;
                let which = number("指定先");
                if matches!(which, 0 | 100) {
                    (letters.colour, letters.shadow) = (rgb(number("色")), rgb(number("影色")));
                }
                if which == 0 {
                    letters.points = number("ポイント").clamp(2, 32);
                    (letters.bold, letters.italic) = (number("太さ") >= 600, number("イタリック") != 0);
                } else if which != 100 {
                    // The name in front of a text and fixed sizes, which are
                    // drawn like the text here.
                    self.keep_values(&format!("SetFont {which}"), own.cells());
                }
            }
            "SetFontObj" => {
                let font = own.object("フォントオブジェクト").unwrap_or_default();
                self.keep_values(name, vec![Cell::Text(font)]);
            }
            "SetFontSoftAttrib" => {
                self.state.more.letters.colour = rgb(number("色"));
                self.keep_values(name, own.cells());
            }
            "rUGPSerifSetting" => {
                let (operation, words) = (number("操作"), text("文字列"));
                self.state.more.kept.insert(format!("{name} {operation}"), vec![Cell::Text(words)]);
            }
            "SetMsgSeenFlag" => {
                let script = self.state.calls.last().map_or(String::new(), |call| call.script.clone());
                self.learned |= self.seen.entry(script).or_default().insert(number("命令ＩＤ") as u32 & 0xF_FFFF);
            }
            "GetSeenMsgCommandsRecursive" => {
                let [read, all] = self.read_counts()?;
                self.put(own.goal("既読数"), Cell::Number(read), false);
                self.put(own.goal("メッセージ数"), Cell::Number(all), false);
            }
            "ChangeSetting_SeenMsgSkip" => {
                self.skips = !self.skips;
                let on = self.skips;
                self.callback(263, on.into());
            }
            "FinishWaitingTask" => {
                if matches!(self.state.wait, Some(Wait::Text | Wait::Time { .. } | Wait::Media { .. })) {
                    self.state.wait = None;
                }
            }
            "OperateMessageBox" => {
                // There is one button only that a player here can press.
                log::info!("rUGP: {}", text("文章"));
                let window = self.window.clone();
                self.board(&window).seen = true;
                self.speak(text("文章"), None, 0);
                self.state.more.answer = if number("スタイル") & 0xF >= 4 { 6 } else { 1 };
            }
            "LoadAccumlator" => self.put(own.goal("格納先"), Cell::Number(self.state.more.answer), false),
            "ExecChat051" => {
                let (words, colour, n) = (text("文面"), number("色"), number("パラメータ"));
                let chat = &mut self.state.more.chat;
                match n {
                    1 => chat.clear(),
                    2..=5 => self.keep_values(&format!("{name} {n}"), vec![Cell::Text(words)]),
                    _ => {
                        chat.insert(0, (words, colour));
                        chat.truncate(TELLS);
                    }
                }
            }

            // Values, texts and tables.
            "GetRandom" => {
                let goal = own.goal("最大値の指定と結果の格納先");
                let most = number("最大値の指定と結果の格納先");
                let n = self.random(most);
                self.put(goal, Cell::Number(n), false);
            }
            "GetTickCount" => self.put(own.goal("結果の格納先"), Cell::Number(now as i32), false),
            "AccessWriteBasic" => {
                let value = own.text("書き込みオブジェクト");
                self.state.values.enter(to, &text("キー"), value);
                self.learned = true;
            }
            "NeedWritebackToGameDatabase" => self.learned = true,
            "GetCgRegisterByDatabase" => {
                let table = own.object("予約指定データベース").or_else(|| (!to.is_empty()).then(|| to.to_owned()));
                let value = Cell::Text(self.registered(table.as_ref(), own.object("キー名となるオブジェクト").as_ref()));
                let value = if number("取得モード") != 0 { value } else { Cell::Number(value.number()) };
                self.put(own.goal("戻り値"), value.clone(), false);
                self.put(own.goal("戻りオブジェクト"), value, false);
            }
            "GetNumberOfFonts" => {
                let n = self.words_of(to).chars().count() as i32;
                self.put(own.goal("取得先"), Cell::Number(n), false);
            }
            "InsertChar" | "DeleteChar" => {
                let mut words: Vec<char> = self.words_of(to).chars().collect();
                let at = usize::try_from(number("文字インデックス")).unwrap_or(0).min(words.len());
                if name == "InsertChar" {
                    if let Some(c) = char::from_u32(number("キャラクタコード") as u32) {
                        words.insert(at, c);
                    }
                } else {
                    let end = (at + number("削除文字数").max(0) as usize).min(words.len());
                    words.drain(at..end);
                }
                self.state.values.cells.insert(to.to_owned(), Cell::Text(words.into_iter().collect()));
            }
            "SetString" => {
                self.state.values.cells.insert(to.to_owned(), Cell::Text(text("文字列")));
            }
            "ToSerialRefText" => {
                let key = own.whole("参照オブジェクト").or(own.object("参照オブジェクト")).unwrap_or_default();
                self.put(own.goal("戻り値"), Cell::Text(key), false);
            }
            "RefMapping" => {
                let key = own.object("キー参照");
                let found = key.as_ref().and_then(|key| self.state.values.entry(&self.world, to, key)).map(Cell::Object);
                self.put(own.goal("戻り参照"), found.or(key.map(Cell::Object)).unwrap_or_default(), true);
            }
            "GetSetsData" => {
                let value = self.state.values.entry(&self.world, to, &text("識別値"));
                if let Some(value) = value {
                    self.put(own.goal("戻りデータ"), Cell::Text(value), true);
                }
            }
            "CommandSetsData5" => {
                let cell = format!("{},{}", number("パラメータ1"), number("パラメータ2"));
                match number("CSVコマンド") {
                    16 => self.state.values.enter(to, &cell, text("パラメータ3")),
                    0 => {
                        let value = self.state.values.sheet(&self.world, to, [number("パラメータ1"), number("パラメータ2")]);
                        self.put(own.goal("戻りデータ"), Cell::Text(value), false);
                    }
                    _ => self.put(own.goal("戻りデータ"), Cell::Text(String::new()), false),
                }
            }

            // Scripts and events.
            "CallbackScript2Params" | "CallbackScriptAnyParams" => {
                // The script is told by the object that gets the message.
                let cells = ["第1パラメータ", "第2パラメータ"].map(|name| own.cell(name).clone());
                if !to.is_empty() {
                    self.run_script(to.to_owned(), cells.into());
                }
                self.put(own.goal("戻り値"), Cell::Number(self.state.more.answer), false);
            }
            "BeginChildThread" => {
                let start = own.object("開始点").or(own.object("プロセス"));
                if let Some(script) = start.filter(|_| number("優先度") == 0) {
                    self.run_script(script, vec![]);
                }
            }
            "SetWaitingEventQueue2" | "SetWaitingEventQueue4" => {
                let id = number("イベントID");
                let names = ["イベントパラメータ1", "イベントパラメータ2", "イベントパラメータ3", "イベントパラメータ4"];
                let first = number("パラメータ添え字開始番号").max(0) as usize;
                let events = &mut self.state.more.events;
                if id == 0 {
                    events.clear();
                    return Ok(true);
                }
                let at = events.iter().position(|(own, _)| *own == id).unwrap_or_else(|| {
                    events.push((id, vec![]));
                    events.len() - 1
                });
                let cells = &mut events[at].1;
                for (i, name) in names.into_iter().enumerate().take(if name.ends_with('2') { 2 } else { 4 }) {
                    if first + i < 16 {
                        cells.resize(cells.len().max(first + i + 1), Cell::None);
                        cells[first + i] = own.cell(name).clone();
                    }
                }
            }
            "WaitAnyEvent" => {
                if number("ウエイトモード") == 0 {
                    let ids = std::mem::take(&mut self.state.more.events);
                    let goals = ["イベント結果1", "イベント結果2", "イベント結果3"].map(|name| own.goal(name));
                    let Some((id, cells)) = ids.first() else {
                        self.put(own.goal("イベントID"), Cell::Number(-1), false);
                        self.put(goals[0], Cell::Number(-1), false);
                        return Ok(true);
                    };
                    self.put(own.goal("イベントID"), Cell::Number(*id), false);
                    for (goal, cell) in goals.into_iter().zip(cells) {
                        self.put(goal, cell.clone(), false);
                    }
                    let time = number("タイムアウト");
                    if time > 0 {
                        self.state.wait = Some(Wait::Time { until: Some(now + time as u64), skip: true });
                    }
                }
            }
            "HighLevelRequestUuc" => self.saves(h, own)?,

            // The user and the world outside.
            "GetAsyncKeyState" => {
                let code = number("指定キーコード");
                let down = held(&self.input, code);
                match code {
                    1 => self.input.press = false,
                    2 => self.input.right = false,
                    _ => {}
                }
                self.put(own.goal("プッシュ状態"), Cell::Number(down.unwrap_or(false).into()), false);
            }
            "PollGetKeyInfo" => {
                let code = [0x0D, 0x1B, 0x20, 0x26, 0x28].into_iter().find(|code| held(&self.input, *code) == Some(true));
                self.put(own.goal("キーコード"), Cell::Number(code.unwrap_or(0)), false);
                let sign = code.filter(|code| *code <= 0x20).unwrap_or(0);
                self.put(own.goal("キャラクタコード"), Cell::Number(sign), false);
            }
            "CursorPos" => {
                let [x, y] = self.input.at;
                let place = self.state.boards.get(to).map_or([0, 0, SIZE[0], SIZE[1]], |own| own.place);
                let within = (0..place[2]).contains(&(x - place[0])) && (0..place[3]).contains(&(y - place[1]));
                let found = match number("操作") {
                    1 => return Ok(true),
                    2 => [x, y],
                    _ if within => [x - place[0], y - place[1]],
                    _ => [-1, -1],
                };
                self.put(own.goal("X"), Cell::Number(found[0]), false);
                self.put(own.goal("Y"), Cell::Number(found[1]), false);
            }
            "ShellExecute" => {
                log::info!("rUGP: the game would open {}", text("パス"));
                self.number_of(own.whole("結果の格納先").as_ref(), 0);
            }
            "CreateExternalProcess" => log::info!("rUGP: the game would start {}", text("プロセス名")),
            "OutputExternalFileAsBmp" => {
                if self.paper.is_some() {
                    return Err(Halt::Wait);
                }
                let mut looks = super::scene::Looks {
                    files: &mut self.files,
                    films: &mut self.films,
                    clouds: &mut self.clouds,
                    fonts: &mut self.fonts,
                    models: &self.state.more.models,
                };
                let sheet = self.state.shown.draw(&mut looks, now)?;
                let paper = Paper::begin(h, self.client, &sheet, &text("外部ファイル名"))?;
                self.paper = Some((paper, own.whole("結果の成否")));
            }

            // Sounds.
            "StopCategoryAll" => match number("カテゴリ") {
                0 => self.sounds.stop_all(),
                1 => self.sounds.stop_kind(true),
                2 => self.sounds.stop_kind(false),
                3 => self.sounds.stop(VOICE),
                _ => {}
            },
            "OperateSoundEx" => {
                let Some(key) = own.object("音") else { return Ok(true) };
                let level = ["開始音量", "終了音量", "フェード時間"].map(number);
                match number("処理") {
                    2 | 17 => self.sound(&key, [level[0], level[0], 0])?,
                    4 => self.sound(&key, level)?,
                    5 | 6 => self.sounds.fade(&key, level, number("処理") == 5, now),
                    7 => {}
                    _ => self.sounds.stop(&key),
                }
                if number("フラグ") & 1 != 0 && self.sounds.playing(&key) && !self.sounds.endless(&key) {
                    self.state.wait = Some(Wait::Media { key });
                }
            }
            "OperateAgesSound" => {
                let or = |name: &str, other: i32| if *own.cell(name) == Cell::None { other } else { number(name) };
                // Volumes are up to 65536 here.
                let [from, to_] = [or("値1", 0x1_0000), or("値2", 0x1_0000)].map(|n| n.clamp(0, 0x1_0000) / (0x1_0000 / FULL));
                let time = number("値5");
                let key = own.object("PWメディアID");
                match (number("処理"), key) {
                    (0, _) => self.sounds.stop_kind(false),
                    (1, _) => self.sounds.stop_kind(true),
                    (254, _) => self.sounds.stop(VOICE),
                    (255, _) => self.sounds.stop_all(),
                    (2..=4, Some(key)) => {
                        let at = now + number("プリウエイト").max(0) as u64;
                        self.state.more.sounds.push((key, [from, to_, time], at));
                    }
                    (5, Some(key)) => self.sounds.fade(&key, [from, 0, time], true, now),
                    (6, Some(key)) => self.sounds.fade(&key, [from, to_, time], false, now),
                    (n, _) => self.lacks(&format!("sound operation {n} without a sound")),
                }
            }
            "OperateSync2" | "OperateSync3" => {
                let (mode, time) = (number("モード"), number("タイムアウト"));
                let until = (time > 0).then(|| now + time as u64);
                self.state.wait = match own.object("メディア").or(own.object("PWメディアID")) {
                    Some(key) if self.sounds.playing(&key) => Some(Wait::Media { key }),
                    Some(_) => None,
                    None if mode & 0xF <= 2 && until.is_none() => Some(Wait::Rest),
                    None => Some(Wait::Time { until: Some(until.unwrap_or(now + 1)), skip: true }),
                };
                self.put(own.goal("戻り値"), Cell::Number(0), false);
            }
            // Voices never make the music quieter here.
            "AwakeBgmVolumeMuteByVoice" => {}
            "PlayMedia" => self.sound(to, [FULL, FULL, 0])?,
            "StopMedia" => self.sounds.stop(to),
            "PlayDeviceStreamVideo" | "PlayDsVideo" | "PlayAgesStreamVideo" => {
                let film = own.object("ストリーム映像").or(own.object("映像参照")).or(own.object("映像ファイル参照"));
                let on = own.object("ウインドウ").unwrap_or_else(|| self.place.clone());
                self.film_in(&on, film, number("同期属性") != 0);
                self.put(own.goal("戻り値"), Cell::Number(0), false);
            }

            // Figures and the camera.
            "HumanIn3" => {
                let key = text("識別名");
                let key = if key.is_empty() { to.to_owned() } else { key };
                let with = Some(text("接続識別名")).filter(|own| !own.is_empty());
                let mut body = super::scene::Body::new(own.object("ベース画像"), own.point());
                body.with = with;
                body.fixed = number("スタイル") & 0x1_0000 != 0;
                self.next().enter(&key, body);
            }
            "ParseScreenTrigger_AllHumanOut" => {
                let next = self.next();
                next.bodies.clear();
                next.shots.clear();
                self.trigger(-1);
            }
            "StopXsFade" => {
                if to == self.place || to == self.window || to.ends_with(":CParseBgBox") {
                    self.change = None;
                }
            }
            "SetWorldSXY" => self.keep_values(name, own.cells()),
            "SetWorldPlayerHeight" => {
                let height = own.float("高さ");
                self.next().camera.height = height;
            }
            "SetCharMouthAnimeSetting" => {
                let [a, b, rate] = ["口パク閾値1", "口パク閾値2", "口パクFPMS[.16]"].map(number);
                match number("スタイル") {
                    0 => {
                        if let Some(body) = self.body(to) {
                            body.lips = Lips { shut: a, full: b, rate: rate.max(0) as u32 };
                        }
                    }
                    1 => {
                        let again = match a.clamp(0, 20_000) as u32 {
                            _ if a == b => 0,
                            0..=2 => 0,
                            n => n,
                        };
                        let hold = (b != 0x7FFF).then(|| if a == b { 0 } else { b.clamp(0, 2000) as u32 });
                        if let Some(body) = self.body(to) {
                            body.wink = Some((Wink { since: now, hold, again }, body.face.clone()));
                        }
                    }
                    _ => {}
                }
            }
            "StopAutoAnim" => {
                let place = to == self.place;
                let next = self.next();
                if place {
                    next.camera.sways.clear();
                }
                for (_, body) in next.bodies.iter_mut().filter(|(key, _)| place || key == to) {
                    body.sways.clear();
                    (body.breathes, body.wink) = (false, None);
                }
            }
            "AddQuickAnim" => {
                if let Some(key) = own.object("画像").filter(|_| number("スタイル") == 0) {
                    self.state.more.sequences.entry(text("名前")).or_default().frames.push((key, 0));
                }
            }
            "Set3DLinearMimeData" => {
                let [kind, time] = [number("識別値"), number("時間").max(0)];
                let ends = |a: &str, b: &str| [own.float(a), own.float(b)];
                let ways = [ends("X始点", "X終点"), ends("Y始点", "Y終点"), ends("Z始点", "Z終点")];
                let place = to == self.place;
                let next = self.next();
                let (pose, travel) = if place {
                    (&mut next.camera.pose, &mut next.camera.travel)
                } else {
                    let Some(body) = next.body(to) else { return Ok(true) };
                    (&mut body.pose, &mut body.travel)
                };
                if kind & 4 != 0 || kind & 3 == 3 {
                    *travel = None;
                    return Ok(true);
                }
                let (mut from, mut end) = (*pose, *pose);
                let axes = if kind & 3 == 2 { 2..3 } else { 0..3 };
                for i in axes {
                    if kind & 3 == 1 {
                        (from.turn[i], end.turn[i]) = (ways[i][0], ways[i][1]);
                    } else {
                        (from.at[i], end.at[i]) = (ways[i][0], ways[i][1]);
                    }
                }
                *travel = Some(Travel { from, to: end, since: super::machine::LATER, delay: 0, time: time as u64, curve: (1, true) });
                if time == 0 {
                    (*pose, *travel) = (Pose { ..end }, None);
                }
            }
            "SetThreeVarData" => {
                let n = number("識別値");
                if let Some(body) = self.body(to).filter(|_| n == 2) {
                    body.face = Default::default();
                }
                self.keep_values(&format!("{name} {n}"), own.cells());
            }
            "TWFGauge_AddPostureMomentum" => {
                if let Some(key) = own.object("姿勢運動メディア")
                    && let Some(body) = self.body(to)
                {
                    let sway = super::scene::Sway { key, since: super::machine::LATER, skip: 0, scale: [1.0; 3] };
                    body.sways.push(sway);
                }
            }

            // Models.
            "SetWallModel" => {
                let floats = |names: [&str; 2]| names.map(|name| own.float(name));
                let parts = [number("水平分割"), number("垂直分割")];
                let model = self.state.more.models.entry(to.to_owned()).or_default();
                model.wall(floats(["水平サイズ", "垂直サイズ"]), parts, floats(["水平テクスチャ反復数", "垂直テクスチャ反復数"]), own.float("水平テクスチャ曲次数"));
            }
            "CreateRegularHexahedron" => {
                let pictures = own.object("テクスチャ集合");
                let pictures = match &pictures {
                    Some(key) => self.list(key)?,
                    None => vec![],
                };
                let model = self.state.more.models.entry(to.to_owned()).or_default();
                if number("追加として作成する") == 0 {
                    model.strips.clear();
                }
                let first = model.strips.len();
                model.cube(own.float("サイズ倍率"), ["オフセットX", "オフセットY", "オフセットZ"].map(|name| own.float(name)));
                for (i, key) in pictures.into_iter().enumerate().take(6) {
                    model.attach((first + i) as i32, Some(key));
                }
            }
            "SetTexture" => {
                let model = self.state.more.models.entry(to.to_owned()).or_default();
                model.picture = own.object("テクスチャ");
                model.repeats = ["水平自動反復領域作成フラグ", "垂直自動反復領域作成フラグ"].map(|name| number(name) != 0);
            }
            "AttachTextureAndScaleUV" => {
                let n = number("オブジェクトインデックス");
                let done = self.state.more.models.entry(to.to_owned()).or_default().attach(n, own.object("画像"));
                if !done {
                    self.lacks(&format!("side {n} of a model"));
                }
            }
            "MoveModel" => {
                let by = ["x量", "y量", "z量"].map(|name| own.float(name));
                let model = self.state.more.models.entry(to.to_owned()).or_default();
                match number("汎用値") {
                    // Parts of 4096 for a whole turn.
                    16 => model.turn(by.map(|n| n * 16.0)),
                    17 => model.scroll = [by[0], by[1]],
                    _ => {}
                }
            }
            "SetMaterial" => self.keep_values(&format!("{name} {to}"), own.cells()),

            // Effects.
            "StartLayerEffect" => {
                let id = number("識別子");
                let effects = &mut self.state.more.effects;
                effects.retain(|own| *own != id);
                effects.push(id);
                self.overlays.insert(id, Overlay::new(id, now as u32));
            }
            "StartFLE" => {
                self.serial += 1;
                let pair = |a: &str, b: &str| [number(a), number(b)];
                let lines = Lines {
                    run: self.serial,
                    at: pair("中心X", "中心Y"),
                    spread: pair("中心X幅", "中心Y幅"),
                    rate: number("線発射速度[line/s]"),
                    most: number("線最大数"),
                    speed: number("線移動速度"),
                    arc: pair("弧開始角度", "弧終了角度"),
                    clip: pair("半径クリップ最小", "半径クリップ最大"),
                    length: pair("線最小長", "線最大長"),
                    width: pair("線最小幅[.8]", "線最大幅[.8]"),
                    widens: number("線幅速度[pix/s]"),
                    opens: pair("線幅最小拡散角", "線幅最大拡散角"),
                    flare: number("フレア量").min(256),
                    core: rgb(number("色")),
                    light: rgb(number("フレア色")),
                };
                let on = own.object("対象ウインドウ").unwrap_or_else(|| to.to_owned());
                self.state.shown.lines.insert(on.clone(), lines.clone());
                if let Some(next) = &mut self.state.next {
                    next.lines.insert(on, lines);
                }
            }
            "SetBreathEffect" => {
                self.serial += 1;
                let float = |name: &str| own.float(name);
                let on = own.object("対象ウインドウ").unwrap_or_else(|| to.to_owned());
                let run = self.serial;
                let next = self.next();
                let old = next.breath.get(&on);
                let breath = Breath {
                    run: old.map_or(run, |own| own.run),
                    on: on.clone(),
                    at: ["X[mm]", "Y[mm]", "Z[mm]"].map(float),
                    amount: float("ブレスの濃度"),
                    spread: float("ブレスの規模"),
                    grain: float("ブレスの粒度"),
                    weight: float("密度（比重）"),
                    colour: rgb(number("ブレスの色")),
                    heat: float("排気温度[℃]"),
                    cycle: float("呼吸周期[秒]"),
                    length: float("呼吸長[秒]"),
                    shakes: float("排気ゆらぎ強さ"),
                    since: now,
                    time: number("変化時間").max(0) as u64,
                    before: old.map_or(0.0, |own| own.thick(now)),
                };
                next.breath.insert(on, breath);
            }

            // Pictures one after the other.
            "AddSeqFrameBasic" => {
                if let Some(key) = own.object("オブジェクト") {
                    let frames = &mut self.state.more.sequences.entry(to.to_owned()).or_default().frames;
                    if frames.len() < PAGES {
                        frames.push((key, number("時間")));
                    }
                }
            }
            "BeginSequenceBasic" | "BeginSequenceThread" => {
                let basic = name == "BeginSequenceBasic";
                let on = own.object(if basic { "対象ウインドウ" } else { "同期ウインドウ" }).unwrap_or_else(|| self.place.clone());
                let loops = number(if basic { "ループ回数" } else { "繰返し回数" });
                self.serial += 1;
                let id = self.serial;
                self.state.more.running.push(Running { key: to.to_owned(), on, next: 0, at: now, loops, id });
                self.put(own.goal("戻りハンドル"), Cell::Number(id), false);
                if !basic && number("同期属性") != 0 && loops >= 0 {
                    let all = self.state.more.sequences.get(to).map_or(0, |own| own.frames.iter().map(|(_, time)| (*time).max(1) as u64).sum());
                    self.state.wait = Some(Wait::Time { until: Some(now + all * (loops as u64 + 1)), skip: true });
                }
            }
            "StopAllSequenceThread" => self.state.more.running.retain(|own| own.key != to),
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn words_of(&self, key: &str) -> String {
        self.state.values.get(&self.world, key).map(|own| own.text()).unwrap_or_default()
    }
    /// The objects of a list.
    fn list(&mut self, key: &str) -> Answer<Vec<String>> {
        Ok(match self.files.object(key)?.as_deref() {
            Some(Object::List(all)) => all.iter().flatten().map(|refer| self.world.key(refer)).collect(),
            Some(Object::Reel(all)) => all.iter().filter_map(|(_, own)| own.as_ref()).map(|refer| self.world.key(refer)).collect(),
            _ => vec![],
        })
    }
    /// From nothing to under a number.
    fn random(&mut self, most: i32) -> i32 {
        self.dice = self.dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(self.now | 1);
        if most <= 0 { 0 } else { ((self.dice >> 33) % most as u64) as i32 }
    }
    /// Builds one of the rooms that the program knows itself.
    fn tunnel(&mut self, to: &str, name: &str, own: &Given) -> Answer {
        let number = |name: &str| own.number(name);
        let other = name.ends_with('2');
        let id = number(if other { "特定コマンド値" } else { "識別値" });
        let pictures = match own.object("データ") {
            Some(key) => self.list(&key)?,
            None => return Ok(()),
        };
        if !other && id == 34 {
            // Pictures for the gauges of a cockpit.
            self.keep_values(name, pictures.into_iter().take(16).map(Cell::Object).collect());
            return Ok(());
        }
        let mut sizes = vec![];
        for key in &pictures {
            let image = self.files.image(key)?;
            sizes.push(image.map_or([1.0; 2], |own| own.size.map(|n| n.max(1) as f32)));
        }
        let size = |n: usize| sizes.get(n).copied().unwrap_or([1.0; 2]);
        let mut room = Builder::new(&pictures, &size);
        if !other {
            // The program does nothing at other numbers.
            room.build(id);
        } else if matches!(id, 100 | 101) {
            let short = |names: [&str; 3]| names.map(number);
            room.tube(&Tube {
                radius: number("半径[Ap]"),
                length: number("１シリンダ距離[Ap]"),
                rows: number("シリンダ反復数"),
                columns: number("シリンダ分割数"),
                turn: short(["初期ロール[12]", "初期ピッチ[12]", "初期バンク[12]"]),
                bend: short(["ロール角速度[12/シリンダ]", "ピッチ角速度[12/シリンダ]", "バンク角速度[12/シリンダ]"]),
                bends: [number("角速度適用開始シリンダ"), number("角速度適用回数（シリンダ）")],
                at: short(["モデル原点ベクトルX[Ap]", "モデル原点ベクトルY[Ap]", "モデル原点ベクトルZ[Ap]"]),
                seed: number("乱数初期値"),
                rough: number("乱数スケール[Ap]"),
                shared: id == 101,
            });
        }
        // 1024 to 1026 want a class that this program does not have.
        room.enter(self.state.more.models.entry(to.to_owned()).or_default());
        Ok(())
    }
}
impl Values {
    /// A cell of a table with lines and commas.
    pub fn sheet(&self, world: &crate::world::World, table: &str, [row, column]: [i32; 2]) -> String {
        if let Some(own) = self.tables.get(table).and_then(|own| own.get(&format!("{row},{column}"))) {
            return own.clone();
        }
        let Ok(Object::Table(text) | Object::Text(text)) = world.read(table) else { return String::new() };
        let line = usize::try_from(row).ok().and_then(|row| text.lines().nth(row));
        let cell = usize::try_from(column).ok().and_then(|column| line?.split(',').nth(column));
        cell.unwrap_or_default().trim_matches('"').to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_and_their_contents_glide() {
        let mut own = Board::default();
        own.trim.glides = vec![
            Glide { contents: false, by: [100, -50], since: 1000, time: 200, done: [0; 2] },
            Glide { contents: true, by: [0, 10], since: 1000, time: 0, done: [0; 2] },
        ];
        own.glide(Some(1100));
        assert_eq!((own.place[0], own.place[1], own.trim.scroll), (50, -25, [0, 10]));
        assert_eq!(own.trim.glides.len(), 1);
        own.glide(None);
        assert_eq!((own.place[0], own.place[1], own.trim.glides.len()), (100, -50, 0));
    }
    #[test]
    fn choices_are_found_by_number_or_text() {
        let mut own = Controls::default();
        for text in ["1. left", "2. right"] {
            own.add_pick(text.into(), [0; 4], [0; 2], 0, Default::default(), 0);
        }
        assert_eq!((numbered(&own, "#1"), numbered(&own, "left"), numbered(&own, "up")), (Some(0x8001), Some(0x8000), None));
    }
}
