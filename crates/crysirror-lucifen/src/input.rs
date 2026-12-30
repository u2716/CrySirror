// SPDX-License-Identifier: MPL-2.0
//! Keys, mouse buttons and the numbered actions bound to them.
use crate::settings::Settings;
use crysirror_core::service::{buttons as b, extended_keys as x};

type Bits = u128;

const fn far(bit: u64) -> Bits {
    (bit as Bits) << 64
}

/// The host's keys of a DirectInput scan code.
fn scan(code: u8) -> Bits {
    let near = match code {
        1 => b::ESCAPE,
        2 => b::KEY_1,
        3 => b::KEY_2,
        4 => b::KEY_3,
        5 => b::KEY_4,
        6 => b::KEY_5,
        7 => b::KEY_6,
        8 => b::KEY_7,
        9 => b::KEY_8,
        10 => b::KEY_9,
        11 => b::KEY_0,
        14 => b::BACKSPACE,
        15 => b::TAB,
        16 => b::KEY_Q,
        17 => b::KEY_W,
        18 => b::KEY_E,
        19 => b::KEY_R,
        20 => b::KEY_T,
        21 => return far(x::KEY_Y),
        22 => return far(x::KEY_U),
        23 => b::KEY_I,
        24 => return far(x::KEY_O),
        25 => return far(x::KEY_P),
        28 | 156 => b::ENTER,
        29 | 157 => b::CTRL,
        30 => b::KEY_A,
        31 => b::KEY_S,
        32 => b::KEY_D,
        33 => b::KEY_F,
        34 => return far(x::KEY_G),
        35 => b::KEY_H,
        36 => b::KEY_J,
        37 => return far(x::KEY_K),
        38 => b::KEY_L,
        42 | 54 => b::SHIFT,
        44 => b::KEY_Z,
        45 => return far(x::KEY_X),
        46 => b::KEY_C,
        47 => b::KEY_V,
        48 => b::KEY_B,
        49 => b::KEY_N,
        50 => b::KEY_M,
        56 | 184 => b::ALT,
        57 => b::SPACE,
        59..=68 => b::F1 << (code - 59),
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
    };
    Bits::from(near)
}

fn mouse(button: u8) -> Bits {
    Bits::from(match button {
        0 => b::MOUSE_LEFT,
        1 => b::MOUSE_RIGHT,
        2 => b::MOUSE_MIDDLE,
        _ => 0,
    })
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Device {
    Keyboard,
    Mouse,
    Joystick,
}

impl Device {
    pub fn new(number: i32) -> Option<Self> {
        match number {
            0 => Some(Self::Keyboard),
            1 => Some(Self::Mouse),
            2 => Some(Self::Joystick),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Input {
    down: Bits,
    pressed: Bits,
    released: Bits,
    /// Went down since the last tick, also while a call waits.
    struck: Bits,
    /// Is down in this tick.
    live: Bits,
    /// Where the mouse is in this tick.
    pub live_at: [i32; 2],
    pub at: [i32; 2],
    /// Notches the wheel turned in this frame, away from the user first.
    pub wheel: i32,
    pub moved: bool,
    actions: Vec<Vec<(Device, u8)>>,
}

impl Input {
    /// Reads the bindings of the settings; the rest are fixed.
    pub fn bind(&mut self, settings: &Settings) {
        use Device::{Joystick, Keyboard, Mouse};
        let mut actions = vec![vec![]; 20];
        for (action, key, button) in [(0, 200, 0), (1, 208, 1), (2, 203, 2), (3, 205, 3)] {
            actions[action] = vec![(Keyboard, key), (Joystick, button)];
        }
        actions[4] = vec![(Keyboard, 28), (Keyboard, 156)];
        actions[5] = vec![(Keyboard, 1)];
        actions[18] = vec![(Keyboard, 201)];
        actions[19] = vec![(Keyboard, 209)];
        for index in 0..14 {
            let key = settings.get(4, index + 2) as u8;
            let button = settings.get(5, index + 6) as u8;
            let action: &mut Vec<_> = &mut actions[index as usize + 4];
            if key != 0 {
                action.push((Keyboard, key));
            }
            if button != 0 {
                action.push((Joystick, button));
            }
        }
        let target = |choice: i32| match choice {
            1 => Some(12),
            2 => Some(11),
            3 => Some(6),
            4 => Some(15),
            5 => Some(7),
            6 => Some(8),
            _ => None,
        };
        if let Some(action) = target(settings.get(5, 1)) {
            actions[action].push((Mouse, 1));
        }
        actions[if settings.get(5, 2) != 0 { 18 } else { 14 }].push((Mouse, 3));
        if let Some(action) = target(settings.get(5, 4)) {
            actions[action].push((Mouse, 2));
        }
        if settings.get(5, 5) != 0 {
            actions[19].push((Mouse, 4));
        }
        self.actions = actions;
    }

    pub fn update(&mut self, down: u64, pressed: u64, further: u64, at: [i32; 2]) {
        let now = Bits::from(down) | far(further);
        self.pressed = Bits::from(pressed) | (now & !self.down);
        self.released = self.down & !now;
        self.struck = self.pressed;
        self.live = now;
        self.live_at = at;
        self.down = now | Bits::from(pressed);
        self.moved = at != self.at;
        self.at = at;
        let turned = |bit: u64| i32::from(pressed & bit != 0);
        self.wheel = turned(b::WHEEL_UP) - turned(b::WHEEL_DOWN);
    }

    /// Adds what was pressed while a frame was held up.
    pub fn join(&mut self, down: u64, pressed: u64, further: u64, at: [i32; 2]) {
        self.live_at = at;
        self.struck = Bits::from(pressed) | far(further);
        self.live = Bits::from(down) | far(further);
        self.pressed |= self.struck;
        self.down |= Bits::from(down | pressed) | far(further);
    }

    fn state(&self, set: Bits, device: Device, code: u8) -> bool {
        match device {
            Device::Keyboard => set & scan(code) != 0,
            Device::Mouse if code >= 3 => {
                // The wheel turns up as button 3 and down as button 4.
                self.wheel == if code == 3 { 1 } else { -1 }
            }
            Device::Mouse => set & mouse(code) != 0,
            // Pads reach the scripts as the keys the host maps them to.
            Device::Joystick => false,
        }
    }

    pub fn key_down(&self, code: i32) -> bool {
        self.state(self.down, Device::Keyboard, code as u8)
    }
    pub fn key_pressed(&self, code: i32) -> bool {
        self.state(self.pressed, Device::Keyboard, code as u8)
    }
    pub fn key_struck(&self, code: u8) -> bool {
        self.state(self.struck, Device::Keyboard, code)
    }
    /// Whether the left button went down and whether it is down, in this tick.
    pub fn left_button(&self) -> [bool; 2] {
        [self.struck, self.live].map(|set| self.state(set, Device::Mouse, 0))
    }
    pub fn key_released(&self, code: i32) -> bool {
        self.state(self.released, Device::Keyboard, code as u8)
    }
    pub fn button_down(&self, button: u8) -> bool {
        self.state(self.down, Device::Mouse, button)
    }
    pub fn button_pressed(&self, button: u8) -> bool {
        self.state(self.pressed, Device::Mouse, button)
    }

    pub fn action(&self, action: i32, held: bool) -> bool {
        let set = if held { self.down } else { self.pressed };
        usize::try_from(action)
            .ok()
            .and_then(|index| self.actions.get(index))
            .is_some_and(|list| list.iter().any(|(device, code)| self.state(set, *device, *code)))
    }

    /// The first action of a range that is on; a zero count means all.
    pub fn first_action(&self, from: i32, count: i32, held: bool) -> i32 {
        let end = self.actions.len() as i32;
        let end = if count == 0 { end } else { end.min(from + count) };
        (from..end)
            .find(|action| self.action(*action, held))
            .unwrap_or(-1)
    }

    /// Native answers of functions 0x224 to 0x226.
    pub fn add(&mut self, action: i32, device: i32, code: i32) -> i32 {
        match (usize::try_from(action), Device::new(device)) {
            (Ok(action), _) if action >= self.actions.len() => 1,
            (Err(_), _) => 1,
            (_, None) => 2,
            (Ok(action), Some(device)) => {
                self.actions[action].push((device, code as u8));
                0
            }
        }
    }
    pub fn remove(&mut self, action: i32, device: i32, code: i32) -> i32 {
        let Some(list) = usize::try_from(action).ok().and_then(|a| self.actions.get_mut(a)) else {
            return 1;
        };
        if device < 0 {
            list.clear();
            return 0;
        }
        let Some(device) = Device::new(device) else {
            return 2;
        };
        match list.iter().position(|entry| *entry == (device, code as u8)) {
            Some(index) => {
                list.remove(index);
                0
            }
            None => 3,
        }
    }
    pub fn change(&mut self, action: i32, device: i32, code: i32, old: i32) -> i32 {
        let Some(list) = usize::try_from(action).ok().and_then(|a| self.actions.get_mut(a)) else {
            return 1;
        };
        let Some(device) = Device::new(device) else {
            return 2;
        };
        match list
            .iter_mut()
            .find(|entry| entry.0 == device && (old < 0 || i32::from(entry.1) == old & 255))
        {
            Some(entry) => {
                entry.1 = code as u8;
                0
            }
            None => 3,
        }
    }
}
