// SPDX-License-Identifier: MPL-2.0
//! Opt-in classification of the exact uploaded RGBA8 subresources. Neither
//! source pixels nor encoded blocks are retained, and no formats are changed.
use super::Images;
use std::collections::{BTreeMap, HashSet};

pub(super) fn enabled() -> bool {
    std::env::var_os("CRYSIRROR_PBR_CHANNEL_REPORT").is_some()
}

const PAIRS: [(usize, usize, &str); 6] = [
    (0, 1, "RG"),
    (0, 2, "RB"),
    (0, 3, "RA"),
    (1, 2, "GB"),
    (1, 3, "GA"),
    (2, 3, "BA"),
];

pub(super) struct Classification {
    bytes: u64,
    bc7_bytes: u64,
    block_aligned: bool,
    solid_blocks: bool,
    srgb: bool,
    pattern: [u8; 4],
    equal: [bool; 6],
}

pub(super) fn classify(
    width: u32,
    height: u32,
    levels: &[Vec<u8>],
    srgb: bool,
) -> Option<Classification> {
    if width == 0 || height == 0 {
        return None;
    }
    let first = u32::from_le_bytes(levels.first()?.get(..4)?.try_into().ok()?);
    let (mut w, mut h) = (width as usize, height as usize);
    let (mut bytes, mut bc7_bytes) = (0, 0);
    let mut solid_blocks = true;
    let mut different = 0u32;
    let mut pairs = [0u32; 3];
    for level in levels {
        let (pixels, tail) = level.as_chunks::<4>();
        if !tail.is_empty() || pixels.len() != w.checked_mul(h)? {
            return None;
        }
        bytes += level.len() as u64;
        bc7_bytes += 16 * w.div_ceil(4) as u64 * h.div_ceil(4) as u64;
        // Compare rows against the first texel of their own 4x4 block, not
        // just the first of the row. Partial edge blocks use only real texels.
        if solid_blocks {
            solid_blocks = pixels.chunks_exact(w).enumerate().all(|(y, row)| {
                let top = (y & !3) * w;
                row.chunks(4).enumerate().all(|(x, chunk)| {
                    let anchor = pixels[top + x * 4];
                    chunk.iter().all(|p| *p == anchor)
                })
            });
        }
        // Each OR reduction tracks a different byte distance within RGBA.
        // Equality and constancy have to hold across levels as well as rows.
        for &pixel in pixels {
            let p = u32::from_le_bytes(pixel);
            different |= p ^ first;
            pairs[0] |= p ^ (p >> 8);
            pairs[1] |= p ^ (p >> 16);
            pairs[2] |= p ^ (p >> 24);
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    let same = |a: usize, b: usize| pairs[b - a - 1].to_le_bytes()[a] == 0;
    let pattern = std::array::from_fn(|i| {
        if different.to_le_bytes()[i] == 0 {
            match first.to_le_bytes()[i] {
                0 => b'0',
                255 => b'1',
                _ => b'K',
            }
        } else {
            b"RGBA"[(0..i).find(|&j| same(j, i)).unwrap_or(i)]
        }
    });
    Some(Classification {
        bytes,
        bc7_bytes,
        solid_blocks,
        srgb,
        pattern,
        block_aligned: width.is_multiple_of(4) && height.is_multiple_of(4),
        equal: PAIRS.map(|(a, b, _)| same(a, b)),
    })
}

#[derive(Default, serde::Serialize)]
struct Count {
    textures: usize,
    rgba_bytes: u64,
}

impl Count {
    fn add(&mut self, n: u64) {
        self.textures += 1;
        self.rgba_bytes += n;
    }
}

#[derive(Default, serde::Serialize)]
struct Group {
    total: Count,
    patterns: BTreeMap<String, Count>,
    equal_channels: BTreeMap<&'static str, Count>,
    constant_rgba: Count,
    direct_r8: Count,
    direct_rg8_only: Count,
    direct_savings_bytes: u64,
    solid_4x4: Count,
    bc7_aligned_smaller: Count,
    bc7_savings_bytes: u64,
    best_candidate_savings_bytes: u64,
}

impl Group {
    fn add(&mut self, c: &Classification) {
        let n = c.bytes;
        self.total.add(n);
        let name = c
            .pattern
            .iter()
            .copied()
            .map(char::from)
            .collect::<String>();
        self.patterns.entry(name).or_default().add(n);
        for ((_, _, name), same) in PAIRS.into_iter().zip(c.equal) {
            if same {
                self.equal_channels.entry(name).or_default().add(n);
            }
        }
        if c.pattern.iter().all(|v| matches!(*v, b'0' | b'1' | b'K')) {
            self.constant_rgba.add(n);
        }
        // R and RG fill absent channels with 0,0,1 or 0,1. Neither has
        // an sRGB view. Repeated grayscale channels still require a swizzle.
        let direct = if !c.srgb && c.pattern.ends_with(b"001") {
            self.direct_r8.add(n);
            3 * (n / 4)
        } else if !c.srgb && c.pattern.ends_with(b"01") {
            self.direct_rg8_only.add(n);
            n / 2
        } else {
            0
        };
        self.direct_savings_bytes += direct;
        let mut bc = 0;
        if c.solid_blocks {
            self.solid_4x4.add(n);
            if c.block_aligned && c.bc7_bytes < n {
                self.bc7_aligned_smaller.add(n);
                bc = n - c.bc7_bytes;
            }
        }
        self.bc7_savings_bytes += bc;
        self.best_candidate_savings_bytes += direct.max(bc);
    }
}

impl Images {
    pub(in crate::pbr) fn channel_report(&self) -> Option<serde_json::Value> {
        if !enabled() {
            return None;
        }
        let mut seen = HashSet::new();
        let mut linear = Group::default();
        let mut srgb = Group::default();
        let mut unclassified = 0;
        for entry in self.0.values() {
            if entry.texture.strong_count() == 0 || !seen.insert(entry.view.texture()) {
                continue;
            }
            match &entry.channels {
                Some(c) if c.srgb => srgb.add(c),
                Some(c) => linear.add(c),
                None => unclassified += 1,
            }
        }
        Some(serde_json::json!({
            "scope": "unique live cached model textures, all uploaded mip levels",
            "patterns": "0=zero, 1=255, K=other constant, RGBA=first equal varying channel",
            "basis": "logical byte estimates only. BC7 requires device support and exact decode verification. Best chooses one candidate per texture.",
            "unclassified_textures": unclassified,
            "linear": linear, "srgb": srgb,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_formats_require_exact_defaults_in_every_mip_and_linear_sampling() {
        let mut levels = vec![
            [[7, 0, 0, 255], [8, 0, 0, 255]].concat(),
            vec![4, 0, 0, 255],
        ];
        let mut g = Group::default();
        let r = classify(2, 1, &levels, false).unwrap();
        assert_eq!(r.pattern, *b"R001");
        g.add(&r);
        let mut srgb = Group::default();
        srgb.add(&classify(2, 1, &levels, true).unwrap());
        assert_eq!(srgb.direct_savings_bytes, 0);
        levels[1][1] = 1;
        let rg = classify(2, 1, &levels, false).unwrap();
        assert_eq!(rg.pattern, *b"RG01");
        g.add(&rg);
        levels[1][3] = 254;
        g.add(&classify(2, 1, &levels, false).unwrap());
        levels[1] = vec![4, 0, 1, 255];
        g.add(&classify(2, 1, &levels, false).unwrap());
        assert_eq!((g.direct_r8.textures, g.direct_rg8_only.textures), (1, 1));
        assert_eq!(g.direct_savings_bytes, 9 + 6);
        assert_eq!(g.total.rgba_bytes, 48);
    }

    #[test]
    fn equality_and_constants_span_rows_and_tail_without_assuming_a_swizzle() {
        let levels = vec![
            [[1, 1, 1, 255], [7, 7, 7, 255]].concat(),
            vec![4, 4, 4, 255],
        ];
        let mut g = Group::default();
        let gray = classify(1, 2, &levels, false).unwrap();
        assert_eq!(gray.pattern, *b"RRR1");
        g.add(&gray);
        assert_eq!(g.direct_savings_bytes, 0);
        let diff = classify(1, 2, &[levels[0].clone(), vec![4, 4, 9, 255]], false).unwrap();
        assert_eq!(diff.pattern, *b"RRB1");
        g.add(&diff);
        assert_eq!(g.equal_channels["RG"].textures, 2);
        assert_eq!(g.equal_channels["GB"].textures, 1);
        let c = classify(1, 1, &[vec![2, 3, 2, 2]], false).unwrap();
        assert_eq!(c.pattern, *b"KKKK");
        assert_eq!(c.equal, [false, true, true, false, false, true]);
        g.add(&c);
        assert_eq!(g.constant_rgba.textures, 1);
        assert_eq!(g.bc7_savings_bytes, 0);
    }

    #[test]
    fn solid_blocks_include_partial_edges_and_tail_mips_without_double_counting() {
        let row = [[10, 0, 0, 255].repeat(4), [20, 0, 0, 255].repeat(4)].concat();
        let mut levels = vec![
            row.repeat(4),
            [15, 0, 0, 255].repeat(8),
            [15, 0, 0, 255].repeat(2),
            vec![15, 0, 0, 255],
        ];
        let c = classify(8, 4, &levels, false).unwrap();
        assert!(c.solid_blocks);
        assert_eq!((c.bytes, c.bc7_bytes), (172, 80));
        let mut g = Group::default();
        g.add(&c);
        assert_eq!(g.bc7_savings_bytes, 92);
        assert_eq!(g.best_candidate_savings_bytes, 129);
        levels[2][4] = 16;
        assert!(!classify(8, 4, &levels, false).unwrap().solid_blocks);
        let mut data = row[..20].repeat(3);
        let edge = classify(5, 3, &[data.clone()], false).unwrap();
        assert!(edge.solid_blocks && !edge.block_aligned);
        data[59] = 0;
        assert!(!classify(5, 3, &[data], false).unwrap().solid_blocks);
        assert!(classify(5, 3, &[row], false).is_none());
        assert!(classify(0, 1, &[], false).is_none());
    }
}
