use super::*;
use crate::profile::CANVAS;
const FULL: [u32; 4] = [0, 0, 1280, 720];
const WHITE: [u8; 4] = [255; 4];
const NAVY: [u8; 4] = [15, 46, 76, 255];

pub(super) fn inside(i: InputFrame, [x, y, w, h]: [u32; 4]) -> bool {
    (x as i32..(x + w) as i32).contains(&i.pointer_x)
        && (y as i32..(y + h) as i32).contains(&i.pointer_y)
}
fn toolbar(id: usize) -> [u32; 4] {
    match id {
        13 => [1167, 677, 41, 43],
        14 => [1229, 550, 41, 41],
        _ => [578 + 44 * id as u32, 679, 37, 41],
    }
}
// Retain native hard breaks. A few later pages contain up to 86
// full-width characters without a break. Split only at a glyph boundary.
pub(super) fn message_rows(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').flat_map(|line| {
        let mut tail = Some(line);
        std::iter::from_fn(move || {
            let rest = tail.take()?;
            if let Some((end, _)) = rest.char_indices().nth(32) {
                tail = Some(&rest[end..]);
                Some(&rest[..end])
            } else {
                Some(rest)
            }
        })
    })
}
#[test]
fn unbroken_message_rows_keep_native_breaks() {
    let s = format!("{}\n\n終", "字".repeat(33));
    assert_eq!(
        message_rows(&s)
            .map(|r| r.chars().count())
            .collect::<Vec<_>>(),
        [32, 1, 0, 1]
    );
}
fn draw_photo(v: &mut View, id: u32, photo: &flow::Picture, asset: &str) {
    if photo.path.is_empty() {
        return;
    }
    // 49e751 and 49e848 set surface translation and scale. In particular
    // FK004B translates the doubled 720-high image by -700. Clip the
    // transformed destination, never sample outside the source.
    let [x, y] = photo.offset;
    let z = photo.zoom as f32 / 100.;
    let [w, h] = CANVAS.map(|v| v as f32);
    let item = v.layer(id, FULL, json!({"kind":"image","asset":asset}), None);
    item["layer"]["rect"] = json!([x, y, w * z, h * z]);
}
#[test]
fn translated_double_size_background_clips_at_canvas_not_uv() {
    let mut v = View::default();
    let picture = flow::Picture {
        path: "a".into(),
        offset: [0, -700],
        zoom: 200,
        overlay: Some("b".into()),
        overlay2: None,
        alpha_patch: None,
    };
    draw_photo(&mut v, 4, &picture, "composite");
    assert_eq!(v.0.len(), 1);
    assert_eq!(v.0[&4]["layer"]["paint"]["asset"], "composite");
    assert_eq!(v.0[&4]["layer"]["rect"], json!([0, -700, 2560., 1440.]));
    assert!(v.0[&4]["layer"]["uv"].is_null());
}
fn option_rect(index: usize) -> [u32; 4] {
    [151, 164 + 84 * index as u32, 978, 72]
}
impl Session {
    pub(super) fn choice_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
        cancel: bool,
    ) -> Result<bool> {
        let n = self.flow.choices.len();
        let hit = (0..n).find(|&i| inside(input, option_rect(i)));
        let p = input.buttons_pressed;
        if p & buttons::WHEEL_UP != 0 {
            self.open_log();
            return Ok(true);
        }
        if p & buttons::UP != 0 {
            self.focus = Some((self.focus.unwrap_or(0) + n - 1) % n)
        }
        if p & buttons::DOWN != 0 {
            self.focus = Some(self.focus.map_or(0, |k| (k + 1) % n))
        }
        if cancel {
            self.focus = None;
        }
        let choice = crate::released(input, &mut self.pressed, hit).or_else(|| {
            if p & buttons::ENTER != 0 {
                self.focus.or(hit)
            } else {
                None
            }
        });
        if let Some(i) = choice {
            self.flow.select(self.flow.choices[i].0)?;
            self.screen = Screen::Running;
            self.notice.clear();
            self.hover = None;
            self.focus = None;
            return Ok(false);
        }
        self.hover = (0..=14).find(|&id| inside(input, toolbar(id)));
        if p & buttons::F5 != 0 {
            self.store(h, pool, Some(7))?;
        } else if p & buttons::F9 != 0 {
            self.load(h, pool, 7)?;
        } else if p & buttons::MOUSE_LEFT != 0 {
            self.focus = None;
            match self.hover {
                Some(id @ 0..=3) => self.slot_button(h, pool, id)?,
                Some(6) => self.open_log(),
                Some(10) => self.menu = Some(Menu::Settings),
                Some(11) => self.menu = Some(Menu::Return),
                Some(12) => self.menu = Some(Menu::Exit),
                _ => {}
            }
        }
        self.pointed = hit;
        Ok(true)
    }
    fn options(&self, v: &mut View) {
        for (i, (_, text)) in self.flow.choices.iter().enumerate() {
            let id = 80 + 4 * i as u32;
            let rect = option_rect(i);
            let row = if self.pressed == Some(i) {
                2
            } else {
                u32::from(self.focus.or(self.pointed) == Some(i))
            };
            let y = 440. + 76. * row as f32;
            // Preserve the emblem and rounded end caps while extending the center.
            for (j, x, width, u, w) in [
                (0, 0, 116, 0, 116),
                (1, 116, 746, 116, 464),
                (2, 862, 116, 580, 116),
            ] {
                v.layer(
                    210 + i as u32 * 3 + j,
                    [rect[0] + x, rect[1], width, rect[3]],
                    json!({"kind":"image","asset":"silky/layer/MESSAGE_P.AKB"}),
                    Some([
                        u as f32 / 1480.,
                        y / 920.,
                        (u + w) as f32 / 1480.,
                        (y + 76.) / 920.,
                    ]),
                )["layer"]["order"] = json!([id, j]);
            }
            let [x, y, _, _] = rect;
            v.text(id + 1, [x + 120, y + 21, 858, 42], 26, [0, 0, 0, 255], text);
            v.text(id + 2, [x + 118, y + 19, 858, 42], 26, WHITE, text);
        }
    }

    pub(super) fn menu_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
        cancel: bool,
    ) -> Result<bool> {
        let menu = self.menu.unwrap();
        let click = input.buttons_pressed & buttons::MOUSE_LEFT != 0;
        if menu == Menu::Log {
            self.log_input(h, pool, input, cancel)?;
            return Ok(false);
        }
        if menu == Menu::Bonus {
            let pos = [input.pointer_x, input.pointer_y];
            let keys = input.buttons_pressed;
            if click || self.gallery.title_pointer != Some(pos) {
                self.gallery.title_pointer = Some(pos);
                self.hover = self.buttons[profile::BUTTONS..]
                    .iter()
                    .position(|b| b.contains(pos[0], pos[1]));
            }
            if !click && keys & buttons::LEFT != 0 {
                self.hover = Some(self.hover.unwrap_or(4).saturating_sub(1));
            } else if !click && keys & buttons::RIGHT != 0 {
                self.hover = Some(self.hover.map_or(0, |n| (n + 1).min(3)));
            }
            let select = click || keys & (buttons::ENTER | buttons::SPACE) != 0;
            if cancel || (select && self.hover == Some(3)) {
                self.menu = None;
                self.notice.clear();
            } else if select && let Some(tab @ 0..=2) = self.hover {
                self.enter_bonus(tab)?;
            }
            return Ok(false);
        }
        if matches!(menu, Menu::Save | Menu::Load) {
            return self.slots_input(h, pool, input, cancel);
        }
        self.preferences_input(h, pool, input, cancel, menu)?;
        Ok(false)
    }

    pub(super) fn message_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
        advance: bool,
        cancel: bool,
        fast: bool,
    ) -> Result<bool> {
        let pressed = input.buttons_pressed;
        let click = pressed & buttons::MOUSE_LEFT != 0;
        let now = h.now_ms();
        if let Some((y, offset)) = self.window_drag {
            if input.buttons_down & buttons::MOUSE_LEFT == 0 {
                self.window_drag = None;
            } else {
                self.window_offset = offset
                    .saturating_add(input.pointer_y.saturating_sub(y))
                    .clamp(-500, 0);
            }
            return Ok(true);
        }
        let local = InputFrame {
            pointer_y: input.pointer_y.saturating_sub(self.window_offset),
            ..input
        };
        if click
            && !self.data.settings.window_locked
            && !self.hidden
            && (500..530).contains(&local.pointer_y)
        {
            self.window_drag = Some((input.pointer_y, self.window_offset));
            return Ok(true);
        }
        let hover = (0..=14).find(|&i| inside(local, toolbar(i)));
        if self.hover != hover {
            self.hint_since = now;
        }
        self.hover = hover;
        if pressed != 0 {
            self.notice.clear();
        }
        let recall = self.gallery.recall.is_some();
        if recall && pressed & buttons::ESCAPE != 0 {
            self.menu = Some(Menu::Return);
            self.skip = false;
            self.auto = false;
            return Ok(true);
        }
        if recall && pressed & (buttons::F5 | buttons::F9) != 0 {
            return Ok(true);
        }
        if pressed & buttons::F5 != 0 {
            self.store(h, pool, Some(7))?;
            return Ok(true);
        }
        if pressed & buttons::F9 != 0 {
            self.load(h, pool, 7)?;
            return Ok(true);
        }
        let shortcut = if !self.hidden && pressed & buttons::MOUSE_RIGHT != 0 {
            [None, Some(10), Some(8), Some(7), Some(1), Some(0)]
                [self.data.settings.right_click as usize]
        } else {
            None
        };
        if self.hidden || (cancel && shortcut.is_none()) || pressed & buttons::SPACE != 0 {
            if advance || cancel || pressed & buttons::SPACE != 0 {
                self.hidden = !self.hidden;
            }
            self.auto = false;
            self.skip = false;
            return Ok(true);
        }
        if pressed & buttons::WHEEL_UP != 0 {
            self.open_log();
            return Ok(true);
        }
        if let Some(id) = shortcut.or_else(|| self.hover.filter(|_| click)) {
            let was_auto = self.auto;
            let was_skip = self.skip;
            self.skip = false;
            self.auto = false;
            self.read_only = id == 8;
            match id {
                0..=3 | 11 if recall => {}
                0..=3 => self.slot_button(h, pool, id)?,
                4 => self
                    .sound
                    .voice(h, self.client, self.flow.voice.as_deref(), &self.data)?,
                6 => self.open_log(),
                7 => self.auto = !was_auto,
                // Stopping at the first unread line is a normal skip outcome.
                8 => self.skip = !was_skip && (recall || self.data.has_read(&self.flow)),
                9 => self.skip = !was_skip,
                10 => self.menu = Some(Menu::Settings),
                11 => self.menu = Some(Menu::Return),
                12 => self.menu = Some(Menu::Exit),
                13 | 14 => self.hidden = true,
                _ => self.notice = "Unavailable in this preview".into(),
            }
            return Ok(true);
        }
        if advance && (self.auto || self.skip) {
            self.auto = false;
            self.skip = false;
            return Ok(true);
        }
        let total = self.flow.text.chars().count();
        self.shown = self
            .clock
            .reveal(&self.data.settings, &self.flow.text, self.shown, now)
            .min(total);
        if advance && self.shown < total && !fast {
            self.shown = total;
            return Ok(true);
        }
        let auto = self.auto
            && self.data.settings.auto_message_ready(
                &self.flow.text,
                now.saturating_sub(self.start),
                self.shown == total,
                if self.flow.voice.is_some() {
                    Some(self.sound.channel_busy(h, self.client, 1)?)
                } else {
                    None
                },
            );
        let throttle = self.skip
            && self.read_only
            && input.buttons_down & buttons::CTRL == 0
            && now.saturating_sub(self.start) < u64::from(100 - self.data.settings.skip_speed) * 2;
        if !advance && !auto && (!fast || throttle) {
            return Ok(true);
        }
        if self.data.settings.stop_voice && (advance || fast) {
            self.sound.voice(h, self.client, None, &self.data)?;
        }
        if !recall {
            self.data.mark_read(&self.flow);
        }
        self.flow.turn(&self.scripts)?;
        self.screen = Screen::Running;
        self.notice.clear();
        Ok(false)
    }

    fn dialog(&self, v: &mut View) {
        let size = [1480, 920];
        let panel = v.atlas(30, "MESSAGE_P", size, [0, 500, 1280, 220], [0, 0]);
        let [r, g, b, t] = self.data.settings.window_color;
        panel["layer"]["opacity"] = json!(255 - u32::from(t) * 255 / 100);
        if [r, g, b] != [0; 3] {
            panel["layer"]["filter"] =
                json!({"add":[f32::from(r)/100.,f32::from(g)/100.,f32::from(b)/100.]});
        }
        panel["layer"]["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
        let pattern = v.atlas(31, "MESSAGE_P", size, [0, 500, 1280, 220], [0, 220]);
        pattern["layer"]["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
        if let Some(pair) = &self.flow.portrait {
            for (n, path) in pair.iter().enumerate() {
                let layer = v.layer(
                    32 + n as u32,
                    [0, 0, 819, 819],
                    json!({"kind":"image","asset":path}),
                    None,
                );
                // The message sprite uses a 0.4 scale on both axes (47e3b7).
                layer["layer"]["rect"] = json!([-284, 320, 819.2, 819.2]);
                layer["layer"]["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
            }
        }
        for id in 0..=14 {
            let focus = usize::from(
                self.hover == Some(id)
                    || (id == 7 && self.auto)
                    || (id == if self.read_only { 8 } else { 9 } && self.skip),
            ) as u32;
            let focus = if self.gallery.recall.is_some() && matches!(id, 0..=3 | 11) {
                3
            } else {
                focus
            };
            let src = match id {
                13 => [696, 569 + 43 * focus],
                14 => [737, 440 + 42 * focus],
                _ => [778 + 37 * id as u32, 440 + 42 * focus],
            };
            v.atlas(40 + id as u32, "MESSAGE_P", size, toolbar(id), src);
        }
        if let Some(row) = spec::nameplate(&self.flow.speaker) {
            v.atlas(
                60,
                "NAMEPLATE",
                [376, 1850],
                [265, 507, 376, 56],
                [0, row * 56],
            );
        } else if !self.flow.speaker.is_empty() {
            v.text(
                60,
                [282, 534, 780, 35],
                24,
                [0, 0, 0, 255],
                &self.flow.speaker,
            );
            v.text(61, [280, 532, 780, 35], 24, WHITE, &self.flow.speaker);
        }
        let text = self.flow.text.chars().take(self.shown).collect::<String>();
        // START initializes 28 px glyphs with an independent 36 px line pitch.
        for (i, line) in message_rows(&text).enumerate() {
            let id = 65 + 2 * i as u32;
            let top = 567 + 36 * i as u32;
            v.text(id, [282, top + 2, 920, 38], 28, [0, 0, 0, 255], line);
            v.text(id + 1, [280, top, 920, 38], 28, WHITE, line);
        }
        if self.screen == Screen::Message && self.shown >= self.flow.text.chars().count() {
            v.atlas(64, "MESSAGE_P", size, [1174, 597, 65, 65], [1350, 0]);
        }
    }
    fn menu_view(&self, v: &mut View, m: Menu) {
        match m {
            Menu::Log => self.log_view(v),
            Menu::Save | Menu::Load => self.slots_view(v, m),
            Menu::Bonus => {}
            Menu::Settings | Menu::Return | Menu::Exit => self.preferences_view(v, m),
        }
    }
    pub(super) fn draw(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut v = View::default();
        v.panel(1, FULL, [0, 0, 0, 255]);
        if let Some(Wait::Blend(t) | Wait::Surface(t)) = self.wait.as_ref()
            && let Some(old) = &self.flow.previous
        {
            draw_photo(&mut v, 2, old, self.photos.asset(old)?);
            draw_photo(&mut v, 4, &self.flow.bg, self.photos.asset(&self.flow.bg)?);
            if let Some(op) = v.0.get_mut(&4) {
                if let Some(rule) = t.rule {
                    op["layer"]["filter"] = json!({"mask":{"asset":self.rules[&rule],"channel":"red","scale":-1.0,"offset":t.offset()}})
                } else {
                    op["layer"]["opacity"] = json!(t.opacity())
                }
            }
        } else {
            draw_photo(&mut v, 4, &self.flow.bg, self.photos.asset(&self.flow.bg)?);
        }
        if (self.screen == Screen::Movie || self.flow.looping.is_some())
            && let Some(surface) = &self.surface
        {
            let info = h.media_info(self.client, 0)?;
            ensure!(info.phase != MediaPhase::Failed, "movie decoder failed");
            if info.published_frames > 0 {
                v.pic(6, FULL, surface)
            }
        }
        let shake = if self.flow.shake == Some(2) {
            [4., -4., 0., 0., 0., 0., 0., 0.][(h.now_ms() / 31 % 8) as usize]
        } else {
            0.
        };
        self.stage(&mut v, shake)?;
        if let Some(Wait::Staff(start)) = &self.wait {
            credits::draw(&mut v, h.now_ms().saturating_sub(*start));
        }
        if self.flow.dim
            && let Some(Wait::Surface(t)) = &self.wait
        {
            v.panel(10, FULL, [0, 0, 0, 128 - t.opacity() / 2]);
        }
        let color = self.flow.cover_rgb.unwrap_or(0);
        let [red, green, blue, _] = color.to_le_bytes();
        if let Some(Wait::Cover { tween, reveal }) = &self.wait {
            if let Some(rule) = tween.rule {
                let op = v.layer(
                    10,
                    FULL,
                    json!({"kind":"image","asset":if color==0xffffff {"silky/layer/WHITE.AKB"} else {"silky/layer/BLACK.AKB"}}),
                    None,
                );
                op["layer"]["filter"] = json!({"mask":{"asset":self.rules[&rule],"channel":"red","scale":-1.0,"offset":if *reveal{512-tween.offset()}else{tween.offset()}}});
            } else {
                v.panel(
                    10,
                    FULL,
                    [
                        red,
                        green,
                        blue,
                        if *reveal {
                            255 - tween.opacity()
                        } else {
                            tween.opacity()
                        },
                    ],
                );
            }
        } else if self.flow.covered {
            v.panel(10, FULL, [red, green, blue, 255]);
        }
        if let Some(op) = v.0.get_mut(&10) {
            op["layer"]["order"] = json!([29, 0])
        }
        match self.screen {
            Screen::Collection => {
                v.0.clear();
                self.gallery.draw(
                    &mut v,
                    &self.data,
                    h.now_ms(),
                    self.photos.asset(&self.flow.bg)?,
                );
            }
            Screen::Title => {
                if let Some(path) = &self.flow.title_alt {
                    v.pic(11, FULL, path)
                }
                let bonus = self.menu == Some(Menu::Bonus);
                let group = if bonus {
                    &self.buttons[profile::BUTTONS..]
                } else {
                    &self.buttons[..profile::BUTTONS]
                };
                for (id, b) in group.iter().enumerate() {
                    let row = if Some(id) == self.hover {
                        if self.pressed == Some(id) { 2 } else { 1 }
                    } else {
                        0
                    };
                    let mut dest = b.rect;
                    if !bonus {
                        dest[1] = crate::motion::button_y(
                            self.data
                                .settings
                                .effect_time(h.now_ms().saturating_sub(self.start)),
                            id,
                        );
                    }
                    v.layer(
                        20 + id as u32,
                        dest,
                        json!({"kind":"image","asset":spec::ATLAS}),
                        Some(b.uv(row, spec::ATLAS_SIZE)),
                    );
                }
            }
            Screen::Message if !self.hidden => {
                self.dialog(&mut v);
                if self.window_offset != 0 {
                    for (_, entry) in v.0.range_mut(30..80) {
                        let y = &mut entry["layer"]["rect"][1];
                        *y = json!(
                            y.as_i64().context("invalid message position")?
                                + i64::from(self.window_offset)
                        );
                    }
                }
                if self.data.settings.help
                    && self.menu.is_none()
                    && self.close.is_none()
                    && h.now_ms().saturating_sub(self.hint_since) >= 550
                    && let Some(i) = self.hover
                    && let Some(hint) = self.controls.toolbar.get(i)
                {
                    let [x, y, ..] = toolbar(i);
                    let w = (hint.chars().count() as u32 * 18 + 22).min(840);
                    let left = (x + 20).saturating_sub(w / 2).min(1275 - w);
                    let top = (y as i32 + self.window_offset - 42).max(0) as u32;
                    v.panel(250, [left, top, w, 34], [247, 254, 255, 246]);
                    v.text(
                        251,
                        [left + 10, top + 5, w - 12, 28],
                        18,
                        [33, 84, 125, 255],
                        hint,
                    );
                }
            }
            Screen::Choice => {
                self.dialog(&mut v);
                self.options(&mut v);
            }
            _ => {}
        }
        if self.menu == Some(Menu::Settings) && self.close.is_none() {
            self.preferences
                .step_sample(&self.data.settings, h.now_ms());
        }
        if let Some(m) = self.menu {
            self.menu_view(&mut v, m)
        }
        self.close_view(&mut v);
        if !self.notice.is_empty()
            && (!(self.notice.starts_with("Saved")
                || self.notice.starts_with("No quick save")
                || matches!(self.notice.as_str(), "Quick saved" | "Loaded"))
                || h.now_ms().saturating_sub(self.notice_time) < 1800)
        {
            v.panel(200, [4, 4, 640, 42], NAVY);
            v.text(201, [16, 12, 610, 32], 20, WHITE, &self.notice);
        }
        let mut changes = Vec::new();
        for id in self.last.keys().filter(|id| !v.0.contains_key(id)) {
            changes.push(json!({"op":"remove","id":id}));
        }
        for (id, op) in &v.0 {
            if self.last.get(id) != Some(op) {
                changes.push(op.clone())
            }
        }
        if !changes.is_empty() {
            h.submit_engine(
                self.client,
                1,
                &serde_json::to_vec(&json!({"layers":changes}))?,
            )?;
            self.last = v.0;
        }
        Ok(())
    }
}
