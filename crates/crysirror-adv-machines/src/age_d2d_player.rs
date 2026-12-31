// SPDX-License-Identifier: MPL-2.0
//! Materialize retained drawings with the host vector service. Keep at
//! most one raster job in flight and never write leases into a VM save.
use super::*;
use crate::age::d2d::Layer;
use crysirror_core::{
    image_processing::RgbaImage,
    vector_scene::{VectorNode, VectorSceneSpec},
};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Weak},
};
const BASE: u32 = 0x5600_0000;
pub(super) fn is_layer(layer: &serde_json::Value) -> bool {
    layer["id"]
        .as_u64()
        .is_some_and(|k| k >> 24 == u64::from(BASE >> 24))
}

struct Raster {
    id: u32,
    handle: i32,
    rect: [u32; 4],
    key: Vec<u8>,
    source: Option<Weak<[u8]>>,
}
struct Cached {
    raster: Raster,
    path: String,
}
struct Frame {
    explicit: bool,
    range: Option<(i32, i32)>,
    queue: VecDeque<(u32, i32, Layer)>,
    job: Option<(Raster, ImageJob)>,
    size: [u32; 2],
}
#[derive(Default)]
pub(super) struct Renderer {
    pub(super) layers: Layers,
    ids: BTreeMap<i32, u32>,
    next: u32,
    cache: BTreeMap<u32, Cached>,
    retired: Vec<String>,
    frame: Option<Frame>,
}
impl Renderer {
    pub(super) fn pending(&self) -> bool {
        self.frame.is_some()
    }
    pub(super) fn reset(&mut self, retire: &mut Vec<String>) {
        retire.append(&mut self.retired);
        retire.extend(
            std::mem::take(&mut self.cache)
                .into_values()
                .map(|v| v.path),
        );
        *self = Self::default();
    }
    pub(super) fn collect(&mut self, shown: &Layers, retire: &mut Vec<String>) {
        self.cache.retain(|id, c| {
            if self
                .layers
                .get(id)
                .is_some_and(|l| l["paint"]["asset"] == c.path)
            {
                return true;
            }
            self.retired.push(std::mem::take(&mut c.path));
            false
        });
        if self.retired.is_empty() {
            return;
        }
        let live: BTreeSet<_> = shown
            .values()
            .filter_map(|v| v["paint"]["asset"].as_str())
            .collect();
        self.retired.retain_mut(|p| {
            if live.contains(p.as_str()) {
                return true;
            }
            retire.push(std::mem::take(p));
            false
        });
    }
    fn show(&mut self, id: u32) {
        let Cached { raster: r, path } = &self.cache[&id];
        self.layers.insert(id,json!({"id":id,"order":[r.handle,-2],"rect":r.rect,"paint":{"kind":"image","asset":path}}));
    }
}
impl Player {
    pub(super) fn begin_drawings(
        &mut self,
        h: &mut dyn HostServices,
        explicit: bool,
        range: Option<(i32, i32)>,
    ) -> Result<VmYield> {
        let drawings = &mut self.state.age.d2d;
        if drawings.needs_fonts() {
            drawings.resolve_fonts(&*h.font_library(self.id)?)?;
        }
        let r = &mut self.drawings;
        let mut active = BTreeSet::new();
        let queue = drawings.layers(h, h.now_ms(), |handle| {
            active.insert(handle);
            *r.ids.entry(handle).or_insert_with(|| {
                let id = BASE + r.next;
                r.next = (r.next + 1) & 0x00ff_ffff;
                id
            })
        })?;
        r.ids.retain(|k, _| active.contains(k));
        r.layers.clear();
        let mut size = self
            .state
            .age
            .target
            .and_then(|slot| self.bitmaps.get(&slot))
            .map_or(self.config.canvas, |image| image.size);
        for cmd in self.state.age.commands.values() {
            if let Some(dest) = self.bitmaps.get(&cmd.slot) {
                let [w, ht] = cmd.capture_size(self.config.canvas, dest.size);
                size = [size[0].max(w), size[1].max(ht)];
            }
        }
        r.frame = Some(Frame {
            explicit,
            range,
            queue: queue.into(),
            job: None,
            size,
        });
        self.poll_drawings(h)
    }
    pub(super) fn poll_drawings(&mut self, h: &mut dyn HostServices) -> Result<VmYield> {
        let renderer = &mut self.drawings;
        let mut frame = renderer.frame.take().context("missing drawing frame")?;
        loop {
            if let Some((r, mut job)) = frame.job.take() {
                match job.poll()? {
                    ImageProcessState::Pending => {
                        frame.job = Some((r, job));
                        renderer.frame = Some(frame);
                        return Ok(VmYield::BudgetExhausted);
                    }
                    ImageProcessState::Failed(e) => bail!("AGE drawing {}: {e}", r.handle),
                    ImageProcessState::Ready(image) => {
                        let [_, _, w, ht] = r.rect;
                        ensure!(image.size() == [w, ht], "AGE drawing size changed");
                        let id = r.id;
                        let path = h
                            .upload_rgba_lease(self.id, id, w, ht, image.rgba())?
                            .relative()
                            .to_owned();
                        if let Some(old) = renderer.cache.insert(id, Cached { raster: r, path }) {
                            renderer.retired.push(old.path);
                        }
                        renderer.show(id);
                    }
                }
            }
            let Some((id, handle, layer)) = frame.queue.pop_front() else {
                break;
            };
            let (mut node, source) = match layer {
                Layer::Text(l) => {
                    renderer.layers.insert(id, l);
                    continue;
                }
                Layer::Path { node, source } => (node, source),
            };
            let VectorNode::Path {
                commands,
                transform,
                stroke,
                ..
            } = &mut node
            else {
                bail!("invalid AGE path")
            };
            let Some([x, y, w, ht]) = crysirror_image::vector_scene::painted_bounds(
                commands,
                *transform,
                stroke.as_ref(),
            )?
            else {
                continue;
            };
            let left = (x.floor() - 1.) as u32;
            let top = (y.floor() - 1.) as u32;
            let right = (((x + w).ceil() + 1.) as u32).min(frame.size[0]);
            let bottom = (((y + ht).ceil() + 1.) as u32).min(frame.size[1]);
            if right <= left || bottom <= top {
                continue;
            }
            let size = [right - left, bottom - top];
            transform[4] -= left as f32;
            transform[5] -= top as f32;
            let bitmap = if let Some(slot) = source {
                let Some(b) = self.bitmaps.get(&slot) else {
                    continue;
                };
                Some((slot, b))
            } else {
                None
            };
            let r = Raster {
                id,
                handle,
                rect: [left, top, size[0], size[1]],
                key: serde_json::to_vec(&node)?,
                source: bitmap.map(|(_, b)| Arc::downgrade(&b.rgba)),
            };
            if let Some(c) = renderer.cache.get_mut(&id)
                && c.raster.key == r.key
                && c.raster.rect[2..] == r.rect[2..]
                && match (&r.source, &c.raster.source) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.ptr_eq(b),
                    _ => false,
                }
            {
                c.raster = r;
                renderer.show(id);
                continue;
            }
            let mut spec = VectorSceneSpec {
                size,
                clear: [0; 4],
                nodes: vec![node],
                bitmaps: Default::default(),
            };
            if let Some((slot, b)) = bitmap {
                spec.bitmaps.insert(
                    slot,
                    Arc::new(RgbaImage::new(self.id, b.size, b.rgba.clone())?),
                );
            }
            frame.job = Some((r, h.image_metadata(self.id)?.begin_vector_scene(spec)?));
        }
        if self.state.age.commands.is_empty() {
            self.present(h, frame.explicit, frame.range, false)
        } else {
            self.begin_composite(h, frame.explicit, frame.range)
        }
    }
}
