// SPDX-License-Identifier: MPL-2.0
//! Sample planes for the CPU offscreen color pass. A cleared surface shares
//! storage until coverage diverges. A preview alone cannot recover samples.
use super::*;
use crate::native::gfx::Gfx;
use crysirror_image::color::{linear_to_srgb8, srgb8_to_linear};

pub(crate) const BIND: i64 = 1 << 11;

/// The CPU rasterizer compares increasing depth (near=0), whereas Unity's
/// D3D11 shader view has reversed Z. Keep the shared depth buffer in CPU
/// order even for targets that round to an integer before comparison.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Depth {
    Disabled,
    D16,
    D24,
    D32,
}

impl Depth {
    pub(crate) fn target(e: &Engine, id: i32) -> R<Self> {
        props::with_fields(e, id, |f, _| {
            // Descriptor application stores depth bits for both old and new
            // APIs. A serialized target can instead specify only the format.
            let bits = f.int("m_Depth").unwrap_or_else(|| {
                let format = f.int("m_DepthStencilFormat").unwrap_or(0);
                super::super::format_utility::depth_stencil_bits(format as i32)
                    .0
                    .into()
            });
            match bits {
                ..=0 => Self::Disabled,
                1..=16 => Self::D16,
                17..=24 => Self::D24,
                _ => Self::D32,
            }
        })
    }

    fn unorm_max(self) -> Option<f64> {
        match self {
            Self::D16 => Some(65_535.),
            Self::D24 => Some(16_777_215.),
            Self::D32 | Self::Disabled => None,
        }
    }

    // D3D11.3 §§3.2.3.6, 17.11: round the device depth before testing it.
    // A half-way value rounds up in device Z. Use f64 so the scale and
    // half-unit addition don't discard the low bit of a D24 code.
    fn code(z: f64, max: f64) -> f64 {
        if z.is_nan() {
            return 0.;
        }
        (z.clamp(0., 1.) * max + 0.5).floor()
    }

    pub(crate) fn raster(self, z: f32) -> f32 {
        match self.unorm_max() {
            Some(max) => ((max - Self::code(1. - f64::from(z), max)) / max) as f32,
            None => z,
        }
    }

    /// The legacy SRP Null-device projection has increasing device depth.
    pub(crate) fn raster_forward(self, z: f32) -> f32 {
        match self.unorm_max() {
            Some(max) => (Self::code(f64::from(z), max) / max) as f32,
            None => z,
        }
    }

    pub(crate) fn shader(self, stored: f32) -> f32 {
        // Recover the code before normalizing. 1 - rounded_forward loses
        // precision near the far plane, especially on D24.
        match self.unorm_max() {
            Some(max) => (Self::code(1. - f64::from(stored), max) / max) as f32,
            None => 1. - stored,
        }
    }
}

pub(crate) fn positions(count: usize) -> R<&'static [[f32; 2]]> {
    // D3D standard pattern in sample-index order, Y positive down.
    Ok(match count {
        1 => &[[0., 0.]],
        2 => &[[0.25, 0.25], [-0.25, -0.25]],
        4 => &[
            [-0.125, -0.375],
            [0.375, -0.125],
            [-0.375, 0.125],
            [0.125, 0.375],
        ],
        8 => &[
            [0.0625, -0.1875],
            [-0.0625, 0.1875],
            [0.3125, 0.0625],
            [-0.1875, -0.3125],
            [-0.3125, 0.3125],
            [-0.4375, -0.0625],
            [0.1875, 0.4375],
            [0.4375, -0.4375],
        ],
        _ => return Err(host("unsupported render target sample count")),
    })
}

pub(crate) fn count(e: &Engine, id: i32) -> R<usize> {
    let n = props::get_num(e, id, "m_AntiAliasing", 1.)? as usize;
    Ok(positions(n.max(1))?.len())
}

pub(crate) struct Surface {
    pub(crate) planes: Vec<Pixels>,
    pub(crate) revision: u64,
}

impl Surface {
    pub(crate) fn check(&self, preview: &Pixels, count: usize) -> R<()> {
        if self.planes.len() != count
            || self.revision != preview.revision
            || self.planes.iter().any(|p| {
                (p.width, p.height, p.rgba.len())
                    != (preview.width, preview.height, preview.rgba.len())
            })
        {
            return Err(host("render target samples are stale"));
        }
        Ok(())
    }

    pub(crate) fn resolve(&self, preview: &mut Pixels, srgb: bool) {
        use std::sync::Arc;
        let count = self.planes.len();
        // Clears and full pixel-frequency draws share one RGBA8 backing.
        // Identical samples resolve to that byte in both transfer functions.
        if let Some((first, rest)) = self.planes.split_first()
            && first.rgba.len() == preview.rgba.len()
            && rest.iter().all(|p| Arc::ptr_eq(&first.rgba, &p.rgba))
        {
            preview.rgba = first.rgba.clone();
            return;
        }
        let resolve_byte = |i: usize| {
            if srgb && i % 4 != 3 {
                let sum: f32 = self.planes.iter().map(|p| srgb8_to_linear(p.rgba[i])).sum();
                linear_to_srgb8(sum / count as f32)
            } else {
                let sum: usize = self.planes.iter().map(|p| p.rgba[i] as usize).sum();
                (sum as f32 / count as f32).round_ties_even() as u8
            }
        };
        if let Some(bytes) = Arc::get_mut(&mut preview.rgba) {
            for (i, out) in bytes.iter_mut().enumerate() {
                *out = resolve_byte(i);
            }
        } else {
            // Fully overwrite without copying the old preview out of a reader.
            preview.rgba = (0..preview.rgba.len()).map(resolve_byte).collect();
        }
    }
}

#[cfg(test)]
#[test]
fn shared_resolve_matches_independent_planes_for_every_byte() {
    use std::sync::Arc;
    let input = Pixels {
        width: 256,
        height: 1,
        revision: 7,
        rgba: (0..=255u8).flat_map(|v| [v, 255 - v, v, v]).collect(),
    };
    for count in [2, 4, 8] {
        let mut surface = Surface { planes: vec![input.clone(); count], revision: 7 };
        let mut independent = Surface { planes: surface.planes.clone(), revision: 7 };
        independent.planes[0].rgba = input.rgba.to_vec().into();
        for srgb in [false, true] {
            let mut dst = Pixels {
                width: 256, height: 1, revision: 3, rgba: vec![0; 1024].into(),
            };
            let mut reference = dst.clone();
            independent.resolve(&mut reference, srgb);
            surface.resolve(&mut dst, srgb);
            assert_eq!(dst.rgba, reference.rgba, "samples={count} srgb={srgb}");
            assert!(Arc::ptr_eq(&input.rgba, &dst.rgba));
            assert_eq!(dst.revision, 3);
            Arc::make_mut(&mut dst.rgba)[3] = 77;
            assert_eq!(surface.planes[0].rgba[3], 0);
        }
        Arc::make_mut(&mut surface.planes[0].rgba)[0] = 255;
        assert_eq!(input.rgba[0], 0);
    }
}

#[cfg(test)]
#[test]
fn divergent_resolve_preserves_snapshots_and_linear_alpha() {
    use std::sync::Arc;
    let black = Pixels { width: 1, height: 1, revision: 1, rgba: vec![0; 4].into() };
    let mut surface = Surface { planes: vec![black.clone(); 2], revision: 1 };
    Arc::make_mut(&mut surface.planes[1].rgba).copy_from_slice(&[255, 0, 255, 253]);
    let mut dst = black.clone();
    surface.resolve(&mut dst, true);
    assert_eq!(&*dst.rgba, &[188, 0, 188, 126]);
    assert_eq!(&*black.rgba, &[0; 4]);
    let address = dst.rgba.as_ptr();
    surface.resolve(&mut dst, false);
    assert_eq!(dst.rgba.as_ptr(), address);
    assert_eq!(&*dst.rgba, &[128, 0, 128, 126]);
    assert_eq!(&*surface.planes[1].rgba, &[255, 0, 255, 253]);
}

/// Only for a new allocation or a whole-surface clear. In either case all
/// samples really do have the same value, even at the edge of a triangle.
pub(crate) fn initialize(g: &mut Gfx, id: i32, n: usize) {
    g.offscreen_samples.remove(&id);
    if n > 1 {
        let p = &g.textures[&id];
        g.offscreen_samples.insert(
            id,
            Surface {
                planes: vec![p.clone(); n],
                revision: p.revision,
            },
        );
    }
}

/// A full-surface pixel-frequency pass covers every sample identically.
pub(crate) fn replace_color(g: &mut Gfx, id: i32) {
    if let Some(surface) = g.offscreen_samples.get_mut(&id) {
        let preview = &g.textures[&id];
        surface.planes.fill(preview.clone());
        surface.revision = preview.revision;
    }
}

pub(crate) fn srgb_format(e: &Engine, id: i32) -> R<bool> {
    props::with_fields(e, id, |f, _| {
        f.int("m_Flags").unwrap_or(0) & SRGB != 0
            || super::super::compute::textures::graphics_format(f) == 4
    })
}

pub(in crate::native::bind) fn resolve_to(e: &Engine, id: i32, destination: Option<i32>) -> R<()> {
    let n = count(e, id)?;
    let dst = destination.unwrap_or(id);
    if n == 1 {
        return Err(host("resolve requires a multisampled source"));
    }
    if dst != id && (count(e, dst)? != 1 || !is_render_texture(e.world()?.obj(dst)?.class)) {
        return Err(host(
            "resolve requires a single-sample RenderTexture destination",
        ));
    }
    let layout = |target| {
        props::with_fields(e, target, |f, _| {
            (
                f.int("m_Width"),
                f.int("m_Height"),
                f.int("m_Dimension").unwrap_or(2),
                super::super::compute::textures::graphics_format(f),
                f.int("m_Flags").unwrap_or(0) & SRGB,
            )
        })
    };
    let desc = layout(id)?;
    if desc != layout(dst)? || desc.2 != 2 || !matches!(desc.3, 4 | 8) {
        return Err(host("resolve requires matching 2D RGBA8 targets"));
    }
    ensure_pixels(e, id)?;
    ensure_pixels(e, dst)?;
    let srgb = e.settings()?.quality.color_space == 1 && srgb_format(e, id)?;
    let mut guard = e.gfx()?;
    let g = &mut *guard;
    let revision = g.revision();
    let samples = g
        .offscreen_samples
        .get_mut(&id)
        .ok_or_else(|| host("missing render target samples"))?;
    samples.check(&g.textures[&id], n)?;
    let preview = g.textures.get_mut(&dst).unwrap();
    samples.resolve(preview, srgb);
    preview.revision = revision;
    if dst == id {
        samples.revision = revision;
    }
    g.mip_chains.remove(&dst);
    Ok(())
}

pub(crate) fn bind_samples(e: &Engine, id: i32) -> R<bool> {
    props::with_fields(e, id, |f, _| {
        f.int("m_BindTextureMS").unwrap_or(0) != 0 || f.int("m_Flags").unwrap_or(0) & BIND != 0
    })
}
pub(in crate::native::bind) fn supported(desc: &[(&str, i64)]) -> i32 {
    let value = |name, default| {
        desc.iter()
            .find(|(k, _)| *k == name)
            .map_or(default, |(_, n)| *n)
    };
    let width = value("m_Width", 0);
    let height = value("m_Height", 0);
    let requested = value("m_AntiAliasing", 1);
    // Only advertise actual CPU raster color surfaces. Array, volume, UAV
    // and unsupported typed formats require a single-sample allocation.
    if !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || value("m_Dimension", 2) != 2
        || value("m_VolumeDepth", 1) != 1
        || value("m_Flags", 0) & 16 != 0
        || !matches!(value("m_GraphicsFormat", 0), 4 | 8)
    {
        return 1;
    }
    let bytes = width as u64 * height as u64 * 4;
    [8, 4, 2]
        .into_iter()
        .find(|&samples| {
            i64::from(samples) <= requested
                && bytes * samples as u64 <= crysirror_core::limits::LARGE_ASSET_BYTES
        })
        .unwrap_or(1)
}
