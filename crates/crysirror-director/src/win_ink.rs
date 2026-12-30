// SPDX-License-Identifier: MPL-2.0
//! Director Windows 8-bit stage. Boolean inks operate on palette indices.
// Arithmetic inks use RGB components and map the result back to the CLUT.
use super::stage::windows_color;
use super::*;
use crysirror_image::surface::{Surface, raster_op::Op};

#[derive(Default)]
pub struct Palette {
    cache: BTreeMap<[u8; 3], u8>,
}
impl Palette {
    fn nearest(&mut self, p: &[u8]) -> u8 {
        let rgb = [p[0], p[1], p[2]];
        if let Some(index) = self.cache.get(&rgb) {
            return *index;
        }
        // Quantize arithmetic colours in RGB555 space. Prefer an exact
        // palette entry, then minimize the worst component error and total
        // error in that order. Keep the earlier slot for an equal distance.
        let mut best = (u8::MAX, u16::MAX, 0);
        for i in 0..=255u8 {
            let c = windows_color(i);
            if c[..3] == rgb {
                best = (0, 0, i);
                break;
            }
            let diff = std::array::from_fn::<_, 3, _>(|k| (c[k] >> 3).abs_diff(rgb[k] >> 3));
            let rank = (
                *diff.iter().max().unwrap(),
                diff.iter().map(|&n| u16::from(n)).sum(),
                i,
            );
            best = best.min(rank);
        }
        if self.cache.len() < 4096 {
            self.cache.insert(rgb, best.2);
        }
        best.2
    }
    pub fn invert(&mut self, p: &mut [u8]) {
        let c = windows_color(!self.nearest(p));
        p[..3].copy_from_slice(&c[..3]);
    }
    fn indices(&mut self, rgba: &mut [u8]) {
        for p in rgba.chunks_exact_mut(4) {
            let index = self.nearest(p);
            p[..3].fill(index);
        }
    }
    pub fn transfer(
        &mut self,
        tile: &mut Surface,
        src: &[u8],
        size: [u32; 2],
        op: Op,
    ) -> Result<()> {
        let rect = [0, 0, tile.width, tile.height];
        let indexed = match op {
            Op::And => Some(Op::Or),
            Op::AndNot => Some(Op::OrNot),
            Op::Xnor => Some(Op::Xor),
            Op::Xor => Some(Op::Xnor),
            Op::Or => Some(Op::And),
            Op::OrNot => Some(Op::AndNot),
            _ => None,
        };
        if let Some(rule) = indexed {
            let mut bytes = src.to_vec();
            self.indices(&mut bytes);
            self.indices(&mut tile.rgba);
            tile.raster_op_rgb([0, 0], rect, size, &bytes, rule)?;
        } else {
            tile.raster_op_rgb([0, 0], rect, size, src, op)?;
        }
        for pixel in tile.rgba.chunks_exact_mut(4) {
            let key = if indexed.is_some() {
                pixel[0]
            } else {
                self.nearest(pixel)
            };
            pixel.copy_from_slice(&windows_color(key));
        }
        Ok(())
    }
}
