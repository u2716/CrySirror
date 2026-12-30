// SPDX-License-Identifier: MPL-2.0
//! Optional descriptor census at capture time. No readbacks or persistent handles.
use super::PbrRenderer;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy)]
struct Layout {
    size: wgpu::Extent3d,
    dimension: wgpu::TextureDimension,
    format: wgpu::TextureFormat,
    mips: u32,
    samples: u32,
    transient: bool,
}

impl Layout {
    fn of(t: &wgpu::Texture) -> Self {
        Self {
            size: t.size(),
            dimension: t.dimension(),
            format: t.format(),
            mips: t.mip_level_count(),
            samples: t.sample_count(),
            transient: t
                .usage()
                .contains(wgpu::TextureUsages::TRANSIENT_ATTACHMENT),
        }
    }

    // Unpadded logical texels/blocks. Do not guess the size of opaque depth
    // formats, combined aspects or multi-planar images from another format.
    fn bytes(self) -> Option<(u64, u64)> {
        let block = u64::from(self.format.block_copy_size(None)?);
        let (w, h) = self.format.block_dimensions();
        let level = |mip| {
            let s = self.size.mip_level_size(mip, self.dimension);
            u64::from(s.width.div_ceil(w))
                * u64::from(s.height.div_ceil(h))
                * u64::from(s.depth_or_array_layers)
                * u64::from(self.samples)
                * block
        };
        Some((level(0), (1..self.mips).map(level).sum()))
    }
}

#[derive(Default, serde::Serialize)]
struct Totals {
    textures: usize,
    unknown_size_textures: usize,
    base_bytes: u64,
    mip_tail_bytes: u64,
    logical_bytes: u64,
}

impl Totals {
    fn add(&mut self, bytes: Option<(u64, u64)>) {
        self.textures += 1;
        if let Some((base, tail)) = bytes {
            self.base_bytes += base;
            self.mip_tail_bytes += tail;
            self.logical_bytes += base + tail;
        } else {
            self.unknown_size_textures += 1;
        }
    }
}

// The source is the cache's allocation identity, never a path or a content
// guess. Its Weak keeps the address unique even after CPU pixels are dropped.
type SourceId = (bool, usize);

fn summarize<K: Eq + std::hash::Hash>(
    items: impl IntoIterator<Item = (K, &'static str, Option<SourceId>, Layout)>,
) -> serde_json::Value {
    let mut seen = HashSet::new();
    let mut total = Totals::default();
    let mut transient = Totals::default();
    let mut aliases = Totals::default();
    let mut model_aliases = Totals::default();
    let mut owners = BTreeMap::<_, Totals>::new();
    let mut formats = BTreeMap::<_, Totals>::new();
    let mut layouts = BTreeMap::<_, usize>::new();
    let mut sources = HashMap::<SourceId, [Totals; 2]>::new();
    for (key, owner, source, layout) in items {
        let bytes = layout.bytes();
        if !seen.insert(key) {
            aliases.add(bytes);
            if source.is_some() {
                model_aliases.add(bytes);
            }
            continue;
        }
        total.add(bytes);
        owners.entry(owner).or_default().add(bytes);
        formats
            .entry(format!("{:?}", layout.format))
            .or_default()
            .add(bytes);
        let s = layout.size;
        let shape = format!(
            "{:?} {:?} {}x{}x{} mips={} samples={}",
            layout.format,
            layout.dimension,
            s.width,
            s.height,
            s.depth_or_array_layers,
            layout.mips,
            layout.samples
        );
        *layouts.entry(shape).or_default() += 1;
        if layout.transient {
            transient.add(bytes);
        }
        if let Some(id) = source {
            sources.entry(id).or_default()[usize::from(layout.format.is_srgb())].add(bytes);
        }
    }
    let mut both = 0;
    let mut paired_bytes = [0u64; 2];
    for pair in sources.values() {
        if pair.iter().all(|t| t.textures != 0) {
            both += 1;
            paired_bytes[0] += pair[0].logical_bytes;
            paired_bytes[1] += pair[1].logical_bytes;
        }
    }
    serde_json::json!({
        "scope": "PBR models, material overrides, environment, probes, shadows, main targets and LUTs",
        "basis": "descriptor block estimates including mips, layers and samples, excluding driver padding and staging",
        "physical_resident_bytes": null,
        "total": total,
        "by_owner": owners,
        "by_format": formats,
        "layout_counts": layouts,
        "transient_subset": transient,
        "repeated_handles_excluded": aliases,
        "repeated_identified_model_handles_excluded": model_aliases,
        "identified_model_sources": sources.len(),
        "generated_sources": sources.keys().filter(|id| id.0).count(),
        "same_source_linear_and_srgb_subset": {
            "sources": both, "linear_logical_bytes": paired_bytes[0], "srgb_logical_bytes": paired_bytes[1],
        },
    })
}

impl PbrRenderer {
    pub(in crate::pbr) fn texture_stats(&self) -> serde_json::Value {
        // Consult cache keys only to identify live model inputs. Never count
        // a cache view left after a model was dropped, or a pending upload.
        let sources: HashMap<_, _> = self
            .model_textures
            .0
            .iter()
            .map(|(&(generated, id, _), entry)| (entry.texture.as_ptr(), (generated, id)))
            .collect();
        let mut items = Vec::new();
        let mut add = |t: &wgpu::Texture, owner, source| {
            items.push((t.clone(), owner, source, Layout::of(t)));
        };
        for t in self.models.values().flat_map(|m| &m._textures) {
            let source = sources.get(&std::sync::Arc::as_ptr(t)).copied();
            let owner = match source {
                Some((true, _)) => "generated_model",
                Some((false, _)) => "decoded_model",
                None => "other_model",
            };
            add(t, owner, source);
        }
        for t in self.overrides.values().flat_map(|m| &m._textures) {
            add(t, "material_override", None);
        }
        for (t, _) in self.override_textures.values() {
            add(t, "override_cache", None);
        }
        if let Some(env) = &self.env {
            for t in &env._textures {
                add(t, "environment", None);
            }
        }
        let p = &self.probes;
        for t in [
            &p.maps,
            &p.faces,
            &p.gi_faces,
            &p.source,
            p.msaa_color.texture(),
            p.msaa_depth.texture(),
            p.gi_msaa_color.texture(),
            p.gi_msaa_depth.texture(),
        ] {
            add(t, "probes", None);
        }
        add(self.shadow_map.texture(), "shadows", None);
        add(&self.local_shadows.texture, "shadows", None);
        add(self.brdf_lut.texture(), "brdf_lut", None);
        for v in &self.defaults {
            add(v.texture(), "default_material", None);
        }
        for (_, _, v) in self.fog_pattern_image.iter().chain(&self.color_lut) {
            add(v.texture(), "postprocess", None);
        }
        if let Some(v) = &self.nd_title_sdr_lut {
            add(v.texture(), "postprocess", None);
        }
        if let Some(t) = &self.targets {
            // Attribute each complete texture once, including views onto
            // individual layers of lighting_array and shared attachments.
            let mut target = |v: &wgpu::TextureView| add(v.texture(), "render_targets", None);
            for v in [
                &t.msaa_depth,
                &t.resolved,
                &t.composite,
                &t.pre_depth,
                &t.normal,
                &t.velocity,
                &t.ao_raw,
                &t.ao,
                &t.ssr,
                &t.pixel_gi,
                &t.lighting_array,
                &t.normal_read,
                &t.lighting_no_planar,
                &t.prev_hdr,
            ] {
                target(v);
            }
            for v in [
                &t.msaa_color,
                &t.display_input,
                &t.transparency_depth,
                &t.rt_ao,
                &t.screen_surface,
                &t.planar_color,
                &t.fog_pattern,
            ]
            .into_iter()
            .flatten()
            {
                target(v);
            }
            for v in t.history.iter().chain(t.dof_targets.iter().flatten()) {
                target(v);
            }
            for (v, _) in &t.bloom {
                target(v);
            }
            if let Some((color, depth)) = &t.reduced_particles {
                target(color);
                target(depth);
            }
        }
        summarize(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{TextureDimension as Dim, TextureFormat as F};

    const ARRAY: Layout = Layout {
        size: wgpu::Extent3d {
            width: 5,
            height: 3,
            depth_or_array_layers: 2,
        },
        dimension: Dim::D2,
        format: F::Rgba8Unorm,
        mips: 3,
        samples: 1,
        transient: false,
    };

    #[test]
    fn counts_array_layers_volume_mips_blocks_samples_and_unknown_sizes() {
        assert_eq!(ARRAY.bytes(), Some((120, 24)));
        assert_eq!(
            Layout {
                dimension: Dim::D3,
                ..ARRAY
            }
            .bytes(),
            Some((120, 12))
        );
        let bc = Layout {
            format: F::Bc1RgbaUnorm,
            ..ARRAY
        };
        assert_eq!(bc.bytes(), Some((32, 32)));
        let msaa = Layout {
            samples: 4,
            mips: 1,
            transient: true,
            ..ARRAY
        };
        let opaque = Layout {
            format: F::Depth24Plus,
            ..ARRAY
        };
        let r = summarize([(0, "targets", None, msaa), (1, "targets", None, opaque)]);
        assert_eq!(r["total"]["logical_bytes"], 480);
        assert_eq!(r["total"]["unknown_size_textures"], 1);
        assert_eq!(r["transient_subset"]["logical_bytes"], 480);
        assert!(r["physical_resident_bytes"].is_null());
    }

    #[test]
    fn counts_distinct_texture_objects_and_groups_only_proven_source_pairs() {
        let srgb = Layout {
            format: F::Rgba8UnormSrgb,
            ..ARRAY
        };
        let source = Some((true, 7));
        let r = summarize([
            (0, "generated_model", source, ARRAY),
            (0, "generated_model", source, ARRAY),
            (1, "generated_model", source, srgb),
            (2, "decoded_model", Some((false, 7)), ARRAY),
            (3, "generated_model", Some((true, 8)), srgb),
            (3, "override_cache", None, srgb),
        ]);
        assert_eq!(r["total"]["textures"], 4);
        assert_eq!(r["total"]["logical_bytes"], 576);
        assert_eq!(r["repeated_handles_excluded"]["logical_bytes"], 288);
        assert_eq!(
            r["repeated_identified_model_handles_excluded"]["logical_bytes"],
            144
        );
        assert_eq!(r["by_owner"]["generated_model"]["base_bytes"], 360);
        assert_eq!(r["by_format"]["Rgba8UnormSrgb"]["mip_tail_bytes"], 48);
        assert_eq!(r["identified_model_sources"], 3);
        assert_eq!(r["generated_sources"], 2);
        assert_eq!(
            r["same_source_linear_and_srgb_subset"],
            serde_json::json!({
                "sources": 1, "linear_logical_bytes": 144, "srgb_logical_bytes": 144,
            })
        );
    }
}
