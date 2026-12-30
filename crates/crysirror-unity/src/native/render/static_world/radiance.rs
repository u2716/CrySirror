// SPDX-License-Identifier: MPL-2.0
//! The specular IBL must see the same radiance field as the HDRP ambient
//! convolution. Publish the unrotated source once. Exposure and orientation
//! changes can then reuse the host's prefiltered roughness mip chain.
use super::{Engine, Result, Value, VfsPath, json, programs::sky::ambient, volumes};
use anyhow::ensure;

#[derive(Clone, Copy)]
pub(super) struct Sky {
    pub id: i32,
    pub degrees: f32,
    pub gain: f32,
    pub coefficients: [f32; 27],
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Key {
    id: i32,
    revision: u64,
    updates: u32,
    linear: bool,
    scale: u32,
}

#[derive(Clone)]
pub(super) struct Published {
    key: Key,
    pub path: VfsPath,
}

impl Sky {
    pub(super) fn apply(self, env: &mut Value, path: &str, scale: f32) {
        // The scene's intensity multiplies both the IBL and SH. World-space
        // renderer probes are already scaled and have their own buffer.
        env["hdr"] = json!(path);
        env["intensity"] = json!(self.gain / scale);
        env["rotation_degrees"] = json!(self.degrees.rem_euclid(360.));
        env["diffuse_sh"] = json!(volumes::diffuse_sh(self.coefficients.map(|c| c * scale)));
    }

    pub fn publish(
        self,
        e: &Engine,
        env: &mut Value,
        old: Option<&Published>,
        upload: impl FnOnce(u32, u32, u32, &[[f32; 3]]) -> Result<VfsPath>,
    ) -> Result<Published> {
        ensure!(
            self.degrees.is_finite() && self.gain.is_finite() && self.gain >= 0.,
            "invalid HDRI parameters"
        );
        // Environment.intensity has a validated upper bound of 1000.
        let scale = if self.gain > 1000. {
            (self.gain / 1000.).log2().ceil().exp2()
        } else {
            1.
        };
        let published = Published::acquire(e, self.id, self.id as u32, scale, old, upload)?;
        self.apply(env, published.path.relative(), scale);
        Ok(published)
    }
}

impl Published {
    pub(super) fn acquire(
        e: &Engine, id: i32, slot: u32, scale: f32,
        old: Option<&Published>,
        upload: impl FnOnce(u32, u32, u32, &[[f32; 3]]) -> Result<VfsPath>,
    ) -> Result<Self> {
        let linear = e.settings()?.quality.color_space == 1;
        let key = {
            let g = e.gfx()?;
            Key {
                id,
                revision: g.textures.get(&id).map_or(0, |p| p.revision),
                updates: g.texture_updates.get(&id).copied().unwrap_or_default(),
                linear,
                scale: scale.to_bits(),
            }
        };
        let published = if let Some(last) = old.filter(|p| p.key == key) {
            last.clone()
        } else {
            let (width, rgb) = ambient::specular_source(e, id, linear, scale)?;
            let path = upload(slot, width, width / 2, &rgb)?;
            Published { key, path }
        };
        Ok(published)
    }
}
