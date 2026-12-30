// SPDX-License-Identifier: MPL-2.0
//! T-wave PC game.exe (image base 0x400000), group 10 handler
//! 0x44d960. Sequence elements are packed signed 16-bit words on disk,
//! expanded to six words in memory. Exec advances every track once.
//! Only an explicit Exec instruction changes the simulation.
use super::{CHARACTERS, STRIDE};
use crate::{
    script::Script,
    vars::{SW_CHA1POSX, Vars},
};
use anyhow::{Result, bail, ensure};

const CAP: usize = 80;
#[derive(Clone, Copy, Debug)]
struct Key {
    kind: i16,
    to: [i16; 4],
    frames: i16,
}
impl Key {
    fn new(kind: i16, mut to: [i16; 4], duration: i16) -> Result<Self> {
        let frames = match kind {
            1 | 5 | 6 | 7 => {
                ensure!(duration > 0, "nonpositive CHAmove duration");
                duration
            }
            2..=4 => 0,
            _ => bail!("unknown CHAmove command {kind}"),
        };
        match kind {
            3 | 5 => to[2] = 256,
            4 | 6 => to[2] = 0,
            _ => {}
        }
        Ok(Self { kind, to, frames })
    }
    fn table(s: &Script, mut at: usize) -> Result<Vec<Self>> {
        let mut word = || -> Result<i16> {
            let n = s.u16(at)? as i16;
            at += 2;
            Ok(n)
        };
        let mut out = vec![];
        loop {
            let kind = word()?;
            if kind == 0 {
                return Ok(out);
            }
            ensure!(out.len() < CAP, "CHAmove table limit");
            let mut to = [0; 4];
            if matches!(kind, 1 | 2 | 7) {
                to[0] = word()?;
                to[1] = word()?;
            }
            if kind == 7 {
                to[2] = word()?;
                to[3] = word()?;
            }
            let duration = if matches!(kind, 1 | 5 | 6 | 7) {
                word()?
            } else {
                0
            };
            out.push(Self::new(kind, to, duration)?);
        }
    }
}
#[derive(Default)]
struct Track {
    keys: Vec<Key>,
    cursor: usize,
    left: i32,
    current: [i32; 4],
    step: [i32; 4],
}
impl Track {
    fn advance(&mut self, vars: &mut Vars, base: usize) {
        if self.left == 0 {
            let Some(key) = self.keys.get(self.cursor) else {
                return;
            };
            self.cursor += 1;
            self.left = i32::from(key.frames).max(1);
            self.step = [0; 4];
            for (i, offset) in [0, 1, 7, 5].into_iter().enumerate() {
                let used = match i {
                    0 | 1 => matches!(key.kind, 1 | 2 | 7),
                    2 => matches!(key.kind, 3..=7),
                    _ => key.kind == 7,
                };
                if !used {
                    continue;
                }
                let from = vars[base + offset].wrapping_shl(16);
                let target = i32::from(key.to[i]) << 16;
                self.current[i] = from;
                self.step[i] = match (i, key.kind) {
                    (2, 3 | 5) => (256 << 16) / self.left,
                    (2, 4 | 6) => -(256 << 16) / self.left,
                    _ => target.wrapping_sub(from) / self.left,
                };
            }
        }
        self.left -= 1;
        let key = self.keys[self.cursor - 1];
        for (i, offset) in [0, 1, 7, 5].into_iter().enumerate() {
            if self.step[i] == 0 {
                continue;
            }
            let v = if self.left == 0 {
                i32::from(key.to[i]) << 16
            } else {
                let v = self.current[i].wrapping_add(self.step[i]);
                match i {
                    2 => v.clamp(0, 256 << 16),
                    3 => v.max(0),
                    _ => v,
                }
            };
            self.current[i] = v;
            vars[base + offset] = v / 65536;
            if i == 3 {
                vars[base + 6] = v / 65536;
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Motion([Track; CHARACTERS]);
impl Motion {
    pub fn bind(&mut self, mask: i32, script: &Script, at: usize) -> Result<()> {
        let keys = Key::table(script, at)?;
        for (i, t) in self.0.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *t = Track {
                    keys: keys.clone(),
                    ..Default::default()
                };
            }
        }
        Ok(())
    }
    pub fn direct(&mut self, [mask, kind, x, y, a, size, frames]: [i32; 7]) -> Result<()> {
        ensure!(
            mask.count_ones() == 1 && mask.trailing_zeros() < CHARACTERS as u32,
            "CHAmove direct character mask"
        );
        let t = &mut self.0[mask.trailing_zeros() as usize];
        ensure!(t.keys.len() < CAP, "CHAmove sequence limit");
        let frames = if matches!(kind, 5 | 6) { x } else { frames };
        // Position-only records take their duration in the third payload word.
        let duration = if kind == 1 { a } else { frames };
        t.keys.push(Key::new(
            kind as i16,
            [x as i16, y as i16, a as i16, size as i16],
            duration as i16,
        )?);
        Ok(())
    }
    pub fn exec(&mut self, vars: &mut Vars, external: bool) {
        let (base, stride) = if external {
            (5100, 40)
        } else {
            (SW_CHA1POSX, STRIDE)
        };
        for (id, t) in self.0.iter_mut().enumerate() {
            t.advance(vars, base + stride * id)
        }
    }
    pub fn remaining(&self, mask: i32) -> i32 {
        // 0x414260 only looks ahead through entry 39 despite 80 allocated keys.
        self.0
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, t)| {
                t.left
                    + t.keys
                        .iter()
                        .take(40)
                        .skip(t.cursor)
                        .map(|k| i32::from(k.frames))
                        .sum::<i32>()
            })
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_sequence_binds_to_two_buffers_and_advances_on_exec_only() -> Result<()> {
        let mut vars = Vars::default();
        let mut m = Motion::default();
        let words = [2i16, -11, 12, 3, 1, 10, 8, 2, 6, 2, 0];
        let s = Script {
            id: 1,
            data: words.into_iter().flat_map(i16::to_le_bytes).collect(),
        };
        m.bind(5, &s, 0)?;
        let x = SW_CHA1POSX;
        assert_eq!(m.remaining(7), 4);
        m.exec(&mut vars, false);
        assert_eq!(vars[x], -11);
        m.exec(&mut vars, false);
        assert_eq!(vars[x + 7], 256);
        m.exec(&mut vars, false);
        assert_eq!((vars[x], vars[x + 1], m.remaining(4)), (0, 10, 3));
        m.exec(&mut vars, false);
        assert_eq!(vars[x + 2 * STRIDE], 10);
        assert_eq!(vars[x + STRIDE], 0);
        m.exec(&mut vars, false);
        assert_eq!(vars[x + 7], 128);
        m.exec(&mut vars, false);
        assert_eq!((vars[x + 7], m.remaining(1)), (0, 0));
        assert!(m.bind(1, &s, s.data.len() - 1).is_err());
        Ok(())
    }
    #[test]
    fn direct_moves_update_scale_and_use_maximum_remaining_time() -> Result<()> {
        let mut m = Motion::default();
        let mut v = Vars::default();
        m.direct([1, 7, 400, 120, 200, 1000, 4])?;
        m.direct([2, 1, 30, 20, 2, 0, 0])?;
        m.direct([2, 5, 1, 0, 0, 0, 0])?;
        assert_eq!(m.remaining(3), 4);
        m.exec(&mut v, false);
        let x = SW_CHA1POSX;
        assert_eq!(
            [v[x], v[x + 1], v[x + 7], v[x + 5], v[x + 6]],
            [100, 30, 50, 250, 250]
        );
        for _ in 0..3 {
            m.exec(&mut v, false);
        }
        assert_eq!(
            (v[x + STRIDE + 7], v[x + STRIDE], m.remaining(3)),
            (256, 30, 0)
        );
        assert!(m.direct([1, 1, 10, 20, 0, 0, 0]).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod multilingual {
    use super::*;
    #[test]
    fn wave_external_words_and_mask_are_distinct_from_inline() -> Result<()> {
        let mut motion = Motion::default();
        let mut vars = Vars::default();
        motion.direct([2, 7, 240, -90, 200, 1000, 2])?;
        motion.exec(&mut vars, true);
        assert_eq!(
            (vars[5140], vars[5141], vars[5147], vars[5145], vars[5146]),
            (120, -45, 100, 500, 500)
        );
        assert_eq!((vars[SW_CHA1POSX + STRIDE], vars[5100]), (0, 0));
        motion.exec(&mut vars, true);
        assert_eq!(vars[5140], 240);
        assert_eq!(motion.remaining(2), 0);
        Ok(())
    }
}
