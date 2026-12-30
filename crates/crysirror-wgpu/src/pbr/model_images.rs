// SPDX-License-Identifier: MPL-2.0
//! Ordinary models share decoded images. Generated GLBs can drop their CPU
//! mip chains and still share GPU uploads via the immutable source allocation.
use super::{Gpu, PbrRenderer, channel_pack::{self, Pack}, cpu};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

mod channels;
#[cfg(test)]
mod gpu_tests;
mod stats;

// A weak source keeps the allocation identity from being recycled. A weak
// texture keeps an inactive model from pinning a GPU image through this cache.
enum Source {
    Generated(Weak<[u8]>),
    Decoded(Weak<cpu::MipImage>),
}
impl Source {
    fn key(&self, srgb: bool) -> (bool, usize, bool) {
        match self {
            Self::Generated(image) => (true, image.as_ptr().cast::<u8>() as usize, srgb),
            Self::Decoded(image) => (false, image.as_ptr() as usize, srgb),
        }
    }
}
struct Entry {
    _source: Source,
    decoded: Weak<cpu::MipImage>,
    texture: Weak<wgpu::Texture>,
    view: wgpu::TextureView,
    code: [u32; 3],
    channels: Option<channels::Classification>,
}

#[derive(Default)]
pub(super) struct Images(HashMap<(bool, usize, bool), Entry>);

pub(super) type Handle = (Arc<wgpu::Texture>, wgpu::TextureView, [u32; 3]);
pub(super) type Pending = (crysirror_tasks::Task<cpu::UploadModel>, Vec<Handle>);

/// Pending write_texture copies in a single PBR encode. Like program textures,
/// keep a whole mip chain together, even if it needs a batch of its own.
#[derive(Default)]
pub(super) struct Staging {
    bytes: u64,
}

impl Staging {
    const BATCH: u64 = 128 << 20;

    fn reserve(
        &mut self,
        width: u32,
        height: u32,
        levels: usize,
        texel_size: u32,
        flush: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let (mut w, mut h) = (u64::from(width), u64::from(height));
        let align = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let mut bytes = 0u64;
        for _ in 0..levels {
            let pitch = (w * u64::from(texel_size)).div_ceil(align) * align;
            bytes = bytes.saturating_add(pitch.saturating_mul(h));
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        if self.bytes != 0 && self.bytes.saturating_add(bytes) > Self::BATCH {
            flush()?;
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        Ok(())
    }
}

pub(super) fn upload(
    gpu: &Gpu,
    w: u32,
    h: u32,
    levels: &[Vec<u8>],
    packing: Pack,
) -> (wgpu::Texture, wgpu::TextureView) {
    let format = packing.format();
    let t = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pbr texture"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let (mut lw, mut lh) = (w, h);
    let bytes = format.block_copy_size(None).expect("uncompressed color");
    let mut scratch = Vec::new();
    for (i, data) in levels.iter().enumerate() {
        let data = packing.pack(data, &mut scratch);
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &t,
                mip_level: i as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(lw * bytes),
                rows_per_image: Some(lh),
            },
            wgpu::Extent3d {
                width: lw,
                height: lh,
                depth_or_array_layers: 1,
            },
        );
        lw = (lw / 2).max(1);
        lh = (lh / 2).max(1);
    }
    let v = t.create_view(&Default::default());
    (t, v)
}

/// Two bits per slot and output component, plus a mask of the slots
/// needing a remap. Direct material overrides use an all-zero mask.
pub(super) fn material_channels(slots: [[u32; 3]; 7]) -> [u32; 4] {
    let mut lanes = [0; 4];
    for (slot, indices) in slots.into_iter().enumerate() {
        if indices != [0, 1, 2] {
            lanes[3] |= 1 << slot;
            for (i, source) in indices.into_iter().enumerate() {
                lanes[i] |= source << (2 * slot);
            }
        }
    }
    lanes
}

impl Images {
    pub(super) fn pin(&self, source: &Arc<[u8]>, srgb: bool) -> Option<Handle> {
        let key = Source::Generated(Arc::downgrade(source)).key(srgb);
        let entry = self.0.get(&key)?;
        Some((entry.texture.upgrade()?, entry.view.clone(), entry.code))
    }

    pub(super) fn upload(
        &mut self,
        gpu: &Gpu,
        image: &Arc<cpu::MipImage>,
        original: Option<&Weak<[u8]>>,
        profiler: &crysirror_tasks::profile::Profiler,
        frame: u64,
        staging: Option<&mut Staging>,
    ) -> anyhow::Result<Handle> {
        let source = match original {
            Some(bytes) => Source::Generated(bytes.clone()),
            None => Source::Decoded(Arc::downgrade(image)),
        };
        let key = source.key(image.srgb);
        if let Some(entry) = self.0.get_mut(&key)
            && let Some(texture) = entry.texture.upgrade()
        {
            // A GPU hit can still cost a full decode if the previous CPU
            // chain expired between two imports of the same generated image.
            let stage = if std::ptr::eq(entry.decoded.as_ptr(), Arc::as_ptr(image)) {
                "pbr.image_reused"
            } else {
                entry.decoded = Arc::downgrade(image);
                if image.width.saturating_mul(image.height) >= 512 * 512 {
                    "pbr.image_redecoded_large"
                } else {
                    "pbr.image_redecoded"
                }
            };
            let _span = profiler.span(frame, stage);
            return Ok((texture, entry.view.clone(), entry.code));
        }
        let _span = profiler.span(frame, "pbr.texture_upload");
        let mut w = image.width;
        let mut h = image.height;
        let mut base = 0;
        if crate::low_memory_3d() {
            // Use the existing format-aware filtered mip chain. Applies only
            // to conventional normalized-coordinate model material maps, not
            // guest shader textures, runtime targets or exact texel reads.
            const MAX_EDGE: u32 = 1024;
            while w.max(h) > MAX_EDGE && base + 1 < image.levels.len() {
                (w, h) = ((w / 2).max(1), (h / 2).max(1));
                base += 1;
            }
        }
        let levels = &image.levels[base..];
        let packing = if !image.srgb && std::env::var_os("CRYSIRROR_WGPU_RGBA_MATERIALS").as_deref() == Some(std::ffi::OsStr::new("1")) {
            Pack::rgba(false)
        } else {
            channel_pack::detect(levels, image.srgb)
        };
        if let Some(staging) = staging {
            staging.reserve(
                w,
                h,
                levels.len(),
                packing.format().block_copy_size(None).unwrap(),
                || {
                    let _span = profiler.span(frame, "pbr.texture_staging_flush");
                    // Only submit queued writes. The frame encoder stays open.
                    crate::profile::residency(gpu, "staging-full");
                    let submission = gpu.queue.submit([]);
                    gpu.device.poll(wgpu::PollType::Wait {
                        submission_index: Some(submission),
                        timeout: None,
                    })?;
                    crate::profile::residency(gpu, "staging-retired");
                    Ok(())
                },
            )?;
        }
        let channels = if channels::enabled() {
            let _span = profiler.span(frame, "pbr.texture_channel_scan");
            channels::classify(w, h, levels, image.srgb)
        } else {
            None
        };
        let code = packing.swizzle();
        let (texture, view) = upload(gpu, w, h, levels, packing);
        let texture = Arc::new(texture);
        self.0.insert(
            key,
            Entry {
                _source: source,
                decoded: Arc::downgrade(image),
                texture: Arc::downgrade(&texture),
                view: view.clone(),
                code,
                channels,
            },
        );
        Ok((texture, view, code))
    }

    pub(super) fn prune(&mut self) {
        self.0.retain(|_, entry| entry.texture.strong_count() > 0);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{Staging, channel_pack::detect};

    #[test]
    fn material_channels_follow_slots_including_repeated_and_missing_maps() {
        let direct = [0, 1, 2];
        let slots = [[0, 0, 1], direct, [3, 3, 0], [3, 0, 1], direct, direct, [0, 0, 1]];
        let lanes = super::material_channels(slots);
        assert_eq!(lanes[3], 0b1001101);
        for (i, expected) in slots.into_iter().enumerate() {
            if lanes[3] & (1 << i) != 0 {
                assert_eq!([0, 1, 2].map(|j: usize| (lanes[j] >> (2 * i)) & 3), expected);
            }
        }
        assert_eq!(super::material_channels([direct; 7]), [0; 4]);
    }

    #[test]
    fn compact_material_sampling_preserves_all_channels_across_mips() {
        use wgpu::TextureFormat::*;
        let mut chain = vec![vec![73, 0, 0, 255, 128, 0, 0, 255], vec![105, 0, 0, 255]];
        let mut scratch = Vec::new();
        assert_eq!(detect(&chain, false).format(), R8Unorm);
        assert_eq!(detect(&chain, false).pack(&chain[0], &mut scratch), &[73, 128]);
        assert_eq!(detect(&chain, true).format(), Rgba8UnormSrgb);
        chain[1][1] = 1;
        assert_eq!(detect(&chain, false).format(), Rg8Unorm);
        assert_eq!(detect(&chain, false).pack(&chain[0], &mut scratch), &[73, 0, 128, 0]);
        assert_eq!(detect(&chain, false).pack(&chain[1], &mut scratch), &[105, 1]);
        chain[1][2] = 1;
        assert_eq!(detect(&chain, false).format(), Rgba8Unorm);
        chain[1][2] = 0;
        chain[1][3] = 254;
        assert_eq!(detect(&chain, false).format(), Rgba8Unorm);
        assert_eq!(detect(&chain, false).pack(&chain[1], &mut scratch), &chain[1]);
        chain[1].pop();
        assert_eq!(detect(&chain, false).format(), Rgba8Unorm);
    }

    #[test]
    fn compact_staging_uses_actual_copy_row_pitch() -> anyhow::Result<()> {
        let mut batch = Staging::default();
        batch.reserve(130, 2, 2, 2, || unreachable!())?;
        assert_eq!(batch.bytes, 512 * 2 + 256);
        batch.reserve(130, 2, 2, 1, || unreachable!())?;
        assert_eq!(batch.bytes, 512 * 2 + 256 + 256 * 3);
        Ok(())
    }

    #[test]
    fn staging_aligns_each_mip_and_keeps_the_short_axis() -> anyhow::Result<()> {
        let mut batch = Staging::default();
        batch.reserve(65, 3, 3, 4, || unreachable!())?;
        assert_eq!(batch.bytes, 512 * 3 + 256 + 256);
        batch.reserve(1, 7, 3, 4, || unreachable!())?;
        assert_eq!(batch.bytes, 512 * 3 + 256 * (2 + 7 + 3 + 1));
        Ok(())
    }

    #[test]
    fn staging_accepts_exact_limit_and_isolates_oversized_chains() -> anyhow::Result<()> {
        let mut batch = Staging::default();
        let mut flushes = 0;
        let mut flush = || {
            flushes += 1;
            Ok(())
        };
        batch.reserve(4096, 4096, 1, 4, || unreachable!())?;
        batch.reserve(4096, 4096, 1, 4, || unreachable!())?;
        assert_eq!(batch.bytes, Staging::BATCH);
        batch.reserve(1, 1, 1, 4, &mut flush)?;
        assert_eq!(batch.bytes, 256);
        batch.reserve(8192, 8192, 1, 4, &mut flush)?;
        assert_eq!(batch.bytes, 256 << 20);
        batch.reserve(64, 2, 1, 4, &mut flush)?;
        assert_eq!(batch.bytes, 512);
        assert_eq!(flushes, 3);
        Ok(())
    }

    #[test]
    fn staging_propagates_failed_flush_before_admitting_new_texture() {
        let mut batch = Staging {
            bytes: Staging::BATCH,
        };
        let err = batch
            .reserve(1, 1, 1, 4, || anyhow::bail!("poll failed"))
            .unwrap_err();
        assert_eq!(err.to_string(), "poll failed");
        assert_eq!(batch.bytes, Staging::BATCH);
    }
}
