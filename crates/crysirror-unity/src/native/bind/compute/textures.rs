// SPDX-License-Identifier: MPL-2.0
//! Typed compute texture bindings are local to a shader and kernel. A global
//! name resolves at dispatch, including when a CommandBuffer changes it.
use crate::native::{
    Engine, R,
    bind::{material, props, rendertexture},
    gfx::Pixels,
    host,
};
use crate::native::bind::material::volume::{CUBE_CLASS, CUBE_ARRAY_CLASS};
use crysirror_dotnet::clr::Value;
use crysirror_dxbc::compute as cs;
use std::sync::Arc;

pub(in crate::native::bind) mod shadow;

#[derive(Clone, Copy)]
pub(crate) enum Binding {
    Direct { id: i32, mip: i32, element: i32 },
    Global(i32),
}
impl Binding {
    pub(crate) fn references(&self, target: i32) -> bool {
        matches!(self,Self::Direct{id,..} if *id==target)
    }
}

pub(in crate::native::bind) fn set(e: &Engine, a: &[Value], target: Option<i32>) -> R<()> {
    let shader = e.world()?.id(&a[0])?;
    let key = (shader, a[1].as_i32()?, a[2].as_i32()?);
    let mip = a.get(4).map(Value::as_i32).transpose()?.unwrap_or(0);
    // The older Texture overload has no RenderTextureSubElement. It uses
    // the texture's default view, not an explicit request for Color.
    let element = a.get(5).map(Value::as_i32).transpose()?.unwrap_or(3);
    let mut g = e.gfx()?;
    if let Some(id) = target {
        g.compute_textures
            .insert(key, Binding::Direct { id, mip, element });
    } else {
        g.compute_textures.remove(&key);
    }
    Ok(())
}
pub(in crate::native::bind) fn set_global(e: &Engine, a: &[Value]) -> R<()> {
    let shader = e.world()?.id(&a[0])?;
    e.gfx()?.compute_textures.insert(
        (shader, a[1].as_i32()?, a[2].as_i32()?),
        Binding::Global(a[3].as_i32()?),
    );
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Level {
    revision: u64,
    width: u32,
    height: u32,
    kind: cs::ImageKind,
    channels: u8,
    // A single texel represents a uniform full-target clear.
    pixels: Arc<Vec<[u32; 4]>>,
    encoding: cs::Encoding,
}

fn rgba(p: [u32; 4]) -> [u8; 4] {
    p.map(|x| (f32::from_bits(x).clamp(0., 1.) * 255.).round_ties_even() as u8)
}

fn unpack(p: &Pixels) -> Vec<[u32; 4]> {
    p.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| v.map(|x| (f32::from(x) / 255.).to_bits()))
        .collect()
}

pub(in crate::native::bind) fn graphics_format(f: &crate::managed::Fields) -> i64 {
    f.int("m_GraphicsFormat")
        .or_else(|| f.int("m_ColorFormat"))
        .unwrap_or_else(|| match f.int("m_Format") {
            Some(2) => 48,
            Some(13) => 46,
            Some(15) => 45,
            Some(11) => 52,
            Some(12) => 50,
            Some(14) => 49,
            Some(17) => 44,
            Some(18) => 42,
            Some(19) => 41,
            Some(0 | 7) | None => 8,
            _ => -1,
        })
}

fn integer(encoding: cs::Encoding) -> bool {
    matches!(encoding, cs::Encoding::Uint | cs::Encoding::Sint)
}

fn color_layout(fmt: i64, flags: i64) -> Option<(cs::Encoding, u8)> {
    if flags & 4 != 0 {
        return None;
    }
    Some(match fmt {
        8 => (cs::Encoding::Unorm8, 4),
        37 | 38 | 40 => (cs::Encoding::Uint, (fmt - 36) as u8),
        41 | 42 | 44 => (cs::Encoding::Sint, (fmt - 40) as u8),
        45 | 46 | 48 => (cs::Encoding::Half, (fmt - 44) as u8),
        49 | 50 | 52 => (cs::Encoding::Float, (fmt - 48) as u8),
        _ => return None,
    })
}

fn image_kind(dim: i64, depth: i64) -> Option<cs::ImageKind> {
    match dim {
        2 => Some(cs::ImageKind::Plane),
        3 if (1..=2048).contains(&depth) => Some(cs::ImageKind::Volume(depth as u32)),
        5 if (1..=2048).contains(&depth) => Some(cs::ImageKind::Array(depth as u32)),
        _ => None,
    }
}

impl Level {
    pub(in crate::native::bind) fn clear(e: &Engine, id: i32, color: [f32; 4]) -> R<Option<Self>> {
        props::with_fields(e, id, |f, _| {
            let flags = f.int("m_Flags").unwrap_or(0);
            let (encoding, channels) = color_layout(graphics_format(f), flags)?;
            let kind = image_kind(
                f.int("m_Dimension").unwrap_or(2),
                f.int("m_VolumeDepth").unwrap_or(1),
            )?;
            if kind == cs::ImageKind::Plane && encoding == cs::Encoding::Unorm8 {
                return None;
            }
            let mut p = color.map(|x| match encoding {
                cs::Encoding::Uint => x as u32,
                cs::Encoding::Sint => x as i32 as u32,
                _ => encoding.encode(x.to_bits()),
            });
            if channels < 4 {
                p[channels as usize..].fill(0);
                p[3] = if integer(encoding) { 1 } else { 1f32.to_bits() };
            }
            Some(Self {
                revision: 0,
                width: 0,
                height: 0,
                kind,
                channels,
                pixels: Arc::new(vec![p]),
                encoding,
            })
        })
    }
    pub(in crate::native::bind) fn with_preview(mut self, p: &Pixels) -> Self {
        self.width = p.width;
        self.height = p.height;
        self.revision = p.revision;
        self
    }

    /// Preserve full range when reading a floating-point UAV. Convert to
    /// the renderer's display encoding only for explicitly lower-bit reads.
    pub(in crate::native::bind) fn capture(
        &self,
        region: Option<[i32; 6]>,
        format: Option<i32>,
    ) -> R<Option<(Vec<Vec<u8>>, [i32; 3])>> {
        let (w, h, d) = (
            self.width as i32,
            self.height as i32,
            self.kind.depth() as i32,
        );
        let [x, rw, y, rh, z, depth] = region.unwrap_or([0, w, 0, h, 0, d]);
        if [(x, rw, w), (y, rh, h), (z, depth, d)]
            .iter()
            .any(|&(a, n, m)| a < 0 || n <= 0 || a > m - n)
        {
            return Ok(None);
        }
        let fmt = format.unwrap_or(match self.channels {
            _ if self.encoding == cs::Encoding::Unorm8 => 4,
            _ if self.encoding == cs::Encoding::Half => 15 + self.channels.ilog2() as i32,
            1 => 18,
            2 => 19,
            _ => 20,
        });
        let size = (rw as usize)
            .checked_mul(rh as usize)
            .and_then(|n| n.checked_mul(depth as usize))
            .and_then(|n| n.checked_mul(16));
        if size.is_none_or(|bytes| bytes > 128 * 1024 * 1024) {
            return Err(host("compute texture readback too large"));
        }
        let mut result = Vec::new();
        for layer in z..z + depth {
            let mut block = Vec::new();
            for row in y..y + rh {
                let start = (layer as usize * h as usize + (h - 1 - row) as usize) * w as usize
                    + x as usize;
                for index in start..start + rw as usize {
                    let p = self.pixels[if self.pixels.len() == 1 { 0 } else { index }];
                    if integer(self.encoding) && format.is_none() {
                        for word in &p[..self.channels as usize] {
                            block.extend_from_slice(&word.to_le_bytes());
                        }
                        continue;
                    }
                    let p = match self.encoding {
                        cs::Encoding::Uint => p.map(|v| (v as f32).to_bits()),
                        cs::Encoding::Sint => p.map(|v| (v as i32 as f32).to_bits()),
                        _ => p,
                    };
                    match fmt {
                        18..=20 => {
                            for word in &p[..1usize << (fmt - 18)] {
                                block.extend(word.to_le_bytes());
                            }
                        }
                        15..=17 => {
                            for word in &p[..1usize << (fmt - 15)] {
                                block.extend(
                                    half::f16::from_f32(f32::from_bits(*word)).to_le_bytes(),
                                );
                            }
                        }
                        _ => block.extend(rgba(p)),
                    }
                }
            }
            result.push(if matches!(fmt, 15..=20) {
                block
            } else {
                material::textures::encode_texels(&block, fmt)?
            });
        }
        Ok(Some((result, [rw, rh, depth])))
    }
}

pub(in crate::native::bind) fn stored(e: &Engine, id: i32, mip: i32) -> R<Option<Level>> {
    let g = e.gfx()?;
    let Some(chain) = g.mip_chains.get(&id) else {
        return Ok(None);
    };
    let p = if mip == 0 {
        g.textures.get(&id)
    } else {
        chain.published.get(&(mip as u32))
    };
    Ok(chain
        .compute_levels
        .get(&(mip as u32))
        .filter(|s| p.is_some_and(|p| p.revision == s.revision))
        .cloned())
}

pub(super) struct View {
    id: i32,
    mip: i32,
    kind: cs::ImageKind,
    channels: u8,
    encoding: cs::Encoding,
    render: bool,
    element: i32,
}

fn depth_only(f: &crate::managed::Fields) -> bool {
    // RenderTextureFormat.Depth / Shadowmap in 2017.4 and 2018.2.
    // A color RT with a depth buffer still defaults to its color SRV.
    match f.int("m_GraphicsFormat").or_else(|| f.int("m_ColorFormat")) {
        Some(0) => true, // GraphicsFormat.None: attachment checked below.
        Some(format) => super::super::format_utility::depth_stencil_bits(format as i32).0 > 0,
        None => matches!(f.int("m_Format"), Some(1 | 3)),
    }
}

#[test]
fn default_depth_view_is_selected_by_target_format_not_depth_bits() {
    use crate::managed::Value as M;
    let mut f = rendertexture::defaults(2, 1);
    assert!(!depth_only(&f)); // color with a D24/S8 attachment
    for (legacy, expected) in [(1, true), (3, true), (11, false)] {
        props::set_field(&mut f, "m_Format", M::Int(legacy));
        assert_eq!(depth_only(&f), expected);
    }
    for (format, expected) in [(0, true), (92, true), (95, false), (8, false)] {
        props::set_field(&mut f, "m_GraphicsFormat", M::Int(format));
        assert_eq!(depth_only(&f), expected);
    }
}

pub(super) enum Multisample {
    Color(cs::Image),
    Attachment(cs::Attachment),
}

impl View {
    pub(super) fn resolve(
        e: &Engine,
        shader: i32,
        kernel: i32,
        key: &str,
        dim: i64,
        out: bool,
    ) -> R<Self> {
        let (id, mip, element) = {
            let mut g = e.gfx()?;
            let pid = g.property_id(key);
            match g
                .compute_textures
                .get(&(shader, kernel, pid))
                .copied()
                .unwrap_or(Binding::Global(pid))
            {
                Binding::Direct { id, mip, element } => (id, mip, element),
                Binding::Global(prop) => {
                    let name = g
                        .registered_property_name(prop)
                        .ok_or_else(|| host("unknown global texture property"))?;
                    let (texture, element) = g.global_textures.view(name)
                        .ok_or_else(|| host(format!("unbound compute texture {key}")))?;
                    (texture, 0, element)
                }
            }
        };
        if !(0..=3).contains(&element) || (out && matches!(element, 1 | 2)) {
            return Err(host("invalid compute texture element"));
        }
        let class = e.world()?.obj(id)?.class;
        let render = rendertexture::is_render_texture(class);
        let (dimension, layers, flags, samples, fmt, element) = props::with_fields(e, id, |f, _| {
            (
                f.int("m_Dimension").unwrap_or(match class {
                    117 => 3,
                    CUBE_CLASS => 4,
                    187 => 5,
                    CUBE_ARRAY_CLASS => 6,
                    _ => 2,
                }),
                f.int("m_CubemapCount")
                    .or_else(|| f.int("m_VolumeDepth"))
                    .or_else(|| f.int("m_Depth"))
                    .unwrap_or(1),
                f.int("m_Flags").unwrap_or(0),
                f.int("m_AntiAliasing").unwrap_or(1),
                graphics_format(f),
                if element == 3 && render && depth_only(f) { 1 } else { element },
            )
        })?;
        if !(matches!(dim, 2 | 3 | 5) || (!out && matches!(dim, 4 | 6)))
            || dim != dimension
            || (samples > 1 && (!render || out || !(dim == 2 || (dim == 5 && layers == 1))
                || !matches!(samples, 2 | 4 | 8)))
            || (!render && !matches!((class, dimension), (28, 2) | (117, 3) | (187, 5)
                | (CUBE_CLASS, 4) | (CUBE_ARRAY_CLASS, 6)))
        {
            return Err(host(format!(
                "unsupported compute texture dimension for {key}"
            )));
        }
        if out && (!render || flags & 16 == 0) {
            return Err(host(format!("compute output {key} needs random write")));
        }
        let (encoding, channels) = if matches!(element, 1 | 2) {
            if !render || !(dim == 2 || (dim == 5 && layers == 1)) || mip != 0 {
                return Err(host("depth/stencil requires a base 2D render target view"));
            }
            if element == 1 {
                if rendertexture::msaa::Depth::target(e, id)? == rendertexture::msaa::Depth::Disabled {
                    return Err(host("missing compute depth attachment"));
                }
                (cs::Encoding::Float, 1)
            } else {
                if !rendertexture::has_stencil(e, id)? {
                    return Err(host("missing compute stencil attachment"));
                }
                // D3D11 X24_TYPELESS_G8_UINT / X32_TYPELESS_G8X24_UINT.
                (cs::Encoding::Uint, 2)
            }
        } else if render && samples > 1 && matches!(fmt, 4 | 8)
            && rendertexture::msaa::bind_samples(e, id)?
        {
            (cs::Encoding::Unorm8, 4)
        } else if render {
            color_layout(fmt, flags)
                .ok_or_else(|| host(format!("unsupported render texture format {fmt} for {key}")))?
        } else {
            (cs::Encoding::Unorm8, 4)
        };
        let kind = match dim {
            4 => cs::ImageKind::Cube,
            6 if !render && (1..=341).contains(&layers) => cs::ImageKind::CubeArray(layers as u32),
            _ => image_kind(dim, layers).ok_or_else(|| host("invalid compute texture depth"))?,
        };
        // Unity binds the full SRV for reads. mipLevel selects a UAV view.
        let mip = if out { mip } else { 0 };
        if mip < 0 || mip >= material::mips::count(e, id)? {
            return Err(host("compute mip outside texture"));
        }
        Ok(Self {
            id,
            mip,
            kind,
            channels,
            encoding,
            render,
            element,
        })
    }

    pub(super) fn resource(&self) -> (i32, i32) {
        (self.id, self.mip)
    }
    // Single-sample SRVs use regular texels. MSAA depth and stencil retain
    // the renderer's plane layout and expand only when ld_ms reads a lane.
    fn attachment(&self, e: &Engine, n: usize, budget: &mut usize) -> R<cs::Image> {
        let id = self.id;
        let depth_format = rendertexture::msaa::Depth::target(e, id)?;
        let g = e.gfx()?;
        let p = g.textures.get(&id).ok_or_else(|| host("missing render texture allocation"))?;
        let plane = p.width as usize * p.height as usize;
        let len = rendertexture::sample_len(p.width, p.height, n)?;
        *budget = len.checked_mul(16).and_then(|bytes| budget.checked_sub(bytes))
            .ok_or_else(||host("software dispatch scratch limit"))?;
        let z = g.offscreen_depth.get(&id);
        let stencil = g.offscreen_stencil.get(&id);
        if (self.element == 1 && z.is_some_and(|v| v.len() != len))
            || (self.element == 2 && stencil.is_some_and(|v| v.len() != len)) {
            return Err(host("inconsistent depth/stencil attachment extent"));
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| host("depth/stencil snapshot allocation"))?;
        for pixel in 0..plane {
            for sample in 0..n {
                let k = sample * plane + pixel;
                data.push(if self.element == 2 {
                    [0, stencil.map_or(0, |v| u32::from(v[k])), 0, 1]
                } else {
                    [depth_format.shader(z.map_or(1., |v| v[k])).to_bits(), 0, 0, 1f32.to_bits()]
                });
            }
        }
        Ok(cs::Image {
            width: p.width, height: p.height, kind: self.kind, encoding: self.encoding,
            channels: self.channels, levels: vec![data],
        })
    }
    fn compact_attachment(&self, e: &Engine, n: usize, budget: &mut usize) -> R<cs::Attachment> {
        let id = self.id;
        let depth = rendertexture::msaa::Depth::target(e, id)?;
        let g = e.gfx()?;
        let p = g.textures.get(&id).ok_or_else(|| host("missing render texture allocation"))?;
        let len = rendertexture::sample_len(p.width, p.height, n)?;
        let bytes = if self.element == 2 { 1 } else { std::mem::size_of::<f32>() };
        let remaining = len.checked_mul(bytes).and_then(|b| budget.checked_sub(b))
            .ok_or_else(|| host("software dispatch scratch limit"))?;
        let samples = if self.element == 2 {
            let mut data = Vec::new();
            let plane = g.offscreen_stencil.get(&id);
            if plane.is_some_and(|v| v.len() != len) {
                return Err(host("inconsistent stencil attachment extent"));
            }
            data.try_reserve_exact(len).map_err(|_| host("stencil snapshot allocation"))?;
            match plane {
                Some(v) => data.extend_from_slice(v),
                None => data.resize(len, 0),
            }
            cs::AttachmentSamples::Stencil(data)
        } else {
            let mut data = Vec::new();
            let plane = g.offscreen_depth.get(&id);
            if plane.is_some_and(|v| v.len() != len) {
                return Err(host("inconsistent depth attachment extent"));
            }
            data.try_reserve_exact(len).map_err(|_| host("depth snapshot allocation"))?;
            match plane {
                Some(v) => data.extend(v.iter().map(|&z| depth.shader(z))),
                None => data.resize(len, depth.shader(1.)),
            }
            cs::AttachmentSamples::Depth(data)
        };
        *budget = remaining;
        Ok(cs::Attachment { width: p.width, height: p.height, kind: self.kind, samples })
    }

    pub(super) fn snapshot_ms(
        &self, e: &Engine, budget: &mut usize,
    ) -> R<(Multisample, Vec<[f32; 2]>)> {
        use rendertexture::msaa;
        let id = self.id;
        let n = msaa::count(e, id)?;
        if n == 1 || !self.render || !matches!(self.kind, cs::ImageKind::Plane | cs::ImageKind::Array(1))
            || self.mip != 0 || !msaa::bind_samples(e, id)? {
            return Err(host("multisampled reads require a bound MSAA surface"));
        }
        let positions = msaa::positions(n)?;
        if matches!(self.element, 1 | 2) {
            return Ok((Multisample::Attachment(self.compact_attachment(e, n, budget)?), positions.to_vec()));
        }
        if self.encoding != cs::Encoding::Unorm8 || self.channels != 4 {
            return Err(host("multisampled color reads require RGBA8"));
        }
        let srgb = e.settings()?.quality.color_space == 1 && msaa::srgb_format(e, id)?;
        let g = e.gfx()?;
        let preview = g.textures.get(&id).ok_or_else(|| host("missing MSAA render texture"))?;
        let surface = g.offscreen_samples.get(&id).ok_or_else(|| host("missing MSAA color samples"))?;
        surface.check(preview, n)?;
        let texels = preview.width as usize * preview.height as usize;
        let len = texels.checked_mul(n).ok_or_else(|| host("multisample extent"))?;
        *budget = len.checked_mul(16).and_then(|bytes| budget.checked_sub(bytes))
            .ok_or_else(|| host("software dispatch scratch limit"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| host("multisample snapshot allocation"))?;
        for k in 0..texels {
            for plane in &surface.planes {
                let rgba = plane.rgba.as_chunks::<4>().0[k];
                data.push(std::array::from_fn(|c| {
                    if srgb && c < 3 {
                        crysirror_image::color::srgb8_to_linear(rgba[c]).to_bits()
                    } else {
                        (f32::from(rgba[c]) / 255.).to_bits()
                    }
                }));
            }
        }
        Ok((Multisample::Color(cs::Image {
            width: preview.width,
            height: preview.height,
            kind: self.kind,
            encoding: self.encoding,
            channels: self.channels,
            levels: vec![data],
        }), positions.to_vec()))
    }
    pub(super) fn snapshot(&self, e: &Engine, out: bool, budget: &mut usize) -> R<cs::Image> {
        let id = self.id;
        if matches!(self.element, 1 | 2) {
            if out || rendertexture::msaa::count(e, id)? != 1 {
                return Err(host("depth/stencil view requires matching read-only sample layout"));
            }
            return self.attachment(e, 1, budget);
        }
        let count = if out {
            1
        } else {
            material::mips::count(e, id)?
        };
        if !(1..=32).contains(&count) {
            return Err(host("compute texture mip count"));
        }
        let mut levels = Vec::new();
        let (mut width, mut height) = (0, 0);
        for mip in self.mip..self.mip + count {
            let (w, h) = material::mips::size(e, id, mip)?;
            if !(1..=8192).contains(&w) || !(1..=8192).contains(&h) {
                return Err(host("compute texture extent"));
            }
            let kind = self.kind.at_mip(mip as u32);
            let n = (w as usize * h as usize)
                .checked_mul(kind.depth() as usize)
                .ok_or_else(|| host("image extent overflow"))?;
            *budget = budget
                .checked_sub(
                    n.checked_mul(16)
                        .ok_or_else(|| host("image extent overflow"))?,
                )
                .ok_or_else(|| host("software dispatch scratch limit"))?;
            if mip == self.mip {
                width = w as u32;
                height = h as u32;
            }
            let pixels = if matches!(kind, cs::ImageKind::Cube | cs::ImageKind::CubeArray(_)) {
                if w != h || out {
                    return Err(host("expected square read-only cube faces"));
                }
                crate::native::render::static_world::programs::sky::ambient::compute_level(
                    e, id, mip, w as usize, kind.depth() as usize,
                ).map_err(|err| host(format!("compute cube {id} mip {mip}: {err}")))?
            } else if let Some(old) = stored(e, id, mip)? {
                if old.encoding != self.encoding
                    || old.kind != kind
                    || old.channels != self.channels
                    || old.width != w as u32
                    || old.height != h as u32
                {
                    return Err(host("stale compute texture descriptor"));
                }
                if old.pixels.len() == 1 {
                    vec![old.pixels[0]; n]
                } else {
                    old.pixels.as_ref().clone()
                }
            } else if !self.render && self.kind != cs::ImageKind::Plane {
                let g = e.gfx()?;
                let (extent, p) = g
                    .volumes
                    .get(&id)
                    .and_then(|v| v.published_level(mip))
                    .ok_or_else(|| host("missing published texture slices"))?;
                if extent != [w as usize, h as usize, kind.depth() as usize] || p.len() != n {
                    return Err(host("stale compute texture extent"));
                }
                p.iter()
                    .map(|v| v.map(|x| (f32::from(x) / 255.).to_bits()))
                    .collect()
            } else if self.render && out {
                // A dispatch can still fail after binding. Do not allocate or
                // invalidate the live target before the kernel succeeds.
                let g = e.gfx()?;
                let preview = if mip == 0 {
                    g.textures.get(&id)
                } else {
                    g.mip_chains
                        .get(&id)
                        .and_then(|c| c.published.get(&(mip as u32)))
                };
                match preview {
                    None => vec![[0; 4]; n],
                    Some(p) if self.kind == cs::ImageKind::Plane && !integer(self.encoding) => unpack(p),
                    Some(p) if p.rgba.iter().all(|&b| b == 0) => vec![[0; 4]; n],
                    _ => return Err(host("missing render texture slices")),
                }
            } else {
                if integer(self.encoding) {
                    return Err(host("missing typed integer storage"));
                }
                if self.kind != cs::ImageKind::Plane {
                    return Err(host("missing render texture slices"));
                }
                let p = material::mips::published(e, id, mip)?;
                unpack(&p)
            };
            levels.push(pixels);
        }
        Ok(cs::Image {
            width,
            height,
            kind: self.kind.at_mip(self.mip as u32),
            channels: self.channels,
            encoding: self.encoding,
            levels,
        })
    }

    pub(super) fn publish(self, e: &Engine, mut image: cs::Image) -> R<()> {
        let mut data = image
            .levels
            .pop()
            .ok_or_else(|| host("empty image result"))?;
        let (width, height) = (image.width, image.height);
        if self.channels < 4 {
            for pixel in &mut data {
                pixel[self.channels as usize..].fill(0);
                pixel[3] = if integer(self.encoding) { 1 } else { 1f32.to_bits() };
            }
        }
        let p = Pixels {
            width,
            height,
            rgba: data[..width as usize * height as usize]
                .iter()
                .copied()
                .flat_map(|p| match self.encoding {
                    cs::Encoding::Uint => p.map(|x| x.min(255) as u8),
                    cs::Encoding::Sint => p.map(|x| (x as i32).clamp(0, 255) as u8),
                    _ => rgba(p),
                })
                .collect::<Vec<_>>()
                .into(),
            revision: 0,
        };
        let mip = self.mip as u32;
        if mip > 0 {
            rendertexture::ensure_pixels(e, self.id)?;
        }
        material::mips::copy_levels(e, self.id, vec![(mip, p)])?;
        if self.kind != cs::ImageKind::Plane || self.encoding != cs::Encoding::Unorm8 {
            let mut g = e.gfx()?;
            let revision = if mip == 0 {
                g.textures[&self.id].revision
            } else {
                g.mip_chains[&self.id].published[&mip].revision
            };
            g.mip_chains
                .entry(self.id)
                .or_default()
                .compute_levels
                .insert(
                    mip,
                    Level {
                        width,
                        height,
                        revision,
                        kind: self.kind.at_mip(self.mip as u32),
                        channels: self.channels,
                        pixels: Arc::new(data),
                        encoding: self.encoding,
                    },
                );
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests;
