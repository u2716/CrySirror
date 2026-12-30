// SPDX-License-Identifier: MPL-2.0
//! Albedo portion of the layered eye graph. Bake in texture space at normal
//! incidence. View-dependent parallax and screen-space reflections remain
//! outside the mapped PBR path.
use super::{Engine, MeshData, Pixels, UnityMaterial, material, world6};
use anyhow::{Context, Result};
use crysirror_image::{ImageSurface, color::srgb8_transfer, mip_sampler::Sampler};
use glam::{Vec2, Vec3, Vec4, Vec4Swizzles};
use std::fmt::Write;

#[derive(Debug)]
pub(super) struct Layers {
    ids: [i32; 3],
    colors: [Vec4; 5],
    iris: Vec4,
    pupil: Vec4,
    offset: Vec2,
    highlight: Vec4,
    rotation: f32,
    smoothness: f32,
}

impl Layers {
    pub(super) fn read(m: &UnityMaterial) -> Option<Self> {
        if !m.shader.starts_with("Shader Graphs/") {
            return None;
        }
        let texture = |n| i32::try_from(m.texture(n)?.texture.path_id).ok();
        let vector = |n| m.color(n).map(Vec4::from_array);
        let color = |n| m.color(n).map(world6::linear_color).map(Vec4::from_array);
        Some(Self {
            ids: [
                texture("_Texture2")?,
                texture("_Texture3")?,
                texture("_Texture4")?,
            ],
            colors: [
                color("_Color")?,
                color("_Color2")?,
                color("_Color3")?,
                color("_Color4")?,
                color("__BaseColor")?,
            ],
            iris: vector("_texture2uv")?,
            pupil: vector("_texture3uv")?,
            offset: vector("_eyebaseoffset")?.xy(),
            highlight: vector("_Texture4UV")?,
            rotation: m.float("_Texture4Rotator")?,
            smoothness: m.float("_Smoothness")?,
        })
    }

    pub(super) fn key(
        &self,
        key: &mut String,
        revision: Option<&dyn Fn(i32) -> Result<u64>>,
    ) -> Result<()> {
        write!(key, ":eye:{self:?}")?;
        for id in self.ids {
            write!(
                key,
                ":{}",
                revision.map(|f| f(id)).transpose()?.unwrap_or_default()
            )?;
        }
        Ok(())
    }

    fn uv(&self, uv: Vec2, light_uv: Vec2, rotation: Vec2) -> [Vec2; 3] {
        let shift = self.iris.zw() + self.offset;
        let scale = self.iris.xy();
        let iris = uv * scale + shift - (scale - Vec2::ONE) * Vec2::new(0.5, 0.44);
        let pupil_scale = scale * self.pupil.xy() * self.pupil.z;
        let pupil = (uv - Vec2::splat(0.5)) * pupil_scale
            + Vec2::splat(0.5)
            + shift * self.pupil.xy() * self.pupil.z;
        let light = rotation.rotate(light_uv + self.highlight.zw() - Vec2::splat(0.5))
            * self.highlight.xy()
            + Vec2::splat(0.5);
        [iris, pupil, light]
    }

    fn composite(&self, base: Vec3, iris: Vec4, pupil: Vec4, light: Vec4) -> Vec3 {
        let [white, tint, black, glint, overall] = self.colors;
        // Iris RGB is packed data: R is a value ramp, B is coverage.
        let value = iris.x * iris.z;
        let t = value.clamp(1e-6, 0.999999);
        let pigment = tint.truncate() * value;
        let mixed = if t >= 0.5 {
            pigment / (2. * (1. - t))
        } else {
            Vec3::ONE - (Vec3::ONE - pigment) / (2. * t)
        };
        let colored = pigment.lerp(mixed.clamp(Vec3::ZERO, Vec3::splat(2.)), value);
        let sclera = base * white.truncate();
        let rgb = sclera
            .lerp(colored, iris.z * tint.w)
            .lerp(black.truncate(), pupil.w * black.w);
        let strength = light.x * glint.w;
        let shine = glint.truncate() * (2. * strength);
        ((rgb.lerp(shine, strength * self.smoothness) + shine) * overall.truncate())
            .clamp(Vec3::ZERO, Vec3::ONE)
    }

    pub(super) fn bake(&self, e: &Engine, img: &mut ImageSurface, data: &MeshData) -> Result<()> {
        let load = |id| -> Result<Pixels> {
            let p: Pixels = material::model_pixels(e, id)?
                .with_context(|| format!("missing eye layer {id}"))?;
            Ok(p)
        };
        let [a, b, c] = self.ids;
        let layers = [load(a)?, load(b)?, load(c)?];
        let mut samplers = Vec::with_capacity(3);
        for (id, layer) in self.ids.into_iter().zip(&layers) {
            let mut s = Sampler::from_rgba8(layer.width, layer.height, &layer.rgba)?;
            (s.wrap, s.filter, s.bias, s.srgb) =
                crate::native::bind::graphics::offscreen::sampling(e, id)?;
            samplers.push(s);
        }
        let transfer = srgb8_transfer();
        let rotation = Vec2::from_angle(self.rotation * std::f32::consts::PI);
        super::coverage::bake_with_uv(img, Some(data), |_, uv, secondary, pixels| {
            for (k, pixel) in pixels.iter_mut().enumerate() {
                let uv = Vec2::from_array(uv[k]);
                let coords = self.uv(uv, Vec2::from_array(secondary[k]), rotation);
                let [iris, pupil, glint] = std::array::from_fn(|k| {
                    Vec4::from_array(samplers[k].sample(coords[k].to_array(), [0.; 2], [0.; 2]))
                });
                let base = Vec3::from_array(std::array::from_fn(|k| transfer.decode(pixel[k])));
                let rgb = self.composite(base, iris, pupil, glint);
                pixel[..3].copy_from_slice(&rgb.to_array().map(|x| transfer.encode(x)));
            }
        });
        Ok(())
    }
}

// Rasterize TEXCOORD1 in base-map space, preserving original triangle
// order for overlapping UV islands. The output only owns this row band.
pub(super) fn secondary_rows(
    data: &MeshData, width: usize, height: usize, start_y: usize, end_y: usize,
) -> Vec<Vec2> {
    if data.uv[1].is_empty() || data.uv[0].len() != data.uv[1].len() {
        return vec![];
    }
    let mut out = vec![Vec2::ZERO; width * (end_y - start_y)];
    let size = Vec2::new(width as f32, height as f32);
    for sub in &data.submeshes {
        let Some(triangles) = sub.triangles() else { continue };
        for tri in triangles {
            let indices = tri.map(|i| (i as usize).saturating_add(sub.base_vertex as usize));
            if indices.iter().any(|&i| i >= data.uv[0].len()) {
                continue;
            }
            let [a, b, c] = indices.map(|i| {
                let p = data.uv[0][i];
                Vec2::new(p.x, 1. - p.y) * size
            });
            let [p, q, r] = indices.map(|i| data.uv[1][i].xy());
            let det = (b - a).perp_dot(c - a);
            if !det.is_finite() || det.abs() < 1e-8 {
                continue;
            }
            let lo = a.min(b).min(c).max(Vec2::ZERO).as_uvec2();
            let hi = a.max(b).max(c).ceil().min(size).as_uvec2();
            for y in lo.y.max(start_y as u32)..hi.y.min(end_y as u32) {
                for x in lo.x..hi.x {
                    let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a;
                    let u = d.perp_dot(c - a) / det;
                    let v = (b - a).perp_dot(d) / det;
                    if u >= 0. && v >= 0. && u + v <= 1. {
                        out[(y as usize - start_y) * width + x as usize] = p + u * (q - p) + v * (r - p);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_layers_use_interpolated_secondary_uv_or_zero() {
        let mut data = MeshData::default();
        data.uv[0] = vec![Vec4::ZERO, Vec4::X, Vec4::Y];
        data.submeshes.push(crate::native::gfx::SubMesh {
            indices: vec![0, 1, 2],
            ..Default::default()
        });
        assert!(secondary_rows(&data, 2, 2, 0, 2).is_empty());
        data.uv[1] = vec![Vec4::X, Vec4::ZERO, Vec4::X + Vec4::Y];
        let uv = secondary_rows(&data, 2, 2, 0, 2);
        assert_eq!(uv[2], Vec2::new(0.75, 0.25));
        assert_eq!(uv[1], Vec2::ZERO);
    }

    fn layers() -> Layers {
        let identity = Vec4::new(1., 1., 0., 0.);
        Layers {
            ids: [2, 3, 4],
            colors: [
                Vec4::ONE,
                Vec4::new(0.2, 0.4, 0.6, 1.),
                Vec4::W,
                Vec4::ONE,
                Vec4::ONE,
            ],
            iris: identity,
            pupil: Vec4::new(1., 1., 1., 0.),
            offset: Vec2::ZERO,
            highlight: identity,
            rotation: 0.,
            smoothness: 1.,
        }
    }

    #[test]
    fn eye_layers_use_blue_iris_mask_and_pupil_alpha_before_highlight() {
        let l = layers();
        let base = Vec3::splat(0.75);
        let clear = Vec4::ZERO;
        assert_eq!(l.composite(base, Vec4::X, clear, clear), base);
        let iris = Vec4::new(0.5, 0., 1., 1.);
        let rgb = l.composite(base, iris, clear, clear);
        assert!(rgb.abs_diff_eq(Vec3::new(0.1, 0.2, 0.3), 1e-6));
        assert_eq!(l.composite(base, iris, Vec4::W, clear), Vec3::ZERO);
        assert_eq!(l.composite(base, iris, Vec4::W, Vec4::X), Vec3::ONE);
    }

    #[test]
    fn eye_layers_follow_live_gaze_scale_and_texture_revisions() -> Result<()> {
        let mut l = layers();
        let uv = Vec2::new(0.3, 0.9);
        assert!(
            l.uv(uv, uv, Vec2::X)
                .iter()
                .all(|p| p.abs_diff_eq(uv, 1e-6))
        );
        let mut a = String::new();
        l.key(&mut a, Some(&|_| Ok(1)))?;
        l.offset = Vec2::new(0.2, -0.1);
        l.pupil.z = 0.5;
        let [iris, pupil, light] = l.uv(uv, uv, Vec2::Y);
        assert!(iris.abs_diff_eq(Vec2::new(0.5, 0.8), 1e-6));
        assert!(pupil.abs_diff_eq(Vec2::new(0.5, 0.65), 1e-6));
        assert!(light.abs_diff_eq(Vec2::new(0.1, 0.3), 1e-6));
        let mut b = String::new();
        l.key(&mut b, Some(&|_| Ok(1)))?;
        let mut c = String::new();
        l.key(&mut c, Some(&|id| Ok(if id == 3 { 2 } else { 1 })))?;
        assert_ne!(a, b);
        assert_ne!(b, c);
        Ok(())
    }
}
