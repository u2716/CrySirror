// SPDX-License-Identifier: MPL-2.0
//! What goes on over a screen by itself: a disturbed picture, stars that fly
//! by, rain and snow. All versions of the platform have the same ones.
use crysirror_runtime::classic::sheet::{Art, Sheet};

/// Pieces of what flies or falls, and lines of a disturbed picture.
const PIECES: usize = 96;
const LINES: i32 = 18;
/// How wide such a line is.
const LINE: i32 = 176;
/// Where what falls reaches the ground, in sixteenths of a point.
const GROUND: i32 = 480 * 16;
const PUDDLES: i32 = 0x1D00;

struct Dice(u32);
impl Dice {
    fn below(&mut self, n: i32) -> i32 {
        self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
        ((u64::from(self.0 >> 8) * n.max(0) as u64) >> 24) as i32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Noise,
    Stars,
    Rain,
    Band,
    /// It comes nearer, or goes away.
    Snow { comes: bool },
}
#[derive(Clone, Copy, Debug, Default)]
struct Piece {
    at: [i32; 3],
    /// How long it lies on the ground.
    lies: i32,
}

pub(crate) struct Overlay {
    kind: Kind,
    dice: Dice,
    pieces: Vec<Piece>,
    last: Option<u64>,
}

/// It lets half of the screen through.
fn spot(rect: [i32; 4]) -> Art {
    Art::solid(rect, [255; 3], 128)
}

impl Overlay {
    /// The one with a number, as scripts call them.
    pub fn new(id: i32, seed: u32) -> Self {
        let kind = match id {
            2 => Kind::Noise,
            3 => Kind::Stars,
            4 => Kind::Rain,
            5 => Kind::Band,
            n => Kind::Snow { comes: n as u8 == 0 },
        };
        let mut out = Self { kind, dice: Dice(seed.wrapping_mul(0x9E37_79B9) | 1), pieces: vec![], last: None };
        out.pieces = (0..PIECES).map(|_| out.piece(true)).collect();
        out
    }
    fn piece(&mut self, anywhere: bool) -> Piece {
        let dice = &mut self.dice;
        let height = if anywhere { dice.below(GROUND) } else { 0 };
        let deep = dice.below(0x800);
        let at = match self.kind {
            Kind::Noise | Kind::Band => [0; 3],
            Kind::Stars => [dice.below(636) - 320, dice.below(476) - 240, if anywhere { dice.below(2048) } else { 2048 }],
            Kind::Rain => [dice.below(8640) - 4320, height, deep + if dice.below(2) == 0 { 4096 } else { 3200 }],
            Kind::Snow { comes } => [dice.below(8640) - 4320, height, deep + if comes { 3200 } else { 4096 }],
        };
        Piece { at, lies: 0 }
    }
    fn go_on(&mut self, ms: i32) {
        for i in 0..self.pieces.len() {
            let mut own = self.pieces[i];
            let more = self.dice.below(ms);
            let gone = match self.kind {
                Kind::Noise | Kind::Band => return,
                Kind::Stars => {
                    own.at[2] -= 4 * ms;
                    own.at[2] <= 0
                }
                Kind::Rain if own.at[1] >= PUDDLES => {
                    own.lies += ms / 8 + 1;
                    own.lies >= 0x40
                }
                Kind::Snow { .. } if own.at[1] >= GROUND => {
                    own.lies += ms / 8 + 1;
                    own.lies >= 0xE0
                }
                Kind::Rain => {
                    own.at[1] += 16 * ms;
                    own.at[2] += (ms + more) / 4;
                    false
                }
                Kind::Snow { comes } => {
                    own.at[0] += self.dice.below(8) - 4;
                    own.at[1] += more + 2 * ms;
                    own.at[2] += (ms + more) / if comes { 4 } else { -4 };
                    false
                }
            };
            self.pieces[i] = if gone { self.piece(false) } else { own };
        }
    }
    /// The drawings over a screen as it is now.
    pub fn draw(&mut self, sheet: &Sheet, now: u64) -> Vec<Art> {
        let ms = now.saturating_sub(self.last.replace(now).unwrap_or(now)).min(200) as i32;
        self.go_on(ms);
        let [w, h] = sheet.size;
        let mut out = vec![];
        if matches!(self.kind, Kind::Noise | Kind::Band) && h > 8 && w > LINE {
            let top = h - (now >> 4) as i32 % h - 1;
            if top < h - 8 {
                out.push(sheet.region([0, top + 4, w, 4], [0, top]));
            }
            for _ in 0..if self.kind == Kind::Noise { LINES } else { 0 } {
                let (x, y) = (self.dice.below(w) - LINE, self.dice.below(h - 3));
                // Both places of a line change with each other.
                let by = self.dice.below(100) + 32;
                for (from, to) in [(x + by, x), (x, x + by)] {
                    let left = from.max(0).max(from - to);
                    let wide = (from + LINE).min(w).min(w + from - to) - left;
                    if wide > 0 {
                        out.push(sheet.region([left, y, wide, 2], [left + to - from, y]));
                    }
                }
            }
            return out;
        }
        for own in &self.pieces {
            let [x, y, z] = own.at;
            match self.kind {
                Kind::Stars => {
                    let z = z.max(1);
                    let size = (4096 / z).clamp(1, 4);
                    out.push(spot([x * 512 / z + w / 2, y * 512 / z + h / 2, size, size]));
                }
                Kind::Rain => {
                    let at = |x: i32, y: i32| [(z * x >> 16) + w / 2, (z * y >> 16) + 1];
                    let [left, top] = at(x, y);
                    let wide = 1 + i32::from(z >= 5120);
                    if y < PUDDLES {
                        out.push(spot([left, top - z / 512, wide, (z / 512).clamp(1, 16)]));
                    } else {
                        let far = 1 + own.lies / 16;
                        out.extend([[-far, -far], [far, -far], [-2 * far, 0], [2 * far, 0]].map(|[a, b]| spot([left + a, top + b, 1, 1])));
                    }
                }
                _ => {
                    let size = ((z - 1024) / 1024).clamp(1, 4);
                    out.push(spot([(z * x >> 16) + w / 2, (z * y >> 16) + 1, size, size]));
                }
            }
        }
        out.retain(|art| art.rect[0] >= 0 && art.rect[1] >= 0 && art.rect[0] + art.rect[2] <= w && art.rect[1] + art.rect[3] <= h);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_stays_on_the_screen_and_moves() {
        let sheet = Sheet::filled([640, 480], [9; 3]);
        for id in [0, 1, 2, 3, 4, 5] {
            let mut own = Overlay::new(id, 7);
            let first: Vec<_> = own.draw(&sheet, 1000).iter().map(|art| art.rect).collect();
            let mut last = first.clone();
            for i in 1..400 {
                last = own.draw(&sheet, 1000 + i * 16).iter().map(|art| art.rect).collect();
                assert!(last.iter().all(|r| r[0] >= 0 && r[1] >= 0 && r[0] + r[2] <= 640 && r[1] + r[3] <= 480), "{id}");
            }
            assert!(!first.is_empty() && first != last, "{id}");
        }
    }
    #[test]
    fn snow_falls_and_rests_on_the_ground() {
        let mut own = Overlay::new(1, 3);
        own.pieces = vec![Piece { at: [0, GROUND - 40, 5000], lies: 0 }];
        own.go_on(100);
        assert!(own.pieces[0].at[1] >= GROUND && own.pieces[0].at[2] < 5000);
        own.go_on(100);
        assert_eq!(own.pieces[0].lies, 13);
        for _ in 0..20 {
            own.go_on(100);
        }
        assert!(own.pieces[0].at[1] < GROUND);
    }
}
