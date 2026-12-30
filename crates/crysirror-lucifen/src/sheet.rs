// SPDX-License-Identifier: MPL-2.0
//! The program's own settings window: keys, mouse, and the rest. The original
//! shows a Windows property sheet; this one is drawn by the engine.
use crate::settings::Settings;
use serde_json::{Value as Json, json};

const OK: u32 = 1;
const CANCEL: u32 = 2;
const RESET: u32 = 3;
const TAB: u32 = 4;
const LAST_TAB: u32 = TAB + 2;
/// Labels, which answer nothing.
const LABEL: u32 = 9;
/// Controls of the open page, by their number in [`page`].
const CONTROL: u32 = 10;

/// Places in the settings block.
const PAGE: usize = 2;
const KEYS: usize = 106;
const BLOCK: usize = 164;

const TABS: [&str; 3] = ["キーボード", "マウス・ジョイスティック", "その他"];
const ACTIONS: [&str; 14] = [
    "決定",
    "キャンセル",
    "オートプレイ",
    "セーブ",
    "ロード",
    "クイックセーブ",
    "クイックロード",
    "ウィンドウを消去",
    "システムメニュー",
    "環境設定",
    "テキスト履歴",
    "次の選択肢までスキップ",
    "前の選択肢に戻る",
    "タイトルに戻る",
];
const CHOICES: [&str; 7] = [
    "割り当て無し",
    "システムメニュー",
    "ウィンドウを消去",
    "オートプレイ",
    "次の選択肢までスキップ",
    "セーブ",
    "ロード",
];

/// The name of a key the player may bind; the original leaves out the keys
/// it needs itself.
fn key_name(code: u8) -> Option<&'static str> {
    const ROW: [&str; 57] = [
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "", "BackSpace", "", "Q", "W", "E", "R", "T", "Y", "U",
        "I", "O", "P", "[", "]", "", "", "A", "S", "D", "F", "G", "H", "J", "K", "L", ";", ":", "]", "", "\\", "Z",
        "X", "C", "V", "B", "N", "M", ",", ".", "/", "", "テンキー[*]", "", "Space", "",
    ];
    const PAD: [&str; 13] = [
        "テンキー[7]", "テンキー[8]", "テンキー[9]", "テンキー[-]", "テンキー[4]", "テンキー[5]", "テンキー[6]", "テンキー[+]", "テンキー[1]",
        "テンキー[2]", "テンキー[3]", "テンキー[0]", "テンキー[.]",
    ];
    let name = match code {
        2..=58 => ROW[code as usize - 2],
        64 => "F6",
        65 => "F7",
        66 => "F8",
        67 => "F9",
        68 => "F10",
        71..=83 => PAD[code as usize - 71],
        87 => "F11",
        88 => "F12",
        181 => "テンキー[/]",
        199 => "Home",
        201 => "PageUp",
        207 => "End",
        209 => "PageDown",
        210 => "Insert",
        211 => "Delete",
        _ => "",
    };
    (!name.is_empty()).then_some(name)
}

/// What a control changes, by its place in the settings block.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Check(usize, &'static str),
    /// One of two values.
    Either(usize, [&'static str; 2]),
    /// One of [`CHOICES`].
    Choice(usize, &'static str),
    /// The number of an action.
    Key(usize),
    /// Place, bytes, largest value, step, name and unit.
    Slider(usize, usize, i32, i32, &'static str, &'static str),
}

/// The controls of a page. Those for pads and for the window of the original
/// film player are left out: the host answers for both.
fn page(number: usize) -> Vec<Control> {
    use Control::*;
    match number {
        0 => (0..14)
            .map(Key)
            .chain([Either(120, ["強制早送りキー: Shift", "強制早送りキー: Ctrl"]), Check(121, "未読テキストは早送りしない")])
            .collect(),
        1 => vec![
            Choice(137, "右ボタン"),
            Choice(140, "ホイールボタン"),
            Check(139, "右クリックでオートプレイを解除する"),
            Either(138, ["ホイール↑: テキスト履歴表示", "ホイール↑: テキスト巻き戻し"]),
            Check(141, "ホイール↓で次ページを表示（テキストを読み進める）"),
        ],
        _ => vec![
            Check(157, "セーブ時に現在のテキストをコメントとして設定する"),
            Check(162, "テキスト履歴フォントにアンチエイリアスをかける"),
            Check(10, "画面下にマウスカーソル移動でフレームを消去する"),
            Check(145, "終了時にウィンドウの位置を保存する"),
            Check(0, "Webページ表示時に確認ダイアログを表示する"),
            Check(146, "ムービーを再生する"),
            Slider(148, 4, 256, 1, "ムービーの音量", ""),
            Check(13, "ポップアップヒントを表示する"),
            Slider(16, 4, 3000, 10, "ヒントが表示されるまでの待ち時間", "ミリ秒"),
            Slider(26, 1, 255, 1, "テキスト履歴 保存ページ数", "ページ"),
            Check(27, "テキスト履歴データのセーブ・ロードを行う"),
        ],
    }
}

/// The settings being changed.
struct Draft {
    raw: [u8; BLOCK],
    page: usize,
    /// The action that takes the next key.
    active: usize,
}

impl Draft {
    fn number(&self, at: usize, bytes: usize) -> i32 {
        match bytes {
            4 => i32::from_le_bytes([0, 1, 2, 3].map(|n| self.raw[at + n])),
            _ => i32::from(self.raw[at]),
        }
    }
    fn set_number(&mut self, at: usize, bytes: usize, value: i32) {
        self.raw[at..at + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
    }
    /// Gives a key to the active action and takes it from any other.
    fn bind(&mut self, code: u8) -> bool {
        let keys = &mut self.raw[KEYS..KEYS + ACTIONS.len()];
        if key_name(code).is_none() || keys[self.active] == code {
            return false;
        }
        for key in keys.iter_mut().filter(|key| **key == code) {
            *key = 0;
        }
        keys[self.active] = code;
        self.active = (self.active + 1) % ACTIONS.len();
        true
    }
    /// The player used a control; a slider says where it is.
    fn act(&mut self, control: Control, value: f32) {
        match control {
            Control::Check(at, _) | Control::Either(at, _) => self.raw[at] = u8::from(self.raw[at] == 0),
            Control::Choice(at, _) => self.raw[at] = (self.raw[at] + 1) % CHOICES.len() as u8,
            Control::Key(action) => self.active = action,
            Control::Slider(at, bytes, most, step, ..) => {
                let steps = (value.clamp(0.0, 1.0) * (most / step) as f32).round() as i32;
                self.set_number(at, bytes, steps * step);
            }
        }
    }
    /// Puts the open page back to what the program starts with.
    fn reset(&mut self) {
        let first = Settings::default();
        let mut put = |at: usize, bytes: usize| self.raw[at..at + bytes].copy_from_slice(&first.block()[at..at + bytes]);
        for control in page(self.page) {
            match control {
                Control::Check(at, _) | Control::Either(at, _) | Control::Choice(at, _) => put(at, 1),
                Control::Key(action) => put(KEYS + action, 1),
                Control::Slider(at, bytes, ..) => put(at, bytes),
            }
        }
    }
}

/// The open window. It is part of the player's own picture, so that the keys
/// reach it while the mouse is over it.
pub(crate) struct Sheet {
    draft: Draft,
    canvas: [i32; 2],
    /// The slider the mouse holds.
    grip: Option<u32>,
}

/// What the player does in this tick.
pub(crate) struct Hands<'a> {
    pub at: [i32; 2],
    pub clicked: bool,
    pub held: bool,
    /// Whether a key of a scan code went down.
    pub struck: &'a dyn Fn(u8) -> bool,
}

const SIZE: [i32; 2] = [660, 500];

/// Something the window shows.
enum Part {
    Label(String),
    /// Text and whether it is chosen.
    Button(String, bool),
    /// How far it is filled.
    Bar(f32),
}

impl Sheet {
    pub fn new(settings: &Settings, canvas: [u32; 2]) -> Self {
        let raw = *settings.block();
        Self {
            draft: Draft { page: usize::from(raw[PAGE]).min(2), raw, active: 0 },
            canvas: canvas.map(|n| n as i32),
            grip: None,
        }
    }

    fn corner(&self) -> [i32; 2] {
        [0, 1].map(|n| (self.canvas[n] - SIZE[n]) / 2)
    }

    /// Everything on the window, by number and place on it.
    fn parts(&self) -> Vec<(u32, [i32; 4], Part)> {
        let draft = &self.draft;
        let button = |text: &str| Part::Button(text.to_owned(), false);
        let mut out = vec![
            (RESET, [12, 460, 160, 30], button("初期設定に戻す")),
            (OK, [412, 460, 114, 30], button("OK")),
            (CANCEL, [534, 460, 114, 30], button("キャンセル")),
        ];
        for (n, text) in TABS.iter().enumerate() {
            out.push((TAB + n as u32, [12 + 214 * n as i32, 10, 208, 30], Part::Button((*text).to_owned(), draft.page == n)));
        }
        let mut y = 54;
        for (n, control) in page(draft.page).into_iter().enumerate() {
            let id = CONTROL + n as u32;
            match control {
                Control::Key(action) => {
                    let [x, y] = [12 + 324 * (action as i32 / 7), 54 + 40 * (action as i32 % 7)];
                    out.push((LABEL, [x, y, 186, 30], Part::Label(ACTIONS[action].to_owned())));
                    let name = key_name(draft.raw[KEYS + action]).unwrap_or("");
                    out.push((id, [x + 190, y, 122, 30], Part::Button(name.to_owned(), draft.active == action)));
                    continue;
                }
                Control::Check(at, text) => {
                    let mark = if draft.raw[at] != 0 { "■" } else { "□" };
                    y = y.max(if draft.page == 0 { 380 } else { 0 });
                    out.push((id, [12, y, 636, 30], button(&format!("{mark} {text}"))));
                }
                Control::Either(at, texts) => {
                    y = y.max(if draft.page == 0 { 340 } else { 0 });
                    out.push((id, [12, y, 636, 30], button(texts[usize::from(draft.raw[at] != 0)])));
                }
                Control::Choice(at, text) => {
                    out.push((LABEL, [12, y, 186, 30], Part::Label(text.to_owned())));
                    out.push((id, [202, y, 446, 30], button(CHOICES[usize::from(draft.raw[at]) % CHOICES.len()])));
                }
                Control::Slider(at, bytes, most, _, text, unit) => {
                    let value = draft.number(at, bytes);
                    out.push((LABEL, [12, y, 400, 30], Part::Label(format!("{text}: {value} {unit}"))));
                    out.push((id, [418, y + 4, 230, 22], Part::Bar(value as f32 / most as f32)));
                }
            }
            y += 36;
        }
        out
    }

    /// The window as engine layers.
    pub fn scene(&self, scene: &mut Vec<Json>) {
        let [left, top] = self.corner();
        let mut fill = |rect: [i32; 4], color: [u8; 4]| scene.push(json!({"rect": rect, "paint": {"kind": "solid", "color": color}}));
        fill([0, 0, self.canvas[0], self.canvas[1]], [0, 0, 0, 96]);
        fill([left, top, SIZE[0], SIZE[1]], [48, 48, 56, 255]);
        for (_, [x, y, w, h], part) in self.parts() {
            let [x, y] = [x + left, y + top];
            let mut fill = |rect: [i32; 4], color: [u8; 4]| scene.push(json!({"rect": rect, "paint": {"kind": "solid", "color": color}}));
            let text = match part {
                Part::Label(text) => text,
                Part::Button(text, lit) => {
                    fill([x, y, w, h], if lit { [64, 112, 176, 255] } else { [80, 80, 92, 255] });
                    text
                }
                Part::Bar(part) => {
                    fill([x, y, w, h], [80, 80, 92, 255]);
                    fill([x, y, ((w as f32 * part) as i32).clamp(1, w), h], [70, 170, 225, 255]);
                    continue;
                }
            };
            if !text.is_empty() {
                scene.push(json!({"rect": [x + 7, y + 5, w - 8, h - 5],
                    "paint": {"kind": "text", "text": text, "font": "default", "size": 15}}));
            }
        }
    }

    /// The settings to keep, or that nothing changes, once the window is
    /// closed.
    pub fn poll(&mut self, hands: &Hands) -> Option<Option<[u8; BLOCK]>> {
        let [left, top] = self.corner();
        let at = [hands.at[0] - left, hands.at[1] - top];
        if !hands.held && !hands.clicked {
            self.grip = None;
        }
        let parts = self.parts();
        let used = parts.iter().find(|(id, [x, y, w, h], part)| match self.grip {
            Some(grip) => *id == grip,
            None => {
                let over = (*x..x + w).contains(&at[0]) && (*y..y + h).contains(&at[1]);
                hands.clicked && over && !matches!(part, Part::Label(_))
            }
        });
        let mut closed = match ((hands.struck)(28), (hands.struck)(1)) {
            (_, true) => Some(false),
            (true, _) => Some(true),
            _ => None,
        };
        if let Some((id, [x, _, w, _], part)) = used {
            if matches!(part, Part::Bar(_)) {
                self.grip = Some(*id);
            }
            match *id {
                OK => closed = Some(true),
                CANCEL => closed = Some(false),
                RESET => self.draft.reset(),
                TAB..=LAST_TAB => self.draft.page = (*id - TAB) as usize,
                id => {
                    if let Some(control) = page(self.draft.page).get((id - CONTROL) as usize) {
                        self.draft.act(*control, (at[0] - x) as f32 / *w as f32);
                    }
                }
            }
        }
        if self.draft.page == 0
            && let Some(code) = (2..=211).find(|code| key_name(*code).is_some() && (hands.struck)(*code))
        {
            self.draft.bind(code);
        }
        self.draft.raw[PAGE] = self.draft.page as u8;
        closed.map(|kept| kept.then_some(self.draft.raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(page: usize) -> Draft {
        Draft { raw: *Settings::default().block(), page, active: 0 }
    }

    #[test]
    fn a_key_belongs_to_one_action() {
        let mut draft = draft(0);
        // Z confirms and X goes back at first.
        assert_eq!(draft.raw[KEYS..KEYS + 2], [44, 45]);
        assert!(draft.bind(45));
        assert_eq!(draft.raw[KEYS..KEYS + 2], [45, 0]);
        assert_eq!(draft.active, 1);
        assert!(!draft.bind(59), "F1 loads a slot");
        draft.reset();
        assert_eq!(draft.raw[KEYS..KEYS + 2], [44, 45]);
    }

    #[test]
    fn controls_change_their_own_places() {
        for number in 0..3 {
            for control in page(number) {
                let mut draft = draft(number);
                let before = draft.raw;
                draft.act(control, 0.5);
                let places = before.iter().zip(draft.raw).filter(|(a, b)| **a != *b).count();
                match control {
                    Control::Key(action) => assert_eq!((draft.active, places), (action, 0)),
                    _ => assert!(places > 0, "{control:?}"),
                }
                draft.reset();
                assert_eq!(draft.raw, before, "{control:?}");
            }
        }
    }

    #[test]
    fn the_mouse_and_the_keys_reach_the_window() {
        let mut sheet = Sheet::new(&Settings::default(), [800, 600]);
        let none = |_: u8| false;
        let click = |x: i32, y: i32| Hands { at: [70 + x, 50 + y], clicked: true, held: true, struck: &none };
        // Any key while the mouse rests on the window.
        let key = |code: u8| code == 47;
        assert!(sheet.poll(&Hands { at: [300, 120], clicked: false, held: false, struck: &key }).is_none());
        assert_eq!(sheet.draft.raw[KEYS], 47);
        sheet.poll(&click(450, 20));
        assert_eq!(sheet.draft.page, 2);
        // A slider follows the mouse until the button is let go.
        sheet.poll(&click(418 + 115, 54 + 36 * 6 + 10));
        assert_eq!(sheet.draft.number(148, 4), 128);
        sheet.poll(&Hands { at: [0, 0], clicked: false, held: true, struck: &none });
        assert_eq!(sheet.draft.number(148, 4), 0);
        sheet.poll(&Hands { at: [0, 0], clicked: false, held: false, struck: &none });
        let kept = sheet.poll(&click(420, 470)).flatten().expect("OK keeps the settings");
        assert_eq!((kept[KEYS], kept[PAGE], kept[148]), (47, 2, 0));
        let mut sheet = Sheet::new(&Settings::default(), [800, 600]);
        assert_eq!(sheet.poll(&click(540, 470)), Some(None));
    }
}
