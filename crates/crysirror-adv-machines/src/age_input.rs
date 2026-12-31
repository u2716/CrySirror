// SPDX-License-Identifier: MPL-2.0
//! AGE polls held actions separately from its ADV/menu edge latch. Physical
//! samples and the shared presentation clock never rewind with a saved script.
use super::*;
use crysirror_core::{
    Error,
    service::{
        ControllerAxis as Axis, ControllerButton as Button, ControllerInputSample as Pad,
        HostServices, InputFrame, InputSourcesFrame, buttons as b, extended_keys as ext,
    },
};

#[derive(Default)]
pub(super) struct Live {
    held: u128,
    pressed: u128,
    extended_edges: u64,
    wheel: i32,
    horizontal: i32,
    horizontal_edges: u32,
    f10_armed: bool,
    wheel_wait: bool,
    raw_position: Option<[i32; 2]>,
    warped: bool,
    pads: Vec<Pad>,
    pad_edges: u32,
    now: u64,
    button_sample: Option<u64>,
    axis_sample: Option<(u64, [f32; 6])>,
    frame_sample: Option<u64>,
}

// Use the same logical key for both 0x10c and 0x10e. The host's extended
// key mask includes X (the default History/menu shortcut in many SYSTEM4s).
fn scan_mask(scan: u32) -> u128 {
    let extended = |v: u64| u128::from(v) << 64;
    u128::from(match scan {
        1 => b::ESCAPE,
        2..=10 => b::KEY_1 << (scan - 2),
        11 => b::KEY_0,
        12 | 74 => return extended(ext::MINUS),
        13 | 78 => return extended(ext::PLUS),
        14 => b::BACKSPACE,
        15 => b::TAB,
        16 => b::KEY_Q,
        17 => b::KEY_W,
        18 => b::KEY_E,
        19 => b::KEY_R,
        20 => b::KEY_T,
        21 => return extended(ext::KEY_Y),
        22 => return extended(ext::KEY_U),
        23 => b::KEY_I,
        24 => return extended(ext::KEY_O),
        25 => return extended(ext::KEY_P),
        28 | 156 => b::ENTER,
        29 | 157 => b::CTRL,
        30 => b::KEY_A,
        31 => b::KEY_S,
        32 => b::KEY_D,
        33 => b::KEY_F,
        34 => return extended(ext::KEY_G),
        35 => b::KEY_H,
        36 => b::KEY_J,
        37 => return extended(ext::KEY_K),
        38 => b::KEY_L,
        42 | 54 => b::SHIFT,
        44 => b::KEY_Z,
        45 => return extended(ext::KEY_X),
        46 => b::KEY_C,
        47 => b::KEY_V,
        48 => b::KEY_B,
        49 => b::KEY_N,
        50 => b::KEY_M,
        56 | 184 => b::ALT,
        57 => b::SPACE,
        59..=68 => b::F1 << (scan - 59),
        87 => b::F11,
        88 => b::F12,
        199 => b::HOME,
        200 => b::UP,
        201 => b::PAGE_UP,
        203 => b::LEFT,
        205 => b::RIGHT,
        207 => b::END,
        208 => b::DOWN,
        209 => b::PAGE_DOWN,
        210 => b::INSERT,
        211 => b::DELETE,
        _ => 0,
    })
}

impl Display {
    #[cfg(test)]
    pub(crate) fn pointer_position(&self) -> [i32; 2] {
        self.controller.pointer
    }

    pub(crate) fn admit_input(
        &mut self,
        host: &dyn HostServices,
        client: ClientId,
        frame: InputFrame,
        waiting: bool,
        revealing: bool,
    ) -> Result<InputFrame> {
        let sources = match host.input_sources(client) {
            Ok(obs) => Some(obs.sources),
            Err(Error::Unsupported(_)) => None,
            Err(e) => return Err(e.into()),
        };
        let active = match host.input_observation(client) {
            Ok(obs) => obs.focused != Some(false),
            Err(Error::Unsupported(_) | Error::NotFound) => true,
            Err(e) => return Err(e.into()),
        };
        self.controller.live.now = host.now_ms();
        let waiting = waiting || self.history.viewing();
        let f = self.admit(frame, sources, active, waiting, revealing);
        if self.menu_tap(f, active) && host.window_fullscreen(client)? != Some(true) {
            // Windows selects the first menu title on key-up. There is no
            // AGERC menu bar in the host yet. Do not steal script bindings.
            eprintln!("AGE F10: AGERC system menu focus unsupported");
        }
        Ok(f)
    }

    fn menu_tap(&mut self, f: InputFrame, active: bool) -> bool {
        let c = &mut self.controller;
        if !active
            || c.system_key_mask & 0x200 != 0
            || (f.buttons_down | f.buttons_pressed) & !b::F10 != 0
        {
            c.live.f10_armed = false;
            return false;
        }
        c.live.f10_armed |= f.buttons_pressed & b::F10 != 0;
        f.buttons_down & b::F10 == 0 && std::mem::take(&mut c.live.f10_armed)
    }

    #[cfg(test)]
    pub(crate) fn sample_input(&mut self, f: InputFrame) {
        self.admit(f, None, true, false, false);
    }

    fn admit(
        &mut self,
        mut f: InputFrame,
        sources: Option<InputSourcesFrame>,
        active: bool,
        waiting: bool,
        revealing: bool,
    ) -> InputFrame {
        let gesture = sources
            .as_ref()
            .filter(|_| active)
            .and_then(|s| s.touch_gesture);
        self.touch.observe_gesture(gesture);
        self.touch.observe(if active {
            sources.as_ref().map_or(&[], |s| s.touches.as_slice())
        } else {
            &[]
        });
        let previous = self.pad_actions();
        let c = &mut self.controller;
        let live = &mut c.live;
        let mut extended = 0;
        live.pads.clear();
        if let Some(src) = sources {
            extended = src.extended_keys;
            if !src.controllers.is_empty() {
                // Do not also feed the host's UI mapping of this pad into
                // the script as synthetic Enter/arrow key presses.
                f.buttons_down = src.keyboard_pointer.buttons_down;
                f.buttons_pressed = src.keyboard_pointer.buttons_pressed;
                live.pads = src.controllers;
            }
        }
        if !active {
            f.buttons_down = 0;
            f.buttons_pressed = 0;
            live.pressed = 0;
            extended = 0;
            live.pads.clear();
        }
        // WM_MOUSEHWHEEL's positive direction is right. The host reports
        // pulses, not held keys: two consecutive admissions both count.
        live.horizontal_edges = 0;
        let horizontal = c.hwheel_actions.unwrap_or([-1; 2]);
        for (button, delta, row) in [
            (ext::WHEEL_RIGHT, 120, horizontal[0]),
            (ext::WHEEL_LEFT, -120, horizontal[1]),
        ] {
            if extended & button != 0 {
                if !waiting {
                    live.horizontal = live.horizontal.wrapping_add(delta);
                } else if row >= 0 {
                    live.horizontal_edges |= 1u32.wrapping_shl(row as u32);
                }
            }
        }
        extended &= !(ext::WHEEL_LEFT | ext::WHEEL_RIGHT);
        let held = u128::from(f.buttons_down) | (u128::from(extended) << 64);
        let edges = u128::from(f.buttons_pressed) | (held & !live.held);
        live.held = held;
        live.pressed |= edges;
        live.extended_edges = (edges >> 64) as u64;
        c.keys = f.buttons_down | f.buttons_pressed;
        let position = [f.pointer_x, f.pointer_y];
        // On a host without pointer warping, retain the virtual point until
        // the next real movement. Menu::service must see that same point.
        if !live.warped || live.raw_position.is_some_and(|prev| prev != position) {
            c.pointer = position;
            live.warped = false;
        }
        live.raw_position = Some(position);
        [f.pointer_x, f.pointer_y] = c.pointer;
        live.wheel_wait = waiting;
        if !waiting {
            // WM_MOUSEWHEEL uses 120 per detent. The host publishes one
            // logical pulse per direction per admission, no analog amount.
            let up = i32::from(edges & u128::from(b::WHEEL_UP) != 0);
            let down = i32::from(edges & u128::from(b::WHEEL_DOWN) != 0);
            live.wheel = live.wheel.wrapping_add((up - down) * 120);
            if revealing && self.messages.advance_on_reveal_wheel() {
                live.wheel = 0;
            }
        }
        self.controller.live.pad_edges = self.pad_actions() & !previous;
        f
    }

    // The 0x23c sample advances only retained cycles. Deduct any part of the
    // following outer tick that was already consumed inside this one.
    pub(crate) fn sample_presentation(&mut self, now: u64, dt: u32) -> bool {
        self.live.sample_clock(now, dt);
        let elapsed = self
            .controller
            .live
            .frame_sample
            .replace(now)
            .map_or(dt, |last| {
                now.saturating_sub(last).min(u64::from(dt)) as u32
            });
        self.animate_objects_at(dt, elapsed)
    }

    pub(crate) fn resample_presentation(&mut self, now: u64) -> bool {
        let Some(last) = self.controller.live.frame_sample.replace(now) else {
            return false;
        };
        let elapsed = now.saturating_sub(last).min(u64::from(u32::MAX)) as u32;
        elapsed != 0 && self.tick_cycles(elapsed)
    }

    pub(crate) fn actions(&self, keys: u64) -> u32 {
        let live = &self.controller.live;
        let mut bits =
            self.mapped(keys, live.extended_edges) | live.pad_edges | self.touch.gesture_action();
        if live.wheel_wait {
            bits |= live.horizontal_edges;
            let [up, down] = self.controller.wheel_actions.unwrap_or([3, 1]);
            for (button, action) in [(b::WHEEL_UP, up), (b::WHEEL_DOWN, down)] {
                if keys & button != 0 && (0..32).contains(&action) {
                    bits |= 1 << action;
                }
            }
        }
        bits
    }

    pub(crate) fn held_actions(&self, keys: u64) -> u32 {
        self.mapped(keys, (self.controller.live.held >> 64) as u64)
            | self.pad_actions()
            | self.touch.gesture_action()
    }

    fn mapped(&self, keys: u64, extended: u64) -> u32 {
        let held = u128::from(keys) | (u128::from(extended) << 64);
        let count = self.count.unwrap_or(7).min(32);
        let mut mask = 0;
        let defaults = DEFAULT_KEYS
            .iter()
            .enumerate()
            .map(|(i, &k)| (0x10c00 | k, i as u32))
            .filter(|(k, _)| !self.inputs.contains_key(k));
        for (id, row) in defaults.chain(self.inputs.iter().map(|(&k, &v)| (k, v))) {
            if row < count && id >> 8 == 0x10c && held & scan_mask(id & 255) != 0 {
                mask |= 1 << row;
            }
        }
        for (id, button) in [(0, b::MOUSE_LEFT), (1, b::MOUSE_RIGHT)] {
            let row = self.inputs.get(&(0x10b00 | id)).copied().unwrap_or(4);
            if row < count && keys & button != 0 {
                mask |= 1 << row;
            }
        }
        mask
    }
}

impl Script {
    pub(super) fn input_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        match op {
            0x106 => s.put(self.key(a[0], false)?, s.age.controller.button_count())?,
            0x107 | 0x10b => {
                let slot = n(0)? as u32;
                let code = n(1)? as u32;
                if slot < 32 {
                    if op == 0x107 {
                        // Unlike the mouse, this is a slot-to-physical map.
                        s.age.controller.buttons.insert(slot, code);
                    } else {
                        ensure!(code < 32, "invalid AGE mouse button");
                        s.age.inputs.insert(0x10b00 | code, slot + 4);
                    }
                }
            }
            0x10a => {
                let point = [n(0)?, n(1)?];
                s.age.controller.pointer = point;
                s.age.controller.live.warped = true;
                return Ok(Output::WarpPointer(point));
            }
            0x10c => {
                let row = n(0)? as u32;
                let code = n(1)? as u32;
                ensure!(row < 32 && code < 256, "invalid AGE keyboard mapping");
                s.age.inputs.insert(0x10c00 | code, row);
            }
            0x10d => {
                let dest = self.key(a[0], false)?;
                s.put(dest, s.age.controller.live.wheel)?;
                s.age.controller.live.wheel = 0;
            }
            0x10f => s.age.controller.system_key_mask = n(0)? as u32,
            0x2e5 => {
                let dest = self.key(a[0], false)?;
                s.put(dest, s.age.controller.live.horizontal)?;
                s.age.controller.live.horizontal = 0;
            }
            0x10e => {
                let dest = self.key(a[0], false)?;
                let code = n(1)? as u32;
                ensure!(code < 256, "invalid AGE scan code");
                let mask = scan_mask(code);
                let live = &s.age.controller.live;
                let signed = if live.held & mask != 0 { i16::MIN } else { 0 };
                s.put(
                    dest,
                    i32::from(signed) | i32::from(live.pressed & mask != 0),
                )?;
                s.age.controller.live.pressed &= !mask;
            }
            0x2f9 => {
                let present = self.key(a[0], false)?;
                let mut slots = [0; 6];
                for (slot, &arg) in slots.iter_mut().zip(&a[1..7]) {
                    *slot = self.float_key(arg)?;
                }
                let axes = s.age.controller.axes();
                s.put(present, i32::from(axes.is_some()))?;
                if let Some(axes) = axes {
                    for (id, value) in slots.into_iter().zip(axes) {
                        ensure!(
                            s.floats.len() < 262144 || s.floats.contains_key(&id),
                            "float bank capacity"
                        );
                        s.floats.insert(id, value.to_bits());
                    }
                }
            }
            0x2fa => s.age.controller.axis_flags = n(0)? as u32,
            0x2fb => {
                let id = self.key(a[0], false)?;
                let bits = s.age.controller.read_buttons();
                s.put(id, bits as i32)?;
            }
            0x30c => s.age.controller.pad_mode = n(0)? as u32,
            _ => unreachable!(),
        }
        Ok(Output::Continue)
    }
}

// The host exposes normalized devices, not JOYCAPS or raw HID button IDs.
// In WinMM mode expose its non-hat buttons in host order, with a separate
// POV. SYS4482's XInput mode instead uses the engine's own twelve slots.
const X_BUTTONS: [Button; 10] = [
    Button::South,
    Button::East,
    Button::West,
    Button::North,
    Button::LeftShoulder,
    Button::RightShoulder,
    Button::Select,
    Button::Start,
    Button::LeftStick,
    Button::RightStick,
];

fn trigger(p: &Pad, right: bool) -> f32 {
    let (axis, button) = if right {
        (Axis::RightTrigger, Button::RightTrigger)
    } else {
        (Axis::LeftTrigger, Button::LeftTrigger)
    };
    p.axes[axis as usize].max(p.buttons[button as usize])
}

fn x_axes(p: &Pad) -> [f32; 6] {
    let stick = |axis: Axis, dead| {
        let v = p.axes[axis as usize];
        let raw = (v * if v < 0.0 { 32768.0 } else { 32767.0 }).round();
        if raw.abs() <= dead {
            0.5
        } else {
            (raw + 32768.0) / 65535.0
        }
    };
    let pressure = |right| {
        let raw = (trigger(p, right) * 255.0).round();
        if raw > 30.0 { raw / 255.0 } else { 0.0 }
    };
    [
        stick(Axis::LeftX, 7849.),
        stick(Axis::LeftY, 7849.),
        pressure(false),
        stick(Axis::RightX, 8689.),
        stick(Axis::RightY, 8689.),
        pressure(true),
    ]
}

impl Controller {
    fn button_count(&self) -> i32 {
        if self.pad_mode & 1 != 0 {
            12
        } else if self.pad_mode & 2 != 0 || self.live.pads.is_empty() {
            0
        } else {
            Button::DpadUp as i32
        }
    }

    fn pads(&self) -> &[Pad] {
        let limit = match (
            self.pad_mode & 1 != 0,
            self.pad_mode & 2 != 0,
            self.pad_mode & 16 != 0,
        ) {
            (false, true, _) => 0,
            (true, _, true) => 4,
            _ => 1,
        };
        &self.live.pads[..self.live.pads.len().min(limit)]
    }

    fn raw_buttons(&self, p: &Pad) -> u32 {
        let mut bits = 0;
        if self.pad_mode & 1 != 0 {
            for (bit, button) in X_BUTTONS.into_iter().enumerate() {
                bits |= u32::from(p.buttons[button as usize] > 0.5) << bit;
            }
            if self.axis_flags & 2 == 0 {
                bits |= u32::from((trigger(p, false) * 255.).round() > 30.) << 10;
                bits |= u32::from((trigger(p, true) * 255.).round() > 30.) << 11;
            }
        } else {
            for (bit, value) in p.buttons[..Button::DpadUp as usize].iter().enumerate() {
                bits |= u32::from(*value > 0.5) << bit;
            }
        }
        bits
    }

    fn directions(&self, p: &Pad) -> u32 {
        let dx = p.axes[Axis::DpadX as usize];
        let dy = p.axes[Axis::DpadY as usize];
        let mut dirs = 0;
        for (bit, (button, axis)) in [
            (Button::DpadUp, dy),
            (Button::DpadRight, dx),
            (Button::DpadDown, -dy),
            (Button::DpadLeft, -dx),
        ]
        .into_iter()
        .enumerate()
        {
            dirs |= u32::from(p.buttons[button as usize] > 0.5 || axis > 0.5) << bit;
        }
        if dirs == 0 && self.axis_flags & 1 == 0 {
            let (x, y, threshold) = if self.pad_mode & 1 != 0 {
                let [x, y, ..] = x_axes(p);
                (x - 0.5, y - 0.5, 0.)
            } else {
                (
                    p.axes[Axis::LeftX as usize],
                    p.axes[Axis::LeftY as usize],
                    0.5,
                )
            };
            dirs = u32::from(y > threshold)
                | (u32::from(x > threshold) << 1)
                | (u32::from(y < -threshold) << 2)
                | (u32::from(x < -threshold) << 3);
        }
        dirs
    }

    fn read_buttons(&mut self) -> u32 {
        if self.pads().is_empty() {
            return 0;
        }
        if self.pad_mode & 1 == 0 {
            if self
                .live
                .button_sample
                .is_some_and(|t| self.live.now.saturating_sub(t) <= 20)
            {
                return 0;
            }
            self.live.button_sample = Some(self.live.now);
        }
        self.pads()
            .iter()
            .fold(0, |bits, p| bits | self.raw_buttons(p))
    }

    fn axes(&mut self) -> Option<[f32; 6]> {
        let first = self.pads().first()?;
        if self.pad_mode & 1 != 0 {
            let mut sample = x_axes(first);
            for pad in self.pads().iter().skip(1) {
                for (i, v) in x_axes(pad).into_iter().enumerate() {
                    if v != if i % 3 == 2 { 0. } else { 0.5 } {
                        sample[i] = v;
                    }
                }
            }
            if self.pad_mode & 2 != 0 || sample != [0.5, 0.5, 0., 0.5, 0.5, 0.] {
                return Some(sample);
            }
        }
        if let Some((time, sample)) = self.live.axis_sample
            && self.live.now.saturating_sub(time) <= 20
        {
            return Some(sample);
        }
        // Y increases downward in the WinMM joystick coordinate system.
        let unit = |a: Axis| first.axes[a as usize] * 0.5 + 0.5;
        let sample = [
            unit(Axis::LeftX),
            1. - unit(Axis::LeftY),
            unit(Axis::RightX),
            1. - unit(Axis::RightY),
            trigger(first, false),
            trigger(first, true),
        ];
        self.live.axis_sample = Some((self.live.now, sample));
        Some(sample)
    }
}

impl Display {
    fn pad_actions(&self) -> u32 {
        let c = &self.controller;
        let mut actions = 0;
        for pad in c.pads() {
            actions |= c.directions(pad);
            let down = c.raw_buttons(pad);
            for (&slot, &button) in &c.buttons {
                if slot < 28 && button < 32 && down & (1 << button) != 0 {
                    actions |= 1 << (slot + 4);
                }
            }
            // Older serialized maps were keyed by physical button.
            for (&binding, &row) in self.inputs.range(0x10700..=0x1071f) {
                if (4..32).contains(&row)
                    && !c.buttons.contains_key(&(row - 4))
                    && down & (1 << (binding & 31)) != 0
                {
                    actions |= 1 << row;
                }
            }
        }
        actions & ((1u32 << self.count.unwrap_or(7).min(31)) - 1)
    }
}

#[path = "age_input_capture.rs"]
mod capture;
pub(crate) use capture::Screenshots;

#[cfg(test)]
#[path = "age_touch_gesture_tests.rs"]
mod gesture_tests;
#[cfg(test)]
#[path = "age_input_tests.rs"]
mod tests;

// SYS4472 0x4626d0 / 0x438c73: one interrupt on the timer's grid, not one
// launch per missed tick. A callback can disarm the suspended caller's timer.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Interrupt {
    timer: Option<Interval>,
    suspended: Option<Suspended>,
    resume: bool,
    #[serde(skip)]
    keys: u64,
}

#[derive(Serialize, Deserialize)]
struct Interval {
    slot: u32,
    period: u32,
    grid: u64,
}

#[derive(Serialize, Deserialize)]
struct Suspended {
    depth: usize,
    start: u64,
    menu: Option<crate::hotspot::Wait>,
    waiting: bool,
    choosing: bool,
    delay: u32,
    revealing: Option<(u32, u32)>,
    effect: bool,
    marker: Option<u32>,
}

impl Display {
    pub(super) fn arm_interval(&mut self, ms: u32, slot: u32) {
        self.interrupt.timer = Some(Interval {
            slot,
            period: ms.max(1),
            grid: self.extra.clock,
        });
    }

    pub(super) fn disarm_interval(&mut self) {
        self.interrupt.timer = None;
    }

    pub(crate) fn poll_interrupt(s: &mut State, keys: &mut u64) -> Result<bool> {
        if s.age.interrupt.resume {
            *keys |= std::mem::take(&mut s.age.interrupt.keys);
            if s.scene.blocked() || s.menu.blocking() || s.age.waiting_effects() {
                s.age.interrupt.resume = false;
            }
            return Ok(false);
        }
        if Self::try_interrupt(s)? {
            s.age.interrupt.keys = *keys;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn interrupt_before_instruction(s: &mut State) -> Result<bool> {
        if std::mem::take(&mut s.age.interrupt.resume) {
            return Ok(false);
        }
        Self::try_interrupt(s)
    }

    fn try_interrupt(s: &mut State) -> Result<bool> {
        let Some(timer) = &s.age.interrupt.timer else {
            return Ok(false);
        };
        if s.halted
            || s.age.interrupt.suspended.is_some()
            || s.age.batching()
            || s.age.messages.skipping()
            || s.age.window_hidden()
        {
            return Ok(false);
        }
        let now = s.age.extra.clock;
        let period = u64::from(timer.period.max(1));
        let elapsed = now.saturating_sub(timer.grid);
        if elapsed <= period {
            return Ok(false);
        }
        let slot = timer.slot;
        ensure!(s.frames.len() < 64, "script interrupt stack overflow");
        ensure!(slot < 40, "invalid AGE interrupt slot {slot}");
        let mut frame = s
            .age
            .slots
            .remove(&slot)
            .with_context(|| format!("missing AGE interrupt script Depth={slot}"))?;
        s.age.interrupt.timer.as_mut().unwrap().grid = now - elapsed % period;
        s.age.interrupt.suspended = Some(Suspended {
            depth: s.frames.len(),
            start: now,
            menu: s.menu.wait.take(),
            waiting: std::mem::take(&mut s.scene.waiting),
            choosing: std::mem::take(&mut s.scene.choosing),
            delay: std::mem::take(&mut s.scene.delay),
            revealing: s.scene.revealing.take(),
            effect: s.age.replace_effect_wait(false),
            marker: s.age.marker.take(),
        });
        let caller = Frame::take(s);
        s.frames.push(caller);
        frame.pc = 0;
        frame.returns.clear();
        frame.callbacks.hotspot_depth = None;
        frame.restore(s);
        Ok(true)
    }

    pub(super) fn finish_interrupt(s: &mut State) {
        if !s
            .age
            .interrupt
            .suspended
            .as_ref()
            .is_some_and(|v| v.depth == s.frames.len())
        {
            return;
        }
        let caller = s.age.interrupt.suspended.take().unwrap();
        let elapsed = s
            .age
            .extra
            .clock
            .saturating_sub(caller.start)
            .min(u64::from(u32::MAX)) as u32;
        s.menu.wait = caller.menu;
        s.scene.waiting = caller.waiting;
        s.scene.choosing = caller.choosing;
        s.scene.delay = caller.delay.saturating_sub(elapsed);
        s.scene.revealing = caller.revealing;
        s.age.replace_effect_wait(caller.effect);
        s.age.marker = caller.marker;
        s.age.interrupt.resume = true;
        s.scene.dirty = true;
    }
}
