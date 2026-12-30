// SPDX-License-Identifier: MPL-2.0
//! The native menu bar and its settings, shown with the shared interface. The
//! bar lies outside the picture natively; here it comes down at the top edge.
use crate::{
    data::at,
    sound::{MUSIC, SOUND, VOICE},
    world::{World, key, screen},
};
use anyhow::Result;
use crysirror_core::{
    service::{EngineQuery, HostServices},
    state::ClientId,
};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

const BAR: u32 = 2;
const ROW: i32 = 22;
const PANEL: u32 = 900;
const OK: u32 = PANEL + 1;
const CANCEL: u32 = PANEL + 2;
const TAB: u32 = PANEL + 3;
const ROWS: u32 = PANEL + 10;
pub(crate) const ALWAYS_WINDOW: usize = 1514;

pub(crate) enum Command {
    Key(i32),
    Title,
    Quit,
    Version,
    Settings(usize),
}

const COMMANDS: [(u32, &str); 13] = [
    (1, "終了"),
    (2, "タイトルへ戻る"),
    (3, "ゲームを終了する"),
    (4, "バージョン情報"),
    (5, "セーブ"),
    (6, "ロード"),
    (7, "画面"),
    (8, "スキップ"),
    (9, "バックログ"),
    (10, "オート"),
    (11, "設定"),
    (12, "システム設定"),
    (13, "テキスト設定"),
];
const SOUND_SETTINGS: (u32, &str) = (14, "サウンド設定");

#[derive(Default)]
pub(crate) struct Bar {
    shown: bool,
    /// What the shared menu was given last.
    sent: Json,
}

impl Bar {
    pub fn covers(&self, [_, y]: [i32; 2]) -> bool {
        self.shown && y < ROW
    }
    fn wanted(&self, [x, y]: [i32; 2]) -> bool {
        let reach = match (self.shown, x) {
            (false, _) => 4,
            (true, ..=180 | 460..) => 6 * ROW,
            _ => ROW,
        };
        // The corner is where a pointer is that never moved.
        [x, y] != [0; 2] && (0..640).contains(&x) && (0..reach).contains(&y)
    }
    fn items(w: &World) -> Json {
        let story = w.id == screen::STORY;
        let reads = story || matches!(w.id, screen::EVENT | screen::TALE | screen::EXTRA_TALE);
        let skips = !w.data.on(at::SKIP_READ_ONLY) || w.data.seen_scenario(w.data.half(at::SCENARIO));
        let films = matches!(w.id, screen::OPENING | screen::ENDING);
        let item = |id: u32| {
            let enabled = match id {
                5 => story,
                6 => story || w.id == screen::TITLE,
                8 => reads && skips,
                9 | 10 => reads,
                11 => !films,
                _ => true,
            };
            let label = COMMANDS.iter().chain([&SOUND_SETTINGS]).find(|(own, _)| *own == id).map_or("", |(_, name)| name);
            json!({"id": id, "label": label, "enabled": enabled})
        };
        let list = |id: u32, own: &[u32]| {
            let mut root = item(id);
            root["children"] = own.iter().map(|id| item(*id)).collect();
            root
        };
        let mut items = vec![list(1, &[2, 3, 4])];
        items.extend((5..=10).map(item));
        items.push(list(11, &[12, 13, 14]));
        json!(items)
    }
    pub fn update(&mut self, w: &mut World, pointer: [i32; 2], open: bool) {
        self.shown = open && self.wanted(pointer);
        if !self.shown && self.sent.is_null() {
            return;
        }
        let menu = json!({
            "id": BAR, "rect": [0, 0, 640, ROW], "font": "default", "text_size": 14,
            "cell_width": 80, "popup_width": 180, "row_height": ROW,
            "visible": self.shown, "items": Self::items(w),
        });
        if menu != self.sent {
            w.ui.push(json!({"op": "set_menu", "menu": menu}));
            self.sent = menu;
        }
    }
    pub fn poll(&self, h: &mut dyn HostServices, client: ClientId) -> Result<Vec<Command>> {
        if self.sent.is_null() {
            return Ok(vec![]);
        }
        let events: Vec<Json> = serde_json::from_slice(&h.query_engine(client, EngineQuery::MenuEvents)?)?;
        let chosen = events.iter().filter(|event| event["kind"] == "menu_activate" && event["menu_bar"] == BAR);
        Ok(chosen
            .filter_map(|event| {
                Some(match event["widget"]["id"].as_u64()? {
                    2 => Command::Title,
                    3 => Command::Quit,
                    4 => Command::Version,
                    5 => Command::Key(key::F2),
                    6 => Command::Key(key::F3),
                    7 => Command::Key(key::F4),
                    8 => Command::Key(key::F5),
                    9 => Command::Key(key::F7),
                    10 => Command::Key(key::F8),
                    12 => Command::Settings(0),
                    13 => Command::Settings(1),
                    14 => Command::Settings(2),
                    _ => return None,
                })
            })
            .collect())
    }
}

/// People whose voices have a volume of their own, by their number, each with
/// a file to try it.
const SPEAKERS: [(&str, &str); 14] = [
    ("御子柴 莉織", "testv_rio01.ogg"),
    ("御子柴 玲亜", "testv_rea01.ogg"),
    ("榊 円華", "testv_mad01.ogg"),
    ("駒宮 ちまり", "testv_chi01.ogg"),
    ("乃木坂 久遠", "testv_kuo01.ogg"),
    ("飛鳥 凛", "testv_rin01.ogg"),
    ("南雲 白兔", "testv_hak01.ogg"),
    ("南雲 夷月", "testv_its01.ogg"),
    ("葉山 雄基", "testv_yuk01.ogg"),
    ("榊 賢治", "testv_ken01.ogg"),
    ("ロベルト=イチモンヂ", "testv_rob01.ogg"),
    ("西園寺 先生", "testv_sai01.ogg"),
    ("その他男性", "testv_etc01.ogg"),
    ("その他女性", "testv_etc02.ogg"),
];
const SPEEDS: [(i32, &str); 6] =
    [(100, "10文字/秒"), (50, "20文字/秒"), (33, "30文字/秒"), (25, "40文字/秒"), (20, "50文字/秒"), (0, "最高速度")];
const STYLES: [(i32, &str); 6] =
    [(0, "標準"), (1, "影付き"), (2, "縁取り"), (6, "アンチエイリアス"), (7, "影付きアンチ"), (8, "縁取りアンチ")];

#[derive(Clone, Copy)]
enum Row {
    Switch(usize, &'static str),
    /// Milliseconds up to five seconds.
    Wait(usize, &'static str),
    Volume(usize),
    /// The volume of the chosen speaker.
    Voice,
    Speaker,
    Speed,
    Style,
}

const PAGES: [(&str, &[Row]); 3] = [
    (
        "システム",
        &[
            Row::Switch(ALWAYS_WINDOW, "必ずウィンドウモードで起動する"),
            Row::Switch(at::FAST_READ_TEXT, "一度読んだテキストを素早く表示する"),
            Row::Switch(at::NO_EFFECTS, "画面表示を素早く表示する"),
            Row::Switch(at::MARK_CHOICES, "一度選択した選択肢の色を変えて表示する"),
            Row::Switch(at::SAVE_LOG, "バックログのデータもセーブ・ロードを行う"),
            Row::Switch(at::SKIP_READ_ONLY, "スキップを未読テキストで中断する"),
            Row::Wait(at::SKIP_WAIT, "スキップ速度"),
        ],
    ),
    (
        "テキスト",
        &[
            Row::Speed,
            Row::Wait(at::AUTO_WAIT, "テキスト停止時間"),
            Row::Style,
            Row::Switch(at::PANEL, "メッセージ箇所の背景明度を落とす"),
        ],
    ),
    (
        "サウンド",
        &[
            Row::Switch(at::MUSIC_ON, "BGMを再生する"),
            Row::Volume(at::MUSIC_VOLUME),
            Row::Switch(at::SOUND_ON, "効果音を再生する"),
            Row::Volume(at::SOUND_VOLUME),
            Row::Switch(at::VOICE_ON, "音声を再生する"),
            Row::Speaker,
            Row::Voice,
            Row::Switch(at::VOICE_PAN, "立ち位置による音声の左右割り振りを行う"),
        ],
    ),
];

/// The settings while they are open. Nothing is kept before OK.
pub(crate) struct Settings {
    page: usize,
    speaker: usize,
    new: BTreeMap<usize, i32>,
}

fn wide(offset: usize) -> bool {
    matches!(offset, at::SKIP_WAIT | at::TEXT_SPEED | at::AUTO_WAIT)
}

impl Settings {
    pub fn open(w: &mut World, page: usize) -> Self {
        let own = Self { page, speaker: 0, new: BTreeMap::new() };
        own.show(w);
        own
    }
    fn value(&self, w: &World, offset: usize) -> i32 {
        self.new.get(&offset).copied().unwrap_or_else(|| {
            if wide(offset) { w.data.int(offset) } else { w.data.byte(offset) }
        })
    }
    fn voice(&self) -> usize {
        at::VOICE_VOLUMES + 1 + self.speaker
    }

    fn show(&self, w: &mut World) {
        let mut widgets = vec![json!({
            "id": PANEL, "rect": [80, 20, 480, 440], "kind": "panel", "z": 10000, "modal": true,
            "color": [28, 32, 44, 248],
        })];
        let mut put = |id: u32, kind: &str, rect: [i32; 4], text: &str, more: Json| {
            let mut widget = json!({
                "id": id, "parent": PANEL, "kind": kind, "rect": rect, "text": text,
                "font": "default", "text_size": 16,
            });
            if let Json::Object(more) = more {
                more.into_iter().for_each(|(name, value)| widget[name] = value);
            }
            widgets.push(widget);
        };
        for (i, (name, _)) in PAGES.iter().enumerate() {
            let color = if i == self.page { [90, 110, 160, 255] } else { [50, 58, 78, 255] };
            put(TAB + i as u32, "button", [12 + 154 * i as i32, 10, 148, 30], name, json!({"color": color}));
        }
        let switch = |on: bool| json!({"value": if on { 1.0 } else { 0.0 }});
        let slider = |value: i32, of: i32| json!({"value": f64::from(value.clamp(0, of)) / f64::from(of)});
        let mut y = 54;
        for (i, row) in PAGES[self.page].1.iter().enumerate() {
            let id = ROWS + 10 * i as u32;
            match *row {
                Row::Switch(offset, text) => {
                    put(id, "toggle", [16, y, 448, 30], text, switch(self.value(w, offset) != 0));
                }
                Row::Wait(offset, text) => {
                    let value = self.value(w, offset);
                    put(id + 1, "label", [16, y, 250, 24], text, Json::Null);
                    put(id + 2, "label", [330, y, 134, 24], &format!("{value}ミリ秒"), Json::Null);
                    y += 28;
                    put(id, "slider", [24, y, 432, 24], "", slider(value, 5000));
                }
                Row::Volume(offset) => {
                    put(id, "slider", [40, y, 416, 24], "", slider(self.value(w, offset), 75));
                }
                Row::Voice => {
                    put(id, "slider", [40, y, 416, 24], "", slider(self.value(w, self.voice()), 75));
                }
                Row::Speaker => {
                    put(id, "button", [40, y, 32, 28], "<", Json::Null);
                    put(id + 1, "label", [84, y, 328, 28], SPEAKERS[self.speaker].0, Json::Null);
                    put(id + 2, "button", [424, y, 32, 28], ">", Json::Null);
                }
                Row::Speed => {
                    let value = self.value(w, at::TEXT_SPEED);
                    let at = SPEEDS.iter().position(|(own, _)| *own == value).unwrap_or(2);
                    put(id + 1, "label", [16, y, 250, 24], "テキスト表示速度", Json::Null);
                    put(id + 2, "label", [330, y, 134, 24], SPEEDS[at].1, Json::Null);
                    y += 28;
                    put(id, "slider", [24, y, 432, 24], "", slider(at as i32, 5));
                }
                Row::Style => {
                    let value = self.value(w, at::TEXT_STYLE);
                    for (n, (own, text)) in STYLES.into_iter().enumerate() {
                        let n = n as i32;
                        let rect = [16 + 150 * (n % 3), y + 32 * (n / 3), 146, 28];
                        put(id + n as u32, "toggle", rect, text, switch(own == value));
                    }
                    y += 32;
                }
            }
            y += 36;
        }
        put(OK, "button", [230, 400, 110, 30], "OK", Json::Null);
        put(CANCEL, "button", [354, 400, 110, 30], "キャンセル", Json::Null);
        w.ui.extend(widgets.into_iter().map(|widget| json!({"op": "put", "widget": widget})));
    }

    /// Follows what the user does. True when the settings are closed.
    pub fn poll(&mut self, w: &mut World, h: &mut dyn HostServices, client: ClientId, escape: bool) -> Result<bool> {
        let events: Vec<Json> = serde_json::from_slice(&h.query_engine(client, EngineQuery::UiEvents)?)?;
        let mut again = false;
        let mut close = escape.then_some(false);
        for event in events {
            let Some(id) = event["widget"]["id"].as_u64().map(|id| id as u32) else { continue };
            let pressed = event["kind"] == "activate";
            let value = if event["kind"] == "change" { event["value"].as_f64() } else { None };
            match id {
                OK if pressed => close = Some(true),
                CANCEL if pressed => close = Some(false),
                TAB..ROWS if pressed && ((id - TAB) as usize) < PAGES.len() => {
                    self.page = (id - TAB) as usize;
                    again = true;
                }
                ROWS.. => {
                    let part = (id - ROWS) % 10;
                    let Some(row) = PAGES[self.page].1.get(((id - ROWS) / 10) as usize) else { continue };
                    again |= self.change(w, *row, part, pressed, value);
                }
                _ => {}
            }
        }
        if let Some(keep) = close {
            if keep {
                for (offset, value) in std::mem::take(&mut self.new) {
                    if wide(offset) { w.data.set_int(offset, value) } else { w.data.set_byte(offset, value) }
                }
                w.save_options()?;
            }
            self.new.clear();
            self.sound(w);
            w.sounds.stop(VOICE - 1, false);
            w.ui.push(json!({"op": "remove", "id": PANEL}));
            return Ok(true);
        }
        if again {
            w.ui.push(json!({"op": "remove", "id": PANEL}));
            self.show(w);
        }
        Ok(false)
    }
    fn change(&mut self, w: &mut World, row: Row, part: u32, pressed: bool, value: Option<f64>) -> bool {
        let scaled = |of: f64| value.map(|value| (value.clamp(0.0, 1.0) * of).round() as i32);
        match row {
            Row::Switch(offset, _) => {
                let Some(on) = scaled(1.0) else { return false };
                self.new.insert(offset, on);
                self.sound(w);
                return false;
            }
            Row::Wait(offset, _) => {
                let Some(steps) = scaled(20.0) else { return false };
                self.new.insert(offset, steps * 250);
            }
            Row::Volume(offset) => {
                let Some(volume) = scaled(75.0) else { return false };
                self.new.insert(offset, volume);
                self.sound(w);
                return false;
            }
            Row::Voice => {
                let Some(volume) = scaled(75.0) else { return false };
                self.new.insert(self.voice(), volume);
                let on = self.value(w, at::VOICE_ON) != 0;
                // The program tries voices on its second channel for effects.
                w.sounds.play(VOICE - 1, on, SPEAKERS[self.speaker].1, false, 0, volume, false);
                w.sounds.set_volume(VOICE - 1, volume);
                return false;
            }
            Row::Speaker => {
                if !pressed || part == 1 {
                    return false;
                }
                let count = SPEAKERS.len();
                self.speaker = (self.speaker + if part == 0 { count - 1 } else { 1 }) % count;
            }
            Row::Speed => {
                let Some(at) = scaled(5.0) else { return false };
                self.new.insert(at::TEXT_SPEED, SPEEDS[at as usize].0);
            }
            Row::Style => {
                if value.is_none() {
                    return false;
                }
                let Some((style, _)) = STYLES.get(part as usize) else { return false };
                self.new.insert(at::TEXT_STYLE, *style);
            }
        }
        true
    }
    /// What plays follows the switches and sliders.
    fn sound(&self, w: &mut World) {
        let music = (self.value(w, at::MUSIC_ON) != 0, self.value(w, at::MUSIC_VOLUME));
        let sound = (self.value(w, at::SOUND_ON) != 0, self.value(w, at::SOUND_VOLUME));
        for n in MUSIC..SOUND {
            w.sounds.regulate(n, music.0, music.1);
        }
        w.sounds.regulate(SOUND, sound.0, sound.1);
        if self.value(w, at::VOICE_ON) == 0 {
            w.sounds.stop_voices();
        }
    }
}
