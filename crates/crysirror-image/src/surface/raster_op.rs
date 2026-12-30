// SPDX-License-Identifier: MPL-2.0
//! RGB raster operations on an opaque destination tile. The tile can be a
//! small part of a larger scene. Source rectangles use the same coordinates.
use super::Surface;
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Copy,
    And,
    AndNot,
    Xor,
    Xnor,
    Or,
    OrNot,
    AddSat,
    AddWrap,
    SubSat,
    SubSatBorrow,
    SubWrap,
    Max,
    Min,
}

impl Op {
    fn apply(self, d: u8, s: u8) -> u8 {
        match self {
            Self::Copy => s,
            Self::And => d & s,
            Self::AndNot => d & !s,
            Self::Xor => d ^ s,
            Self::Xnor => d ^ !s,
            Self::Or => d | s,
            Self::OrNot => d | !s,
            Self::AddSat => d.saturating_add(s),
            Self::AddWrap => d.wrapping_add(s),
            Self::SubSat => d.saturating_sub(s),
            Self::SubSatBorrow => d.saturating_sub(s).saturating_sub(1),
            Self::SubWrap => d.wrapping_sub(s),
            Self::Max => d.max(s),
            Self::Min => d.min(s),
        }
    }
}

impl Surface {
    /// Scale with nearest sampling, clip to the tile and apply coverage after
    /// the operation. Returns the number of samples charged to the caller.
    pub fn raster_op_rgb(
        &mut self,
        origin: [i32; 2],
        rect: [i32; 4],
        size: [u32; 2],
        src: &[u8],
        op: Op,
    ) -> Result<usize> {
        self.validate()?;
        let [w, h] = size;
        ensure!(
            w != 0
                && h != 0
                && u64::from(w)
                    .checked_mul(u64::from(h))
                    .and_then(|n| n.checked_mul(4))
                    == Some(src.len() as u64),
            "invalid raster source"
        );
        let [x, y, rw, rh] = rect.map(i64::from);
        ensure!(rw > 0 && rh > 0, "empty raster placement");
        let [ox, oy] = origin.map(i64::from);
        let l = ox.max(x);
        let t = oy.max(y);
        let r = (ox + i64::from(self.width)).min(x + rw);
        let b = (oy + i64::from(self.height)).min(y + rh);
        if l >= r || t >= b {
            return Ok(0);
        }
        for py in t..b {
            let sy = (py - y) * i64::from(h) / rh;
            let dst = ((py - oy) * i64::from(self.width) + l - ox) as usize * 4;
            for (px, pixel) in (l..r).zip(self.rgba[dst..].chunks_exact_mut(4)) {
                let sx = (px - x) * i64::from(w) / rw;
                let i = (sy * i64::from(w) + sx) as usize * 4;
                let alpha = src[i + 3] as u32;
                for c in 0..3 {
                    let value = op.apply(pixel[c], src[i + c]);
                    pixel[c] =
                        ((u32::from(value) * alpha + u32::from(pixel[c]) * (255 - alpha) + 127)
                            / 255) as u8;
                }
            }
        }
        Ok(((r - l) * (b - t)) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rgb_ops_and_scaled_clipping() -> Result<()> {
        use Op::*;
        let ops = [
            Copy,
            And,
            AndNot,
            Xor,
            Xnor,
            Or,
            OrNot,
            AddSat,
            AddWrap,
            SubSat,
            SubSatBorrow,
            SubWrap,
            Max,
            Min,
        ];
        assert_eq!(
            ops.map(|op| op.apply(0xca, 0x6c)),
            [
                108, 72, 130, 166, 89, 238, 219, 255, 54, 94, 93, 94, 202, 108
            ]
        );
        assert_eq!(SubSatBorrow.apply(4, 5), 0);
        assert_eq!(SubWrap.apply(4, 5), 255);
        let mut dst = Surface::try_new(3, 1)?;
        dst.rgba.fill(255);
        let src = [1, 2, 3, 255, 10, 20, 30, 0];
        assert_eq!(
            dst.raster_op_rgb([-2, 3], [-3, 3, 4, 1], [2, 1], &src, Copy)?,
            3
        );
        assert_eq!(
            dst.rgba,
            [1, 2, 3, 255, 255, 255, 255, 255, 255, 255, 255, 255]
        );
        assert!(
            dst.raster_op_rgb([0, 0], [0, 0, 1, 1], [u32::MAX; 2], &[], Copy)
                .is_err()
        );
        Ok(())
    }
}
