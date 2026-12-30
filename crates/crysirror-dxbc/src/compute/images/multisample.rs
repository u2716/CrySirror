// SPDX-License-Identifier: MPL-2.0
//! SM5 Texture2DMS / Texture2DMSArray queries and individual sample loads.
use super::*;

/// One read-only Texture2DMS or Texture2DMSArray level. Each sample plane
/// contains all slices in row-major order: [sample][slice][y][x].
pub struct Attachment {
    pub width: u32,
    pub height: u32,
    pub kind: ImageKind,
    pub samples: AttachmentSamples,
}

pub enum AttachmentSamples {
    /// Shader-space depth, including any format rounding and reversed Z.
    Depth(Vec<f32>),
    /// The green component of X24_TYPELESS_G8_UINT / X32_TYPELESS_G8X24_UINT.
    Stencil(Vec<u8>),
}

impl Attachment {
    pub(super) fn validate(&self, i: &crate::decode::Instruction, count: usize) -> Result<()> {
        ensure!(
            matches!((self.kind, i.controls & 31),
                (ImageKind::Plane, 4) | (ImageKind::Array(_), 9)),
            "multisampled attachment dimension mismatch"
        );
        let layers = self.kind.depth();
        ensure!(self.width != 0 && self.height != 0 && layers != 0 && (1..=32).contains(&count),
            "invalid multisampled attachment dimensions or sample count");
        let (len, kind) = match &self.samples {
            AttachmentSamples::Depth(values) => (values.len(), 5),
            AttachmentSamples::Stencil(values) => (values.len(), 4),
        };
        ensure!(return_kind(i)? == kind, "multisampled attachment type mismatch");
        ensure!(
            (self.width as usize).checked_mul(self.height as usize)
                .and_then(|n| n.checked_mul(layers as usize))
                .and_then(|n| n.checked_mul(count)) == Some(len),
            "multisampled attachment extent"
        );
        Ok(())
    }

    fn load(&self, coord: Vec4, sample: usize) -> Vec4 {
        // Extents and sample index were validated before address arithmetic.
        let size = (self.width as usize, self.height as usize);
        let index = self.kind.address(size, coord).map(|texel| {
            sample * size.0 * size.1 * self.kind.depth() as usize + texel
        });
        match &self.samples {
            AttachmentSamples::Depth(z) => {
                [index.map_or(0, |k| z[k].to_bits()), 0, 0, 1f32.to_bits()]
            }
            AttachmentSamples::Stencil(s) => [0, index.map_or(0, |k| u32::from(s[k])), 0, 1],
        }
    }
}

impl Declarations {
    pub(in crate::compute) fn check_attachment_slots(&self, images: &Images) -> Result<()> {
        for slot in images.attachments.keys() {
            ensure!(self.ms.contains(slot), "attachment requires a multisampled SRV t{slot}");
        }
        Ok(())
    }

    pub(in crate::compute) fn multisample(
        &self,
        t: &mut Thread<'_>,
        i: &crate::decode::Instruction,
        images: &Images,
    ) -> Result<()> {
        let o = &i.operands; // layout already checked each opcode's arity
        let dst = &o[0];
        let src = &o[if i.opcode == 46 { 2 } else { 1 }];
        let slot = src.reg();
        ensure!(
            src.ty == Reg::Resource && self.ms.contains(&slot),
            "expected a declared multisampled SRV"
        );
        let Some(positions) = images.sample_positions.get(&slot) else {
            return t.write(dst, [0; 4]);
        };
        let result = match i.opcode {
            46 => {
                let mut coord = t.read(&o[1])?;
                let sample = t.read(&o[3])?[0] as usize;
                ensure!(sample < positions.len(), "sample index out of range");
                for (v, dx) in coord.iter_mut().take(2).zip(i.offsets.0) {
                    *v = v.wrapping_add_signed(i32::from(dx));
                }
                if let Some(view) = images.attachments.get(&slot) {
                    view.load(coord, sample)
                } else {
                    let view = &images.inputs[&slot];
                    let pixel = view
                        .address(coord, 0)
                        .map(|k| view.levels[0][k * positions.len() + sample])
                        .unwrap_or_default();
                    view.complete(pixel)
                }
            }
            110 => {
                let sample = t.read(&o[2])?[0] as usize;
                let [x, y] = positions.get(sample).copied().unwrap_or_default();
                [x.to_bits(), y.to_bits(), 0, 0]
            }
            111 => {
                let count = match i.controls {
                    0 => (positions.len() as f32).to_bits(),
                    1 => positions.len() as u32,
                    _ => bail!("invalid sampleinfo mode"),
                };
                [count, 0, 0, 0]
            }
            _ => bail!("invalid multisample opcode"),
        };
        t.write(dst, src.swizzle().map(|lane| result[lane as usize]))
    }
}

#[cfg(test)]
mod tests;
