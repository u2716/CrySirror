// SPDX-License-Identifier: MPL-2.0
//! `default.ini` and the settings scripts register while they run.
use crate::keys as key;
use serde::{Deserialize, Serialize};
use crate::assets::Picture;
use std::{collections::BTreeMap, sync::Arc};

/// The game's `default.ini`: CP932 `name = value` lines with `//` comments.
#[derive(Clone, Debug)]
pub(crate) struct Profile {
    /// 1 keeps the native per-step waits, 2 and up make the time a total.
    pub transition_wait: i32,
    pub shadow: i32,
    pub border: i32,
    /// Characters that never start a line.
    pub kinsoku: Vec<char>,
    /// A run of such characters takes the one before it to the next line.
    pub push_out: bool,
    /// Opening strings that indent the lines after them.
    pub indents: Vec<String>,
    /// Layers whose sprites ignore the layer's transmittance.
    pub plain_sprites: Vec<i32>,
    /// Pictures under these folders are placed from the screen centre.
    pub centred: Vec<String>,
    pub centre_omits: [bool; 2],
    pub mode_exclusive: bool,
    pub select_id_auto: bool,
    pub select_centre: bool,
    /// Sound group silenced while text is skipped.
    pub skip_silent_group: Option<i32>,
    pub skip_scroll_speed: i32,
    pub without_transmittance: Vec<i32>,
    pub without_layer: Vec<i32>,
    pub without_file: Vec<i32>,
    pub history_saved: bool,
    /// Every save carries the last selection's slot along.
    pub select_saved: bool,
    /// Loading brings the turn icon's sequence back.
    pub icon_saved: bool,
    pub history_whole: bool,
    /// Space after an entry of the history.
    pub history_rows: i32,
    /// Space over each layer's text within an entry.
    pub history_lines: i32,
    pub history_effect: Option<i32>,
    pub icon_place: i32,
    /// Volumes follow a power curve instead of being even steps in decibels.
    pub volume_curve: bool,
    pub icon_offset: [i32; 2],
    pub index_start: usize,
}

const KINSOKU: &str = "、。」』］】）！？　っッァィゥェォ";

impl Profile {
    pub fn parse(bytes: &[u8]) -> Self {
        let (text, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
        let mut values = BTreeMap::new();
        for line in text.lines() {
            let line = line.split("//").next().unwrap_or("");
            if let Some((name, value)) = line.split_once('=') {
                values.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let text = |name: &str| values.get(&name.to_ascii_lowercase());
        let words = |name: &str| -> Vec<String> {
            text(name).map_or(vec![], |v| {
                v.split([',', ' ', '\t'])
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
        };
        let list = |name: &str| -> Vec<i32> {
            words(name)
                .iter()
                .filter_map(|word| word.parse().ok())
                .collect()
        };
        let number = |name: &str| list(name).first().copied();
        let flag = |name: &str| number(name) == Some(1);
        let omits = words("GraphicBacePointToCenterOmitAxis")
            .concat()
            .to_ascii_lowercase();
        let offset = list("HistorySoundIconPositionSet");
        Self {
            transition_wait: number("TransitionWaitType").unwrap_or(0),
            shadow: number("FontShadowThickSize").unwrap_or(2).clamp(0, 16),
            border: number("FontBorderThickSize").unwrap_or(2).clamp(0, 32),
            kinsoku: text("LineHeadManageCharacter")
                .map_or(KINSOKU, String::as_str)
                .chars()
                .collect(),
            push_out: flag("LineHeadManageType"),
            indents: words("IndentText"),
            plain_sprites: list("SpriteWithoutGraphicAttribute"),
            centred: words("GraphicBacePointToCenterFolder")
                .iter()
                .map(|folder| crate::assets::key(folder))
                .collect(),
            centre_omits: [omits.contains('x'), omits.contains('y')],
            mode_exclusive: flag("ModeExclusive"),
            select_id_auto: flag("SelectIDAutoSet"),
            select_centre: flag("SelectIsCenterIndicateOn"),
            skip_silent_group: number("SoundGroupNumberToSkipSilent").filter(|n| *n >= 0),
            skip_scroll_speed: number("SkipScrollSpeed").unwrap_or(1).max(1),
            without_transmittance: list("SaveDataWithoutGraphicTransmittance"),
            without_layer: list("SaveDataWithoutGraphicLayer"),
            without_file: list("SaveDataWithoutGraphicFile"),
            select_saved: flag("SaveDataIntoSelectPointData") || flag("SelectPointSaveDataEnable"),
            icon_saved: flag("SaveDataIntoKeyWaitIconNumber"),
            history_saved: number("SaveDataIntoHistoryData") != Some(0),
            history_whole: flag("HistoryStringVisibleCompleteOnly"),
            history_rows: number("HistoryRowsMargin").unwrap_or(30),
            history_lines: number("HistoryLineMargin").unwrap_or(0),
            history_effect: number("HistoryFontEffectSet"),
            volume_curve: number("SoundVolumeType").is_some_and(|kind| kind != 0),
            icon_place: number("HistorySoundIconPositionType").unwrap_or(0),
            icon_offset: [
                offset.first().copied().unwrap_or(0),
                offset.get(1).copied().unwrap_or(0),
            ],
            index_start: number("SaveDataIndexCommentStartLength").unwrap_or(0).max(0) as usize,
        }
    }

    /// Amplitude of a sound whose script volume is `volume` of one.
    pub fn sound_gain(&self, volume: f32) -> f32 {
        self.amplitude(volume, 25.0)
    }
    /// Amplitude of a movie, whose curve is steeper.
    pub fn movie_gain(&self, volume: f32) -> f32 {
        self.amplitude(volume, 100.0 / 3.0)
    }
    fn amplitude(&self, volume: f32, slope: f32) -> f32 {
        if volume <= 0.0 {
            return 0.0;
        }
        let decibels = if self.volume_curve {
            slope * volume.log10()
        } else {
            100.0 * (volume - 1.0)
        };
        10f32.powf(decibels.clamp(-100.0, 0.0) / 20.0)
    }

    pub fn is_centred(&self, name: &str) -> bool {
        let name = crate::assets::key(name);
        self.centred.iter().any(|folder| name.starts_with(folder))
    }
}

/// One `DefaultFontSet` slot.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Font {
    pub height: i32,
    /// Requested full-width cell; zero takes the face's own.
    pub width: i32,
    pub weight: i32,
    /// Pen step of a full-width character and of a line.
    pub advance: [i32; 2],
}
impl Default for Font {
    fn default() -> Self {
        Self {
            height: 24,
            width: 0,
            weight: 400,
            advance: [24, 24],
        }
    }
}

/// The five sprites, area and sounds of a system button.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Area {
    pub layer: i32,
    /// Left, top, right and bottom from the layer's position.
    pub rect: [i32; 4],
    pub source: i32,
    pub at: [i32; 2],
    /// Sequences while idle, pointed at and unavailable; negative for none.
    pub states: [i32; 3],
    pub hover_sound: Option<i32>,
    pub click_sound: Option<i32>,
    pub third_sound: Option<i32>,
}

/// A script a click, a hover or a key starts from any wait.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shortcut {
    pub script: String,
    pub area: Option<Area>,
    pub keys: Vec<i32>,
    pub hover: bool,
}

/// Which system button an `AreaSet*` operation configures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Button {
    History,
    Skip,
    AlreadySkip,
    Auto,
    AutoRunning,
    Erase,
    HistoryNext,
    HistoryPrev,
    HistoryPageNext,
    HistoryPagePrev,
    HistoryHead,
    HistoryLast,
    HistoryExit,
    HistoryVoice,
    HistoryIndicate,
    HistoryBarV,
    HistoryBarH,
}

/// The status icon of a running mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Icon {
    pub layer: i32,
    pub at: [i32; 2],
    pub source: i32,
    pub sequence: i32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct SelectColours {
    pub hover: i32,
    pub normal: i32,
    pub read_hover: i32,
    pub read_normal: i32,
    pub effect: i32,
}

/// How an entry's text on a saved-game layer is set.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SlotFont {
    pub font: i32,
    pub colour: i32,
    pub effect: i32,
}

/// What scripts register once and the whole session keeps.
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub fonts: BTreeMap<i32, Font>,
    pub ruby_font: i32,
    pub graphic_font: Option<Arc<Picture>>,
    pub original_font: Option<Arc<Picture>>,
    pub text_group: Vec<i32>,
    pub effect: i32,
    pub shadow: i32,
    pub border: i32,
    pub read_colour: Option<i32>,
    pub read_instant: bool,
    pub text_speed: i32,
    pub auto_speed: i32,
    pub auto_character: i32,
    pub transition_mode: i32,
    pub transition_skip: bool,
    pub cancel_auto: bool,
    pub cancel_skip: bool,
    pub cancel_read_skip: bool,
    pub mode_exclusive: bool,
    pub skip_scroll_speed: i32,
    pub key_functions: i32,
    pub select_functions: i32,
    pub mouse_functions: i32,
    pub select_colours: SelectColours,
    pub select_mode: i32,
    pub select_marker: [i32; 2],
    pub select_place: SelectPlace,
    pub select_transition: [i32; 2],
    pub select_id: Option<i32>,
    pub icon_on: bool,
    pub icon_sequence: i32,
    pub areas: BTreeMap<Button, Vec<Area>>,
    pub shortcuts: BTreeMap<i32, Shortcut>,
    pub icons: BTreeMap<Button, Icon>,
    pub keys: BTreeMap<Keys, Vec<i32>>,
    pub history_page: i32,
    pub history_window: Option<(i32, [i32; 4])>,
    pub history_colours: [i32; 2],
    pub history_groups: Vec<i32>,
    pub history_icon: Option<[i32; 3]>,
    pub history_channel: Option<i32>,
    pub history_exit_next: bool,
    pub history_keep_voice: bool,
    pub submenu: Option<(String, i32)>,
    pub keep_voice: bool,
    pub movie_volume: i32,
    pub save_enabled: bool,
    pub load_enabled: bool,
    pub load_stops_drawing: bool,
    pub load_script: Option<String>,
    pub exit_silent: bool,
    pub cursor_hide: i32,
    pub slot_picture: Option<[i32; 4]>,
    pub slot_font: SlotFont,
    pub slot_date: Option<([i32; 2], String, Vec<i32>)>,
    pub slot_index: Option<[i32; 2]>,
    pub slot_comment: Option<Vec<i32>>,
    pub slot_index_font: SlotFont,
    pub slot_comment_font: SlotFont,
}

/// Offsets and steps of `Case` lines without an explicit position.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct SelectPlace {
    pub layer: i32,
    pub offset: [i32; 2],
    pub step: [i32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Keys {
    Decide,
    Previous,
    Next,
    Erase,
    Auto,
    History,
    Skip,
    SkipToggle,
}

impl Settings {
    pub fn new(profile: &Profile) -> Self {
        Self {
            fonts: BTreeMap::new(),
            ruby_font: 0,
            graphic_font: None,
            original_font: None,
            text_group: vec![],
            effect: 2,
            shadow: 0,
            border: 0,
            read_colour: None,
            read_instant: false,
            text_speed: 30,
            auto_speed: 1000,
            auto_character: 0,
            transition_mode: 2,
            transition_skip: true,
            cancel_auto: true,
            cancel_skip: true,
            cancel_read_skip: true,
            mode_exclusive: profile.mode_exclusive,
            skip_scroll_speed: profile.skip_scroll_speed,
            key_functions: 2047,
            select_functions: 127,
            mouse_functions: 0,
            select_colours: SelectColours {
                hover: 0xffffff,
                normal: 0x030303,
                read_hover: -1,
                read_normal: -1,
                effect: 0,
            },
            select_mode: 0,
            select_marker: [-1, 0],
            select_place: SelectPlace {
                layer: 0,
                offset: [0; 2],
                step: [0, 30],
            },
            select_transition: [0, 0],
            select_id: None,
            icon_on: false,
            icon_sequence: 0,
            areas: BTreeMap::new(),
            shortcuts: BTreeMap::new(),
            icons: BTreeMap::new(),
            keys: BTreeMap::from([
                (Keys::Decide, vec![13]),
                (Keys::Erase, vec![32]),
                (Keys::Skip, vec![17]),
                (Keys::Previous, vec![38]),
                (Keys::Next, vec![40]),
                (Keys::History, vec![37, 33]),
            ]),
            history_page: 1,
            history_window: None,
            history_colours: [-1, -1],
            history_groups: vec![],
            history_icon: None,
            history_channel: None,
            history_exit_next: false,
            history_keep_voice: false,
            submenu: None,
            keep_voice: false,
            movie_volume: 1000,
            save_enabled: false,
            load_enabled: false,
            load_stops_drawing: false,
            load_script: None,
            exit_silent: false,
            cursor_hide: 0,
            slot_picture: Some([5, 5, 80, 60]),
            slot_font: SlotFont {
                font: 9,
                effect: 2,
                colour: 0x303030,
            },
            slot_date: Some(([140, 5], "%4.4d/%2.2d/%2.2d %2.2d:%2.2d".into(), vec![1, 3, 4, 12, 13])),
            slot_index: Some([140, 25]),
            slot_comment: Some(vec![140, 45]),
            slot_index_font: SlotFont { font: -1, effect: -1, colour: -1 },
            slot_comment_font: SlotFont { font: -1, effect: -1, colour: -1 },
        }
    }

    pub fn font(&self, id: i32) -> Font {
        self.fonts.get(&id).copied().unwrap_or_default()
    }

    /// The buttons bits of a key table.
    pub fn mask(&self, keys: Keys) -> key::Bits {
        self.keys.get(&keys).map_or(0, |list| mask(list))
    }
    pub fn areas(&self, button: Button) -> &[Area] {
        self.areas.get(&button).map_or(&[], Vec::as_slice)
    }
}

pub(crate) fn mask(codes: &[i32]) -> key::Bits {
    codes.iter().fold(0, |bits, code| bits | virtual_key(*code))
}

/// Host input bits of a Windows virtual-key code. The key pad shares the bits
/// of the keys it doubles.
pub(crate) fn virtual_key(code: i32) -> key::Bits {
    match code {
        1 => key::MOUSE_LEFT,
        2 => key::MOUSE_RIGHT,
        4 => key::MOUSE_MIDDLE,
        8 => key::BACKSPACE,
        9 => key::TAB,
        13 => key::ENTER,
        16 | 0xa0 | 0xa1 => key::SHIFT,
        17 | 0xa2 | 0xa3 => key::CTRL,
        18 | 0xa4 | 0xa5 => key::ALT,
        27 => key::ESCAPE,
        32 => key::SPACE,
        33 => key::PAGE_UP,
        34 => key::PAGE_DOWN,
        35 => key::END,
        36 => key::HOME,
        37 | 100 => key::LEFT,
        38 | 104 => key::UP,
        39 | 102 => key::RIGHT,
        40 | 98 => key::DOWN,
        45 => key::INSERT,
        46 => key::DELETE,
        48..=57 => key::KEY_0 << (code - 48),
        112..=123 => key::F1 << (code - 112),
        65..=90 => {
            const LETTERS: [key::Bits; 26] = [
                key::KEY_A,
                key::KEY_B,
                key::KEY_C,
                key::KEY_D,
                key::KEY_E,
                key::KEY_F,
                key::KEY_G,
                key::KEY_H,
                key::KEY_I,
                key::KEY_J,
                key::KEY_K,
                key::KEY_L,
                key::KEY_M,
                key::KEY_N,
                key::KEY_O,
                key::KEY_P,
                key::KEY_Q,
                key::KEY_R,
                key::KEY_S,
                key::KEY_T,
                key::KEY_U,
                key::KEY_V,
                key::KEY_W,
                key::KEY_X,
                key::KEY_Y,
                key::KEY_Z,
            ];
            LETTERS[(code - 65) as usize]
        }
        _ => 0,
    }
}
