// SPDX-License-Identifier: MPL-2.0
//! Frames of movies (`CRsi`): blocks of two by two pixels with one colour and,
//! where there is detail, three more brightnesses. A frame is whole, or what
//! changes in the one before. Follows the original program.
use super::{Low, area};
use anyhow::{Result, ensure};

/// How a movie packs its colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blocks {
    /// Bits of blue, green and red.
    pub depth: [u8; 3],
    /// From how many equal blocks on a whole frame corrects their colour;
    /// nothing says never.
    pub long: u16,
}

/// The colour of a block: brightness, then blue and red against it, in
/// sixteenths.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Tone {
    y: i16,
    b: i16,
    r: i16,
}
impl Tone {
    fn between(self, other: Self) -> [i16; 2] {
        [self.b.wrapping_add(other.b) >> 1, self.r.wrapping_add(other.r) >> 1]
    }
    fn rgb(self) -> [u8; 3] {
        rgb(self.y, [self.b, self.r])
    }
}

fn rgb(y: i16, [b, r]: [i16; 2]) -> [u8; 3] {
    let part = |value: i16, by: i16| (i32::from(value) * i32::from(by) >> 16) as i16;
    let byte = |value: i16| value.clamp(0, 255) as u8;
    [
        byte(y.saturating_add(part(r, 0x59BA))),
        byte(y.saturating_add(part(b, -0x15FE)).saturating_add(part(r, -0x2DB6))),
        byte(y.saturating_add(part(b, 0x7168))),
    ]
}

/// What a brightness differs by from its neighbour, by the difference that the
/// other side has there: first the small ones.
const NEAR: [[i16; 8]; 24] = [
    [-32, 16, -8, -2, 0, 2, 6, 40],
    [-32, 16, -8, -2, 1, 3, 7, 40],
    [-32, 16, -7, -1, 1, 3, 8, 40],
    [-32, 16, -7, -1, 2, 4, 8, 40],
    [-32, -8, -2, 0, 2, 4, 8, 40],
    [-32, -8, -2, 0, 3, 5, 9, 40],
    [-32, -8, -2, 0, 3, 5, 10, 40],
    [-32, -8, -2, 0, 4, 6, 12, 40],
    [-32, -8, -3, 1, 4, 8, 16, 40],
    [-32, -8, -3, 1, 5, 9, 17, 40],
    [-32, -9, -3, 1, 5, 9, 18, 40],
    [-32, -9, -3, 1, 6, 10, 18, 40],
    [-32, -10, -3, 1, 6, 12, 20, 40],
    [-32, -10, -3, 2, 7, 12, 20, 40],
    [-32, -11, -4, 2, 7, 14, 23, 40],
    [-32, -11, -4, 2, 7, 14, 23, 40],
    [-30, -11, -4, 3, 8, 15, 24, 40],
    [-30, -11, -4, 3, 8, 16, 25, 40],
    [-29, -12, -4, 3, 8, 17, 27, 40],
    [-29, -12, -4, 3, 8, 17, 27, 40],
    [-28, -12, -4, 4, 9, 18, 28, 40],
    [-28, -12, -4, 4, 9, 18, 29, 40],
    [-28, -12, -4, 4, 9, 19, 30, 40],
    [-28, -12, -4, 4, 9, 19, 30, 40],
];
const KINDS: [u8; 32] =
    [0, 4, 5, 4, 6, 4, 3, 4, 1, 4, 5, 4, 2, 4, 3, 4, 0, 4, 5, 4, 6, 4, 3, 4, 7, 4, 5, 4, 2, 4, 3, 4];

struct Differences(Box<[[i16; 8]; 512]>);
impl Differences {
    fn new() -> Self {
        let mut own = Box::new([[0; 8]; 512]);
        for (i, row) in own.iter_mut().enumerate() {
            let by = i as i32 - 256;
            let near = NEAR.get(by.unsigned_abs() as usize);
            let far = (40.0 / f64::from(by.abs() + 25) - 0.36 + 1.0) * f64::from(by);
            for (k, value) in row.iter_mut().enumerate() {
                *value = match near {
                    Some(near) if by < 0 => -near[k],
                    Some(near) => near[k],
                    None => ((k as f64 - 4.0) * far * 0.25 + f64::from(by) * 0.5 + 0.5).floor() as i16,
                };
            }
        }
        Self(own)
    }
    fn next(&self, bits: &mut Low, by: i16) -> i16 {
        let own = bits.ahead(5) as usize;
        if own == 0 {
            bits.at += 5;
            let value = bits.ahead(7) as i16;
            bits.at += 7;
            return value * 4 - 256;
        }
        bits.at += match own {
            n if n & 1 != 0 => 1,
            n if n & 2 != 0 => 3,
            n if n & 4 != 0 => 4,
            _ => 5,
        };
        self.0[(i32::from(by) + 256).clamp(0, 511) as usize][usize::from(KINDS[own])]
    }
}

/// How a block meets the pixels that are there.
#[derive(Clone, Copy)]
enum Meet {
    Set,
    /// All four from what one of them was.
    One,
    Each,
}

struct Frame<'a> {
    rgba: &'a mut [u8],
    width: usize,
    height: usize,
    whole: bool,
}
impl Frame<'_> {
    /// Upper left, upper right, lower left and lower right.
    fn put(&mut self, x: usize, y: usize, colours: [[u8; 3]; 4], meet: Meet) {
        let at = |x: usize, y: usize| (y * self.width + x) * 4;
        let one = [0, 1, 2].map(|i| self.rgba[at((x + 1).min(self.width - 1), (y + 1).min(self.height - 1)) + i]);
        for (i, colour) in colours.into_iter().enumerate() {
            let (x, y) = (x + i % 2, y + i / 2);
            if x >= self.width || y >= self.height {
                continue;
            }
            let own = &mut self.rgba[at(x, y)..][..4];
            let from = match meet {
                Meet::Set => {
                    own.copy_from_slice(&[colour[0], colour[1], colour[2], 255]);
                    continue;
                }
                Meet::One => one,
                Meet::Each => [own[0], own[1], own[2]],
            };
            for i in 0..3 {
                let by = colour[i].wrapping_sub(128) as i8;
                let value = (from[i].wrapping_sub(128) as i8).saturating_add(by).saturating_add(by);
                own[i] = (value as u8).wrapping_add(128);
            }
        }
    }
    fn run(&mut self, data: &[u8], own: Blocks) -> Result<()> {
        ensure!(own.depth.iter().all(|bits| (2..=8).contains(bits)), "unknown picture depth {:?}", own.depth);
        let differences = Differences::new();
        let mut bits = Low { data, at: 0 };
        let mut above = vec![Tone::default(); self.width.div_ceil(2)];
        let [blue, green, red] = own.depth;
        let fine = |value: i8, depth: u8| i16::from(value) << 8 >> (depth - 2);
        let meet = if self.whole { Meet::Set } else { Meet::Each };
        for y in (0..self.height).step_by(2) {
            let mut now = Tone { y: 128, b: 0, r: 0 };
            // What the pixel above the last one was.
            let mut top = Tone::default();
            let mut last;
            let mut x = 0;
            while x < above.len() {
                let count = bits.number() as usize;
                ensure!(x + count <= above.len(), "damaged picture");
                last = [0; 3];
                for x in x..x + count {
                    let left = now;
                    let up = above[x];
                    let taken = bits.bit();
                    if taken {
                        now = up;
                    } else {
                        let round = i16::from(self.whole);
                        let half = |a: i16, b: i16, by: i16| a.saturating_add(b).saturating_add(by) >> 1;
                        now = Tone { y: half(now.y, up.y, 0), b: half(now.b, up.b, round), r: half(now.r, up.r, round) };
                        let by = if bits.bit() { bits.less_or_more() } else { 0 };
                        if self.whole {
                            let by = (i32::from(by) << 24 >> (green + 17)) as i8;
                            let value = (now.y as u8).wrapping_sub(128) as i8;
                            now.y = i16::from((value.saturating_add(by).saturating_add(by) as u8).wrapping_add(128));
                        } else {
                            let mask = |depth: u8, all: i16| all >> (8 - depth) << (8 - depth);
                            now.y = now.y.wrapping_add((i32::from(by) << 24 >> (green + 16)) as i16) & mask(green, -1);
                            now.b &= -1 << (10 - red);
                            now.r &= -1 << (10 - blue);
                        }
                        if bits.bit() {
                            now.r = now.r.saturating_add(fine(bits.less_or_more(), blue));
                        }
                        if bits.bit() {
                            now.b = now.b.saturating_add(fine(bits.less_or_more(), red));
                        }
                    }
                    last = now.rgb();
                    if bits.bit() {
                        self.put(x * 2, y, [last; 4], if self.whole { Meet::Set } else { Meet::One });
                        top = now;
                    } else if !self.whole && bits.bit() {
                        self.put(x * 2, y, [last; 4], meet);
                        top = now;
                    } else {
                        let mut over = now;
                        if !taken {
                            let value = up.y.wrapping_add(differences.next(&mut bits, now.y.wrapping_sub(up.y)));
                            let [b, r] = up.between(now);
                            over = Tone { y: value.clamp(0, 255), b, r };
                        }
                        let side = left.y.wrapping_add(differences.next(&mut bits, now.y.wrapping_sub(left.y)));
                        let corner = top.y.wrapping_add(differences.next(&mut bits, over.y.wrapping_sub(top.y)));
                        let colours =
                            [rgb(corner, top.between(over)), over.rgb(), rgb(side, left.between(now)), last];
                        self.put(x * 2, y, colours, meet);
                        top = over;
                    }
                    above[x] = now;
                }
                x += count;
                if x < above.len() {
                    let count = bits.number() as usize;
                    ensure!(x + count <= above.len(), "damaged picture");
                    if self.whole && count >= usize::from(own.long.wrapping_sub(1)).min(0x7FFF) + 1 && own.long != 0 {
                        const STEP: [i16; 4] = [-12, -4, 0, 4];
                        let index = bits.ahead(6) as usize;
                        bits.at += 6;
                        let by = [0, 1, 2, 4][index & 3];
                        now.y = i16::from((((now.y as u8).wrapping_sub(128) as i8).saturating_add(by) as u8).wrapping_add(128));
                        now.r = now.r.saturating_add(STEP[index >> 2 & 3]);
                        now.b = now.b.saturating_add(STEP[index >> 4]);
                        last = now.rgb();
                    }
                    for x in x..x + count {
                        self.put(x * 2, y, [last; 4], meet);
                        above[x] = now;
                    }
                    x += count;
                    top = now;
                }
            }
            ensure!(!bits.over(), "picture ends early");
        }
        Ok(())
    }
}

/// A frame of its own.
pub fn whole(data: &[u8], width: u32, height: u32, own: Blocks) -> Result<Vec<u8>> {
    let mut rgba = vec![0; area(width, height)? * 4];
    Frame { rgba: &mut rgba, width: width as usize, height: height as usize, whole: true }.run(data, own)?;
    Ok(rgba)
}

/// Turns the frame before into the next one.
pub fn change(data: &[u8], rgba: &mut [u8], width: u32, height: u32, own: Blocks) -> Result<()> {
    ensure!(rgba.len() == area(width, height)? * 4, "the frame before has another size");
    Frame { rgba, width: width as usize, height: height as usize, whole: false }.run(data, own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rip::tests::low;

    const OWN: Blocks = Blocks { depth: [6, 7, 6], long: 8 };

    #[test]
    fn flat_blocks_have_one_colour() -> Result<()> {
        // One block, brightness from the half of 128 up by one step of two.
        let data = low("0  0 1 0 0  0 0  1");
        let own = whole(&data, 2, 2, OWN)?;
        assert_eq!(own, [66, 66, 66, 255].repeat(4));
        // Thirty steps of two up from the half of 128 make 124, and what that
        // lacks to 128 is added twice.
        let mut next = own.clone();
        change(&low("0  0 1 0 11 11 11 10 0  0 0  1"), &mut next, 2, 2, OWN)?;
        assert_eq!(next[..4], [58, 58, 58, 255]);
        Ok(())
    }

    #[test]
    fn differences_grow_with_the_distance() {
        let own = Differences::new();
        assert_eq!(own.0[256 + 1], NEAR[1]);
        assert_eq!(own.0[256 - 1], NEAR[1].map(|n| -n));
        assert_eq!(own.0[256 + 100][4], 50);
        let mut bits = Low { data: &low("00000 1111111"), at: 0 };
        assert_eq!(own.next(&mut bits, 0), 252);
    }
}
