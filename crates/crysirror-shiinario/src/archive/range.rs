// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Range coder of the WARC 1.2 to 1.6 index: 32-bit arithmetic renormalised a
//! byte at a time over 257 symbols (the bytes and an end mark) with a
//! quasi-static model. From OpenShiina 0.6.0 (WarcRangeDecoder.cs).

use anyhow::{Result, ensure};

const TOTAL_BITS: u32 = 12;
const TOTAL: u32 = 1 << TOTAL_BITS;
const SYMBOLS: usize = 257;
const END: usize = 256;
const LONGEST_INTERVAL: u32 = 2000;
const EXTRA_BITS: u32 = 7;
const BOTTOM: u32 = 1 << 23;

struct Coder<'a> {
    input: &'a [u8],
    at: usize,
    value: u32,
    range: u32,
    scale: u32,
    pending: u8,
}

impl Coder<'_> {
    fn take(&mut self) -> Option<u8> {
        let b = self.input.get(self.at).copied()?;
        self.at += 1;
        Some(b)
    }
    fn renormalise(&mut self) {
        while self.range <= BOTTOM {
            self.value = self.value << 8 | u32::from(self.pending << EXTRA_BITS);
            let Some(next) = self.take() else {
                self.pending = 0;
                return;
            };
            self.pending = next;
            self.value |= u32::from(next) >> (8 - EXTRA_BITS);
            self.range <<= 8;
        }
    }
    fn target(&mut self) -> u32 {
        self.renormalise();
        self.scale = (self.range >> TOTAL_BITS).max(1);
        (self.value / self.scale).min(TOTAL - 1)
    }
    fn narrow(&mut self, start: u32, size: u32) {
        let below = self.scale.wrapping_mul(start);
        self.value = self.value.wrapping_sub(below);
        self.range = if start + size < TOTAL {
            self.scale.wrapping_mul(size)
        } else {
            self.range.wrapping_sub(below)
        };
    }
}

struct Model {
    /// `from[s]..from[s + 1]` are the totals of symbol s until the next rescale.
    from: [u32; SYMBOLS + 1],
    growing: [u32; SYMBOLS],
    interval: u32,
    left: u32,
    spread: u32,
    step: u32,
}

impl Model {
    fn new() -> Self {
        let (each, extra) = (TOTAL / SYMBOLS as u32, TOTAL as usize % SYMBOLS);
        let mut model = Self {
            from: [0; SYMBOLS + 1],
            growing: std::array::from_fn(|s| each + u32::from(s < extra)),
            interval: SYMBOLS as u32 >> 4 | 2,
            left: 0,
            spread: 0,
            step: 0,
        };
        model.from[SYMBOLS] = TOTAL;
        model.rescale();
        model
    }
    fn count(&mut self, symbol: usize) {
        if self.left == 0 {
            self.rescale();
        }
        self.left = self.left.wrapping_sub(1);
        self.growing[symbol] += self.step;
    }
    fn rescale(&mut self) {
        // What the step could not share out evenly goes to a last stretch.
        if self.spread != 0 {
            self.step += 1;
            self.left = self.spread;
            self.spread = 0;
            return;
        }
        self.interval = (self.interval * 2).min(LONGEST_INTERVAL);
        let (mut total, mut unused) = (TOTAL, TOTAL);
        for s in (0..SYMBOLS).rev() {
            total = total.wrapping_sub(self.growing[s]);
            if s > 0 {
                self.from[s] = total;
            }
            self.growing[s] = self.growing[s] >> 1 | 1;
            unused = unused.wrapping_sub(self.growing[s]);
        }
        self.step = unused / self.interval;
        self.spread = unused % self.interval;
        self.left = self.interval - self.spread;
    }
}

pub(super) fn decode(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    ensure!(input.len() > 2, "range coded index is empty");
    let mut coder = Coder {
        input,
        at: 2,
        value: u32::from(input[1]) >> (8 - EXTRA_BITS),
        range: 1 << EXTRA_BITS,
        scale: 1,
        pending: input[1],
    };
    let mut model = Model::new();
    let mut out = Vec::new();
    while coder.at < input.len() {
        let target = coder.target();
        let symbol = model.from[..SYMBOLS].partition_point(|&f| f <= target) - 1;
        if symbol == END {
            break;
        }
        ensure!(out.len() < limit, "range coded index is too long");
        out.push(symbol as u8);
        coder.narrow(model.from[symbol], model.from[symbol + 1] - model.from[symbol]);
        model.count(symbol);
    }
    Ok(out)
}
