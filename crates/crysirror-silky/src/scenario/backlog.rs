//! Chronological history lives in the active session, never inside a replay.
//! LOAD and JUMP append the re-entered wait. Replaying START to validate a
//! receipt cannot publish anything, change read marks or enqueue sounds.
use super::*;
use crate::history::Line;
use std::collections::{BTreeSet, VecDeque};

#[derive(Default)]
pub(super) struct Log {
    lines: VecDeque<Line<Receipt>>,
    end: usize,
    checked: BTreeSet<usize>,
    queue: VecDeque<usize>,
    playing: Option<usize>,
    drag: bool,
    jump: Option<usize>,
}
impl Log {
    pub fn summary(&self) -> Value {
        json!({"count":self.lines.len(), "end":self.end, "checked":self.checked.len(),
            "playing":self.playing,"jump":self.jump,
            "visible":(0..3).map(|row|self.index(row).map(|i|self.lines[i].checkpoint.page)).collect::<Vec<_>>()})
    }
    pub fn publish(&mut self, flow: &Flow) -> Result<()> {
        // Keep chronological rewinds but never show an incompatible route,
        // including when a load lands at the next selection itself.
        if !flow.history.is_empty() {
            self.lines
                .retain(|line| line.checkpoint.on_path(&flow.history));
            self.checked.clear();
            self.end = self.lines.len();
        }
        if !flow.choices.is_empty() || flow.text.is_empty() {
            return Ok(());
        }
        let rec = Receipt::capture(flow)?;
        if self.lines.len() >= spec::LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(Line::new(
            &flow.speaker,
            &flow.text,
            flow.voice.as_deref(),
            rec,
        ));
        self.end = self.lines.len();
        self.checked.clear();
        Ok(())
    }
    fn index(&self, row: usize) -> Option<usize> {
        self.end.checked_sub(3 - row)
    }
    fn scroll(&mut self, delta: isize) {
        self.end = self
            .end
            .saturating_add_signed(delta)
            .clamp(self.lines.len().min(3), self.lines.len());
    }
    fn drag_to(&mut self, y: i32) {
        let range = self.lines.len().saturating_sub(3);
        self.end =
            self.lines.len().min(3) + (((y.clamp(132, 623) - 132) as usize * range + 245) / 491);
    }
    fn enabled(&self, id: usize) -> bool {
        match id {
            0..=2 | 0x200..=0x202 => self
                .index(id & 3)
                .is_some_and(|i| self.lines[i].voice.is_some()),
            0x300..=0x302 => self.index(id & 3).is_some(),
            0x400 | 0x500 => self.end > 3,
            0x401 | 0x501 => self.end < self.lines.len(),
            0x402 => self.lines.len() > 3,
            0x600 => !self.checked.is_empty(),
            0x700 => true,
            _ => false,
        }
    }
}
impl Session {
    pub(super) fn open_log(&mut self) {
        if self.log.lines.is_empty() {
            return;
        }
        self.auto = false;
        self.skip = false;
        self.pressed = None;
        self.hover = None;
        self.notice.clear();
        self.log.end = self.log.lines.len();
        self.log.jump = None;
        self.log.drag = false;
        self.menu = Some(Menu::Log);
    }
    pub(super) fn stop_log_voice(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.log.queue.clear();
        if self.log.playing.take().is_some() {
            self.sound
                .history_voice(h, self.client, None, &self.data.settings)?;
        }
        Ok(())
    }
    fn next_log_voice(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.log.playing.is_some() && self.sound.history_busy(h, self.client)? {
            return Ok(());
        }
        self.log.playing = self.log.queue.pop_front();
        if let Some(i) = self.log.playing {
            let path = self.log.lines[i]
                .voice
                .as_deref()
                .context("missing Log voice")?;
            self.sound
                .history_voice(h, self.client, Some(path), &self.data.settings)?;
            if i >= self.log.end || i + 3 < self.log.end {
                self.log.end = (i + 1).max(3).min(self.log.lines.len());
            }
        }
        Ok(())
    }
    pub(super) fn log_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
        cancel: bool,
    ) -> Result<()> {
        let p = input.buttons_pressed;
        let click = p & buttons::MOUSE_LEFT != 0;
        if let Some(i) = self.log.jump {
            if cancel || click && display::inside(input, [660, 320, 220, 66]) {
                self.log.jump = None;
            } else if p & buttons::ENTER != 0
                || click && display::inside(input, [400, 320, 220, 66])
            {
                self.log.jump = None;
                self.restore_wait(h, pool, self.log.lines[i].checkpoint.clone())?;
            }
            return Ok(());
        }
        self.hover = self
            .log_areas
            .iter()
            .find(|a| a.hit(input.pointer_x, input.pointer_y) && self.log.enabled(a.id as usize))
            .map(|a| a.id as usize);
        let hit = crate::released(input, &mut self.pressed, self.hover);
        if cancel || hit == Some(0x700) {
            let stop_only = cancel && self.log.playing.is_some();
            self.stop_log_voice(h)?;
            if !stop_only {
                self.menu = None;
                self.hover = None;
                self.pressed = None;
                self.start = h.now_ms();
                self.clock = MessageClock::default();
            }
            return Ok(());
        }
        if click && self.hover == Some(0x402) {
            self.log.drag = true;
        }
        if self.log.drag {
            self.log.drag_to(input.pointer_y);
            self.log.drag = input.buttons_down & buttons::MOUSE_LEFT != 0;
            self.pressed = None;
        } else if p & (buttons::UP | buttons::WHEEL_UP) != 0 {
            self.log.scroll(-1);
        } else if p & (buttons::DOWN | buttons::WHEEL_DOWN) != 0 {
            self.log.scroll(1);
        } else if p & buttons::LEFT != 0 {
            self.log.scroll(-3);
        } else if p & buttons::RIGHT != 0 {
            self.log.scroll(3);
        } else if let Some(id) = hit {
            match id {
                0..=2 | 0x200..=0x202 | 0x300..=0x302 => {
                    let i = self.log.index(id & 3).context("empty log row")?;
                    match id >> 8 {
                        0 => {
                            self.stop_log_voice(h)?;
                            self.log.queue.push_back(i);
                        }
                        2 => {
                            if !self.log.checked.insert(i) {
                                self.log.checked.remove(&i);
                            }
                        }
                        3 => {
                            self.stop_log_voice(h)?;
                            self.log.jump = Some(i);
                        }
                        _ => unreachable!(),
                    }
                }
                0x400 => self.log.scroll(-1),
                0x401 => self.log.scroll(1),
                0x500 => self.log.scroll(-3),
                0x501 => self.log.scroll(3),
                0x600 => {
                    self.stop_log_voice(h)?;
                    self.log.queue.extend(self.log.checked.iter().copied());
                }
                _ => {}
            }
        }
        self.next_log_voice(h)
    }
    pub(super) fn log_view(&self, v: &mut View) {
        let log = &self.log;
        v.atlas(100, "LOG_BG", [1280, 720], [0, 0, 1280, 720], [0, 0]);
        let state = |id: usize| {
            if !log.enabled(id) {
                3
            } else if self.pressed == Some(id) {
                2
            } else {
                u32::from(self.hover == Some(id))
            }
        };
        for (n, a) in self.log_areas.iter().enumerate() {
            let id = a.id as usize;
            let k = state(id);
            let mut r = a.rect;
            let src = match id {
                0..=2 if r[2] == 74 && log.enabled(id) => {
                    [0, 79 * if log.playing == log.index(id) { 2 } else { k }]
                }
                0x200..=0x202 if log.enabled(id) => [
                    175,
                    36 * if log.index(id & 3).is_some_and(|i| log.checked.contains(&i)) {
                        3
                    } else {
                        k
                    },
                ],
                0x300..=0x302 if log.enabled(id) => [211, 62 * k],
                0x400 | 0x401 => [273, 216 * (a.id & 1) + 54 * k],
                0x402 if k < 3 => {
                    r = [
                        1049,
                        94 + ((log.end - 3) * 491 / (log.lines.len() - 3)) as u32,
                        66,
                        77,
                    ];
                    [402, 77 * if log.drag { 2 } else { k }]
                }
                0x500 | 0x501 => [327, 304 * (a.id & 1) + 76 * k],
                0x600 => [74, k * 103],
                0x700 => [468, k * 91],
                _ => continue,
            };
            v.atlas(101 + n as u32, "LOG_P", [1480, 920], r, src);
        }
        let ink = [0, 0, 0, 255];
        for row in 0..3 {
            let Some(i) = log.index(row) else { continue };
            let line = &log.lines[i];
            let top = 207 * row as u32;
            let id = 121 + row as u32 * 16;
            let name = !line.speaker.is_empty();
            if name {
                v.text(id, [136, top + 32, 817, 36], 26, ink, &line.speaker);
            }
            for (n, s) in display::message_rows(&line.text).take(4).enumerate() {
                let y = top + if name { 86 } else { 52 } + 36 * n as u32;
                v.text(id + 1 + n as u32, [96, y, 868, 37], 26, ink, s);
            }
        }
        if log.jump.is_some() {
            v.panel(180, [305, 232, 670, 200], [8, 22, 50, 246]);
            v.text(
                181,
                [375, 262, 590, 45],
                26,
                [255; 4],
                "この履歴の箇所からゲームを再開しますか？",
            );
            for (id, x, s) in [(182, 400, "はい"), (184, 660, "いいえ")] {
                v.panel(id, [x, 320, 220, 66], [43, 110, 180, 255]);
                v.text(id + 1, [x + 75, 336, 120, 40], 26, [255; 4], s);
            }
        }
    }
}

#[test]
fn chronological_log_does_not_record_choices_or_leak_alternative_answers() -> Result<()> {
    let mut log = Log::default();
    let mut flow = Flow::new(7, true);
    flow.module = "FK004.MES".into();
    flow.vm.label = Some(10);
    flow.text = "test".into();
    flow.speaker = "speaker".into();
    for n in 1..=500 {
        flow.pages = n;
        log.publish(&flow)?;
    }
    assert_eq!(log.lines.len(), 497);
    log.drag_to(132);
    assert_eq!(log.summary()["visible"], json!([4, 5, 6]));
    log.scroll(3);
    assert_eq!(log.summary()["visible"], json!([7, 8, 9]));
    log.drag_to(623);
    assert_eq!(log.summary()["visible"], json!([498, 499, 500]));
    flow.choices.push((1, "choice".into()));
    log.publish(&flow)?;
    assert_eq!(log.lines[0].checkpoint.page, 4);
    flow.choices.clear();
    flow.pages = 501;
    flow.history.push(1);
    flow.voice = Some("voice".into());
    log.publish(&flow)?;
    assert!(log.enabled(2) && !log.enabled(1));
    flow.history[0] = 2;
    flow.voice = None;
    log.publish(&flow)?;
    assert!(!log.enabled(2));
    assert_eq!(log.summary()["visible"], json!([499, 500, 501]));
    Ok(())
}
