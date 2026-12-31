use super::*;

#[derive(Default)]
pub(in crate::scenario) struct Dialog {
    pub(super) checked: bool,
    focus: Option<u32>,
    down: Option<u32>,
    pointer: Option<[i32; 2]>,
}

impl Dialog {
    pub(in crate::scenario) fn input(
        &mut self,
        c: &Controls,
        i: InputFrame,
        cancel: bool,
    ) -> Option<bool> {
        let keys = i.buttons_pressed;
        if cancel {
            return Some(false);
        }
        let click = keys & buttons::MOUSE_LEFT != 0;
        let pos = [i.pointer_x, i.pointer_y];
        let hit = c
            .dialog
            .iter()
            .find(|a| a.hit(pos[0], pos[1]))
            .map(|a| a.id);
        if self.pointer.replace(pos).is_some_and(|p| p != pos) || click {
            self.focus = hit;
        }
        if keys & buttons::LEFT != 0 {
            self.focus = Some(0);
        }
        if keys & buttons::RIGHT != 0 {
            self.focus = Some(1);
        }
        if click {
            self.down = hit;
        }
        if i.buttons_down & buttons::MOUSE_LEFT != 0 {
            return None;
        }
        if let Some(pressed) = self.down.take() {
            if hit != Some(pressed) {
                return None;
            }
            if pressed == 256 {
                self.checked = !self.checked;
                return None;
            }
            return Some(pressed == 0);
        }
        (keys & (buttons::ENTER | buttons::SPACE) != 0).then_some(self.focus == Some(0))
    }

    pub(in crate::scenario) fn draw(
        &self,
        v: &mut View,
        c: &Controls,
        caption: Option<u32>,
        base: u32,
    ) {
        v.panel(base, FULL, [0, 0, 0, 127]);
        stored(v.0.get_mut(&base).unwrap());
        let mut piece = |k: u32, r, src| stored(v.atlas(base + k, "DIALOG_P", [1480, 920], r, src));
        piece(1, [383, 222, 514, 204], [181, 0]);
        if let Some(row) = caption {
            piece(2, [419, 249, 403, 36], [696, 36 * row]);
        }
        for a in &c.dialog {
            let state = u32::from(self.focus == Some(a.id)) + u32::from(self.down == Some(a.id));
            if a.id == 256 && caption.is_none() {
                continue;
            }
            if a.id == 256 {
                let [x, y, ..] = a.rect;
                piece(
                    5,
                    [x, y, 28, 28],
                    [0, 144 + 28 * if self.checked { 3 } else { state }],
                );
            } else {
                piece(3 + a.id, a.rect, [a.id * 90, state * 48]);
            }
        }
        if caption.is_none() {
            // The stock reset caption erases *save data*. This resets one tab only.
            v.panel(base + 6, [686, 375, 184, 34], [255; 4]);
            v.text(
                base + 7,
                [447, 254, 418, 40],
                23,
                [14, 92, 167, 255],
                "このページの設定を初期化しますか？",
            );
        }
    }
}

impl Session {
    pub(in crate::scenario) fn answer_prompt(
        &mut self,
        index: usize,
        i: InputFrame,
        cancel: bool,
    ) -> Option<bool> {
        let yes = self.confirm.input(&self.controls, i, cancel)?;
        let q = std::mem::take(&mut self.confirm);
        if yes && q.checked {
            self.data.settings.confirm[index] = false;
        }
        Some(yes)
    }

    pub(in crate::scenario) fn close_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        i: InputFrame,
        cancel: bool,
    ) -> Result<()> {
        let q = self
            .close
            .as_mut()
            .context("missing window close request")?;
        let yes = if self.data.settings.confirm[1] {
            let Some(answer) = q.input(&self.controls, i, cancel) else {
                return Ok(());
            };
            answer
        } else {
            true
        };
        let suppress = q.checked;
        self.close = None;
        if yes {
            self.exit_game(h, pool, suppress)?;
        }
        Ok(())
    }

    fn exit_game(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        suppress: bool,
    ) -> Result<()> {
        let mut candidate = self.data.clone();
        if suppress {
            candidate.settings.confirm[1] = false;
        }
        self.write(h, pool, candidate, Write::Exit)
    }

    fn prompt(&self, m: Menu) -> (usize, u32) {
        match m {
            Menu::Exit => (1, 2),
            Menu::Return if self.gallery.recall.is_some() => (2, 8),
            Menu::Return => (0, 3),
            _ => unreachable!("not a navigation prompt"),
        }
    }

    pub(in crate::scenario) fn preferences_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        i: InputFrame,
        cancel: bool,
        m: Menu,
    ) -> Result<()> {
        if m == Menu::Settings {
            if self
                .preferences
                .edit(&self.controls, &mut self.data, i, cancel)
            {
                self.preferences = Panel::default();
                self.menu = None;
                self.hover = None;
                self.store(h, pool, None)?;
            }
            return Ok(());
        }
        let (index, _) = self.prompt(m);
        let yes = if self.data.settings.confirm[index] {
            let Some(answer) = self.confirm.input(&self.controls, i, cancel) else {
                return Ok(());
            };
            answer
        } else {
            true
        };
        let q = std::mem::take(&mut self.confirm);
        self.menu = None;
        if !yes {
            return Ok(());
        }
        if m == Menu::Exit {
            return self.exit_game(h, pool, q.checked);
        }
        if q.checked {
            self.data.settings.confirm[index] = false;
        }
        if self.gallery.recall.is_some() {
            self.finish_recall(h, false)?;
            if q.checked {
                self.write(h, pool, self.data.clone(), Write::Silent)?;
            }
        } else {
            self.store(h, pool, None)?;
            self.restart(h)?;
        }
        Ok(())
    }
    pub(in crate::scenario) fn preferences_view(&self, v: &mut View, m: Menu) {
        if m == Menu::Settings {
            self.preferences.draw(v, &self.controls, &self.data);
        } else {
            let (index, row) = self.prompt(m);
            if self.data.settings.confirm[index] {
                self.confirm.draw(v, &self.controls, Some(row), 900);
            }
        }
    }
    pub(in crate::scenario) fn close_view(&self, v: &mut View) {
        if let Some(q) = &self.close
            && self.data.settings.confirm[1]
        {
            q.draw(v, &self.controls, Some(2), 950)
        }
    }
}
