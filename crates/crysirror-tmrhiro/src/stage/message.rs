// SPDX-License-Identifier: MPL-2.0
//! 41E6A0 builds CP932 lines before the renderer sees any text.
//! 41E180 stores button positions bottom-up, 422770 switches atlas rows.
use super::*;
use crate::{Player, Wait};
use encoding_rs::SHIFT_JIS;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    Skip,
    Auto,
    Back,
    System,
    Voice,
    Save,
    Load,
    QuickSave,
    QuickLoad,
}
use Command::*;

const BAR: [(Command, Rect, i32); 9] = [
    (Skip, [736, 528, 36, 20], 72),
    (Auto, [736, 504, 36, 20], 108),
    (Back, [732, 552, 36, 20], 144),
    (System, [696, 576, 64, 16], 180),
    (Voice, [628, 576, 64, 16], 372),
    (Save, [736, 456, 36, 20], 0),
    (Load, [736, 480, 36, 20], 36),
    (QuickSave, [492, 576, 64, 16], 244),
    (QuickLoad, [560, 576, 64, 16], 308),
];
pub(crate) fn hit(input: InputFrame, [x, y, w, h]: Rect) -> bool {
    (x..x + w).contains(&input.pointer_x) && (y..y + h).contains(&input.pointer_y)
}
fn enabled(cmd: Command, lock: bool) -> bool {
    !lock || !matches!(cmd, Save | Load | QuickSave | QuickLoad)
}
fn cp_width(s: &str) -> i32 {
    SHIFT_JIS.encode(s).0.len() as i32
}
pub(crate) struct Message {
    speaker: String,
    lines: Vec<String>,
    ruby: Vec<(String, i32, i32)>,
    pub voice: Vec<u8>,
}
impl Message {
    pub fn new(op: u8, speaker: String, body: &str, voice: Vec<u8>, limit: usize) -> Self {
        let (open, close) = [
            ('　', None),
            ('「', Some('」')),
            ('『', Some('』')),
            ('（', Some('）')),
        ][usize::from((op - 0x14) / 2)];
        let mut lines = vec![String::from(open)];
        let mut ruby = vec![];
        let mut column = 2;
        // The closing quote participates in the same lookahead as punctuation.
        let quoted;
        let mut rest = if let Some(c) = close {
            quoted = format!("{body}{c}");
            quoted.as_str()
        } else {
            body
        };
        // The first 6 entries can hang twice, the remaining 14 only once.
        const TRAILING: &str = "」』）　、。！？゛っぁぃぅぇぉゃゅょ～ー";
        let mut hanging = false;
        while !rest.is_empty() {
            if let Some(tag) = rest.strip_prefix('<')
                && let Some((spec, after)) = tag.split_once('>')
                && let Some((count, reading)) = spec.split_once('/')
                && let Ok(n @ 1..=46) = count.parse::<i32>()
                && !reading.is_empty()
                && ruby.len() < 10
            {
                let line = lines.len() - 1;
                let (line, col) = if column == 2 && line > 0 {
                    (line - 1, cp_width(&lines[line - 1]))
                } else {
                    (line, column)
                };
                let x = 128 + 12 * (col - n) + (12 * n - 6 * cp_width(reading)) / 2;
                ruby.push((reading.to_owned(), x, 445 + line as i32 * 35));
                rest = after;
                continue;
            }
            let c = rest.chars().next().unwrap();
            let can_hang = if hanging {
                "」』）　、。".contains(c)
            } else {
                TRAILING.contains(c)
            };
            if column >= 42 && (!can_hang || column >= 46) {
                if lines.len() == limit {
                    break;
                }
                lines.push("　".to_owned());
                column = 2;
            }
            rest = &rest[c.len_utf8()..];
            if c == '\n' {
                if lines.len() == limit {
                    break;
                }
                lines.push("　".to_owned());
                column = 2;
                hanging = false;
                continue;
            }
            hanging = column >= 42;
            lines.last_mut().unwrap().push(c);
            column += cp_width(c.encode_utf8(&mut [0; 4]));
        }
        Self {
            speaker,
            lines,
            ruby,
            voice,
        }
    }
}
// 41F220 selects a continuous 16-row page. 41F280 clears it without
// switching back to the bottom window. Only the latter has mouse buttons.
const PAGE: u32 = UI + 32;
#[derive(Default)]
pub(crate) struct Page {
    lines: Vec<String>,
    ruby: Vec<(String, i32, i32)>,
}
impl Page {
    fn append(&mut self, m: &Message) {
        if self.lines.len() < 16 && !m.speaker.is_empty() {
            self.lines.push(m.speaker.clone());
        }
        let offset = self.lines.len() as i32 * 35 - 446;
        self.lines
            .extend(m.lines.iter().take(16 - self.lines.len()).cloned());
        self.ruby.extend(
            m.ruby
                .iter()
                .filter(|(_, _, y)| y + offset < 559)
                .map(|(s, x, y)| (s.clone(), *x, y + offset)),
        );
    }
}

#[derive(Default)]
pub(crate) struct Window {
    pub page: Option<Page>,
    pub history: VecDeque<Message>,
    pub auto: bool,
    pub deadline: Option<u64>,
    pub atlas: bool,
    pub indicator: bool,
    pub hover: Option<Command>,
    pub frame: u64,
}
impl Window {
    pub fn push(&mut self, m: Message) {
        if self.history.len() == 32 {
            self.history.pop_front();
        }
        self.history.push_back(m);
        self.deadline = None;
    }
}
impl Stage {
    fn page(&mut self, page: &Page) {
        self.remove_ui();
        self.put(PAGE, FULL, json!({"kind":"solid","color":[0,0,0,144]}));
        for (i, line) in page.lines.iter().enumerate() {
            self.label(
                PAGE + 1 + i as u32,
                line,
                [127, 10 + 35 * i as i32, 592, 35],
                24,
            );
        }
        for (i, (reading, x, y)) in page.ruby.iter().enumerate() {
            self.label(PAGE + 17 + i as u32, reading, [*x, *y, 300, 16], 12);
        }
    }
    pub fn dialogue(&mut self, m: &Message) {
        self.remove_ui();
        self.image(UI, "sys_textwindow", [0, 390, 800, 210]);
        if !m.speaker.is_empty() {
            self.image(UI + 1, "sys_nameplate", [46, 390, 200, 63]);
            self.label(
                UI + 2,
                &m.speaker,
                [158 - cp_width(&m.speaker) * 6, 396, 220, 36],
                24,
            );
        }
        for (i, line) in m.lines.iter().enumerate() {
            self.label(
                UI + 3 + i as u32,
                line,
                [127, 456 + 35 * i as i32, 592, 35],
                24,
            );
        }
        for (i, (reading, x, y)) in m.ruby.iter().enumerate() {
            self.label(UI + 7 + i as u32, reading, [*x, *y, 300, 16], 12);
        }
    }
    pub fn bar(&mut self, window: &Window, lock: bool, skip: bool) {
        if window.atlas && window.page.is_none() {
            for (i, (cmd, rect, sx)) in BAR.into_iter().enumerate() {
                let id = UI + 20 + i as u32;
                if !enabled(cmd, lock) {
                    self.layers.remove(&id);
                    continue;
                }
                let [_, _, w, h] = rect;
                let state = if cmd == Skip && skip || cmd == Auto && window.auto {
                    2
                } else {
                    i32::from(window.hover == Some(cmd))
                };
                let sy = state * h;
                self.image(id, "sys_windowbutton", rect);
                self.layers.get_mut(&id).unwrap()["uv"] = json!([
                    sx as f32 / 436.,
                    sy as f32 / 60.,
                    (sx + w) as f32 / 436.,
                    (sy + h) as f32 / 60.
                ]);
            }
        }
        if window.indicator {
            let frame = window.frame as f32;
            self.image(UI + 30, "sys_clickwait", [682, 522, 32, 32]);
            self.layers.get_mut(&(UI + 30)).unwrap()["uv"] =
                json!([frame / 12., 0., (frame + 1.) / 12., 1.]);
        }
    }
    pub fn message_visible(&self) -> bool {
        self.layers.contains_key(&PAGE)
            || self.layers.contains_key(&(UI + 3))
                && self.layers.get(&UI).is_some_and(|layer| {
                    layer["paint"]["asset"]
                        .as_str()
                        .is_some_and(|s| s.ends_with("/sys_textwindow"))
                })
    }
    fn history(&mut self, window: &Window, index: usize) {
        self.close_picker();
        self.put(
            256,
            [70, 42, 660, 516],
            json!({"kind":"solid","color":[14,21,41,251]}),
        );
        self.label(
            257,
            &format!("Backlog    {} / {}", index + 1, window.history.len()),
            [99, 60, 590, 40],
            24,
        );
        let m = &window.history[index];
        let (top, spacing, size) = if m.lines.len() > 7 {
            (132, 20, 16)
        } else {
            (192, 35, 24)
        };
        self.label(258, &m.speaker, [110, top - spacing, 570, spacing], size);
        for (i, line) in m.lines.iter().enumerate() {
            self.label(
                259 + i as u32,
                line,
                [110, top + spacing * i as i32, 592, spacing],
                size,
            );
        }
        for (i, (label, rect)) in HISTORY_BUTTONS.into_iter().enumerate() {
            if i != 2 || !m.voice.is_empty() {
                self.button(275 + 2 * i as u32, rect, label);
            }
        }
    }
    pub(super) fn button(&mut self, id: u32, [x, y, w, h]: Rect, label: &str) {
        self.put(
            id,
            [x, y, w, h],
            json!({"kind":"solid","color":[45,90,133,255]}),
        );
        self.label(id + 1, label, [x + 12, y + 7, w - 14, h - 6], 18);
    }
}
const HISTORY_BUTTONS: [(&str, Rect); 4] = [
    ("Previous", [100, 464, 120, 42]),
    ("Next", [230, 464, 120, 42]),
    ("Voice replay", [360, 464, 160, 42]),
    ("Return", [570, 464, 126, 42]),
];
impl Player {
    pub fn show_message(&mut self, h: &mut dyn HostServices, m: Message) -> Result<()> {
        if self.window.history.is_empty() {
            let store = h.storage(self.id)?;
            let has = |name: &str| -> Result<bool> {
                Ok(store.exists(&crate::VfsPath::new(
                    crate::Mount::Asset,
                    &format!("{}/grd/{name}", self.stage.root),
                )?))
            };
            self.window.atlas = has("sys_windowbutton")?;
            self.window.indicator = has("sys_clickwait")?;
        }
        if let Some(page) = &mut self.window.page {
            page.append(&m);
            self.stage.page(page);
        } else {
            self.stage.dialogue(&m);
        }
        self.window.push(m);
        self.window.hover = None;
        self.window.frame = 0;
        self.stage.bar(&self.window, self.lock, self.skip);
        self.wait = Wait::Key;
        Ok(())
    }
    pub fn history_input(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        mut index: usize,
    ) -> Result<()> {
        let b = input.buttons_pressed;
        let choice = HISTORY_BUTTONS
            .iter()
            .position(|(_, rect)| b & buttons::MOUSE_LEFT != 0 && hit(input, *rect));
        if choice == Some(3) || b & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            self.stage.close_picker();
            self.wait = Wait::Key;
            return Ok(());
        }
        if choice == Some(0) || b & (buttons::UP | buttons::PAGE_UP | buttons::LEFT) != 0 {
            index = index.saturating_sub(1);
        }
        if choice == Some(1) || b & (buttons::DOWN | buttons::PAGE_DOWN | buttons::RIGHT) != 0 {
            index = (index + 1).min(self.window.history.len() - 1);
        }
        if choice == Some(2) || b & buttons::ENTER != 0 {
            self.replay_voice(h, index)?;
        }
        self.stage.history(&self.window, index);
        self.wait = Wait::History(index);
        Ok(())
    }
    fn replay_voice(&mut self, h: &mut dyn HostServices, index: usize) -> Result<()> {
        let voice = self.window.history[index].voice.clone();
        if !voice.is_empty() {
            self.sound(h, "vic", &voice, 0, 0)?;
        }
        Ok(())
    }
    // Consume toolbar clicks before the generic click-to-advance or END skip.
    pub fn message_input(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<bool> {
        let b = input.buttons_pressed;
        let hover = BAR
            .iter()
            .find(|(_, rect, _)| {
                self.window.page.is_none() && self.window.atlas && hit(input, *rect)
            })
            .map(|v| v.0);
        let frame = if self.window.indicator {
            (h.now_ms() / 80) % 12
        } else {
            0
        };
        if hover != self.window.hover || frame != self.window.frame {
            self.window.hover = hover;
            self.window.frame = frame;
            self.stage.bar(&self.window, self.lock, self.skip);
        }
        let action = if b & buttons::PAGE_UP != 0 {
            Some(Back)
        } else if b & buttons::MOUSE_LEFT != 0 {
            hover
        } else {
            None
        };
        if let Some(cmd) = action {
            if !enabled(cmd, self.lock) {
                return Ok(true);
            }
            self.window.deadline = None;
            self.window.auto = cmd == Auto && !self.window.auto;
            self.skip = cmd == Skip && !self.skip;
            self.stage.bar(&self.window, self.lock, self.skip);
            match cmd {
                Save | Load => self.open_picker(cmd == Save, true),
                QuickSave => self.slot_io(h, 900, true, true, true)?,
                QuickLoad => self.message_dialog(crate::dialog::Dialog::QuickLoad),
                Back => {
                    let i = self.window.history.len() - 1;
                    self.stage.history(&self.window, i);
                    self.wait = Wait::History(i);
                }
                System => self.message_dialog(crate::dialog::Dialog::Options(0, true)),
                Voice => self.replay_voice(h, self.window.history.len() - 1)?,
                Skip | Auto => {}
            }
            return Ok(true);
        }
        if b & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE | buttons::F5 | buttons::F9)
            != 0
        {
            self.window.auto = false;
        }
        if self.window.auto {
            if self.audio.is_pending(1) || h.audio_playing(self.id, 1)? {
                self.window.deadline = None;
            } else if h.now_ms()
                >= *self
                    .window
                    .deadline
                    .get_or_insert_with(|| h.now_ms().saturating_add(1500))
            {
                self.stage.remove_ui();
                self.wait = Wait::Run;
            }
        }
        Ok(false)
    }
    fn message_dialog(&mut self, d: crate::dialog::Dialog) {
        self.stage.dialog(&d, &self.levels, &self.vars);
        self.wait = Wait::Dialog(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(op: u8, body: &str) -> Message {
        Message::new(op, "Name".into(), body, vec![], 4)
    }

    #[test]
    fn wraps_by_cp932_bytes_including_half_width_kana() {
        let full = "あ".repeat(20);
        assert_eq!(
            line(0x14, &format!("{full}い")).lines,
            [format!("　{full}"), "　い".into()]
        );
        let mixed = format!("{}Aｶ", "字".repeat(19));
        assert_eq!(
            line(0x17, &format!("{mixed}次")).lines,
            [format!("「{mixed}"), "　次」".into()]
        );
        assert_eq!(line(0x18, "甲\n乙").lines, ["『甲", "　乙』"]);
        assert_eq!(line(0x1b, "甲").lines, ["（甲）"]);
        assert_eq!(
            line(0x14, "1\n2\n3\n4\n5").lines,
            ["　1", "　2", "　3", "　4"]
        );
    }

    #[test]
    fn line_end_accepts_only_the_native_punctuation_pairs() {
        let full = "文".repeat(20);
        assert_eq!(
            line(0x16, &format!("{full}！")).lines,
            [format!("「{full}！」")]
        );
        assert_eq!(
            line(0x14, &format!("{full}！？次")).lines,
            [format!("　{full}！"), "　？次".into()]
        );
        assert_eq!(
            line(0x14, &format!("{full}、。次")).lines,
            [format!("　{full}、。"), "　次".into()]
        );
    }

    #[test]
    fn ruby_does_not_take_body_cells() {
        let m = line(0x16, "漢字<4/かんじ>\n次");
        assert_eq!(m.lines, ["「漢字", "　次」"]);
        assert_eq!(m.ruby, [("かんじ".to_owned(), 158, 445)]);
    }

    #[test]
    fn full_page_appends_names_and_ruby_but_has_no_dialogue_buttons() {
        let mut page = Page::default();
        page.append(&Message::new(
            0x14,
            String::new(),
            "1\n2\n3\n4\n5",
            vec![],
            16,
        ));
        page.append(&line(0x16, "字<2/じ>"));
        assert_eq!(page.lines.len(), 7);
        assert_eq!(page.lines[5], "Name");
        assert_eq!(page.ruby[0].2, 209);
        let mut stage = Stage::new("test".into());
        stage.page(&page);
        stage.bar(
            &Window {
                page: Some(page),
                atlas: true,
                ..Default::default()
            },
            false,
            false,
        );
        assert!(stage.message_visible());
        assert_eq!(
            stage.layers[&(PAGE + 7)]["rect"],
            json!([127, 220, 592, 35])
        );
        assert!(!stage.layers.contains_key(&(UI + 20)));
    }

    #[test]
    fn toolbar_has_matching_atlas_and_hit_rects_and_respects_lock() {
        let mut stage = Stage::new("test".into());
        stage.dialogue(&line(0x17, "一\n二"));
        assert!(stage.message_visible());
        assert_eq!(stage.layers[&(UI + 4)]["rect"], json!([127, 491, 592, 35]));
        let window = Window {
            atlas: true,
            indicator: true,
            hover: Some(Save),
            frame: 3,
            ..Default::default()
        };
        stage.bar(&window, false, false);
        for (i, (_, rect, _)) in BAR.iter().enumerate() {
            assert_eq!(stage.layers[&(UI + 20 + i as u32)]["rect"], json!(rect));
        }
        assert_eq!(stage.layers[&(UI + 25)]["uv"][1], json!(20f32 / 60.));
        assert_eq!(stage.layers[&(UI + 30)]["uv"][0], json!(0.25));
        stage.bar(&window, true, false);
        for i in 0..9 {
            assert_eq!(stage.layers.contains_key(&(UI + 20 + i)), i < 5);
        }
        stage.remove_ui();
        assert!(!stage.message_visible());
    }
}
