// SPDX-License-Identifier: MPL-2.0
//! Typed SM5 texture views. Each level is tightly packed in x, y, slice order.
//! Stores use a single UAV level. SRV ld reads the mip from address.w even
//! for a two-dimensional resource (D3D11 functional specification, ld).
use super::*;
mod sampling;
mod multisample;
pub use multisample::{Attachment, AttachmentSamples};
pub use sampling::{sample_cube_linear, AddressMode, Comparison, Filter, Sampler};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Float,
    Half,
    Unorm8,
    Uint,
    Sint,
}

impl Encoding {
    /// Quantize at store time: a later typed load observes the converted value.
    pub fn encode(self, word: u32) -> u32 {
        match self {
            Self::Unorm8 => {
                let unit = f32::from_bits(word).max(0.).min(1.);
                ((unit * 255.).round_ties_even() / 255.).to_bits()
            }
            Self::Half => half::f16::from_f32(f32::from_bits(word)).to_f32().to_bits(),
            _ => word,
        }
    }
}

/// A one-slice array, a one-deep volume and a plane have different
/// declarations and sampling rules even when their storage is identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Plane,
    Array(u32),
    Cube,
    CubeArray(u32),
    Volume(u32),
}
impl ImageKind {
    pub fn at_mip(self, n: u32) -> Self {
        match self {
            Self::Volume(d) => Self::Volume(d.checked_shr(n).unwrap_or(0).max(1)),
            _ => self,
        }
    }
    pub fn depth(self) -> u32 {
        match self {
            Self::Plane => 1,
            Self::Array(n) | Self::Volume(n) => n,
            Self::Cube => 6,
            Self::CubeArray(n) => n.checked_mul(6).unwrap_or(0),
        }
    }
}
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub kind: ImageKind,
    pub channels: u8,
    pub encoding: Encoding,
    pub levels: Vec<Vec<[u32; 4]>>,
}

#[derive(Default)]
pub struct Images {
    pub samplers: BTreeMap<u32, Sampler>,
    /// Slots bound as comparison samplers, indexed independently of the SRV.
    pub comparisons: BTreeMap<u32, Comparison>,
    /// Positions for multisampled inputs and attachments, in pixel units
    /// relative to the pixel center. Their length is the bound sample count.
    pub sample_positions: BTreeMap<u32, Vec<[f32; 2]>>,
    /// Multisampled images store one interleaved level, [slice][y][x][sample].
    pub inputs: BTreeMap<u32, Image>,
    /// Compact read-only multisampled depth or stencil SRVs, keyed by t-slot.
    pub attachments: BTreeMap<u32, Attachment>,
    pub outputs: BTreeMap<u32, Image>,
}

fn return_kind(decl: &crate::decode::Instruction) -> Result<u32> {
    let [ret] = decl.extra[..] else {
        bail!("expected typed return declaration")
    };
    let kind = ret & 15;
    ensure!(ret == kind * 0x1111 && matches!(kind, 1 | 3..=5),
        "incompatible typed view {ret:x}");
    Ok(kind)
}

impl Image {
    fn validate(&self, decl: &crate::decode::Instruction, output: bool, samples: Option<usize>) -> Result<()> {
        let dim = decl.controls & 31;
        if let Some(count) = samples {
            ensure!(!output && matches!(self.kind, ImageKind::Plane | ImageKind::Array(_))
                && (1..=32).contains(&count) && self.levels.len() == 1,
                "invalid multisample view");
        }
        ensure!(
            dim == match self.kind {
                ImageKind::Plane => if samples.is_some() { 4 } else { 3 },
                ImageKind::Volume(_) => 5,
                ImageKind::Array(_) => if samples.is_some() { 9 } else { 8 },
                ImageKind::Cube => 6,
                ImageKind::CubeArray(_) => 10,
            },
            "texture dimension mismatch"
        );
        if matches!(self.kind, ImageKind::Cube | ImageKind::CubeArray(_)) {
            ensure!(!output && self.width == self.height, "a cubemap requires a square read-only view");
        }
        let kind = return_kind(decl)?;
        ensure!(
            match self.encoding {
                Encoding::Float | Encoding::Half => kind == 5,
                Encoding::Unorm8 => matches!(kind, 1 | 5),
                Encoding::Uint => kind == 4,
                Encoding::Sint => kind == 3,
            },
            "incompatible typed view {:x}", decl.extra[0]
        );
        let count = self.kind.depth();
        ensure!(
            self.width > 0 && self.height > 0 && count > 0 && matches!(self.channels, 1..=4),
            "empty texture"
        );
        let depth = if let ImageKind::Volume(d) = self.kind {
            d
        } else {
            1
        };
        let max = self.width.max(self.height).max(depth).ilog2() + 1;
        ensure!(
            !self.levels.is_empty()
                && self.levels.len() <= max as usize
                && (!output || self.levels.len() == 1),
            "invalid mip count"
        );
        for (n, level) in self.levels.iter().enumerate() {
            let (w, h) = self.size(n);
            let count = self.kind.at_mip(n as u32).depth();
            ensure!(
                w.checked_mul(h).and_then(|v| v.checked_mul(count as usize))
                    .and_then(|v| v.checked_mul(samples.unwrap_or(1))) == Some(level.len()),
                "typed image extent"
            );
        }
        Ok(())
    }
    fn size(&self, n: usize) -> (usize, usize) {
        (
            (self.width >> n).max(1) as usize,
            (self.height >> n).max(1) as usize,
        )
    }
    fn address(&self, coord: Vec4, n: usize) -> Option<usize> {
        self.levels.get(n)?;
        self.kind.at_mip(n as u32).address(self.size(n), coord)
    }
    fn info(&self, mip: u32, mode: u32) -> Result<Vec4> {
        self.kind.info(self.width, self.height, self.levels.len() as u32, mip, mode)
    }
}

impl ImageKind {
    fn address(self, (w, h): (usize, usize), coord: Vec4) -> Option<usize> {
        let x = coord[0] as usize;
        let y = coord[1] as usize;
        let z = if self == Self::Plane { 0 } else { coord[2] };
        if x >= w || y >= h || z >= self.depth() {
            return None;
        }
        Some((z as usize * h + y) * w + x)
    }
    // SM5 resinfo reports the dimensions of the bound view. A UAV
    // exposes one level. Array length and mip count never reciprocate.
    fn info(self, width: u32, height: u32, levels: u32, mip: u32, mode: u32) -> Result<Vec4> {
        ensure!(mode <= 2, "invalid resinfo mode");
        let mut sizes = [0, 0, 0, levels];
        if mip < levels {
            sizes[0] = (width >> mip).max(1);
            sizes[1] = (height >> mip).max(1);
            sizes[2] = match self {
                ImageKind::Cube | ImageKind::Plane => 0,
                ImageKind::CubeArray(n) => n,
                _ => self.at_mip(mip).depth(),
            };
        }
        if mode == 2 {
            return Ok(sizes);
        }
        let axes = if matches!(self, ImageKind::Volume(_)) {
            3
        } else {
            2
        };
        Ok(std::array::from_fn(|i| {
            let v = sizes[i] as f32;
            if mode == 1 && i < axes {
                v.recip().to_bits()
            } else {
                v.to_bits()
            }
        }))
    }
}

impl Image {
    fn load(&self, coord: Vec4, n: usize) -> Vec4 {
        self.complete(self.address(coord, n).map(|k| self.levels[n][k]).unwrap_or_default())
    }
    fn complete(&self, mut pixel: Vec4) -> Vec4 {
        if self.channels < 4 {
            pixel[self.channels as usize..].fill(0);
            pixel[3] = match self.encoding {
                Encoding::Float | Encoding::Half | Encoding::Unorm8 => 1f32.to_bits(),
                _ => 1,
            };
        }
        pixel
    }
    fn store(&mut self, coord: Vec4, v: Vec4) {
        let Some(k) = self.address(coord, 0) else {
            return;
        };
        for c in 0..self.channels as usize {
            self.levels[0][k][c] = self.encoding.encode(v[c]);
        }
    }
}

#[derive(Default)]
pub(super) struct Declarations {
    pub(super) samplers: std::collections::BTreeSet<u32>,
    inputs: std::collections::BTreeSet<u32>,
    outputs: std::collections::BTreeSet<u32>,
    ms: std::collections::BTreeSet<u32>,
}

impl Declarations {
    pub(super) fn declare(
        &mut self,
        i: &crate::decode::Instruction,
        bound: Option<(&Bindings, &Images)>,
    ) -> Result<()> {
        let r = i.operands.first().context("missing texture register")?;
        let slot = r.reg();
        let output = i.opcode == 156;
        if output {
            ensure!(
                r.ty == Reg::Uav && bound.is_none_or(|(b, _)| !b.outputs.contains_key(&slot))
                    && self.outputs.insert(slot),
                "duplicate or invalid u{slot}"
            );
        } else {
            ensure!(
                r.ty == Reg::Resource && bound.is_none_or(|(b, _)| !b.inputs.contains_key(&slot))
                    && self.inputs.insert(slot),
                "duplicate or invalid t{slot}"
            );
        }
        let Some((_, images)) = bound else {
            let dim = i.controls & 31;
            ensure!(matches!(dim, 3 | 5 | 8) || !output && matches!(dim, 4 | 6 | 9 | 10),
                "unsupported typed image dimension {dim}");
            return_kind(i)?;
            return Ok(());
        };
        let map = if output { &images.outputs } else { &images.inputs };
        let mut samples = None;
        if !output && matches!(i.controls & 31, 4 | 9) {
            self.ms.insert(slot);
            let attachment = images.attachments.get(&slot);
            if attachment.is_none() && !map.contains_key(&slot) && !images.sample_positions.contains_key(&slot) {
                return Ok(()); // unbound Texture2DMS reads return all zero
            }
            let positions = images.sample_positions.get(&slot).context("missing MSAA positions")?;
            ensure!(positions.iter().flatten().all(|&x| (-0.5..0.5).contains(&x)), "invalid sample location");
            if let Some(view) = attachment {
                ensure!(!map.contains_key(&slot), "conflicting multisampled inputs t{slot}");
                return view.validate(i, positions.len());
            }
            samples = Some(positions.len());
        } else {
            ensure!(output || !images.sample_positions.contains_key(&slot),
                "multisampled SRV requires an MS declaration");
        }
        map.get(&slot)
            .context("missing typed image")?
            .validate(i, output, samples)
    }

    pub(super) fn atomic<'a>(
        &self,
        images: &'a mut Images,
        slot: u32,
        coord: Vec4,
    ) -> Result<Option<&'a mut u32>> {
        ensure!(
            self.outputs.contains(&slot),
            "undeclared typed atomic output"
        );
        let img = images
            .outputs
            .get_mut(&slot)
            .context("missing atomic image")?;
        ensure!(
            img.channels == 1 && matches!(img.encoding, Encoding::Uint | Encoding::Sint),
            "atomic access requires r32uint or r32sint"
        );
        Ok(img.address(coord, 0).map(|k| &mut img.levels[0][k][0]))
    }

    pub(super) fn access(
        &self,
        t: &mut Thread<'_>,
        i: &crate::decode::Instruction,
        images: &mut Images,
    ) -> Result<()> {
        let [dst, addr, src] = i.operands.as_slice() else {
            bail!("texture operation arity")
        };
        let mut coord = t.read(addr)?;
        if i.opcode == 61 {
            let sizes = match src.ty {
                Reg::Resource if self.inputs.contains(&src.reg()) => {
                    if let Some(view) = images.attachments.get(&src.reg()) {
                        view.kind.info(view.width, view.height, 1, coord[0], i.controls)?
                    } else if let Some(view) = images.inputs.get(&src.reg()) {
                        view.info(coord[0], i.controls)?
                    } else {
                        return t.write(dst, [0; 4]);
                    }
                }
                Reg::Uav if self.outputs.contains(&src.reg()) => images.outputs[&src.reg()].info(coord[0], i.controls)?,
                _ => bail!("resinfo requires a declared texture"),
            };
            return t.write(dst, src.swizzle().map(|c| sizes[c as usize]));
        }
        if i.opcode == 164 {
            ensure!(
                dst.ty == Reg::Uav && self.outputs.contains(&dst.reg()) && dst.mask() == 15,
                "invalid typed store"
            );
            let out = images
                .outputs
                .get_mut(&dst.reg())
                .context("missing texture UAV")?;
            out.store(coord, t.read(src)?);
            return Ok(());
        }
        let (image, mip) = if i.opcode == 45 {
            ensure!(
                src.ty == Reg::Resource && self.inputs.contains(&src.reg()) && !self.ms.contains(&src.reg()),
                "undeclared SRV"
            );
            let image = &images.inputs[&src.reg()];
            ensure!(!matches!(image.kind, ImageKind::Cube | ImageKind::CubeArray(_)), "ld requires a non-cube view");
            let dimensions = if matches!(image.kind, ImageKind::Volume(_)) {
                3
            } else {
                2
            };
            for lane in 0..dimensions {
                coord[lane] = coord[lane].wrapping_add_signed(i.offsets.0[lane] as i32);
            }
            (image, coord[3])
        } else {
            ensure!(
                src.ty == Reg::Uav && self.outputs.contains(&src.reg()),
                "undeclared UAV"
            );
            (&images.outputs[&src.reg()], 0)
        };
        let pixel = image.load(coord, mip as usize);
        t.write(dst, src.swizzle().map(|c| pixel[c as usize]))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn half_uav_rounds_on_each_store() {
        let mut view = super::Image {
            width: 1,
            height: 1,
            kind: ImageKind::Plane,
            channels: 2,
            encoding: super::Encoding::Half,
            levels: vec![vec![[0; 4]]],
        };
        view.store([0; 4], [1.00048828125f32, -0., -1., 0.].map(f32::to_bits));
        assert_eq!(view.load([0; 4], 0), [1f32, -0., 0., 1.].map(f32::to_bits));
    }

    use super::*;
    // LD on a 2D view ignores .z and reads .w. Give the two lanes
    // deliberately different values. Pixel and compute use the same stream.
    fn load_program(pixel: bool, mip: u32) -> Program {
        let mut code = vec![
            if pixel { 0x50u32 } else { 0x50050 },
            0,
            4 << 24 | 3 << 11 | 88,
            1 << 20 | 7 << 12 | 2,
            0,
            0x5555,
            2 << 24 | 104,
            1,
        ];
        if !pixel {
            code.extend([
                4 << 24 | 3 << 11 | 156,
                1 << 20 | 30 << 12 | 2,
                0,
                0x5555,
                4 << 24 | 155,
                2,
                1,
                1,
            ]);
        }
        code.extend([
            10 << 24 | 45,
            1 << 20 | 0xf2,
            0,
            4 << 12 | 2,
            0,
            0,
            37,
            mip,
            1 << 20 | 7 << 12 | 0xe46,
            0,
        ]);
        if !pixel {
            code.extend([
                6 << 24 | 164,
                1 << 20 | 30 << 12 | 0xf2,
                0,
                32 << 12 | 0xe46,
                1 << 20 | 0xe46,
                0,
            ]);
        }
        code.push(1 << 24 | 62);
        code[1] = code.len() as u32;
        crate::decode::decode(
            &code
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap()
    }
    fn bindings() -> Images {
        let mut b = Images::default();
        b.inputs.insert(
            0,
            Image {
                width: 2,
                height: 2,
                kind: ImageKind::Plane,
                channels: 4,
                encoding: Encoding::Float,
                levels: vec![vec![[15; 4]; 4], vec![[1, 2, 3, 4]]],
            },
        );
        b.outputs.insert(
            0,
            Image {
                width: 1,
                height: 1,
                kind: ImageKind::Plane,
                channels: 4,
                encoding: Encoding::Float,
                levels: vec![vec![[99; 4]]],
            },
        );
        b
    }
    #[test]
    fn sample_c_lz_filters_comparisons_and_checks_sampler_mode() -> Result<()> {
        use AddressMode::Clamp;
        // dcl_sampler s0, mode_comparison; sample_c_lz r0, (.5,.5), t0, s0, .5
        let mut code = vec![
            0x50050u32, 0,
            4 << 24 | 3 << 11 | 88, 1 << 20 | 7 << 12 | 2, 0, 0x5555,
            3 << 24 | 1 << 11 | 90, 1 << 20 | 6 << 12, 0,
            4 << 24 | 3 << 11 | 156, 1 << 20 | 30 << 12 | 2, 0, 0x5555,
            2 << 24 | 104, 1, 4 << 24 | 155, 1, 1, 1,
            14 << 24 | 71, 1 << 20 | 0xf2, 0,
            4 << 12 | 2, 0.5f32.to_bits(), 0.5f32.to_bits(), 0, 0,
            1 << 20 | 7 << 12 | 6, 0, 1 << 20 | 6 << 12, 0,
            4 << 12 | 1, 0.5f32.to_bits(),
            6 << 24 | 164, 1 << 20 | 30 << 12 | 0xf2, 0, 32 << 12 | 0xe46,
            1 << 20 | 0xe46, 0, 1 << 24 | 62,
        ];
        code[1] = code.len() as u32;
        let p = crate::decode::decode(&code.into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>())?;
        let run = |filter, compare| -> Result<[f32; 4]> {
            let mut b = bindings();
            b.inputs.get_mut(&0).unwrap().levels[0] =
                [0.1f32, 0.7, 0.9, 0.5].map(|v| [v.to_bits(), 0, 0, 0]).to_vec();
            b.samplers.insert(0, Sampler { filter, u: Clamp, v: Clamp, w: Clamp });
            if let Some(c) = compare {
                b.comparisons.insert(0, c);
            }
            let out = dispatch_resources(&p, [1; 3], Bindings::default(), b)?;
            Ok(out.images[&0].levels[0][0].map(f32::from_bits))
        };
        use Comparison::*;
        for (func, expected) in [(Never, 0.), (Less, 0.5), (Equal, 0.25), (LessEqual, 0.75),
            (Greater, 0.25), (NotEqual, 0.75), (GreaterEqual, 0.5), (Always, 1.)] {
            assert_eq!(run(Filter::Bilinear, Some(func))?, [expected; 4]);
        }
        assert_eq!(run(Filter::Point, Some(GreaterEqual))?, [1.; 4]);
        assert_eq!(run(Filter::Point, Some(Greater))?, [0.; 4]);
        assert!(run(Filter::Point, None).is_err());
        Ok(())
    }

    #[test]
    fn resinfo_counts_dimensions_of_bound_srv_and_uav() -> Result<()> {
        let mut p = load_program(false, 0);
        let ld = p.instructions.iter_mut().find(|i| i.opcode == 45).unwrap();
        ld.opcode = 61;
        ld.controls = 2;
        ld.operands[1].imm[0] = 1;
        let out = dispatch_resources(&p, [1; 3], Bindings::default(), bindings())?;
        assert_eq!(out.images[&0].levels[0], [[1, 1, 0, 2]]);
        let ld = p.instructions.iter_mut().find(|i| i.opcode == 61).unwrap();
        ld.operands[2].ty = Reg::Uav;
        ld.operands[1].imm[0] = 0;
        let out = dispatch_resources(&p, [1; 3], Bindings::default(), bindings())?;
        assert_eq!(out.images[&0].levels[0], [[1, 1, 0, 1]]);
        let mut image = bindings().inputs.remove(&0).unwrap();
        image.kind = ImageKind::Array(4);
        assert_eq!(image.info(0, 1)?.map(f32::from_bits), [0.5, 0.5, 4., 2.]);
        image.kind = ImageKind::Volume(4);
        assert_eq!(image.info(1, 1)?.map(f32::from_bits), [1., 1., 0.5, 2.]);
        assert_eq!(
            image.info(3, 1)?.map(f32::from_bits),
            [f32::INFINITY, f32::INFINITY, f32::INFINITY, 2.]
        );
        assert!(image.info(0, 3).is_err());
        Ok(())
    }
    #[test]
    fn typed_volume_mip_w_offset_and_sliced_dispatch() -> Result<()> {
        let run = |dim, offset, depth, level_len| {
            let mut p = load_program(false, 1);
            for ins in &mut p.instructions {
                match ins.opcode {
                    88 => ins.controls = dim,
                    156 => ins.controls = 5,
                    155 => ins.extra = vec![1, 1, 2],
                    45 => {
                        ins.operands[1].imm[2] = 0;
                        ins.offsets.0[2] = offset;
                    }
                    _ => {}
                }
            }
            let mut views = bindings();
            let src = views.inputs.get_mut(&0).unwrap();
            src.kind = ImageKind::Volume(depth);
            src.levels = vec![
                vec![[1; 4]; 4 * depth as usize],
                (0..level_len).map(|i| [10 + i; 4]).collect(),
            ];
            let dst = views.outputs.get_mut(&0).unwrap();
            dst.kind = ImageKind::Volume(2);
            dst.levels[0].resize(2, [99; 4]);
            dispatch_resources(&p, [1; 3], Bindings::default(), views)
        };
        assert_eq!(run(5, 1, 5, 2)?.images[&0].levels[0], vec![[11; 4]; 2]);
        assert_eq!(run(5, -1, 5, 2)?.images[&0].levels[0], vec![[0; 4]; 2]);
        assert_eq!(run(5, 2, 5, 2)?.images[&0].levels[0], vec![[0; 4]; 2]);
        assert!(run(8, 0, 5, 2).is_err());
        assert!(run(5, 0, 5, 5).is_err());
        Ok(())
    }
    #[test]
    fn typed_load_mip_oob_discard_and_invalid_extents() -> Result<()> {
        for (mip, expected) in [(0, [15; 4]), (1, [1, 2, 3, 4]), (2, [0; 4])] {
            let out = dispatch_resources(
                &load_program(false, mip),
                [1; 3],
                Bindings::default(),
                bindings(),
            )?;
            assert_eq!(out.images[&0].levels[0], vec![expected]);
        }
        let mut bad = bindings();
        bad.inputs.get_mut(&0).unwrap().levels[1].clear();
        assert!(
            dispatch_resources(&load_program(false, 1), [1; 3], Bindings::default(), bad).is_err()
        );
        let mut typed = load_program(false, 0);
        typed.instructions[0].opcode = 156;
        typed.instructions[0].operands[0].ty = Reg::Uav;
        typed.instructions[0].operands[0].indices[0].imm = 1;
        typed.instructions[4].opcode = 163;
        typed.instructions[4].operands[2].ty = Reg::Uav;
        typed.instructions[4].operands[2].indices[0].imm = 1;
        let mut b = bindings();
        let mut src = b.inputs.remove(&0).unwrap();
        src.levels.truncate(1);
        b.outputs.insert(1, src);
        let out = dispatch_resources(&typed, [1; 3], Bindings::default(), b)?;
        assert_eq!(out.images[&0].levels[0], vec![[15; 4]]);
        Ok(())
    }
    #[test]
    fn pixel_load_uses_fourth_component_for_mip() -> Result<()> {
        let shader = crate::Shader {
            program: load_program(true, 1),
            inputs: vec![],
            outputs: vec![],
        };
        let text = shader.to_wgsl(1, &crate::Linkage::default())?.wgsl;
        assert!(
            text.lines()
                .any(|l| l.contains("textureLoad(") && l.contains(".w)")),
            "{text}"
        );
        let module = naga::front::wgsl::parse_str(&text)?;
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)?;
        Ok(())
    }
}
