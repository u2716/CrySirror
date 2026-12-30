// SPDX-License-Identifier: MPL-2.0
//! SCR 5.1 message commands, separate from script waits and choice menus.
use super::*;
mod skin;
mod slot;
use Command::*;
pub(super) use skin::Skin;
const SLOTS: usize = 8;
pub(super) type Row = (u8, i32, i32, i32, u8);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Command {
    QuickLoad,
    QuickSave,
    Load,
    Save,
    Auto,
    Skip,
    Voice,
    Opacity,
    Affinity,
    Title,
    Hide,
    Back,
    Stop,
}
const ALL: [Command; 13] = [
    QuickLoad, QuickSave, Load, Save, Auto, Skip, Voice, Opacity, Affinity, Title, Hide, Back, Stop,
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Menu {
    Slots(bool),
    Overwrite(usize),
    ReturnTitle,
    TitleScreen,
    Points,
}
#[derive(Default)]
pub(super) struct Bar {
    pub(super) skin: Skin,
    pub(super) rows: Vec<Row>,
    hover: Option<Command>,
    held: Option<Command>,
    menu: Option<Menu>,
    focus: usize,
    hidden: bool,
    opacity: usize,
    notice: Option<(String, u64)>,
    history: Vec<i32>,
    log: Option<usize>,
    io: Option<slot::Job>,
    voiced: bool,
    title: bool,
    skip_at: u64,
}
impl Bar {
    pub(super) fn busy(&self) -> bool {
        self.io.is_some()
    }
    pub(super) fn diagnostics(&self, m: &modern::State) -> serde_json::Value {
        json!({
            "menu":self.menu.map(|v|format!("{v:?}")),
            "auto":m.auto_mode,
            "skip":m.skip_mode,
            "hidden":self.hidden,
            "opacity":self.opacity,
            "history":self.log,
            "hover":self.hover.map(|v|format!("{v:?}")),
            "notice":self.notice.as_ref().map(|(text,_)|text),
            "busy":self.busy(),
            "voiced":self.voiced
        })
    }
}
impl Player {
    fn commands(&self) -> [Command; 11] {
        let mut commands: [Command; 11] = ALL[..11].try_into().unwrap();
        if self.ui.log.is_some() || self.modern.get(5) != 0 {
            commands[8] = Back
        }
        if self.modern.auto_mode || self.modern.skip_mode || self.modern.get(5) != 0 {
            commands[9] = Stop
        }
        commands
    }
    fn enabled(&self, c: Command) -> bool {
        if self.ui.log.is_some() {
            return matches!(c, Back | Voice | Opacity | Hide) && (c != Voice || self.ui.voiced);
        }
        match c {
            Voice => self.ui.voiced,
            // Start 41B190 checks replay and the named affinity display flag.
            Affinity => self.modern.get(40) != 0 && self.modern.get(5) == 0,
            QuickLoad => self.ui.skin.slots[0],
            Save | QuickSave => self.modern.get(5) == 0,
            _ => true,
        }
    }
    pub(super) fn start_message(&mut self, h: &mut dyn HostServices, index: i32) -> Result<()> {
        self.offset = index;
        self.message = self.modern.messages.get(index)?;
        self.ui.notice = None;
        self.ui.held = None;
        self.ui.hover = None;
        self.ui.history.push(index);
        if self.ui.history.len() > 256 {
            self.ui.history.remove(0);
        }
        self.audio.stop(h, modern::VOICE, 0.)?;
        self.modern.voices = self.modern.messages.voices(index)?.into();
        self.ui.voiced = !self.modern.voices.is_empty();
        if !self.modern.skip_mode && self.ui.voiced {
            self.voice_tick(h)?;
        }
        self.modern.auto_at = h
            .now_ms()
            .saturating_add(800 + 45 * self.message.chars().count() as u64);
        self.ui.skip_at = h.now_ms().saturating_add(32);
        self.wait = Wait::Message;
        self.paint_message()
    }
    fn stop_modes(&mut self) {
        self.modern.auto_mode = false;
        self.modern.skip_mode = false;
    }
    fn silence(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.modern.voices.clear();
        self.audio.stop(h, modern::VOICE, 0.)?;
        Ok(())
    }
    fn show_log(&mut self, h: &mut dyn HostServices, at: Option<usize>) -> Result<()> {
        self.stop_modes();
        self.silence(h)?;
        self.ui.log = at;
        let line = at.map_or(self.offset, |i| self.ui.history[i]);
        self.ui.voiced = !self.modern.messages.voices(line)?.is_empty();
        self.paint_message()
    }
    fn notice(&mut self, h: &dyn HostServices, text: String) -> Result<()> {
        self.ui.notice = Some((text, h.now_ms().saturating_add(1800)));
        self.paint_message()
    }
    fn command(&mut self, h: &mut dyn HostServices, c: Command) -> Result<()> {
        if !self.enabled(c) {
            return Ok(());
        }
        match c {
            Auto => {
                self.modern.skip_mode = false;
                self.modern.auto_mode = !self.modern.auto_mode;
                self.modern.auto_at = h.now_ms().saturating_add(1000);
            }
            Skip => {
                self.modern.auto_mode = false;
                self.modern.skip_mode = !self.modern.skip_mode;
                self.ui.skip_at = h.now_ms().saturating_add(80);
                self.silence(h)?;
            }
            Hide => {
                self.stop_modes();
                self.ui.hidden = true;
            }
            Opacity => self.ui.opacity = (self.ui.opacity + 1) % 4,
            Stop if self.modern.skip_mode || self.modern.auto_mode => self.stop_modes(),
            Back if self.ui.log.is_some() => return self.show_log(h, None),
            Stop | Back => {
                self.silence(h)?;
                self.modern.values.insert(6, 0);
                return self.return_title(h);
            }
            Voice => {
                self.stop_modes();
                self.silence(h)?;
                let i = self.ui.log.map_or(self.offset, |i| self.ui.history[i]);
                self.modern.voices = self.modern.messages.voices(i)?.into();
                self.voice_tick(h)?;
            }
            Save | Load | Title | Affinity | QuickSave | QuickLoad => {
                self.stop_modes();
                self.silence(h)?;
                return match c {
                    QuickSave | QuickLoad => self.slot_job(h, 0, c == QuickSave),
                    Save | Load => self.open_menu(Menu::Slots(c == Save)),
                    Title => self.open_menu(Menu::ReturnTitle),
                    _ => self.open_menu(Menu::Points),
                };
            }
        }
        self.paint_message()
    }
    fn return_title(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.audio.shutdown(h)?;
        self.ui.title = true;
        self.stage.date = None;
        self.stage.gauges = [None; 2];
        self.stage.hud_visible = false;
        let [w, height] = self.config.canvas.context("missing SCR canvas")?;
        let items = if self.ui.skin.title {
            vec![(
                "__kaguya/vrm/タイトル画面.bmp".into(),
                [0, 0, w, height],
                255,
            )]
        } else {
            vec![]
        };
        self.stage.scene(items, vec![], h.now_ms(), -1)?;
        self.open_menu(Menu::TitleScreen)
    }
    fn open_menu(&mut self, menu: Menu) -> Result<()> {
        self.ui.menu = Some(menu);
        self.ui.focus = 0;
        self.ui.notice = None;
        self.ui.hover = None;
        self.ui.held = None;
        self.paint_menu(menu)
    }
    fn menu_labels(&self, menu: Menu) -> Vec<String> {
        match menu {
            Menu::Points => {
                let mut lines = vec![];
                // 46ED90: the six named character values immediately follow
                // the resource and gauge registers, independent of map slots.
                for i in 0..6 {
                    let name = self
                        .modern
                        .route_names
                        .get(i)
                        .and_then(|s| s.split_whitespace().next())
                        .unwrap_or("—");
                    lines.push(format!("{}  {}", name, self.modern.get(43 + i as i32)));
                }
                lines.push("戻る".into());
                lines
            }
            Menu::Slots(save) => {
                let verb = if save { "セーブ" } else { "ロード" };
                let mut lines: Vec<_> = (1..=SLOTS)
                    .map(|i| {
                        format!(
                            "{verb}  {i:02}    {}",
                            if self.ui.skin.slots[i] { "●" } else { "—" }
                        )
                    })
                    .collect();
                lines.push("戻る".into());
                lines
            }
            Menu::Overwrite(_) => vec!["上書きする".into(), "キャンセル".into()],
            Menu::ReturnTitle => vec!["タイトルへ戻る".into(), "キャンセル".into()],
            Menu::TitleScreen => vec![
                "はじめから".into(),
                "つづきから".into(),
                "クイックロード".into(),
                "終了".into(),
            ],
        }
    }
    fn paint_menu(&mut self, menu: Menu) -> Result<()> {
        let entries = self.menu_labels(menu);
        self.stage.menu(&entries, self.ui.focus)?;
        if let Some((msg, _)) = &self.ui.notice {
            self.stage.overlay_text(16, 8, msg)?;
        }
        Ok(())
    }
    fn close_menu(&mut self) -> Result<()> {
        if self.ui.title {
            return self.open_menu(Menu::TitleScreen);
        }
        self.ui.menu = None;
        self.paint_message()
    }
    fn menu_input(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        menu: Menu,
    ) -> Result<()> {
        let key = input.buttons_pressed;
        let n = self.menu_labels(menu).len();
        let old = self.ui.focus;
        let click = key & buttons::MOUSE_LEFT != 0;
        let hit = self.stage.choice_at(n, input.pointer_x, input.pointer_y)?;
        if key & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            return match menu {
                Menu::Overwrite(_) => self.open_menu(Menu::Slots(true)),
                _ => self.close_menu(),
            };
        }
        if key & buttons::DOWN != 0 {
            self.ui.focus = (old + 1) % n
        } else if key & buttons::UP != 0 {
            self.ui.focus = (old + n - 1) % n
        } else if let Some(i) = hit
            && (click
                || self.previous.pointer_x != input.pointer_x
                || self.previous.pointer_y != input.pointer_y)
        {
            self.ui.focus = i
        }
        if key & (buttons::ENTER | buttons::SPACE) == 0 && !(click && hit.is_some()) {
            if self.ui.focus != old {
                self.paint_menu(menu)?;
            }
            return Ok(());
        }
        let i = self.ui.focus;
        match menu {
            Menu::TitleScreen => match i {
                0 => {
                    self.audio.shutdown(h)?;
                    self.frames.clear();
                    self.scripts.clear();
                    self.stage.scene(vec![], vec![], h.now_ms(), -1)?;
                    self.stage.clear(-2)?;
                    self.modern.values.clear();
                    self.modern.set_profile(self.profile.persistent[0]);
                    self.modern.effects.clear();
                    self.modern.music = None;
                    self.modern.tracks = 0;
                    self.modern.point = 0;
                    self.modern.pending = None;
                    self.modern.label.clear();
                    self.ui.history.clear();
                    self.ui.rows.clear();
                    self.ui.title = false;
                    self.ui.menu = None;
                    self.seed = 1;
                    self.stage.hud_visible = true;
                    self.wait = Wait::Boot;
                    Ok(())
                }
                1 => self.open_menu(Menu::Slots(false)),
                2 => self.slot_job(h, 0, false),
                _ => {
                    self.wait = Wait::Halt;
                    Ok(())
                }
            },
            Menu::ReturnTitle if i == 0 => self.return_title(h),
            Menu::Slots(save) if i < SLOTS => {
                if save && self.ui.skin.slots[i + 1] {
                    self.open_menu(Menu::Overwrite(i + 1))
                } else {
                    self.slot_job(h, i + 1, save)
                }
            }
            Menu::Overwrite(slot) if i == 0 => self.slot_job(h, slot, true),
            Menu::Overwrite(_) => self.open_menu(Menu::Slots(true)),
            _ => self.close_menu(),
        }
    }
    pub(super) fn message_tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        next: VmYield,
    ) -> Result<Option<VmYield>> {
        let advance = self.message_input(h, input)?;
        self.previous = input;
        if advance {
            self.silence(h)?;
            self.wait = Wait::Run;
            return Ok(None);
        }
        self.stage.publish(h, self.id)?;
        Ok(Some(if matches!(self.wait, Wait::Halt) {
            VmYield::Halted
        } else if self.ui.busy()
            || self.ui.held.is_some()
            || self.ui.notice.is_some()
            || self.stage.animating()
            || self.modern.auto_mode
            || self.modern.skip_mode
            || self.audio.is_pending(modern::VOICE)
            || !self.modern.voices.is_empty()
            || !matches!(self.wait, Wait::Message)
        {
            next
        } else {
            VmYield::WaitForInput
        }))
    }
    fn message_input(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<bool> {
        if self.ui.busy() {
            if let Err(e) = self.poll_slot(h) {
                self.ui.io = None;
                self.ui.notice = Some((
                    format!("読込・保存エラー  {e}"),
                    h.now_ms().saturating_add(2600),
                ));
                if let Some(menu) = self.ui.menu {
                    self.paint_menu(menu)?
                } else {
                    self.paint_message()?
                }
            }
            return Ok(false);
        }
        if self
            .ui
            .notice
            .as_ref()
            .is_some_and(|(_, t)| h.now_ms() >= *t)
        {
            self.ui.notice = None;
            if let Some(menu) = self.ui.menu {
                self.paint_menu(menu)?
            } else {
                self.paint_message()?
            }
        }
        if let Some(menu) = self.ui.menu {
            self.menu_input(h, input, menu)?;
            return Ok(false);
        }
        let key = input.buttons_pressed;
        let click = key & buttons::MOUSE_LEFT != 0;
        let down = input.buttons_down & buttons::MOUSE_LEFT != 0;
        let cancel = key & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0;
        let confirm = key & (buttons::ENTER | buttons::SPACE) != 0;
        if self.ui.hidden {
            if click || cancel || confirm {
                self.ui.hidden = false;
                self.paint_message()?;
            }
            return Ok(false);
        }
        let hit = self.ui.skin.hit(&self.commands(), input);
        if hit != self.ui.hover {
            self.ui.hover = hit;
            self.paint_message()?;
        }
        if let Some(held) = self.ui.held {
            if !down || cancel {
                self.ui.held = None;
                self.paint_message()?;
                if !cancel && hit == Some(held) {
                    self.command(h, held)?;
                }
            }
            return Ok(false);
        }
        if click && let Some(c) = hit {
            if down {
                self.ui.held = Some(c);
                self.paint_message()?
            } else {
                self.command(h, c)?
            }
            return Ok(false);
        }
        if key & (buttons::UP | buttons::PAGE_UP | buttons::BACKSPACE) != 0 {
            let i = self
                .ui
                .log
                .unwrap_or(self.ui.history.len() - 1)
                .saturating_sub(1);
            self.show_log(h, Some(i))?;
            return Ok(false);
        }
        if let Some(i) = self.ui.log {
            if cancel {
                self.show_log(h, None)?
            } else if click || confirm || key & (buttons::DOWN | buttons::PAGE_DOWN) != 0 {
                self.show_log(h, (i + 1 < self.ui.history.len() - 1).then_some(i + 1))?;
            } else {
                self.voice_tick(h)?;
            }
            return Ok(false);
        }
        if cancel || key & buttons::MOUSE_MIDDLE != 0 {
            self.command(h, Hide)?;
            return Ok(false);
        }
        if key & buttons::KEY_A != 0 {
            self.command(h, Auto)?;
            return Ok(false);
        }
        if click || confirm {
            if self.modern.auto_mode || self.modern.skip_mode {
                self.stop_modes();
                self.paint_message()?;
                return Ok(false);
            }
            return Ok(true);
        }
        if input.buttons_down & buttons::CTRL != 0 {
            return Ok(true);
        }
        if self.modern.skip_mode {
            return Ok(h.now_ms() >= self.ui.skip_at);
        }
        let speaking = self.voice_tick(h)?;
        Ok(self.modern.auto_mode && !speaking && h.now_ms() >= self.modern.auto_at)
    }
}
