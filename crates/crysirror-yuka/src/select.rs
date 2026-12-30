// SPDX-License-Identifier: MPL-2.0
//! `Select` and `MouseSelect`: the block's cases become zones, and the chosen
//! case's own block runs next.
use crate::{
    keys as key,
    history,
    keywait::{Action, Timing, add_buttons, button_action, key_action, sound, start},
    save,
    script::{Slot, Token, Value},
    settings::{Button, mask},
    stage::Content,
    vm::{Interrupt, Player, Step},
    wait::Wait,
    zones::{EVERYWHERE, Kind, Zone, Zones},
};
use anyhow::{Context, Result};
use crysirror_core::service::HostServices;

/// The operations a block may hold; each one but the settings takes a number.
pub(crate) const CASES: [&str; 25] = [
    "Case",
    "Case2",
    "MouseCase",
    "MouseCase2",
    "MouseCase2Already",
    "MouseKeyCase",
    "KeyCase",
    "KeyTableCase",
    "IndicateUsualCase",
    "IndicateCase",
    "IndicateUsualTimeCase",
    "TimeInterrupt",
    "IntervalInterrupt",
    "AlreadyIndicatePreceding",
    "IndicateString",
    "IndicateStringC",
    "KeyOverPrev",
    "KeyOverNext",
    "TabGrurpCheng",
    "TogetherIndicateCase",
    "WindowMessageCase",
    "SelectingKey",
    "SelectDisable",
    "CursorMoveTypeIndex",
    "CursorMoveTypeAuto",
];

struct Alarm {
    repeats: bool,
    ms: u64,
    due: u64,
    /// The block to run.
    pc: usize,
    end: usize,
}

pub(crate) struct SelectWait {
    at: usize,
    mouse: bool,
    /// Milliseconds until the selection ends by itself.
    timeout: Option<i32>,
    /// Entry the cursor starts on, from 1.
    initial: usize,
    timing: Timing,
    left_only: bool,
    dest: Option<Slot>,
    /// This point has been written to the selection slot.
    kept: bool,
    opened: Option<u64>,
    zones: Zones,
    /// Zones from here on belong to the player.
    system: usize,
    alarms: Vec<Alarm>,
    end: usize,
    count: i32,
    id: Option<i32>,
    was_stopped: bool,
    refresh: bool,
}

impl SelectWait {
    /// The entries a pointer can pick: where each leads and its middle.
    #[cfg(test)]
    pub fn entries(&self) -> impl Iterator<Item = (usize, [i32; 2])> {
        self.zones.list.iter().filter_map(|zone| {
            let [l, t, r, b] = zone.rect.filter(|_| zone.system.is_none())?;
            let open = zone.kind == Kind::Normal && !zone.disabled && !zone.dead && !zone.inert;
            (open && !zone.unreachable).then_some((zone.target, [(l + r) / 2, (t + b) / 2]))
        })
    }
    pub fn new(
        at: usize,
        mouse: bool,
        args: &[Value],
        timing: Timing,
        left_only: bool,
    ) -> Box<Self> {
        let number = |i: usize| args.get(i).map(Value::integer);
        Box::new(Self {
            at,
            mouse,
            timeout: number(0).filter(|ms| *ms > 0),
            initial: number(1).unwrap_or(0).max(0) as usize,
            timing,
            left_only,
            dest: None,
            kept: false,
            opened: None,
            zones: Zones::default(),
            system: 0,
            alarms: vec![],
            end: 0,
            count: 0,
            id: None,
            was_stopped: false,
            refresh: false,
        })
    }
    pub fn choices(&self) -> usize {
        self.zones.list[..self.system.min(self.zones.list.len())]
            .iter()
            .filter(|zone| zone.kind == Kind::Normal && !zone.disabled && !zone.dead)
            .count()
    }
    pub fn answer(&mut self) {
        self.refresh = true;
    }

    fn functions(&self, p: &Player) -> i32 {
        if self.mouse {
            p.settings.mouse_functions
        } else {
            p.settings.select_functions
        }
    }
    fn buttons(&mut self, p: &mut Player, now: u64) {
        let visible = p.stage.layer(p.text_window).is_some_and(|l| l.visible);
        if visible && p.in_story() {
            let functions = self.functions(p);
            add_buttons(p, &mut self.zones, functions, now);
        }
    }

    fn open(&mut self, p: &mut Player, now: u64) -> Result<()> {
        p.modes.no_draw = false;
        self.dest = p.frame()?.dest.clone();
        p.frame()?.dest = None;
        self.id = p.frame()?.select_id.or(p.settings.select_id);
        self.was_stopped = p.drawing_stopped;
        if !self.mouse {
            let line = {
                let layer = p.stage.layer(p.text_window);
                p.settings.font(layer.map_or(0, |layer| layer.font)).height
            };
            if let Some(layer) = p.stage.edit(p.text_window)
                && layer.pen.at[0] != layer.pen.rect[0]
            {
                layer.pen.at = [layer.pen.rect[0], layer.pen.at[1] + line];
                layer.pen.last = layer.pen.at;
            }
        }
        let start = p.frame()?.pc;
        self.end = p.frame()?.block(start).unwrap_or(start);
        self.build(p, start + 1, now)?;
        self.system = self.zones.list.len();
        self.buttons(p, now);
        if self.initial > 0 {
            self.zones.current = self.zones.list[..self.system]
                .iter()
                .position(|zone| zone.number == self.initial as i32 - 1);
        }
        self.opened = Some(now);
        Ok(())
    }

    fn build(&mut self, p: &mut Player, from: usize, now: u64) -> Result<()> {
        let mut pc = from;
        let mut unreachable = false;
        let mut first = false;
        let mut last_case = [0; 2];
        while pc < self.end {
            let frame = p.frames.last().context("selection without a script")?;
            let script = frame.script.clone();
            let op = match script.token(pc)? {
                Token::Function(name) => name.as_str(),
                Token::Control(name, _) => {
                    if name == "{"
                        && let Some(end) = frame.block(pc)
                    {
                        pc = end;
                    }
                    p.frame()?.dest = None;
                    pc += 1;
                    continue;
                }
                Token::Variable(_) | Token::Constant(_) => {
                    let slot = frame.slot(pc)?;
                    p.frame()?.dest = slot;
                    pc += 1;
                    continue;
                }
            };
            let count = script.code[pc + 1] as usize;
            let body = pc + 2 + count;
            if op == "=" {
                let value = p.expression(pc)?;
                p.finish(value)?;
                pc = body;
                continue;
            }
            let args = (0..count)
                .map(|i| frame.value(pc + 2 + i, &p.shared))
                .collect::<Result<Vec<_>>>()?;
            pc = body;
            if !CASES.contains(&op) {
                continue;
            }
            self.case(
                p,
                op,
                &args,
                body,
                now,
                (&mut unreachable, &mut first, &mut last_case),
            )?;
        }
        Ok(())
    }

    /// Whether entry `number` was chosen before: by its place in the script or
    /// by the selection's own number, whichever the game's settings use.
    fn was_read(&self, p: &Player, target: usize, number: i32) -> bool {
        if p.profile.select_id_auto {
            return p
                .frames
                .last()
                .is_some_and(|frame| p.marked(&frame.name, target));
        }
        self.id
            .is_some_and(|id| p.marked(&format!(".SELECT:{id}"), number.max(0) as usize))
    }

    fn case(
        &mut self,
        p: &mut Player,
        op: &str,
        args: &[Value],
        target: usize,
        now: u64,
        (unreachable, first, last_case): (&mut bool, &mut bool, &mut [i32; 2]),
    ) -> Result<()> {
        let n = |i: usize| args.get(i).map_or(-1, Value::integer);
        let some = |i: usize| args.get(i).map(Value::integer).filter(|v| *v >= 0);
        let rect = |i: usize| [n(i), n(i + 1), n(i + 2), n(i + 3)];
        let count = args.len();
        let mut zone = Zone {
            number: self.count,
            target,
            ..Zone::default()
        };
        let read = self.was_read(p, target, self.count);
        match op {
            "Case" | "Case2" => {
                let shift = usize::from(op == "Case2");
                if shift == 1 && n(0) == 0 {
                    return Ok(());
                }
                self.line(p, &args[shift.min(count)..], &mut zone, read, last_case)?;
            }
            "MouseCase" => {
                if count < 4 {
                    return Ok(());
                }
                zone.rect = Some(rect(0));
                zone.unreachable = *unreachable || self.left_only;
                if count >= 10 {
                    for (i, sequence) in [n(8), n(9)].into_iter().enumerate() {
                        zone.sprites[i] =
                            self.sprite(p, [n(4), n(5)], sequence, [n(6), n(7)], now);
                    }
                    zone.sounds = [some(10), some(11), None];
                    let flags = some(12).unwrap_or(0);
                    set_flags(&mut zone, flags);
                    zone.hover_fires = flags & 0x40 != 0;
                }
            }
            "MouseCase2" | "MouseCase2Already" => {
                if count < 5 {
                    return Ok(());
                }
                zone.rect = Some(rect(1));
                zone.disabled = n(0) == 0;
                zone.unreachable = *unreachable || self.left_only;
                let already = op == "MouseCase2Already";
                if count >= 12 {
                    let base = if already && read { 12 } else { 9 };
                    for i in 0..3 {
                        zone.sprites[i] =
                            self.sprite(p, [n(5), n(6)], n(base + i), [n(7), n(8)], now);
                    }
                    let sounds = if already { 15 } else { 12 };
                    zone.sounds = [some(sounds), some(sounds + 1), None];
                    if !already {
                        set_flags(&mut zone, some(14).unwrap_or(0));
                    }
                }
            }
            "MouseKeyCase" => {
                zone.keys = match n(0) {
                    1 => key::MOUSE_LEFT,
                    2 => key::MOUSE_RIGHT,
                    3 => key::MOUSE_MIDDLE,
                    4 => key::WHEEL_UP,
                    5 => key::WHEEL_DOWN,
                    _ => 0,
                };
                zone.unreachable = true;
                if count >= 5 {
                    zone.rect = Some(rect(1));
                }
                if count >= 11 {
                    for (i, sequence) in [n(9), n(10)].into_iter().enumerate() {
                        zone.sprites[i] =
                            self.sprite(p, [n(5), n(6)], sequence, [n(7), n(8)], now);
                    }
                    zone.sounds = [some(11), some(12), None];
                    zone.repeats = some(13).unwrap_or(0) & 0x20 != 0;
                } else {
                    // Without a picture, pointing there shows nothing.
                    zone.dead = true;
                }
            }
            "KeyCase" | "KeyTableCase" => {
                let codes: Vec<i32> = args.iter().map(Value::integer).collect();
                zone.keys = mask(&codes);
            }
            "WindowMessageCase" => zone.kind = Kind::Message(n(0)),
            "SelectingKey" => {
                let codes: Vec<i32> = args.iter().skip(1).map(Value::integer).collect();
                zone.kind = Kind::Selecting(n(0));
                zone.keys = mask(&codes);
            }
            "IndicateCase" => {
                zone.kind = Kind::Indicate;
                zone.rect = Some(rect(0));
                for (i, sequence) in [n(8), n(9)].into_iter().enumerate() {
                    zone.sprites[i] = self.sprite(p, [n(4), n(5)], sequence, [n(6), n(7)], now);
                }
                zone.sounds[0] = some(10);
            }
            "TogetherIndicateCase" => {
                zone.kind = Kind::Together;
                for (i, sequence) in [n(4), n(5)].into_iter().enumerate() {
                    zone.sprites[i] = self.sprite(p, [n(0), n(1)], sequence, [n(2), n(3)], now);
                }
            }
            "IndicateUsualCase" => {
                zone.kind = Kind::Indicate;
                zone.rect = Some(EVERYWHERE);
                let sprite = self.sprite(p, [n(0), n(1)], n(4), [n(2), n(3)], now);
                zone.sprites = [None, sprite, None];
                zone.sounds[0] = some(5);
            }
            "IndicateUsualTimeCase" => {
                zone.kind = Kind::Indicate;
                zone.rect = Some(EVERYWHERE);
                let item = self.sprite(p, [n(1), n(2)], n(5), [n(3), n(4)], now);
                if let Some((layer, serial)) = item {
                    p.stage.show_item(layer, serial, true, now);
                    if let Some(sprite) = p.stage.owned(layer, serial) {
                        sprite.blank_ms = n(0).max(0) as u32;
                        sprite.since = now;
                    }
                }
                // Shown already: showing it again would restart the delay.
            }
            "AlreadyIndicatePreceding" => {
                zone.kind = Kind::Indicate;
                zone.rect = Some(EVERYWHERE);
                // The mark belongs to the case before this operation.
                let before = self.zones.list.last().map_or(0, |zone| zone.target);
                let read = self.was_read(p, before, self.count - 1);
                let (at, base) = if count >= 6 {
                    ([n(2), n(3)], 4)
                } else {
                    (*last_case, 2)
                };
                let sequence = n(base + usize::from(read));
                zone.sprites[1] = self.sprite(p, [n(0), n(1)], sequence, at, now);
            }
            "IndicateString" | "IndicateStringC" => {
                zone.kind = Kind::Indicate;
                zone.rect = Some(EVERYWHERE);
                let text = args.first().map_or("".into(), |text| text.string());
                let layer = p.settings.select_place.layer;
                let font = p.stage.layer(p.text_window).map_or(0, |layer| layer.font);
                let mut at = [n(1), n(2)];
                if op == "IndicateStringC" {
                    at[0] -= crate::text::label_width(&p.settings.font(font), &text) / 2;
                }
                let content = self.label(p, &text, p.settings.select_colours.normal, at, now);
                zone.sprites[1] = self.zones.item(&mut p.stage, layer, content);
            }
            "TimeInterrupt" | "IntervalInterrupt" => {
                let ms = n(0).max(0) as u64;
                let end = p.frame()?.block(target).unwrap_or(target);
                self.alarms.push(Alarm {
                    repeats: op == "IntervalInterrupt",
                    ms,
                    due: now + ms,
                    pc: target + 1,
                    end,
                });
                self.count += 1;
                return Ok(());
            }
            "KeyOverPrev" => zone.first = true,
            "KeyOverNext" => zone.last = true,
            "TabGrurpCheng" => {
                self.zones.tabs = true;
                *first = true;
                return Ok(());
            }
            "CursorMoveTypeIndex" => zone.kind = Kind::ByIndex,
            "CursorMoveTypeAuto" => zone.kind = Kind::ByPlace,
            "SelectDisable" => {
                *unreachable = n(0) != 0;
                return Ok(());
            }
            _ => return Ok(()),
        }
        zone.tab = std::mem::take(first);
        self.zones.list.push(zone);
        self.count += 1;
        Ok(())
    }

    fn sprite(
        &mut self,
        p: &mut Player,
        layers: [i32; 2],
        sequence: i32,
        at: [i32; 2],
        now: u64,
    ) -> Option<(i32, u64)> {
        self.zones
            .sprite(&mut p.stage, layers, sequence, at, now)
    }

    fn label(&self, p: &mut Player, text: &str, colour: i32, at: [i32; 2], now: u64) -> Content {
        let window = p.stage.layer(p.text_window);
        let font = window.map_or(0, |layer| layer.font);
        let own = window.map_or(0xffffff, |layer| layer.colour);
        let colour = if colour == -1 { own } else { colour };
        let effect = p.settings.select_colours.effect;
        p.setter(now, |setter, _| setter.label(text, font, colour, effect, at))
    }

    /// One text entry: `text[, x, y[, l, t, r, b[, sound[, sound]]]]`.
    fn line(
        &mut self,
        p: &mut Player,
        args: &[Value],
        zone: &mut Zone,
        read: bool,
        last_case: &mut [i32; 2],
    ) -> Result<()> {
        let n = |i: usize| args.get(i).map_or(-1, Value::integer);
        let text = args.first().map_or("".into(), |text| text.string());
        let place = p.settings.select_place;
        let id = place.layer;
        let font = p.stage.layer(p.text_window).map_or(0, |layer| layer.font);
        let canvas = p.stage.canvas[0] as i32;
        let Some(layer) = p.stage.layer(id) else {
            log::warn!("Yuka: no layer {id} for a selection");
            return Ok(());
        };
        let [x, y] = layer.origin();
        let number = self.count;
        let mut at = [0, 1].map(|i| place.offset[i] + layer.pen.at[i] + number * place.step[i]);
        let step = place.step[1];
        let width = match layer.size()[0] {
            0 => canvas,
            width => width,
        };
        if p.profile.select_centre {
            let [left, _, right, _] = layer.pen.rect;
            let room = if right > left { right - left } else { width };
            at[0] = left + (room - crate::text::label_width(&p.settings.font(font), &text)) / 2;
        }
        if args.len() >= 3 && n(1) >= 0 && n(2) >= 0 {
            at = [n(1), n(2)];
        }
        zone.rect = Some(if args.len() >= 7 {
            [n(3), n(4), n(5), n(6)]
        } else if layer.pen.rect == [0; 4] {
            [
                x,
                y + at[1] - step / 2,
                x + width,
                y + at[1] + step + step / 2,
            ]
        } else {
            [x, y + at[1] - 5, x + layer.pen.rect[2], y + at[1] + step]
        });
        let sound = |i: usize| Some(n(i)).filter(|v| *v >= 0);
        zone.sounds = [sound(7), sound(8), None];
        *last_case = at;
        let colours = p.settings.select_colours;
        let choose = |normal: i32, already: i32| {
            if read && already != -1 {
                already
            } else {
                normal
            }
        };
        let normal = choose(colours.normal, colours.read_normal);
        let hover = choose(colours.hover, colours.read_hover);
        let content = self.label(p, &text, normal, at, 0);
        match p.settings.select_mode {
            0 => {
                zone.sprites[0] = self.zones.item(&mut p.stage, id, content);
                let content = self.label(p, &text, hover, at, 0);
                zone.sprites[1] = self.zones.item(&mut p.stage, id, content);
            }
            2 => {
                if let Some((layer, serial)) = self.zones.item(&mut p.stage, id, content) {
                    p.stage.show_item(layer, serial, true, 0);
                }
                let [source, sequence] = p.settings.select_marker;
                zone.sprites[1] = self
                    .zones
                    .sprite(&mut p.stage, [id, source], sequence, at, 0);
            }
            _ => {}
        }
        Ok(())
    }

    fn close(&mut self, p: &mut Player, now: u64) {
        self.zones.clear(&mut p.stage);
        p.modes.left = false;
        p.modes.right = false;
        self.timing.finish(p, self.opened.unwrap_or(now), now);
    }
    /// The variable that takes the number again.
    fn result(&mut self, p: &mut Player, value: i32) -> Result<Step> {
        p.frame()?.dest = self.dest.take();
        Ok(Step::Done(Some(Value::Num(value))))
    }
}

fn set_flags(zone: &mut Zone, flags: i32) {
    zone.dead = flags & 1 != 0;
    zone.repeats = flags & 2 != 0;
    zone.inert = flags & 4 != 0;
    zone.unreachable |= flags & 8 != 0;
    zone.hover_sound_only = flags & 0x80 != 0;
}

pub(crate) fn poll(p: &mut Player, h: &mut dyn HostServices, w: &mut SelectWait) -> Result<Step> {
    let now = h.now_ms();
    if !std::mem::replace(&mut w.kept, true) && p.in_story() {
        let checkpoint = std::sync::Arc::new(save::Checkpoint::take(p, w.at)?);
        p.autosave = Some(checkpoint.clone());
        if !w.mouse || p.settings.save_enabled {
            let slot = save::SELECTION;
            let wait = save::store(p, h, slot, String::new(), checkpoint)?;
            return Ok(Step::Nest(wait));
        }
    }
    if w.opened.is_none() {
        // What the selection shows appears at once, in its own transition.
        w.open(p, now)?;
        p.messages.clear();
        let mut answer = crate::zones::Answer::default();
        w.zones.reveal(&mut p.stage, p.input.at, now, &mut answer);
        let [kind, ms] = p.settings.select_transition;
        if w.was_stopped {
            p.drawing_stopped = false;
            if kind > 0 && !p.skipping() {
                let ms = Some(ms).filter(|ms| *ms >= 0);
                return Ok(Step::Nest(Wait::transition(p, h, kind, ms, None)?));
            }
        }
        return Ok(Step::Pending);
    }
    if std::mem::take(&mut w.refresh) {
        p.input.pressed = 0;
    }
    if w.left_only {
        p.input.pressed &= !key::MOUSE_RIGHT;
    }
    let since = w.opened.unwrap_or(now);
    if w.timeout.is_some_and(|ms| now >= since + ms as u64)
        || w.timeout.is_none() && w.zones.list.is_empty() && w.alarms.is_empty()
    {
        w.close(p, now);
        p.frame()?.pc = w.end + 1;
        return w.result(p, 0);
    }
    if let Some(i) = w.alarms.iter().position(|alarm| now >= alarm.due) {
        let alarm = &mut w.alarms[i];
        let (pc, end) = (alarm.pc, alarm.end);
        if alarm.repeats {
            alarm.due = now + alarm.ms.max(1);
        } else {
            w.alarms.remove(i);
        }
        let resume = p.frame()?.pc;
        p.interrupts.push(Interrupt {
            waits: p.waits.len() + 1,
            frames: p.frames.len(),
            end,
            resume,
        });
        p.frame()?.pc = pc;
        return Ok(Step::Pending);
    }
    let message = std::mem::take(&mut p.messages);
    let touch = p.touch();
    let mut answer = w
        .zones
        .poll(&mut p.stage, &p.settings, touch, true, now);
    if answer.fired.is_none() {
        answer.fired = w.zones.list.iter().position(
            |zone| matches!(zone.kind, Kind::Message(number) if message.contains(&number)),
        );
    }
    sound(p, h, &answer)?;
    let functions = w.functions(p);
    let action = match answer.fired {
        Some(i) if w.zones.list[i].system.is_none() => {
            let zone = w.zones.list[i].clone();
            w.close(p, now);
            let name = p.frame()?.name.clone();
            p.mark(&name, zone.target);
            if let Some(id) = w.id {
                p.mark(&format!(".SELECT:{id}"), zone.number as usize);
            }
            let frame = p.frame()?;
            frame.pc = zone.target;
            frame.select_id = None;
            return w.result(p, zone.number + 1);
        }
        Some(i) => button_action(p, &w.zones.list[i]),
        None => {
            let visible = p.stage.layer(p.text_window).is_some_and(|l| l.visible);
            if visible && p.in_story() {
                key_action(p, functions)
            } else {
                None
            }
        }
    };
    match action {
        None => {}
        Some(Action::Toggle(button)) => {
            p.toggle(button);
            w.zones.truncate(&mut p.stage, w.system);
            w.buttons(p, now);
            if button == Button::Skip && !p.modes.skip {
                p.modes.read_skip = false;
            }
        }
        Some(Action::Erase) => {
            if let Some(erase) = crate::entry::erase(p) {
                return Ok(Step::Nest(erase));
            }
        }
        Some(Action::History) => {
            if !p.settings.history_keep_voice {
                p.sounds.stop_voices(h, 100)?;
            }
            return Ok(Step::Nest(Wait::History(history::open(p, true))));
        }
        Some(Action::Script(script, keep_voice)) => {
            w.close(p, now);
            if !keep_voice && !p.settings.keep_voice {
                p.sounds.stop_voices(h, 100)?;
            }
            p.frame()?.dest = w.dest.take();
            let was_stopped = w.was_stopped;
            let step = start(p, &script, w.at)?;
            p.drawing_stopped |= was_stopped;
            return Ok(step);
        }
    }
    Ok(Step::Pending)
}
