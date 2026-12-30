// SPDX-License-Identifier: MPL-2.0
//! 415AB0 and 415C20: scene flash and three attenuated four-phase shakes.
use crate::script::{number, part};
use anyhow::{Result, ensure};
use crysirror_scene::animation::sample_integer_line;

pub enum Effect {
    Flash { color: [u8; 3], times: [u64; 3] },
    Quake([i32; 2]),
}
impl Effect {
    pub fn parse(op: u8, b: &[u8], now: u64) -> Result<Self> {
        if op == 0x5b {
            ensure!(
                b.len() == 19 && matches!(b[6], 1 | 2),
                "unsupported flash mode"
            );
            let byte = |pos| -> Result<u8> { Ok(number(part(b, pos, 2)?, 16)?.try_into()?) };
            let duration =
                |pos| -> Result<u64> { Ok(u64::try_from(number(part(b, pos, 4)?, 16)?)? * 10) };
            return Ok(Self::Flash {
                color: [byte(0)?, byte(2)?, byte(4)?],
                times: [duration(7)?, duration(11)?, duration(15)?],
            });
        }
        ensure!(
            b.len() == 1 && (1..=17).contains(&b[0]),
            "unsupported shake mode"
        );
        let dir = if b[0] == 1 {
            (now as usize % 4) * 4
        } else {
            b[0] as usize - 2
        };
        const DIR: [i32; 16] = [
            0, 9, 21, 27, 30, 27, 21, 9, 0, -9, -21, -27, -30, -27, -21, -9,
        ];
        Ok(Self::Quake([DIR[dir], -DIR[(dir + 4) % 16]]))
    }
    pub fn sample(&self, elapsed: u64) -> Option<([i32; 2], [u8; 4])> {
        match *self {
            Self::Flash {
                color: [r, g, b],
                times: [up, hold, down],
            } => {
                if elapsed >= up + hold + down {
                    return None;
                }
                let alpha = if elapsed < up {
                    sample_integer_line(elapsed as i64, 0, 0, up as i64, 255)
                } else if elapsed < up + hold {
                    255
                } else {
                    sample_integer_line((elapsed - up - hold) as i64, 0, 255, down as i64, 0)
                };
                Some(([0, 0], [r, g, b, alpha as u8]))
            }
            Self::Quake(v) => {
                if elapsed >= 600 {
                    return None;
                }
                let phase = [1, 0, -1, 0][(elapsed as usize / 50) % 4];
                Some((v.map(|p| (p >> (elapsed / 200)) * phase), [0; 4]))
            }
        }
    }
}

/// 4162C0 / 416520 interpolate translation, zoom and opacity together.
pub struct Motion {
    pub clear: bool,
    pub id: u32,
    pub name: String,
    pub duration: u64,
    from: [i32; 5],
    to: [i32; 5],
}
impl Motion {
    pub fn parse(op: u8, b: &[u8]) -> Result<Self> {
        let scaled = matches!(op, 0x3e | 0x3f | 0x4c);
        let foreground = op >= 0x48;
        let arg = |i: usize| {
            b.get(i)
                .copied()
                .ok_or_else(|| anyhow::anyhow!("short motion header"))
        };
        let id = if foreground {
            let index = arg(if op == 0x49 { 2 } else { 1 })?;
            ensure!((1..=10).contains(&index), "motion layer");
            u32::from(index) + 1
        } else {
            1
        };
        let start = match op {
            0x3a | 0x3c => 1,
            0x3b | 0x3d | 0x48 | 0x4a | 0x4b => 2,
            0x3e | 0x49 => 3,
            0x3f | 0x4c => 4,
            _ => anyhow::bail!("invalid motion"),
        };
        let digits = if foreground && !scaled { 3 } else { 4 };
        let duration = u64::try_from(number(part(b, start, digits)?, 16)?)?;
        let read = |i: usize| number(part(b, start + digits + 3 * i, 3)?, 16);
        let bias = if foreground || scaled { 1000 } else { 0 };
        let rect = |i: usize| -> Result<[i32; 5]> {
            let x = read(i * 2)? - bias;
            let y = read(i * 2 + 1)? - bias;
            let (w, h) = if scaled {
                (read(4 + i * 2)? * 8, read(5 + i * 2)? * 6)
            } else {
                (800, 600)
            };
            ensure!(w >= 0 && h >= 0, "negative zoom");
            Ok([x + 400 - w / 2, y + 300 - h / 2, w, h, 255])
        };
        let mut from = rect(0)?;
        let mut to = rect(1)?;
        let fade = match op {
            0x4a => 2,
            0x4b => 3,
            0x3e | 0x3f => arg(1)?,
            0x4c => arg(2)?,
            _ => 1,
        };
        match fade {
            1 => (),
            2 => from[4] = 0,
            3 => to[4] = 0,
            _ => anyhow::bail!("motion opacity selector"),
        }
        let name = crate::script::key(&b[start + digits + if scaled { 24 } else { 12 }..])?;
        Ok(Self {
            clear: matches!(op, 0x3a | 0x3b | 0x3e | 0x3f),
            id,
            name,
            duration,
            from,
            to,
        })
    }
    pub fn sample(&self, ms: u64) -> [i32; 5] {
        if ms >= self.duration {
            return self.to;
        }
        std::array::from_fn(|i| {
            sample_integer_line(
                ms as i64,
                0,
                i64::from(self.from[i]),
                self.duration as i64,
                i64::from(self.to[i]),
            ) as i32
        })
    }
}
