// SPDX-License-Identifier: MPL-2.0
//! Waiting for the reader, and the player's own buttons and keys that every
//! wait of the story listens to.
use crate::{
    keys as key,
    entry, history,
    settings::{Button, Keys, mask},
    stage::{Content, Sprite},
    vm::{Flow, Player, Step},
    wait::Wait,
    zones::{Kind, System, Touch, Zone, Zones},
};
use anyhow::Result;
use crysirror_core::service::{HostServices};

/// The bits of `KeyWaitFunctionSet` and `SelectFunctionSet`.
mod bit {
    pub const HISTORY_AREA: i32 = 1;
    pub const ERASE_AREA: i32 = 2;
    pub const SUBMENU: i32 = 4;
    pub const SCRIPTS: i32 = 8;
    pub const AUTO: i32 = 0x10;
    pub const SKIP: i32 = 0x20;
    pub const READ_SKIP: i32 = 0x40;
    pub const ERASE_KEYS: i32 = 0x80;
    pub const HISTORY_WHEEL: i32 = 0x100;
    pub const HISTORY_KEYS: i32 = 0x200;
}

pub(crate) enum Action {
    History,
    Erase,
    Toggle(Button),
    /// Starts a menu script; the flag keeps the voice.
    Script(String, bool),
}

/// Adds the buttons scripts have registered for the functions in `mask`.
pub(crate) fn add_buttons(p: &mut Player, zones: &mut Zones, functions: i32, now: u64) {
    let auto = if p.modes.auto {
        Button::AutoRunning
    } else {
        Button::Auto
    };
    let list = [
        (bit::HISTORY_AREA, Button::History),
        (bit::ERASE_AREA, Button::Erase),
        (bit::AUTO, auto),
        (bit::SKIP, Button::Skip),
        (bit::READ_SKIP, Button::AlreadySkip),
    ];
    for (flag, button) in list {
        if functions & flag != 0 {
            for area in p.settings.areas(button).to_vec() {
                zones.button(&mut p.stage, System::Button(button), &area, now);
            }
        }
    }
    if functions & bit::SCRIPTS == 0 {
        return;
    }
    let list: Vec<_> = p
        .settings
        .shortcuts
        .iter()
        .filter_map(|(id, shortcut)| Some((*id, shortcut.clone(), shortcut.area.clone()?)))
        .collect();
    for (id, shortcut, area) in list {
        let zone = zones.button(&mut p.stage, System::Shortcut(id), &area, now);
        zone.hover_fires = shortcut.hover;
        if shortcut.script.is_empty() {
            zone.kind = Kind::Indicate;
        }
    }
}

/// What a fired button of the player does.
pub(crate) fn button_action(p: &Player, zone: &Zone) -> Option<Action> {
    Some(match zone.system? {
        System::Button(Button::History) => Action::History,
        System::Button(Button::Erase) => Action::Erase,
        System::Button(Button::AutoRunning) => Action::Toggle(Button::Auto),
        System::Button(button) => Action::Toggle(button),
        System::Shortcut(id) => Action::Script(p.settings.shortcuts.get(&id)?.script.clone(), false),
    })
}

/// What the pressed keys mean to the player.
pub(crate) fn key_action(p: &Player, functions: i32) -> Option<Action> {
    let pressed = p.input.pressed;
    let hit = |flag: i32, keys: key::Bits| functions & flag != 0 && pressed & keys != 0;
    let settings = &p.settings;
    if hit(bit::HISTORY_KEYS, settings.mask(Keys::History))
        || hit(bit::HISTORY_WHEEL, key::WHEEL_UP)
    {
        return Some(Action::History);
    }
    if hit(bit::ERASE_KEYS, settings.mask(Keys::Erase)) {
        return Some(Action::Erase);
    }
    if hit(bit::SKIP, settings.mask(Keys::SkipToggle)) {
        return Some(Action::Toggle(Button::Skip));
    }
    if hit(bit::AUTO, settings.mask(Keys::Auto)) {
        return Some(Action::Toggle(Button::Auto));
    }
    let menu = p.frames.last().is_some_and(|frame| frame.menu_enabled);
    if hit(bit::SUBMENU, key::MOUSE_RIGHT)
        && menu
        && let Some((script, flag)) = &settings.submenu
    {
        return Some(Action::Script(script.clone(), *flag & 1 != 0));
    }
    if functions & bit::SCRIPTS != 0 {
        for shortcut in settings.shortcuts.values() {
            if !shortcut.script.is_empty() && pressed & mask(&shortcut.keys) != 0 {
                return Some(Action::Script(shortcut.script.clone(), false));
            }
        }
    }
    None
}

/// Plays and stops the sounds the zones ask for.
pub(crate) fn sound(
    p: &mut Player,
    h: &mut dyn HostServices,
    answer: &crate::zones::Answer,
) -> Result<()> {
    let profile = p.profile.clone();
    for id in &answer.hush {
        p.sounds.stop(h, *id, 0)?;
    }
    for id in &answer.sounds {
        p.sounds.play(h, *id, &profile)?;
    }
    Ok(())
}

impl Player {
    pub fn touch(&self) -> Touch {
        Touch {
            down: self.input.down,
            pressed: self.input.pressed,
            at: self.input.at,
        }
    }
    pub fn toggle(&mut self, button: Button) -> bool {
        let modes = &mut self.modes;
        let on = match button {
            Button::Skip => &mut modes.skip,
            Button::AlreadySkip => &mut modes.read_skip,
            _ => &mut modes.auto,
        };
        *on = !*on;
        *on
    }
    /// Shows the icon of each mode while it runs, and the pictures that take
    /// a layer over meanwhile.
    pub fn sync_modes(&mut self, now: u64) {
        let states = [
            (Button::Skip, self.modes.skip),
            (Button::AlreadySkip, self.modes.read_skip),
            (Button::Auto, self.modes.auto),
            (Button::AutoRunning, self.reading),
        ];
        for (button, on) in states {
            let icon = self.settings.icons.get(&button).copied().filter(|_| on);
            match (icon, self.icons.get(&button).copied()) {
                (Some(icon), None) => {
                    let image = self.stage.layer(icon.source).and_then(|l| l.image.clone());
                    if let Some(image) = image {
                        let sprite = Sprite::new(image, icon.sequence, icon.at, 2, now);
                        if let Some(serial) = self.stage.add(icon.layer, Content::Owned(sprite)) {
                            self.icons.insert(button, (icon.layer, serial));
                        }
                    }
                }
                (None, Some((layer, serial))) => {
                    self.stage.drop_item(layer, serial);
                    self.icons.remove(&button);
                }
                _ => {}
            }
            let Some(mut swap) = self.swaps.get(&button).cloned() else {
                continue;
            };
            if on && swap.original.is_none() {
                let picture = self.found(&swap.name).and_then(|f| f.picture.clone());
                if let (Some(picture), Some(layer)) = (picture, self.stage.edit(swap.layer)) {
                    let image = crate::stage::Image::new(&swap.name, picture);
                    swap.original = layer.image.replace(image);
                    self.swaps.insert(button, swap);
                }
            } else if !on && let Some(image) = swap.original.take() {
                if let Some(layer) = self.stage.edit(swap.layer) {
                    layer.image = Some(image);
                }
                self.swaps.insert(button, swap);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Timing {
    #[default]
    None,
    /// Keeps how long the reader took.
    Elapsed,
    /// The same, wrapped every ten seconds.
    Looped,
}
impl Timing {
    pub fn finish(self, p: &mut Player, since: u64, now: u64) {
        let ms = now.saturating_sub(since) as i32;
        p.elapsed = match self {
            Self::None => return,
            Self::Elapsed => ms,
            Self::Looped => (ms % 10_000).max(1),
        };
    }
}

/// The sheet of the marks shown while a reader is waited for.
pub(crate) const ICONS: &str = "system.ykg";

#[derive(Default)]
pub(crate) struct KeyWait {
    /// The operation that waits; a menu returns to it.
    pub at: usize,
    pub timing: Timing,
    /// Also ends with this limit.
    pub limit: Option<u64>,
    /// Also ends when nothing is said any more.
    pub voice: bool,
    opened: Option<u64>,
    zones: Option<Zones>,
    icon: Option<(i32, u64)>,
    restore: Vec<(i32, bool)>,
    auto_since: Option<u64>,
    /// Automatic reading waits this much longer after the voice.
    rest: Option<u64>,
    history_closed: Option<u64>,
    in_history: bool,
    /// The layer whose full page the reader turns.
    page: Option<i32>,
}

impl KeyWait {
    pub fn page(at: usize, layer: i32) -> Self {
        Self {
            at,
            page: Some(layer),
            ..Self::default()
        }
    }
    pub fn new(at: usize) -> Self {
        Self {
            at,
            ..Self::default()
        }
    }
    pub fn answer(&mut self) {
        self.in_history = false;
    }

    fn open(&mut self, p: &mut Player, now: u64) {
        let mut zones = Zones::default();
        if p.stage.layer(p.text_window).is_some_and(|l| l.visible) && p.in_story() {
            add_buttons(p, &mut zones, p.settings.key_functions, now);
        }
        self.zones = Some(zones);
        if p.settings.icon_on
            && let Some(image) = p.picture(ICONS)
            && let Some(layer) = p.stage.layer(p.text_window)
        {
            let [left, top, right, bottom] = layer.pen.rect;
            let [x, y] = layer.icon_offset;
            let at = match layer.icon_place {
                0 => [right - 30, bottom - 30],
                1 => [x, y],
                2 => [left + x, top + y],
                3 => [right + x, bottom + y],
                _ => [layer.pen.at[0] + x, layer.pen.at[1] + y],
            };
            let sprite = Sprite::new(image, p.settings.icon_sequence, at, 2, now);
            let layer = p.text_window;
            self.icon = p
                .stage
                .add(layer, Content::Owned(sprite))
                .map(|serial| (layer, serial));
        }
    }
    /// Takes what the wait shows off the stage; `poll` puts it back.
    fn suspend(&mut self, p: &mut Player) {
        if let Some(mut zones) = self.zones.take() {
            zones.clear(&mut p.stage);
        }
        if let Some((layer, serial)) = self.icon.take() {
            p.stage.drop_item(layer, serial);
        }
    }
    fn close(&mut self, p: &mut Player, h: &mut dyn HostServices, keep_voice: bool) -> Result<()> {
        self.suspend(p);
        for (id, visible) in self.restore.drain(..) {
            if let Some(layer) = p.stage.edit(id) {
                layer.visible = visible;
            }
        }
        if !keep_voice && !p.settings.keep_voice {
            p.sounds.stop_voices(h, 100)?;
        }
        p.key_waited = true;
        p.modes.left = false;
        p.modes.right = false;
        p.auto_wait = 0;
        let now = h.now_ms();
        self.timing.finish(p, self.opened.unwrap_or(now), now);
        Ok(())
    }
    /// The reader goes on.
    fn finish(&mut self, p: &mut Player, h: &mut dyn HostServices) -> Result<Step> {
        self.close(p, h, false)?;
        if let Some(layer) = self.page {
            p.turn_page(Some(&[layer]));
        }
        Ok(Step::Done(None))
    }
}

pub(crate) fn poll(p: &mut Player, h: &mut dyn HostServices, w: &mut KeyWait) -> Result<Step> {
    let now = h.now_ms();
    if w.opened.is_none() {
        w.opened = Some(now);
        if p.modes.left || p.modes.right {
            p.modes.left = false;
            p.modes.right = false;
        }
        if p.skipping() {
            return w.finish(p, h);
        }
        for (list, visible) in [(p.key_show.clone(), true), (p.key_hide.clone(), false)] {
            for id in list {
                if let Some(layer) = p.stage.edit(id) {
                    w.restore.push((id, layer.visible));
                    layer.visible = visible;
                }
            }
        }
    }
    if p.skipping()
        || w.limit.is_some_and(|limit| now >= limit)
        || w.voice && !p.sounds.speaking(h)?
    {
        return w.finish(p, h);
    }
    if w.zones.is_none() {
        w.open(p, now);
        // The input that ended what covered this wait belongs to it.
        p.input.pressed = 0;
    }
    let zones = w.zones.as_mut().unwrap();
    let touch = p.touch();
    let answer = zones.poll(&mut p.stage, &p.settings, touch, false, now);
    sound(p, h, &answer)?;
    let fired = answer.fired.map(|i| w.zones.as_ref().unwrap().list[i].clone());
    let pressed = p.input.pressed;
    let functions = if p.in_story() {
        p.settings.key_functions
    } else {
        p.settings.key_functions & !(bit::SUBMENU | bit::HISTORY_KEYS | bit::HISTORY_WHEEL)
    };
    let action = fired
        .and_then(|zone| button_action(p, &zone))
        .or_else(|| key_action(p, functions));
    let was_auto = p.modes.auto;
    if pressed != 0 {
        let keep = match action {
            Some(Action::Toggle(button)) => Some(button),
            _ => None,
        };
        p.cancel_modes(keep);
    }
    // The first input during automatic reading only ends it.
    let ended = was_auto && !p.modes.auto;
    match action {
        Some(Action::Toggle(button)) => {
            let on = p.toggle(button);
            w.suspend(p);
            w.auto_since = None;
            let leave = match button {
                Button::Skip => on,
                Button::AlreadySkip => on && p.reading,
                _ => false,
            };
            if leave {
                return w.finish(p, h);
            }
        }
        Some(Action::Erase) if ended => {}
        Some(Action::Erase) => {
            if let Some(erase) = entry::erase(p) {
                w.suspend(p);
                return Ok(Step::Nest(erase));
            }
        }
        Some(Action::History) => {
            if !p.settings.history_keep_voice {
                p.sounds.stop_voices(h, 100)?;
            }
            w.suspend(p);
            w.history_closed = Some(now);
            w.in_history = true;
            return Ok(Step::Nest(Wait::History(history::open(p, true))));
        }
        Some(Action::Script(..)) if ended => {}
        Some(Action::Script(script, keep_voice)) => {
            w.close(p, h, keep_voice)?;
            return start(p, &script, w.at);
        }
        None => {
            let decide = p.settings.mask(Keys::Decide);
            let recent = w.history_closed.is_some_and(|at| now < at + 500);
            let next = pressed & (key::MOUSE_LEFT | decide) != 0
                || pressed & key::WHEEL_DOWN != 0 && !recent;
            if next && !ended {
                return w.finish(p, h);
            }
        }
    }
    if ended {
        w.suspend(p);
    }
    if p.modes.auto {
        let since = *w.auto_since.get_or_insert(now);
        let wait = (p.settings.auto_speed + p.auto_wait).max(0) as u64;
        if p.sounds.speaking(h)? {
            w.rest = Some(now + 100);
        } else if now >= since + wait && w.rest.is_none_or(|rest| now >= rest) {
            return w.finish(p, h);
        }
    }
    Ok(Step::Pending)
}

/// Starts a menu script from a wait at operation `at`.
pub(crate) fn start(p: &mut Player, script: &str, at: usize) -> Result<Step> {
    Ok(match p.shortcut(script, at)? {
        Flow::Wait(wait) | Flow::Again(wait) => Step::Become(wait),
        Flow::Done(_) => Step::Resumed,
    })
}
