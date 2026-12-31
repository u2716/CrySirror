// SPDX-License-Identifier: MPL-2.0
//! PJADV picture-group compositing and graphic object readback.
use super::*;
use crate::{agf::Bitmap, scene::Layers};
use crysirror_core::{
    image_processing::{ImageInput, ImageJob, ImageResource},
    service::HostServices,
    state::ClientId,
};
use std::collections::BTreeSet;

// Detached scenes cannot refer to mutable project assets with arbitrary
// companion files. Decode each distinct asset once and pin immutable
// generations before freezing the scene. No path survives in a VM save.
pub(crate) struct Pending {
    pub request: Request,
    size: [u32; 2],
    ops: Vec<serde_json::Value>,
    assets: Vec<String>,
    decoded: Vec<Arc<dyn ImageResource>>,
}
impl Pending {
    pub fn new(request: Request, canvas: [u32; 2], layers: Layers) -> Result<Self> {
        let (size, ops) = request.commands(canvas, layers)?;
        let assets = ops
            .iter()
            .filter_map(|op| op["layer"]["paint"]["asset"].as_str())
            .filter(|p| !p.starts_with("__crysirror/") && !p.starts_with("__image_resource/"))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Self {
            request,
            size,
            ops,
            assets,
            decoded: Vec::new(),
        })
    }
    pub fn preparing(&self) -> bool {
        self.decoded.len() < self.assets.len()
    }
    pub fn accept(&mut self, src: Arc<dyn ImageResource>) {
        self.decoded.push(src);
    }
    pub fn next(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        retire: &mut Vec<String>,
    ) -> Result<ImageJob> {
        if let Some(path) = self.assets.get(self.decoded.len()) {
            let size = h.image_size(client, path)?;
            let input = ImageInput::Asset {
                path: path.clone(),
                size,
                fingerprint: None,
            };
            return Ok(h
                .image_metadata(client)?
                .begin_process(input, Arc::from(&b"[]"[..]))?);
        }
        for (i, (path, src)) in self.assets.iter().zip(&self.decoded).enumerate() {
            let lease = h
                .publish_image_resource(client, 0x53000000 + i as u32, src.clone())?
                .path
                .relative()
                .to_owned();
            for op in &mut self.ops {
                let name = &mut op["layer"]["paint"]["asset"];
                if name.as_str() == Some(path.as_str()) {
                    *name = serde_json::json!(lease);
                }
            }
            retire.push(lease);
        }
        let job = h.begin_detached_layers_image(
            client,
            self.size,
            [i32::MAX; 2],
            &serde_json::to_vec(&self.ops)?,
        )?;
        self.ops.clear();
        self.assets.clear();
        self.decoded.clear();
        Ok(job)
    }
}
pub(super) fn clear(s: &mut State, slot: i32) {
    s.pj.contexts.forget(slot);
    s.pj.planes.forget(slot);
    s.pj.channels.remove(slot);
    s.pj.picture_ops.remove(slot);
    s.pj.thumbnails.0.remove(&slot);
    s.pj.alpha.remove(&slot);
    s.pj.transforms.remove(&slot);
    s.pj.copy_order.remove(&slot);
    s.pj.groups.remove_entry(slot, &mut s.scene);
    if (41000..41256).contains(&slot) {
        let index = (slot - 41000) as usize;
        s.pj.ui.windows.truncate(index);
        s.pj.ui.window_groups.truncate(index);
    }
    s.scene.remove(slot);
}

pub(crate) struct Request {
    slots: BTreeSet<i32>,
    target: Target,
}
enum Target {
    Merge(i32),
    Object(i32, [u32; 2]),
}
impl Request {
    // 438AB1, 438ABE, 4393DD: undecorated images and draw group 0
    // in a definition use group 5. Layer handles are not draw groups.
    fn select(s: &State, owner: u8, limit: i32) -> BTreeSet<i32> {
        s.scene
            .pictures
            .keys()
            .chain(s.scene.sprites.keys())
            .chain(s.pj.thumbnails.0.keys())
            .copied()
            .filter(|&slot| {
                if s.pj.contexts.owner(slot) != owner {
                    return false;
                }
                let g =
                    s.pj.planes
                        .group(slot)
                        .or_else(|| s.pj.picture_ops.group(slot))
                        .or_else(|| {
                            s.pj.groups
                                .entries
                                .get(&slot)
                                .and_then(|e| e.draw_group.map(i32::from))
                        })
                        .unwrap_or(5);
                (0..limit).contains(&g)
            })
            .collect()
    }
    // 40EE3F (LYRSADV) / 40B5B0 (TSADV) use an exclusive upper
    // bound. The same set is released, including invisible members.
    pub(super) fn merge(s: &State, handle: i32, limit: i32, late: bool) -> Self {
        let limit = if limit != 0 {
            limit
        } else if late {
            11
        } else {
            13
        };
        Self {
            slots: Self::select(s, s.pj.contexts.level(), limit),
            target: Target::Merge(handle),
        }
    }
    // 41327C -> 435560 -> 44AE80: object readback always uses
    // groups 0..40, even from a nested script. It doesn't release them.
    pub(super) fn object(s: &State, id: i32, size: [u32; 2]) -> Self {
        Self {
            slots: Self::select(s, 0, 40),
            target: Target::Object(id, size),
        }
    }
    pub(crate) fn commands(
        &self,
        canvas: [u32; 2],
        layers: Layers,
    ) -> Result<([u32; 2], Vec<serde_json::Value>)> {
        let size = match self.target {
            Target::Merge(_) => canvas,
            Target::Object(_, size) => size,
        };
        ensure!(
            !canvas.contains(&0) && !size.contains(&0),
            "empty image capture"
        );
        let mut ops = Vec::new();
        for (key, mut layer) in layers {
            if !(100001..=165537).contains(&key)
                || !self.slots.contains(&(key as i32 - 100002))
                || layer["visible"] == false
            {
                continue;
            }
            if size != canvas {
                let rect = layer["rect"]
                    .as_array_mut()
                    .context("missing picture bounds")?;
                for (i, v) in rect.iter_mut().enumerate() {
                    let f = v.as_f64().context("invalid picture bounds")? * f64::from(size[i % 2])
                        / f64::from(canvas[i % 2]);
                    *v = serde_json::json!(f);
                }
            }
            ops.push(serde_json::json!({"op":"put","layer":layer}));
        }
        Ok((size, ops))
    }
    pub(crate) fn finish(&self, s: &mut State, image: Bitmap) -> Result<()> {
        let handle = match self.target {
            Target::Object(id, _) => return s.pj.graphic.store_capture(id, image),
            Target::Merge(handle) => handle,
        };
        // Commit only after the host has rasterized the detached tree.
        // A failed job must leave the displayed scene and RET unchanged.
        let mut planes = s.pj.planes.clone();
        let mut thumbnails = s.pj.thumbnails.clone();
        for &slot in &self.slots {
            planes.forget(slot);
            thumbnails.0.remove(&slot);
        }
        let (slot, id) = planes.insert(&s.scene, handle, false, i32::MIN)?;
        let size = image.size.map(|v| v as i32);
        thumbnails.set(slot, image)?;
        s.put(0x40000000, id)?;
        for &k in &self.slots {
            clear(s, k);
        }
        clear(s, slot);
        s.pj.planes = planes;
        s.pj.thumbnails = thumbnails;
        s.pj.contexts.layer(slot);
        s.scene.set_sprite(slot, 0, 0);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some(size);
        s.scene.dirty = true;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn script(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|v| v.to_le_bytes()));
        Ok((
            Script::new(code, vec![], vec![])?,
            State {
                pc: 32,
                ..Default::default()
            },
        ))
    }
    fn pixels() -> Bitmap {
        Bitmap {
            size: [2, 1],
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255].into(),
        }
    }
    #[test]
    fn excludes_foreground_then_animates_compound_handle() -> Result<()> {
        let (p, mut s) = script(&[
            0x04000b03, 0, 4, 0x04011509, 1, 0x40000000, 20, 1000, 0, 0, 0, 1000, 0x04010103, 1000,
            1,
        ])?;
        for (i, upper) in [(11, false), (12, true)] {
            s.pj.planes.assign(&mut s.scene, i, upper, 1)?;
            s.scene.pictures.insert(i, format!("{i}.epa"));
            s.scene.set_sprite(i, 0, 0);
        }
        let Output::PjCapture(req) = p.step(&mut s)? else {
            panic!()
        };
        let (_, ops) = req.commands([2, 1], s.scene.layers([2, 1]))?;

        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0]["layer"]["paint"]["asset"], "11.epa");
        assert!(
            req.finish(
                &mut s,
                Bitmap {
                    size: [2, 1],
                    rgba: vec![1].into()
                }
            )
            .is_err()
        );
        assert_eq!(s.scene.pictures.len(), 2);
        req.finish(&mut s, pixels())?;
        let handle = s.ints[&0x40000000];
        assert_eq!(handle as u32 >> 20, 0x801);
        let slot = s.pj.planes.slot(handle);
        assert_eq!(&*s.pj.thumbnails.0[&slot].rgba, &*pixels().rgba);
        assert_eq!(s.scene.pictures.len(), 1);
        assert!(s.scene.pictures.contains_key(&12));
        p.step(&mut s)?;
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 250)?;
        assert_eq!(s.scene.sprites[&slot].pose[0], 20);
        Ok(())
    }
    #[test]
    fn scales_object_readback_without_consuming_scene_or_ret() -> Result<()> {
        let (p, mut s) = script(&[0x04040004, 7, 2, 1, 0x04040c02, 7, 0x04040c02, 8])?;
        s.scene.pictures.insert(2047, "a.epa".into());
        s.scene.set_sprite(2047, 2, 0);
        s.scene.sprites.get_mut(&2047).unwrap().size = Some([2, 2]);
        p.step(&mut s)?;
        s.put(0x40000000, 987)?;
        let Output::PjCapture(req) = p.step(&mut s)? else {
            panic!()
        };
        let (size, ops) = req.commands([4, 2], s.scene.layers([4, 2]))?;
        assert_eq!(size, [2, 1]);

        assert_eq!(
            ops[0]["layer"]["rect"],
            serde_json::json!([1.0, 0.0, 1.0, 1.0])
        );
        req.finish(&mut s, pixels())?;
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert_eq!(s.ints[&0x40000000], 987);
        assert_eq!(s.scene.pictures[&2047], "a.epa");
        s.pj.thumbnails.set(
            4,
            Bitmap {
                size,
                rgba: vec![0; 8].into(),
            },
        )?;
        assert!(s.pj.graphic.copy_to(&mut s.pj.thumbnails, 7, 4)?);
        assert_eq!(&*s.pj.thumbnails.0[&4].rgba, &*pixels().rgba);
        Ok(())
    }
    #[test]
    fn default_limit_depends_on_abi_and_group_not_handle() {
        let mut s = State::default();
        for slot in [10, 11, 12, 13] {
            s.scene.set_sprite(slot, 0, 0);
            s.pj.picture_ops.set_group(slot, slot);
        }
        assert_eq!(Request::merge(&s, 0, 0, true).slots, BTreeSet::from([10]));
        assert_eq!(
            Request::merge(&s, 0, 0, false).slots,
            BTreeSet::from([10, 11, 12])
        );
    }
}
