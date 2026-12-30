// SPDX-License-Identifier: MPL-2.0
//! What scripts register: modes, buttons, keys, fonts and defaults.
use super::{Answer, Args, colour, flag, number};
use crate::{
    settings::{Area, Button, Font, Icon, Keys, Shortcut, SlotFont},
    vm::{Flow, Player, Swap},
};

const NONE: Answer = Ok(Some(Flow::NONE));

/// A button's area: layer and rectangle, then its sprites, then its sounds.
fn area(a: Args, from: usize) -> Option<Area> {
    let count = a.len().checked_sub(from)?;
    if count < 5 {
        return None;
    }
    let n = |i: usize| a.n(from + i);
    let sound = |i: usize| (i < count).then(|| n(i)).filter(|sound| *sound >= 0);
    let mut area = Area {
        layer: n(0),
        rect: a.rect(from + 1),
        states: [-1; 3],
        ..Area::default()
    };
    if count >= 11 {
        area.source = n(5);
        area.at = [n(6), n(7)];
        area.states = [n(8), n(9), n(10)];
    }
    match count {
        12 | 15 | 16 => {
            // One more sequence, for a held button, comes before the last.
            area.states[2] = n(11);
            area.hover_sound = sound(12);
            area.click_sound = sound(13);
            area.third_sound = sound(14);
        }
        _ => {
            area.hover_sound = sound(11);
            area.click_sound = sound(12);
            area.third_sound = sound(13);
        }
    }
    Some(area)
}

impl Player {
    pub(super) fn setup(&mut self, op: &str, a: Args) -> Answer {
        let count = a.len();
        if let Some(button) = button(op) {
            let list = area(a, 0).into_iter().map(|mut area| {
                if matches!(button, Button::HistoryBarV | Button::HistoryBarH) {
                    area.rect[0] -= area.at[0];
                    area.rect[2] += area.at[0];
                    area.at[0] += area.rect[0].min(0);
                }
                area
            });
            self.settings.areas.insert(button, list.collect());
            return NONE;
        }
        if let Some(keys) = keys(op) {
            let list = a.list(0).into_iter().take(16).collect();
            self.settings.keys.insert(keys, list);
            return NONE;
        }
        if let Some(button) = icon(op) {
            if count >= 5 {
                self.settings.icons.insert(
                    button,
                    Icon {
                        layer: a.n(0),
                        at: [a.n(1), a.n(2)],
                        source: a.n(3),
                        sequence: a.n(4),
                    },
                );
            } else {
                self.settings.icons.remove(&button);
            }
            return NONE;
        }
        let modes = &mut self.modes;
        let settings = &mut self.settings;
        Ok(Some(match op {
            "ScriptSkipMode" => {
                let mode = a.n(0);
                self.frame()?.skip_mode = mode;
                if mode == 0 {
                    self.modes.skip = false;
                    self.modes.read_skip = false;
                    self.modes.left = false;
                    self.modes.right = false;
                }
                Flow::NONE
            }
            "ScriptSkipReset" | "AllSkipModeReset" => {
                *modes = Default::default();
                Flow::NONE
            }
            "SkipModeReset" | "SkipModeSet" => {
                modes.skip = op == "SkipModeSet";
                Flow::NONE
            }
            "AutoModeReset" | "AutoModeSet" => {
                modes.auto = op == "AutoModeSet";
                Flow::NONE
            }
            "AlreadySkipModeReset" | "AlreadySkipModeSet" => {
                modes.read_skip = op == "AlreadySkipModeSet";
                Flow::NONE
            }
            "SkipNoDrawReset" | "SkipNoDrawSet" => {
                modes.no_draw = op == "SkipNoDrawSet";
                Flow::NONE
            }
            "SkipModeCheck" => Flow::number(modes.skip),
            "AutoModeCheck" => Flow::number(modes.auto),
            "AlreadySkipModeCheck" => Flow::number(modes.read_skip),
            "SkipNoDrawCheck" => Flow::number(modes.no_draw),
            "ModeExclusive" => {
                settings.mode_exclusive = a.n(0) != 0;
                Flow::number(0)
            }
            "SkipModeCancelLKey" => flag(&mut settings.cancel_skip, a),
            "AutoModeCancelLKey" => flag(&mut settings.cancel_auto, a),
            "AlreadySkipModeCancelLKey" => flag(&mut settings.cancel_read_skip, a),
            "KeyWaitFunctionSet" | "KeyWaitFunctionGet" => number(&mut settings.key_functions, a),
            "SelectFunctionSet" | "SelectFunctionGet" => number(&mut settings.select_functions, a),
            "MouseSelectFunctionSet" | "MouseSelectFunctionGet" => {
                number(&mut settings.mouse_functions, a)
            }
            "SelectMode" => {
                self.select_mode(a);
                Flow::NONE
            }
            "SelectPosition" => {
                let font = self.stage.layer(self.text_window).map_or(0, |l| l.font);
                let height = self.settings.font(font).height;
                let place = &mut self.settings.select_place;
                if count >= 1 {
                    place.layer = a.n(0);
                }
                place.offset = if count >= 3 { [a.n(1), a.n(2)] } else { [0; 2] };
                place.step = if count >= 5 {
                    [a.n(3), a.n(4)]
                } else {
                    [0, height]
                };
                Flow::NONE
            }
            "SelectTransitionSet" => {
                settings.select_transition = [a.n(0), a.some(1).unwrap_or(-1)];
                Flow::NONE
            }
            "RubyFontSet" => number(&mut settings.ruby_font, a),
            "GraphicFontSet" | "OriginalFontSet" => {
                let name = a.s(0);
                if let Some(flow) = self.need([name.as_str()])? {
                    return Ok(Some(flow));
                }
                let sheet = self.picture(&name).map(|image| image.picture);
                if op == "GraphicFontSet" {
                    self.settings.graphic_font = sheet;
                } else {
                    self.settings.original_font = sheet;
                }
                Flow::NONE
            }
            "TextAlreadyColor" => {
                settings.read_colour = a.some(0).filter(|value| *value != -1);
                Flow::NONE
            }
            "TextSpeedSet" | "TextSpeedGet" => number(&mut settings.text_speed, a),
            "AutoSpeedSet" | "AutoSpeedGet" => number(&mut settings.auto_speed, a),
            "AutoModeCharactorWaitSet" | "AutoModeCharactorWaitGet" => {
                number(&mut settings.auto_character, a)
            }
            "TransitionMode" | "TransitionModeSet" => {
                if let Some(mode) = a.some(0) {
                    settings.transition_mode = match mode {
                        ..=-2 => -1,
                        -1 => 0,
                        0 => 1,
                        _ => 2,
                    };
                }
                Flow::NONE
            }
            "TransitionModeGet" => Flow::number(settings.transition_mode - 1),
            "TransitionSkip" | "TransitionSkipSet" => {
                if let Some(on) = a.some(0) {
                    settings.transition_skip = on != 0;
                }
                Flow::NONE
            }
            "TransitionSkipGet" => Flow::number(settings.transition_skip),
            "KeyWaitIcon" => {
                settings.icon_on = a.n(0) != 0;
                Flow::NONE
            }
            "KeyWaitIconNumber" => number(&mut settings.icon_sequence, a),
            "SkipScrollSpeed" => {
                if let Some(speed) = a.some(0).filter(|speed| *speed > 0) {
                    settings.skip_scroll_speed = speed;
                }
                Flow::number(settings.skip_scroll_speed)
            }
            "ExitNoMessageSet" | "ExitNoMessageGet" => flag(&mut settings.exit_silent, a),
            "HistoryTextColor" => {
                let text = a.some(0).map_or(-1, colour);
                settings.history_colours = [text, a.some(1).map_or(text, colour)];
                Flow::NONE
            }
            "HistoryWindowSet" => {
                self.history_window(a);
                Flow::NONE
            }
            "HistorySoundGroupSet" => {
                settings.history_groups = a.list(0);
                Flow::NONE
            }
            "HistorySoundIconSet" => {
                settings.history_icon = (count >= 3).then(|| [a.n(0), a.n(1), a.n(2)]);
                Flow::NONE
            }
            "HistorySoundNumberSet" => {
                settings.history_channel = a.some(0);
                Flow::NONE
            }
            "HistoryExitToNext" => flag(&mut settings.history_exit_next, a),
            "HistoryToVoiceContinue" => flag(&mut settings.history_keep_voice, a),
            "AreaSetHistoryPageSize" => number(&mut settings.history_page, a),
            "AreaSetSkipCheck" | "AreaSetAlreadySkipCheck" => {
                let button = if op == "AreaSetSkipCheck" {
                    Button::Skip
                } else {
                    Button::AlreadySkip
                };
                Flow::number(!settings.areas(button).is_empty())
            }
            "AreaSetMouseLeftScript" | "AreaSetMouseAreaScript" => {
                if count >= 7 {
                    let shortcut = Shortcut {
                        script: a.s(1),
                        area: area(a, 2),
                        keys: vec![],
                        hover: op == "AreaSetMouseAreaScript",
                    };
                    settings.shortcuts.insert(a.n(0), shortcut);
                } else {
                    settings.shortcuts.remove(&a.n(0));
                }
                Flow::NONE
            }
            "AreaSetIndicate" => {
                let area = area(a, 1);
                if area.is_some() {
                    let shortcut = Shortcut {
                        area,
                        ..Shortcut::default()
                    };
                    settings.shortcuts.insert(a.n(0), shortcut);
                } else {
                    settings.shortcuts.remove(&a.n(0));
                }
                Flow::NONE
            }
            "AreaSetKeyInScript" | "KeySetScript" => {
                if count >= 5 {
                    let shortcut = Shortcut {
                        script: a.s(1),
                        area: None,
                        keys: a.list(4),
                        hover: false,
                    };
                    settings.shortcuts.insert(a.n(0), shortcut);
                } else {
                    settings.shortcuts.remove(&a.n(0));
                }
                Flow::NONE
            }
            "AreaSetDelete" => {
                settings.shortcuts.remove(&a.n(0));
                Flow::NONE
            }
            "GraphicSwapAutoModeExecute" | "GraphicSwapSkipModeExecute" => {
                let button = if op == "GraphicSwapAutoModeExecute" {
                    Button::Auto
                } else {
                    Button::Skip
                };
                if count >= 2 {
                    let name = a.s(1);
                    if let Some(flow) = self.need([name.as_str()])? {
                        return Ok(Some(flow));
                    }
                    let swap = Swap {
                        layer: a.n(0),
                        name,
                        original: None,
                    };
                    self.swaps.insert(button, swap);
                } else {
                    self.swaps.remove(&button);
                }
                Flow::NONE
            }
            "SubMenuScript" => {
                settings.submenu = (count >= 1).then(|| (a.s(0), a.n(1)));
                Flow::NONE
            }
            "SubMenuEnableMode" => {
                self.frame()?.menu_enabled = a.n(0) != 0;
                Flow::NONE
            }
            "DefaultFontSet" => {
                self.font(a);
                Flow::NONE
            }
            "DefaultTextWindowGroup" => {
                settings.text_group = a.list(0);
                Flow::NONE
            }
            "DefaultFontEffect" => {
                settings.effect = a.n(0) + 1;
                Flow::NONE
            }
            "DefaultTextShadowColor" => {
                settings.shadow = colour(a.n(0));
                Flow::NONE
            }
            "DefaultTextBorderColor" => {
                settings.border = colour(a.n(0));
                Flow::NONE
            }
            "DefaultKeyinSoundStopSet" | "DefaultKeyinSoundStopGet" => {
                let mut stop = !settings.keep_voice;
                let flow = flag(&mut stop, a);
                settings.keep_voice = !stop;
                flow
            }
            "AlreadyNoWaitModeSet" | "AlreadyNoWaitModeGet" => {
                flag(&mut settings.read_instant, a)
            }
            "SaveEnableMode" => flag(&mut settings.save_enabled, a),
            "LoadEnableMode" => flag(&mut settings.load_enabled, a),
            "SaveDataLoadToCallScript" => {
                settings.load_script = Some(a.s(0)).filter(|name| !name.is_empty());
                Flow::NONE
            }
            "SaveDataLoadToDrawStop" => flag(&mut settings.load_stops_drawing, a),
            "SaveDataDisplaySetToFont" => {
                let base = &mut settings.slot_font;
                base.font = a.n(0);
                base.effect = a.some(1).unwrap_or(base.effect);
                base.colour = a.some(2).unwrap_or(base.colour);
                Flow::NONE
            }
            "SaveDataDisplaySetToGraphic" => {
                settings.slot_picture = (count >= 2).then(|| {
                    let old = settings.slot_picture.unwrap_or([0, 0, 80, 60]);
                    let size = |i: usize| a.some(i).unwrap_or(old[i]);
                    [a.n(0), a.n(1), size(2), size(3)]
                });
                Flow::NONE
            }
            "SaveDataDisplaySetToDate" => {
                let pattern = if count >= 3 {
                    a.s(2)
                } else {
                    "%4.4d/%2.2d/%2.2d %2.2d:%2.2d".to_owned()
                };
                let codes = if count >= 4 {
                    a.list(3)
                } else {
                    vec![1, 3, 4, 12, 13]
                };
                settings.slot_date = (count >= 2).then(|| ([a.n(0), a.n(1)], pattern, codes));
                Flow::NONE
            }
            "SaveDataDisplaySetToComment1" => {
                settings.slot_index = (count >= 2).then(|| [a.n(0), a.n(1)]);
                Flow::NONE
            }
            "SaveDataDisplaySetToComment2" => {
                settings.slot_comment = (count >= 2).then(|| a.list(0));
                Flow::NONE
            }
            "SaveDataDisplaySetToComment1Font" | "SaveDataDisplaySetToComment2Font" => {
                let font = SlotFont {
                    font: a.some(0).unwrap_or(-1),
                    effect: a.some(1).unwrap_or(-1),
                    colour: a.some(2).unwrap_or(-1),
                };
                if op == "SaveDataDisplaySetToComment1Font" {
                    settings.slot_index_font = font;
                } else {
                    settings.slot_comment_font = font;
                }
                Flow::NONE
            }
            "CursorAutoHide" => number(&mut settings.cursor_hide, a),
            _ => return Ok(None),
        }))
    }

    fn select_mode(&mut self, a: Args) {
        let settings = &mut self.settings;
        if a.len() == 0 {
            return;
        }
        settings.select_mode = a.n(0);
        match a.n(0) {
            0 => {
                let colours = &mut settings.select_colours;
                colours.hover = a.some(1).unwrap_or(15_914_271);
                colours.normal = a.some(2).unwrap_or(-1);
                colours.read_hover = a.some(3).unwrap_or(-1);
                colours.read_normal = a.some(4).unwrap_or(-1);
                colours.effect = a.some(5).map_or(0, |effect| effect + 1);
            }
            2 if a.len() >= 3 => settings.select_marker = [a.n(1), a.n(2)],
            _ => {}
        }
    }

    fn history_window(&mut self, a: Args) {
        if a.len() == 0 {
            self.settings.history_window = None;
            return;
        }
        let id = a.n(0);
        if a.len() >= 5
            && let Some(layer) = self.stage.edit(id)
        {
            layer.pen.rect = a.rect(1);
        }
        let rect = if a.len() >= 5 {
            a.rect(1)
        } else {
            self.stage.layer(id).map_or([0; 4], |layer| layer.pen.rect)
        };
        self.settings.history_window = Some((id, rect));
    }

    /// `(number, face, height, weight)` or `(…, height, width, weight)`, both
    /// with the steps of a character and a line after them.
    fn font(&mut self, a: Args) {
        let count = a.len();
        let wide = matches!(count, 5 | 7);
        if count < 4 {
            return;
        }
        let height = a.n(2);
        let width = if wide { a.n(3) } else { 0 };
        let steps = if wide { 5 } else { 4 };
        let advance = if count >= 6 {
            [a.n(steps), a.n(steps + 1)]
        } else {
            [if width > 0 { width } else { height }, height]
        };
        let font = Font {
            height,
            width,
            weight: if wide { a.n(4) } else { a.n(3) },
            advance,
        };
        self.settings.fonts.insert(a.n(0), font);
    }
}

fn button(op: &str) -> Option<Button> {
    Some(match op {
        "AreaSetHistoryMode" => Button::History,
        "AreaSetSkip" => Button::Skip,
        "AreaSetAlreadySkip" => Button::AlreadySkip,
        "AreaSetAutoMode" => Button::Auto,
        "AreaSetAutoModeExecute" => Button::AutoRunning,
        "AreaSetWindowErase" => Button::Erase,
        "AreaSetHistoryNext" => Button::HistoryNext,
        "AreaSetHistoryPrev" => Button::HistoryPrev,
        "AreaSetHistoryPageNext" => Button::HistoryPageNext,
        "AreaSetHistoryPagePrev" => Button::HistoryPagePrev,
        "AreaSetHistoryLast" => Button::HistoryLast,
        "AreaSetHistoryHead" => Button::HistoryHead,
        "AreaSetHistoryExit" => Button::HistoryExit,
        "AreaSetHistoryMouseR" => Button::HistoryVoice,
        "AreaSetHistoryIndicate" => Button::HistoryIndicate,
        "AreaSetHistoryScrollBarH" => Button::HistoryBarH,
        "AreaSetHistoryScrollBarV" => Button::HistoryBarV,
        _ => return None,
    })
}
fn keys(op: &str) -> Option<Keys> {
    Some(match op {
        "SystemKeySetDecide" => Keys::Decide,
        "SystemKeySetSelectPrev" => Keys::Previous,
        "SystemKeySetSelectNext" => Keys::Next,
        "SystemKeySetWindowErase" => Keys::Erase,
        "SystemKeySetAutoMode" => Keys::Auto,
        "SystemKeySetHistoryMode" => Keys::History,
        "SystemKeySetKeyInSkip" => Keys::Skip,
        "SystemKeySetSkip" => Keys::SkipToggle,
        _ => return None,
    })
}
fn icon(op: &str) -> Option<Button> {
    Some(match op {
        "IconSetAutoMode" => Button::Auto,
        "IconSetAlreadySkip" => Button::AlreadySkip,
        "IconSetSkip" => Button::Skip,
        "IconSetAlready" => Button::AutoRunning,
        _ => return None,
    })
}
