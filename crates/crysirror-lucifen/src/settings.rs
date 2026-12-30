// SPDX-License-Identifier: MPL-2.0
//! The player's settings: the block native `APPCFG.DAT` keeps.
use anyhow::{Result, ensure};

pub(crate) const FILE: &str = "APPCFG.DAT";
const SIZE: usize = 164;

pub(crate) struct Settings {
    raw: [u8; SIZE],
    /// Values of functions 4 and 5.
    pub switches: [i32; 14],
}

/// Place and size of a setting; size 32 is the font name.
fn place(group: i32, item: i32) -> Option<(usize, usize)> {
    let item = item & 255;
    let byte = |at: usize| Some((at, 1));
    let index = item as usize;
    match (group, item) {
        (0, 0..=6) => byte(3 + index),
        (0, 8..=11) => byte(2 + index),
        (0, 12) => Some((16, 4)),
        (0, 13) => byte(20),
        (1, 0..=6) => byte(21 + index),
        (1, 7) => Some((28, 4)),
        (2, 0) => Some((32, 32)),
        (2, 1..=7) => byte(63 + index),
        (2, 8) => Some((72, 4)),
        (3, 0..=4) => byte(76 + index),
        (3, 5..=8) => Some((84 + (index - 5) * 4, 4)),
        (3, 9..=14) => byte(91 + index),
        (3, 15) => byte(81),
        (4, 0..=1) => byte(120 + index),
        (4, 2..=15) => byte(104 + index),
        (5, 0) => byte(122),
        (5, 1..=5) => byte(136 + index),
        (5, 6..=19) => byte(117 + index),
        (6, 0..=4) => byte(142 + index),
        (6, 5) => Some((148, 4)),
        (6, 6..=8) => byte(146 + index),
        (7, 0) => byte(158),
        (8, 0..=3) => byte(159 + index),
        _ => None,
    }
}

impl Default for Settings {
    fn default() -> Self {
        let mut settings = Self {
            raw: [0; SIZE],
            switches: [0, 0, 0, 0, 1, 1, 0x200, 1, 0, 0, 0, 1, 0, 1],
        };
        let mut set = |at: usize, bytes: &[u8]| settings.raw[at..at + bytes.len()].copy_from_slice(bytes);
        set(0, &[1, 0, 0, 0, 1, 1, 0, 1, 0, 1, 0, 0, 0, 1]);
        set(16, &750i32.to_le_bytes());
        set(20, &[1, 0, 30, 1, 30, 0, 50, 1]);
        set(28, &1000i32.to_le_bytes());
        set(64, &[1, 0, 2, 0, 0, 1, 140]);
        set(76, &[0, 1, 1, 1, 1, 0]);
        for (at, value) in [(84, 150i32), (88, 256), (92, 256), (96, 256)] {
            set(at, &value.to_le_bytes());
        }
        set(100, &[1, 0, 0, 0, 0, 65]);
        set(106, &[44, 45, 30, 65, 66, 67, 68, 57, 50, 46, 210, 31, 14, 20, 1]);
        set(137, &[1, 0, 0, 0, 1, 1, 1, 0, 1, 1]);
        set(148, &256i32.to_le_bytes());
        set(152, &[1, 0, 1, 0, 5, 0, 0, 0, 0, 0, 1]);
        settings
    }
}

impl Settings {
    pub fn read(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() == SIZE + 4 && bytes[..4] == (SIZE as u32).to_le_bytes(),
            "unknown {FILE}"
        );
        self.raw.copy_from_slice(&bytes[4..]);
        Ok(())
    }

    pub fn write(&self) -> Vec<u8> {
        [&(SIZE as u32).to_le_bytes()[..], &self.raw].concat()
    }

    pub fn get(&self, group: i32, item: i32) -> i32 {
        match place(group, item) {
            Some((at, 1)) => i32::from(self.raw[at]),
            Some((at, 4)) => i32::from_le_bytes(self.raw[at..at + 4].try_into().unwrap()),
            _ => 0,
        }
    }

    /// Native answer of function 8.
    pub fn set(&mut self, group: i32, item: i32, value: i32) -> i32 {
        match place(group, item) {
            Some((at, 1)) => self.raw[at] = value as u8,
            Some((at, 4)) => self.raw[at..at + 4].copy_from_slice(&value.to_le_bytes()),
            _ if group == 0 && item == 7 => return 1,
            _ if (0..=5).contains(&group) => return -1,
            _ => {}
        }
        0
    }

    pub fn font(&self) -> &[u8] {
        let name = &self.raw[32..64];
        &name[..name.iter().position(|b| *b == 0).unwrap_or(31)]
    }

    pub fn set_font(&mut self, name: &[u8]) {
        let name = &name[..name.len().min(31)];
        self.raw[32..64].fill(0);
        self.raw[32..32 + name.len()].copy_from_slice(name);
    }

    /// The whole block, as the program's own settings window sees it.
    pub fn block(&self) -> &[u8; SIZE] {
        &self.raw
    }
    pub fn set_block(&mut self, raw: [u8; SIZE]) {
        self.raw = raw;
    }

    /// A field the scripts have no number for, by its place in the block.
    pub fn byte(&mut self, at: usize) -> &mut u8 {
        &mut self.raw[at]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_their_native_places() {
        let mut settings = Settings::default();
        assert_eq!(settings.get(0, 12), 750);
        assert_eq!(settings.get(1, 5), 50);
        assert_eq!(settings.get(1, 7), 1000);
        assert_eq!(settings.get(3, 5), 150);
        assert_eq!(settings.get(3, 14), 65);
        assert_eq!(settings.get(4, 2), 44);
        assert_eq!(settings.get(4, 0), 1);
        assert_eq!(settings.get(6, 5), 256);
        assert_eq!(settings.get(8, 3), 1);
        assert_eq!(settings.set(3, 6, 99), 0);
        assert_eq!(settings.set(1, 9, 1), -1);
        settings.set_font("ＭＳ ゴシック".as_bytes());
        let mut again = Settings::default();
        again.read(&settings.write()).unwrap();
        assert_eq!(again.get(3, 6), 99);
        assert_eq!(again.font(), "ＭＳ ゴシック".as_bytes());
    }
}
