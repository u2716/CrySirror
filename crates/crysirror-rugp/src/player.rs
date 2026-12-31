// SPDX-License-Identifier: MPL-2.0
//! The loop around the machine: input, the menu of the right button, saves
//! and settings, and what the engine shows.
use crate::{
    Config,
    files::Files,
    later,
    machine::{Input, Machine, Settings, Wait},
    save::SLOTS,
    world::World,
};
use anyhow::{Context, Result};
use crysirror_core::{
    service::{CivilTimeQuery, CivilTimeState, HostServices, InputFrame, buttons as b},
    state::ClientId,
    vm::VmYield,
};
use crysirror_runtime::classic::{
    fonts::Fonts,
    panel::{Panel, open_menu, poll_menu},
    sheet::Composer,
    store::Store,
};
use crysirror_tasks::{Task, TaskPool};
use serde_json::json;
use std::sync::Arc;

/// Milliseconds for a letter that the menu offers.
const SPEEDS: [(&str, i32); 4] = [("ゆっくり", 140), ("標準", 60), ("速く", 12), ("一瞬", 0)];
const HIDE: u32 = 1;
const SAVE: u32 = 2;
const LOAD: u32 = 3;
const SETUP: u32 = 4;
const QUIT: u32 = 5;

pub(crate) struct Boot {
    store: Store,
    world: World,
}

pub(crate) enum Vm {
    Fresh(ClientId, Config),
    Starting { client: ClientId, pool: TaskPool, task: Task<Boot> },
    Running(Box<Player>),
    /// A game of the third version, with what turns the input into its own.
    Later(Box<later::view::Player>, Hands),
    Ended,
}

impl Vm {
    pub fn starting(&self) -> bool {
        matches!(self, Self::Fresh(..) | Self::Starting { .. })
    }
    pub fn tick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<VmYield> {
        match std::mem::replace(self, Self::Ended) {
            Self::Fresh(client, config) => {
                let storage = h.storage(client)?;
                let pool = TaskPool::new("rugp", 2, 64)?;
                let task = pool.spawn(move |cancel| {
                    let world = World::load(storage.clone(), &config.file, &cancel)?;
                    anyhow::Ok(Boot { store: Store::load(storage, &cancel)?, world })
                })?;
                *self = Self::Starting { client, pool, task };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Starting { client, pool, mut task } => {
                *self = match task.poll_owner()? {
                    None => Self::Starting { client, pool, task },
                    Some(Boot { store, world }) => {
                        let fonts = Fonts::new(h.font_library(client).ok(), h.text_measurement(client).ok());
                        let later = world.hidden().then(|| TaskPool::new("rugp-film", 2, 16)).transpose()?;
                        let files = Files::new(client, Arc::new(world), pool);
                        if let Some(films) = later {
                            let machine = later::machine::Machine::new(client, files, fonts, store, h.now_ms())?;
                            *self = Self::Later(Box::new(later::view::Player::new(machine, films)), Hands::default());
                            return Ok(VmYield::BudgetExhausted);
                        }
                        let machine = Machine::new(client, files, fonts, store, h.now_ms())?;
                        Self::Running(Box::new(Player::new(client, machine)))
                    }
                };
                Ok(VmYield::BudgetExhausted)
            }
            Self::Running(mut player) => {
                let done = player.tick(h, input);
                *self = Self::Running(player);
                done
            }
            Self::Later(mut player, mut hands) => {
                let own = hands.listen(&input);
                let done = player.tick(h, own);
                *self = Self::Later(player, hands);
                done
            }
            Self::Ended => Ok(VmYield::Halted),
        }
    }
}

/// Knows what is held down, so that a press counts once.
#[derive(Default)]
pub(crate) struct Hands {
    down: u64,
    pointer: Option<[i32; 2]>,
}
impl Hands {
    fn listen(&mut self, input: &InputFrame) -> Input {
        let struck = input.buttons_down & !self.down | input.buttons_pressed;
        let gone = (self.down | input.buttons_pressed) & !input.buttons_down;
        self.down = input.buttons_down;
        let at = [input.pointer_x, input.pointer_y];
        let moved = self.pointer != Some(at);
        self.pointer = Some(at);
        let on = |buttons: u64| struck & buttons != 0;
        Input {
            at,
            moved,
            press: on(b::MOUSE_LEFT),
            release: gone & b::MOUSE_LEFT != 0,
            right: gone & b::MOUSE_RIGHT != 0,
            enter: on(b::ENTER),
            space: on(b::SPACE),
            up: on(b::UP),
            down: on(b::DOWN),
            escape: on(b::ESCAPE),
            wheel: i32::from(on(b::WHEEL_UP)) - i32::from(on(b::WHEEL_DOWN)),
            fast: input.buttons_down & b::CTRL != 0,
            keep: on(b::KEY_Q | b::F7),
            back: on(b::PAGE_UP | b::F4),
        }
    }
}

/// What a panel is about.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Topic {
    Save,
    /// Another save would be lost.
    Replace(i32),
    Load,
    Setup,
    Quit,
}

pub(crate) struct Player {
    client: ClientId,
    machine: Machine,
    composer: Composer,
    hands: Hands,
    asking: Option<(Topic, Panel)>,
    /// A slot that waits for the time of day.
    saving: Option<(i32, Box<dyn CivilTimeQuery>)>,
    halted: bool,
}

impl Player {
    fn new(client: ClientId, machine: Machine) -> Self {
        Self {
            client,
            machine,
            composer: Composer::default(),
            hands: Hands::default(),
            asking: None,
            saving: None,
            halted: false,
        }
    }
    /// Keys that the scripts can ask for.
    fn typed(&mut self, input: &InputFrame) {
        let struck = input.buttons_pressed;
        for (button, code) in [
            (b::BACKSPACE, 8),
            (b::ENTER, 13),
            (b::ESCAPE, 27),
            (b::LEFT, 37),
            (b::RIGHT, 39),
            (b::DELETE, 46),
        ] {
            if struck & button != 0 {
                self.machine.keys.push_back([code, 0]);
            }
        }
    }

    fn open(&mut self, topic: Topic) {
        let yes = || vec!["OK".to_owned(), "キャンセル".to_owned()];
        let faces = || (1..=SLOTS).map(|slot| self.machine.face(slot)).collect();
        let panel = match topic {
            Topic::Save => Panel { title: "ゲームセーブ".into(), rows: faces(), buttons: yes(), ..Panel::default() },
            Topic::Load => Panel { title: "ゲームロード".into(), rows: faces(), buttons: yes(), ..Panel::default() },
            Topic::Replace(slot) => {
                let text = format!("ファイル{slot}に上書きしますか？");
                Panel { buttons: yes(), ..Panel::message("ゲームセーブ", &text) }
            }
            Topic::Quit => Panel { buttons: yes(), ..Panel::message("ゲーム終了", "ゲームを終了しますか？") },
            Topic::Setup => {
                let own = &self.machine.settings;
                let mut switches = vec![("ＢＧＭ".to_owned(), own.music), ("効果音".to_owned(), own.effects)];
                if !self.machine.first {
                    switches.push(("音声".into(), own.voices));
                    switches.push(("既読メッセージのスキップ".into(), own.seen));
                    switches.push(("自動メッセージ送り".into(), own.auto));
                }
                let row = SPEEDS.iter().position(|(_, speed)| *speed == own.speed).unwrap_or(1);
                let rows = SPEEDS.iter().map(|(name, _)| format!("文章表示速度：{name}")).collect();
                Panel { title: "環境設定".into(), rows, row, switches, buttons: yes(), ..Panel::default() }
            }
        };
        self.machine.ui.extend(panel.open(self.machine.stage.size));
        self.asking = Some((topic, panel));
    }
    fn answer(&mut self, h: &mut dyn HostServices, topic: Topic, panel: &Panel, yes: bool) -> Result<()> {
        let slot = panel.row as i32 + 1;
        match topic {
            Topic::Save if yes && self.machine.has_slot(slot) => self.open(Topic::Replace(slot)),
            Topic::Save if yes => self.saving = Some((slot, h.begin_civil_time(self.client)?)),
            Topic::Replace(slot) if yes => self.saving = Some((slot, h.begin_civil_time(self.client)?)),
            Topic::Load if yes => {
                self.machine.load_slot(slot);
                self.browsed();
            }
            Topic::Load => self.browsed(),
            Topic::Setup if yes => {
                let on = |i: usize| panel.switches.get(i).is_none_or(|(_, on)| *on);
                let old = self.machine.settings.clone();
                let settings = Settings {
                    music: on(0),
                    effects: on(1),
                    voices: on(2),
                    speed: SPEEDS[panel.row.min(3)].1,
                    seen: on(3),
                    auto: panel.switches.get(4).map_or(old.auto, |(_, on)| *on),
                };
                self.machine.set_settings(settings)?;
            }
            Topic::Quit if yes => self.machine.finished = true,
            _ => {}
        }
        Ok(())
    }
    /// The script that asked for a save goes on.
    fn browsed(&mut self) {
        if matches!(self.machine.wait, Some(Wait::Browse)) {
            self.machine.wait = None;
        }
    }
    fn menu(&mut self, h: &mut dyn HostServices) -> Result<()> {
        match poll_menu(h, self.client)? {
            Some(HIDE) => self.machine.hide(true),
            Some(SAVE) => self.open(Topic::Save),
            Some(LOAD) => self.open(Topic::Load),
            Some(SETUP) => self.open(Topic::Setup),
            Some(QUIT) => self.open(Topic::Quit),
            _ => {}
        }
        Ok(())
    }

    pub fn tick(&mut self, h: &mut dyn HostServices, frame: InputFrame) -> Result<VmYield> {
        if self.halted {
            return Ok(VmYield::Halted);
        }
        self.machine.now = h.now_ms().wrapping_add(self.machine.skew);
        self.machine.files.poll(h)?;
        self.machine.store.poll()?;
        let mut input = self.hands.listen(&frame);
        self.menu(h)?;
        if let Some((topic, panel)) = &mut self.asking {
            let canvas = self.machine.stage.size;
            if let Some(button) = panel.poll(h, self.client, &frame, canvas, &mut self.machine.ui)? {
                let (topic, panel) = (*topic, panel.clone());
                self.asking = None;
                self.answer(h, topic, &panel, button == 0)?;
            }
            input = Input { at: input.at, ..Input::default() };
        } else if let Some((slot, query)) = &mut self.saving {
            let time = match query.poll()? {
                CivilTimeState::Pending => None,
                CivilTimeState::Ready(t) => {
                    Some(format!("{} {:02}/{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute))
                }
                _ => Some(String::new()),
            };
            if let Some(time) = time {
                let slot = *slot;
                self.saving = None;
                self.machine.save_slot(slot, time)?;
            }
            input = Input { at: input.at, ..Input::default() };
        } else {
            self.typed(&frame);
            let cancels = matches!(
                self.machine.wait,
                Some(Wait::Choice { cancel: true, .. } | Wait::Areas { cancel: true, .. })
            );
            if input.right && !cancels && !self.machine.hidden {
                input.right = false;
                let rest = self.machine.at_rest();
                let talk = matches!(self.machine.wait, Some(Wait::Talk { .. } | Wait::Choice { .. }));
                let entries = [
                    (HIDE, "ウインドウを消す", talk),
                    (SAVE, "ゲームセーブ", rest),
                    (LOAD, "ゲームロード", true),
                    (SETUP, "環境設定", true),
                    (QUIT, "ゲーム終了", true),
                ];
                self.machine.ui.extend(open_menu(&entries, input.at));
            }
        }
        self.machine.input = input;
        if self.asking.is_none() && self.saving.is_none() {
            self.machine.step(h)?;
            if matches!(self.machine.wait, Some(Wait::Browse)) {
                self.open(Topic::Load);
            }
        }
        self.machine.learn()?;
        let mut scene = self.machine.stage.scene();
        self.machine.over.iter().cloned().for_each(|art| scene.draw(art));
        for art in self.machine.rains(h)? {
            scene.draw(art);
        }
        for art in self.machine.disturb(&scene) {
            scene.draw(art);
        }
        // A picture that is not there yet comes with the next frame.
        let _ = self.machine.draw_keyboard(&mut scene);
        let layers = self.composer.change(&scene);
        let ui = std::mem::take(&mut self.machine.ui);
        if !layers.is_empty() || !ui.is_empty() {
            let mut batch = json!({});
            if !layers.is_empty() {
                batch["layers"] = json!(layers);
            }
            if !ui.is_empty() {
                batch["ui"] = json!(ui);
            }
            h.submit_engine(self.client, 1, &serde_json::to_vec(&batch)?).with_context(|| self.machine.position())?;
        }
        drop(scene);
        let Machine { files, sounds, now, .. } = &mut self.machine;
        files.empty_bin(h)?;
        sounds.update(h, files, *now)?;
        if self.machine.finished {
            self.halted = true;
            self.machine.store.flush()?;
            self.machine.sounds.shutdown(h)?;
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }

    pub fn diagnostics(&self) -> Vec<u8> {
        let own = &self.machine;
        json!({
            "position": own.position(),
            "wait": own.wait.as_ref().map(|wait| format!("{wait:.200?}").chars().take(300).collect::<String>()),
            "caret": own.talk.caret.map(|caret| format!("{caret:?}")),
            "items": own.talk.items.iter().map(|item| &item.text).collect::<Vec<_>>(),
            "asking": self.asking.as_ref().map(|(_, panel)| &panel.title),
            "music": own.sounds.lasting(),
            "halted": self.halted,
        })
        .to_string()
        .into_bytes()
    }
}
