// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Pictures of the relic Unified Game Platform: the runs of the first version
//! (`CRip`) and the predicted colours of the second one (`CRip007`). The
//! containers around them are the business of the caller.
//!
//! Decoding follows GARbro (Copyright (C) 2016-2018 morkt, MIT licence); the
//! second colour method is from the original program.
pub mod blocks;

use anyhow::{Context, Result, bail, ensure};

/// Bits, the highest of a byte first. Zeros follow the end.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn bit(&mut self) -> bool {
        let bit = self.data.get(self.at / 8).is_some_and(|byte| byte << (self.at % 8) & 0x80 != 0);
        self.at += 1;
        bit
    }
    fn bits(&mut self, count: usize) -> i32 {
        (0..count).fold(0, |value, _| value << 1 | i32::from(self.bit()))
    }
    fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }
    /// A number from one on; each further digit is announced.
    fn number(&mut self) -> Result<i32> {
        let mut n = 1i32;
        while self.bit() {
            ensure!(n < 1 << 28, "damaged picture");
            n = n << 1 | i32::from(self.bit());
        }
        Ok(n)
    }
    fn signed(&mut self) -> Result<i32> {
        let less = self.bit();
        let n = self.number()?;
        Ok(if less { -n } else { n })
    }
}

fn area(width: u32, height: u32) -> Result<usize> {
    let area = crate::rgba_len(width, height)? / 4;
    ensure!(area > 0, "picture has no size");
    Ok(area)
}

/// One byte for each pixel, in runs. Rows are top to bottom.
pub fn mask(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(area(width, height)?);
    let mut data = data.iter().copied();
    for _ in 0..height {
        let (mut left, mut value) = (width as usize, 0);
        while left > 0 {
            let count = usize::from(data.next().context("picture ends early")?);
            ensure!(count <= left, "damaged picture");
            out.resize(out.len() + count, value);
            left -= count;
            if left > 0 {
                value = data.next().context("picture ends early")?;
            }
        }
    }
    Ok(out)
}

/// The next value of a colour, near the one before.
fn near(bits: &mut Bits, last: i32, step: i32) -> i32 {
    let mask = 0x100 - step;
    let last = last & mask;
    if !bits.bit() {
        return if bits.bit() { bits.bits(6) << 2 } else { last };
    }
    for far in [step, step * 2] {
        if !bits.bit() {
            return if bits.bit() { last - far } else { last + far };
        }
    }
    match bits.bits(2) {
        0 => (last + step * 4).min(mask),
        1 => (last - step * 4).max(0),
        2 => (last + step * 6).min(mask),
        _ => (last - step * 6).max(0),
    }
}

/// The same where the ends of the range have codes of their own.
fn long(bits: &mut Bits, last: i32) -> i32 {
    let ends: [i32; 4] = match (last & 0xFF) >> 2 {
        0 => [0, 4, 8, 12],
        1 => {
            if !bits.bit() {
                return bits.bits(1) << 2;
            }
            [-1, 8, 12, 16]
        }
        0x3F => [0xFC, 0xF8, 0xF4, 0xF0],
        _ => return near(bits, last, 4),
    };
    if ends[0] >= 0 && !bits.bit() {
        return ends[0];
    }
    if !bits.bit() {
        return bits.bits(6) << 2;
    }
    if !bits.bit() {
        ends[1]
    } else if !bits.bit() {
        ends[2]
    } else {
        ends[3]
    }
}

fn put(out: &mut [u8], pixel: usize, [b, g, r]: [i32; 3], alpha: u8) {
    out[pixel * 4..][..4].copy_from_slice(&[r as u8, g as u8, b as u8, alpha]);
}

/// Pixels without transparency, by one of three methods.
pub fn opaque(data: &[u8], width: u32, height: u32, method: u8) -> Result<Vec<u8>> {
    let area = area(width, height)?;
    let mut out = vec![0; area * 4];
    let (width, height) = (width as usize, height as usize);
    let mut bits = Bits { data, at: 0 };
    let mut now = [0; 3];
    // Colours that a row leaves to the one that is read next.
    let mut left = vec![None; if method == 2 { width } else { 0 }];
    ensure!((1..=3).contains(&method), "unknown picture method {method}");
    for y in (0..height).rev() {
        for x in 0..width {
            if method == 2 {
                let given: Option<[i32; 3]> = left[x].take();
                match given {
                    Some(colour) => now = colour,
                    None if bits.bit() => now = now.map(|last| long(&mut bits, last)),
                    None => {}
                }
                if bits.bit() {
                    left[x] = Some(now);
                }
            } else if bits.bit() {
                let add = if method == 3 { 3 } else { 0 };
                let b = long(&mut bits, now[0]) + add;
                let g = if method == 3 { near(&mut bits, now[1], 2) + 1 } else { long(&mut bits, now[1]) };
                now = [b, g, long(&mut bits, now[2]) + add];
            }
            put(&mut out, y * width + x, now, 255);
        }
        ensure!(!bits.over(), "picture ends early");
    }
    Ok(out)
}

/// Pixels with transparency; the runs of it lie behind the colours.
pub fn transparent(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut out = vec![0; area(width, height)? * 4];
    let (width, height) = (width as usize, height as usize);
    let start = u32::from_le_bytes(data.first_chunk().copied().context("picture ends early")?) as usize;
    let mut bits = Bits { data: data.get(4..start).context("damaged picture")?, at: 0 };
    let mut runs = data[start..].iter().copied();
    for y in 0..height {
        let (mut now, mut alpha, mut x) = ([0; 3], 0, 0);
        loop {
            let count = usize::from(runs.next().context("picture ends early")?);
            ensure!(x + count <= width, "damaged picture");
            if alpha != 0 {
                for x in x..x + count {
                    if bits.bit() {
                        now = now.map(|last| near(&mut bits, last, 4) + 3);
                    }
                    put(&mut out, y * width + x, now, alpha);
                }
            }
            x += count;
            if x >= width {
                break;
            }
            alpha = if bits.bit() {
                (bits.bits(7) << 1) as u8 + 1
            } else if bits.bit() {
                255
            } else {
                0
            };
        }
        ensure!(!bits.over(), "picture ends early");
    }
    Ok(out)
}

/// How the second version packs its colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packing {
    /// Which steps red and blue differ by from green.
    pub steps: u8,
    /// Whether red and blue stay in their range while they follow green.
    pub bounded: bool,
    /// Bits of blue, green and red.
    pub depth: [u8; 3],
}
impl Packing {
    pub fn parse(info: [u8; 7]) -> Result<Self> {
        let own = Self { steps: info[0], bounded: info[3] != 0, depth: [info[4], info[5], info[6]] };
        ensure!(usize::from(own.steps) <= STEPS.len(), "unknown picture steps {}", own.steps);
        ensure!(own.depth.iter().all(|bits| (1..=8).contains(bits)), "unknown picture depth {:?}", own.depth);
        Ok(own)
    }
}

const STEPS: [&[u8]; 5] = [
    &[
        0, 1, 2, 4, 6, 9, 12, 15, 19, 22, 25, 28, 31, 35, 39, 43,
        48, 52, 56, 60, 64, 68, 72, 76, 80, 84, 88, 92, 96, 100, 104, 108,
        112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127,
    ],
    &[
        0, 1, 2, 4, 8, 12, 16, 20, 24, 27, 30, 34, 38, 42, 46, 50,
        54, 58, 62, 66, 70, 75, 80, 85, 90, 95, 100, 105, 110, 115, 120, 125,
    ],
    &[
        0, 1, 3, 7, 12, 16, 21, 26, 32, 37, 42, 48, 54, 60, 66, 72,
        80, 84, 88, 92, 96, 100, 104, 108, 112, 116, 120, 123, 124, 125, 126, 127,
    ],
    &[
        0, 1, 3, 7, 13, 19, 26, 33, 40, 47, 54, 62, 70, 78, 86, 94,
        104, 106, 108, 110, 112, 114, 116, 118, 120, 121, 122, 123, 124, 125, 126, 127,
    ],
    &[
        0, 1, 4, 10, 17, 24, 32, 40, 50, 60, 70, 80, 90, 100, 110, 120,
    ],
];

/// Colours as one number, as differences run over from one to the next.
struct Colours {
    packing: Packing,
    shift: [u32; 3],
    base: i32,
}
impl Colours {
    fn new(packing: Packing) -> Self {
        let [b, g, r] = packing.depth.map(u32::from);
        let base = 0xFF >> b | (0xFF >> g) << 8 | (0xFF >> r) << 16;
        Self { packing, shift: [8 - b, 16 - g, 24 - r], base }
    }
    fn step(&self, bits: &mut Bits) -> Result<i32> {
        if !bits.bit() {
            return Ok(0);
        }
        let less = bits.bit();
        let n = bits.number()? as usize;
        let step = match self.packing.steps {
            0 => n as i32,
            table => i32::from(*STEPS[usize::from(table) - 1].get(n).context("damaged picture")?),
        };
        Ok(if less { -step } else { step })
    }
    fn next(&self, bits: &mut Bits, last: i32, bounded: bool, finer: u32) -> Result<i32> {
        let green = if bits.bit() { bits.signed()? } else { 0 };
        let (blue, red) = (self.step(bits)?, self.step(bits)?);
        let other = green >> finer;
        let follow = |channel: usize| {
            if !bounded {
                return other;
            }
            let most = 0xFF >> (8 - self.packing.depth[channel]);
            let now = last >> self.shift[channel] & most;
            other.clamp(-now, most - now)
        };
        let add = (follow(0) + blue << self.shift[0]).wrapping_add(follow(2) + red << self.shift[2]);
        Ok(last.wrapping_add(add).wrapping_add(green << self.shift[1]))
    }
    fn put(&self, out: &mut [u8], pixel: usize, colour: i32, alpha: u8) {
        let colour = colour.wrapping_add(self.base);
        put(out, pixel, [colour, colour >> 8, colour >> 16], alpha);
    }
}

/// Pixels of the second version without transparency.
pub fn predicted(data: &[u8], width: u32, height: u32, packing: Packing) -> Result<Vec<u8>> {
    let area = area(width, height)?;
    let mut out = vec![0; area * 4];
    let (width, height) = (width as usize, height as usize);
    let colours = Colours::new(packing);
    // Green has more bits than the others and counts finer.
    let finer = match packing.depth {
        [6, 7, 6] => 1,
        [6, 8, 6] => 2,
        _ => 0,
    };
    let mut bits = Bits { data, at: 0 };
    let mut above = vec![0i32; width];
    for y in 0..height {
        let (mut now, mut x) = (0, 0);
        while x < width {
            let count = bits.number()? as usize;
            ensure!(x + count <= width, "damaged picture");
            for own in &mut above[x..x + count] {
                now = if bits.bit() { *own } else { colours.next(&mut bits, now, packing.bounded, finer)? };
                *own = now;
            }
            x += count;
            if x < width {
                let count = bits.number()? as usize;
                ensure!(x + count <= width, "damaged picture");
                above[x..x + count].fill(now);
                x += count;
            }
        }
        ensure!(!bits.over(), "picture ends early");
        for (x, colour) in above.iter().enumerate() {
            if *colour == 0 {
                put(&mut out, y * width + x, [0; 3], 255);
            } else {
                colours.put(&mut out, y * width + x, *colour, 255);
            }
        }
    }
    Ok(out)
}

/// Pixels of the second version with transparency. They fill a part of the
/// picture only, which is what this gives.
pub fn predicted_transparent(data: &[u8], width: u32, height: u32, packing: Packing) -> Result<Vec<u8>> {
    let mut out = vec![0; area(width, height)? * 4];
    let (width, height) = (width as usize, height as usize);
    let colours = Colours::new(packing);
    let mut bits = Bits { data, at: 0 };
    let mut above = vec![0i32; width];
    for y in 0..height {
        let (mut alpha, mut now, mut x) = (0, 0, 0);
        let (mut same, mut repeat, mut run) = (0, true, 0usize);
        while x < width {
            if run == 0 {
                if bits.bit() {
                    alpha += bits.signed()?;
                }
                match alpha {
                    0 | 31 => run = bits.number()? as usize,
                    1..31 => {}
                    _ => bail!("damaged picture"),
                }
            }
            if alpha == 0 {
                x += run;
                run = 0;
                continue;
            }
            if alpha == 31 {
                run -= 1;
            }
            if same == 0 {
                same = bits.number()?;
                repeat = !repeat;
            }
            same -= 1;
            if !repeat {
                now = if bits.bit() { above[x] } else { colours.next(&mut bits, now, true, 0)? };
            }
            colours.put(&mut out, y * width + x, now, if alpha == 31 { 255 } else { (alpha << 3) as u8 });
            above[x] = now;
            x += 1;
        }
        ensure!(!bits.over(), "picture ends early");
    }
    Ok(out)
}

/// Bits, the lowest of a byte first. Zeros follow the end.
struct Low<'a> {
    data: &'a [u8],
    at: usize,
}
impl Low<'_> {
    fn bit(&mut self) -> bool {
        let bit = self.data.get(self.at / 8).is_some_and(|byte| byte >> (self.at % 8) & 1 != 0);
        self.at += 1;
        bit
    }
    /// The next bits without taking them.
    fn ahead(&self, count: usize) -> u32 {
        (0..count).fold(0, |value, i| {
            let at = self.at + i;
            let bit = self.data.get(at / 8).map_or(0, |byte| byte >> (at % 8) & 1);
            value | u32::from(bit) << i
        })
    }
    fn digits(&mut self, most: u32) -> i32 {
        let mut n = 1i32;
        for _ in 0..most {
            if !self.bit() {
                break;
            }
            n = n << 1 | i32::from(self.bit());
        }
        n
    }
    fn number(&mut self) -> i32 {
        self.digits(28)
    }
    fn signed(&mut self, most: u32) -> i32 {
        if !self.bit() {
            return 0;
        }
        self.sign(most)
    }
    fn sign(&mut self, most: u32) -> i32 {
        let less = self.bit();
        let n = self.digits(most);
        if less { -n } else { n }
    }
    fn less_or_more(&mut self) -> i8 {
        self.sign(6) as i8
    }
    /// A difference within a byte. Nothing is announced after the last digit
    /// that it can have.
    fn step(&mut self) -> i8 {
        self.signed(6) as i8
    }
    fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }
}

/// How the third version packs its colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Following {
    /// Colours go on as green changed at the pixel before.
    pub onward: bool,
    /// Bits of blue, green and red.
    pub depth: [u8; 3],
}
impl Following {
    /// From the four bytes that tell it.
    pub fn parse([flags, depth @ ..]: [u8; 4]) -> Result<Self> {
        ensure!(depth.iter().all(|bits| (1..=7).contains(bits)), "unknown picture depth {depth:?}");
        let own = Self { onward: flags & 4 != 0, depth };
        ensure!(!own.onward || depth == [7; 3], "unknown picture depth {depth:?}");
        Ok(own)
    }
}

/// A colour that follows the change of green from one pixel to the next.
struct Follower {
    own: Following,
    /// Blue, green and red.
    now: [u8; 3],
    change: i8,
}
impl Follower {
    fn new(own: Following) -> Self {
        Self { own, now: [0; 3], change: 0 }
    }
    fn set(&mut self, now: [u8; 3]) {
        (self.now, self.change) = (now, 0);
    }
    fn next(&mut self, bits: &mut Low) {
        let twice = |value: i8, by: i8| value.saturating_add(by).saturating_add(by);
        let depth = self.own.depth;
        let masked = |now: [i8; 3]| [0, 1, 2].map(|i| (now[i] as u8).wrapping_add(128) & 0xFF << (8 - depth[i]));
        let fine = |value: i8, i: usize| value << (7 - depth[i]);
        let from = self.now.map(|value| value.wrapping_sub(128) as i8);
        let mut now = if self.own.onward {
            let moved = twice(from[1], self.change).wrapping_sub(from[1]) >> 1;
            self.change = bits.step().saturating_add(moved);
            from.map(|value| twice(value, self.change))
        } else {
            let green = fine(bits.step(), 1);
            masked(from.map(|value| twice(value, green))).map(|value| value.wrapping_sub(128) as i8)
        };
        now[0] = twice(now[0], fine(bits.step(), 0));
        now[2] = twice(now[2], fine(bits.step(), 2));
        self.now = masked(now);
    }
    /// The bits that the file leaves out are those at the top again.
    fn put(&self, out: &mut [u8], pixel: usize, now: [u8; 3], alpha: u8) {
        let [b, g, r] = [0, 1, 2].map(|i| now[i] | now[i] >> self.own.depth[i]);
        out[pixel * 4..][..4].copy_from_slice(&[r, g, b, alpha]);
    }
}

/// Pixels of the third version (`Cr6Ti`) without transparency.
pub fn followed(data: &[u8], width: u32, height: u32, own: Following) -> Result<Vec<u8>> {
    let mut out = vec![0; area(width, height)? * 4];
    let (width, height) = (width as usize, height as usize);
    let mut bits = Low { data, at: 0 };
    let mut above = vec![[0u8; 3]; width];
    for y in 0..height {
        let (mut now, mut x) = (Follower::new(own), 0);
        while x < width {
            let count = bits.number() as usize;
            ensure!(x + count <= width, "damaged picture");
            for own in &mut above[x..x + count] {
                if bits.bit() {
                    now.set(*own);
                } else {
                    now.next(&mut bits);
                }
                *own = now.now;
            }
            x += count;
            if x < width {
                let count = bits.number() as usize;
                ensure!(x + count <= width, "damaged picture");
                above[x..x + count].fill(now.now);
                now.change = 0;
                x += count;
            }
        }
        ensure!(!bits.over(), "picture ends early");
        let last = Follower::new(own);
        for (x, colour) in above.iter().enumerate() {
            last.put(&mut out, y * width + x, *colour, 255);
        }
    }
    Ok(out)
}

/// Pixels of the third version with transparency. In `fitted` pictures
/// (`CAC7Ti`) the part of each row that is not empty comes first, for the given
/// number of rows; the others are empty.
pub fn followed_transparent(data: &[u8], width: u32, height: u32, own: Following, fitted: Option<u32>) -> Result<Vec<u8>> {
    const FULL: i32 = 32;
    let mut out = vec![0; area(width, height)? * 4];
    let (width, height) = (width as usize, height as usize);
    let mut bits = Low { data, at: 0 };
    let mut rows = vec![0..width; height];
    if let Some(count) = fitted {
        ensure!(count as usize <= height, "damaged picture");
        rows.truncate(count as usize);
        let (mut start, mut length) = (0i32, 0i32);
        for row in &mut rows {
            length += bits.signed(28);
            start = if length > 0 { start + bits.signed(28) } else { 0 };
            ensure!(length >= 0 && start >= 0 && (start + length) as usize <= width, "damaged picture");
            *row = start as usize..(start + length) as usize;
        }
    }
    let mut above = vec![[0u8; 3]; width];
    for (y, row) in rows.into_iter().enumerate() {
        let (mut x, end) = (row.start, row.end);
        let mut now = Follower::new(own);
        let (mut alpha, mut run, mut same, mut repeat) = (0, 0usize, 0, true);
        while x < end {
            if run == 0 {
                alpha += i32::from(bits.step());
                match alpha {
                    0 | FULL => run = bits.number() as usize,
                    1..FULL => run = 1,
                    _ => bail!("damaged picture"),
                }
                ensure!(x + run <= end, "damaged picture");
                if alpha == 0 {
                    above[x..x + run].fill([0; 3]);
                    x += run;
                    run = 0;
                    continue;
                }
            }
            run -= 1;
            if same == 0 {
                same = bits.number();
                repeat = !repeat;
                now.change = 0;
            }
            same -= 1;
            if !repeat {
                if bits.bit() {
                    now.set(above[x]);
                } else {
                    now.next(&mut bits);
                }
            }
            above[x] = now.now;
            now.put(&mut out, y * width + x, now.now, (alpha * 8).min(255) as u8);
            x += 1;
        }
        ensure!(!bits.over(), "picture ends early");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn low(bits: &str) -> Vec<u8> {
        let bits: Vec<u8> = bits.bytes().filter(|b| *b != b' ').map(|b| b - b'0').collect();
        bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |v, (i, b)| v | b << i)).collect()
    }
    fn pack(bits: &str) -> Vec<u8> {
        let bits: Vec<u8> = bits.bytes().filter(|b| *b != b' ').map(|b| b - b'0').collect();
        bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |v, (i, b)| v | b << (7 - i))).collect()
    }

    #[test]
    fn masks_begin_with_a_run_of_nothing() -> Result<()> {
        assert_eq!(mask(&[1, 9, 2, 0, 7, 3], 3, 2)?, [0, 9, 9, 7, 7, 7]);
        assert!(mask(&[4], 3, 1).is_err());
        assert!(mask(&[1, 9], 3, 1).is_err());
        Ok(())
    }

    #[test]
    fn colours_of_the_first_version_are_near_the_last_one() -> Result<()> {
        // Blue is given, green goes to four, red stays; the next pixel is the
        // same, and the row above it is one step brighter in blue.
        let data = pack("1 10 100000 110 0  0  1 100 0 0 0  0");
        let rgba = opaque(&data, 2, 2, 1)?;
        assert_eq!(rgba[8..12], [0, 4, 128, 255]);
        assert_eq!(rgba[12..], rgba[8..12]);
        assert_eq!(rgba[..4], [0, 0, 132, 255]);
        Ok(())
    }

    #[test]
    fn the_second_method_leaves_colours_to_the_next_row() -> Result<()> {
        // One pixel wide: a colour that also counts for the row above, which
        // then reads no colour of its own.
        let rgba = opaque(&pack("1 10 100000 0 0 1  0"), 1, 3, 2)?;
        assert_eq!(rgba, [[0, 0, 128, 255]; 3].concat());
        Ok(())
    }

    #[test]
    fn transparency_has_runs_of_its_own() -> Result<()> {
        let bits = pack("01 1 01000001 01 01 10000001 0  0");
        let mut data = (4 + bits.len() as u32).to_le_bytes().to_vec();
        data.extend(&bits);
        data.extend([1, 2]);
        let rgba = transparent(&data, 3, 1)?;
        assert_eq!((rgba[3], rgba[7], rgba[11]), (0, 255, 255));
        Ok(())
    }

    #[test]
    fn predicted_colours_follow_green() -> Result<()> {
        let packing = Packing::parse([0, 0, 0, 1, 5, 5, 5])?;
        // One new colour with green up by two, then a run of it.
        let rgba = predicted(&pack("0  0 1 0 100 0 0  0"), 2, 1, packing)?;
        assert_eq!(rgba, [23, 23, 23, 255, 23, 23, 23, 255]);
        let halved = Packing::parse([0, 0, 0, 0, 6, 7, 6])?;
        let rgba = predicted(&pack("0  0 1 0 100 0 0"), 1, 1, halved)?;
        assert_eq!(rgba, [7, 5, 7, 255]);
        Ok(())
    }

    #[test]
    fn predicted_transparency_moves_in_steps() -> Result<()> {
        let packing = Packing::parse([0, 0, 0, 1, 5, 5, 5])?;
        // Nothing, then one pixel at sixteen of thirty-one.
        let rgba = predicted_transparent(&pack("0 0  1 0 1010100 0 0  0 0 0"), 2, 1, packing)?;
        assert_eq!(rgba, [0, 0, 0, 0, 7, 7, 7, 64]);
        assert!(Packing::parse([6, 0, 0, 1, 5, 5, 5]).is_err());
        assert!(Packing::parse([0, 0, 0, 1, 0, 5, 5]).is_err());
        Ok(())
    }
}
