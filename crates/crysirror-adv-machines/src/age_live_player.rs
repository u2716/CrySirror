// SPDX-License-Identifier: MPL-2.0
//! AGE 4.60B Cubism 2 and 4.85Q Cubism Native. Read and decode on the player's resource worker.
//! VM saves contain catalog IDs, queue clocks and the pose; the model,
//! parsed tracks and immutable host texture leases live only here.
use super::*;
use crate::age::live::{Live, Load, Object, Slot};
use crysirror_puppet::PuppetFrame;
use crysirror_puppet_live2d::{
    cubism2::Model2,
    cubism4::Model,
    frame::{counter_clockwise, frame2_mapped},
    framework2::part_index,
    moc2::Moc2,
    moc3::Moc3,
};
use std::collections::BTreeSet;

#[path = "age_live_player_cubism.rs"]
mod cubism;
#[path = "age_live_player_motion.rs"]
mod motion;
#[path = "age_live_player_motion3.rs"]
mod motion3;

pub(super) enum Rig {
    Two {
        model: Box<Model2>,
        tracks: BTreeMap<u32, motion::Data>,
    },
    Three {
        model: Box<Model>,
        tracks: BTreeMap<u32, motion3::Data>,
    },
}
fn files(s: &Slot) -> impl Iterator<Item = u32> + '_ {
    s.motions
        .iter()
        .chain(s.held.iter().flatten())
        .map(|m| m.file)
}

pub(super) enum Asset {
    Model {
        slot: u32,
        file: u32,
        model: Rig,
    },
    Texture {
        slot: u32,
        file: u32,
        number: u32,
        image: crysirror_image::ImageSurface,
    },
    Motion3 {
        slot: u32,
        file: u32,
        data: motion3::Data,
    },
    Motion {
        slot: u32,
        file: u32,
        data: motion::Data,
    },
}
pub(super) fn load(cat: &age::Catalog, fs: &dyn ClientStorage, request: Load) -> Result<Asset> {
    let file = match request {
        Load::Model { file, .. } | Load::Texture { file, .. } | Load::Motion { file, .. } => file,
    };
    let bytes = cat.read_member(fs, file)?;
    decode(request, &bytes).with_context(|| format!("AGE Live2D {request:?}"))
}
fn decode(request: Load, bytes: &[u8]) -> Result<Asset> {
    Ok(match request {
        Load::Model {
            slot,
            file,
            cubism3: true,
        } => {
            let model = Rig::Three {
                model: Box::new(cubism::model(bytes)?),
                tracks: BTreeMap::new(),
            };
            Asset::Model { slot, file, model }
        }
        Load::Model {
            slot,
            file,
            cubism3: false,
        } => {
            ensure!(
                !bytes.starts_with(b"MOC3"),
                "AGE Cubism 3 model unsupported by the 4.60B player"
            );
            let model = Rig::Two {
                model: Box::new(Model2::new(Arc::new(Moc2::parse(bytes)?))),
                tracks: BTreeMap::new(),
            };
            Asset::Model { slot, file, model }
        }
        Load::Texture {
            slot, file, number, ..
        } => {
            ensure!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "AGE Live2D texture is not PNG"
            );
            Asset::Texture {
                slot,
                file,
                number,
                image: crysirror_image::decode_standard(bytes)?,
            }
        }
        Load::Motion {
            slot,
            file,
            cubism3: true,
        } => Asset::Motion3 {
            slot,
            file,
            data: motion3::Data::parse(bytes)?,
        },
        Load::Motion {
            slot,
            file,
            cubism3: false,
        } => Asset::Motion {
            slot,
            file,
            data: motion::Data::parse(bytes)?,
        },
    })
}

struct Lease {
    file: u32,
    path: String,
}
struct Resident {
    serial: u32,
    file: u32,
    model: Rig,
    textures: BTreeMap<u32, Lease>,
}
impl Resident {
    fn matches(&self, slot: &Slot) -> bool {
        self.serial == slot.serial
            && self.file == slot.file
            && matches!(&self.model, Rig::Three { .. }) == slot.cubism3
    }
    fn frame(
        &mut self,
        slot: &mut Slot,
        obj: &Object,
        size: [u32; 2],
        canvas: [u32; 2],
        now: u64,
    ) -> Result<PuppetFrame> {
        let Rig::Two { model: m, tracks } = &mut self.model else {
            let Rig::Three { model: m, .. } = &self.model else {
                unreachable!()
            };
            return cubism::frame(m, slot, obj, size, canvas, now, &self.textures);
        };
        for (name, &opacity) in &slot.parts {
            if let Some(i) = part_index(m, name) {
                m.part_opacity[i] = opacity.into();
            }
        }
        motion::sample(m, tracks, slot, now)?;
        m.update();
        // gfx_model_draw_live2d@4b0360: centre the bottom of the canvas
        // before the record's world transform. The orthographic projection
        // is Y-down; a positive screen-space determinant is clockwise.
        let [w, h] = size.map(|n| n as f32);
        let x0 = -0.5 * m.moc().canvas_width as f32;
        let y0 = 0.5 * h - m.moc().canvas_height as f32;
        let world = obj.matrix();
        let project = |x: f32, y: f32| {
            let v = world.transform_point3(glam::Vec3::new(x + x0, y + y0, 0.));
            [v.x + w * 0.5, v.y + h * 0.5]
        };
        let keep = |t: [[f32; 2]; 3]| counter_clockwise(t.map(|[x, y]| project(x, y)));
        let mut frame = frame2_mapped(m, &[], [w, h], &project, &keep, &keep);
        // Native mesh texture numbers are sparse, PuppetFrame uses a
        // compact table. Remap clip sources as well as visible drawables.
        let mut table = BTreeMap::new();
        for part in &mut frame.parts {
            let number = part.texture;
            let tex = slot
                .textures
                .get(&number)
                .with_context(|| format!("AGE Live2D missing texture {number} for {}", part.id))?;
            let lease = self
                .textures
                .get(&number)
                .filter(|t| t.file == tex.file)
                .context("AGE Live2D texture not resident")?;
            part.texture = *table.entry(number).or_insert_with(|| {
                let i = frame.textures.len() as u32;
                frame.textures.push(lease.path.clone());
                i
            });
            // DrawParam_D3D_drawTexture_buffered@4c1ea0: byte
            // TEXTUREFACTOR with straight alpha and unflipped file UVs.
            let rgb = tex.rgb.map(|v| (v.clamp(0., 1.) * 255.).trunc() / 255.);
            for color in &mut part.colors {
                color[..3].copy_from_slice(&rgb);
                color[3] = (color[3].clamp(0., 1.) * 255.).trunc() / 255.;
            }
        }
        frame.validate()?;
        Ok(frame)
    }
}

#[derive(Default)]
pub(super) struct Runtime {
    models: BTreeMap<u32, Resident>,
    ids: BTreeMap<u32, u32>,
    next: u32,
    retired: Vec<String>,
}
impl Runtime {
    pub(super) fn missing(&self, live: &Live) -> Option<Load> {
        for (&slot, s) in &live.slots {
            if s.release != 0 {
                continue;
            }
            let cubism3 = s.cubism3;
            let Some(r) = self.models.get(&slot).filter(|r| r.matches(s)) else {
                return Some(Load::Model {
                    slot,
                    file: s.file,
                    cubism3,
                });
            };
            for (&number, t) in &s.textures {
                if r.textures.get(&number).is_none_or(|x| x.file != t.file) {
                    return Some(Load::Texture {
                        cubism3,
                        slot,
                        file: t.file,
                        number,
                    });
                }
            }
            for file in files(s) {
                let present = match &r.model {
                    Rig::Two { tracks, .. } => tracks.contains_key(&file),
                    Rig::Three { tracks, .. } => tracks.contains_key(&file),
                };
                if !present {
                    return Some(Load::Motion {
                        slot,
                        file,
                        cubism3,
                    });
                }
            }
        }
        None
    }
    pub(super) fn apply(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        state: &Live,
        asset: Asset,
        retire: &mut Vec<String>,
    ) -> Result<()> {
        self.sync(state, retire);
        match asset {
            Asset::Model {
                slot,
                file,
                mut model,
            } => {
                let Some(s) = state.slots.get(&slot).filter(|s| s.file == file) else {
                    return Ok(());
                };
                match &mut model {
                    Rig::Two { model, .. } => {
                        for (name, &v) in &s.pose {
                            let i = model.param_index(name);
                            model.set_param(i, v.into());
                        }
                    }
                    Rig::Three { model, .. } => cubism::restore(model, s),
                }
                let loaded = Resident {
                    serial: s.serial,
                    file,
                    model,
                    textures: BTreeMap::new(),
                };
                if let Some(old) = self.models.insert(slot, loaded) {
                    self.retired
                        .extend(old.textures.into_values().map(|t| t.path));
                }
            }
            Asset::Texture {
                slot,
                file,
                number,
                image,
            } => {
                ensure!(
                    slot < 10 && number < 10,
                    "AGE Live2D texture slot out of range"
                );
                if state
                    .slots
                    .get(&slot)
                    .and_then(|s| s.textures.get(&number))
                    .is_none_or(|t| t.file != file)
                {
                    return Ok(());
                }
                let r = self
                    .models
                    .get_mut(&slot)
                    .context("AGE Live2D texture without model")?;
                let asset = h.upload_rgba_lease(
                    id,
                    0x5900_0000 + 10 * slot + number,
                    image.width,
                    image.height,
                    image.rgba.into(),
                )?;
                let path = asset.relative().to_owned();
                if let Some(t) = r.textures.insert(number, Lease { file, path }) {
                    self.retired.push(t.path);
                }
            }
            Asset::Motion { slot, file, data } => {
                if state
                    .slots
                    .get(&slot)
                    .is_some_and(|s| files(s).any(|f| f == file))
                {
                    let r = self
                        .models
                        .get_mut(&slot)
                        .context("AGE Live2D motion without model")?;
                    let Rig::Two { tracks, .. } = &mut r.model else {
                        bail!("AGE MTN on incompatible model")
                    };
                    tracks.insert(file, data);
                }
            }
            Asset::Motion3 { slot, file, data } => {
                if state
                    .slots
                    .get(&slot)
                    .is_some_and(|s| files(s).any(|f| f == file))
                {
                    let r = self
                        .models
                        .get_mut(&slot)
                        .context("AGE Live2D motion without model")?;
                    let Rig::Three { tracks, .. } = &mut r.model else {
                        bail!("AGE motion3 on incompatible model")
                    };
                    tracks.insert(file, data);
                }
            }
        }
        Ok(())
    }
    pub(super) fn sync(&mut self, live: &Live, _retire: &mut Vec<String>) {
        self.models.retain(|index, r| {
            let Some(s) = live.slots.get(index).filter(|slot| r.matches(slot)) else {
                self.retired.extend(
                    std::mem::take(&mut r.textures)
                        .into_values()
                        .map(|t| t.path),
                );
                return false;
            };
            r.textures.retain(|number, t| {
                if s.textures.get(number).is_some_and(|tex| tex.file == t.file) {
                    return true;
                }
                self.retired.push(std::mem::take(&mut t.path));
                false
            });
            match &mut r.model {
                Rig::Two { tracks, .. } => tracks.retain(|file, _| files(s).any(|f| f == *file)),
                Rig::Three { tracks, .. } => tracks.retain(|file, _| files(s).any(|f| f == *file)),
            }
            true
        });
        self.ids.retain(|id, _| live.objects.contains_key(id));
    }
    pub(super) fn clear(&mut self, retire: &mut Vec<String>) {
        retire.append(&mut self.retired);
        for model in std::mem::take(&mut self.models).into_values() {
            retire.extend(model.textures.into_values().map(|t| t.path));
        }
        self.ids.clear();
        self.next = 0;
    }
    // A partial present may retain a layer referencing a replaced model.
    pub(super) fn collect(&mut self, shown: &Layers, retire: &mut Vec<String>) {
        if self.retired.is_empty() {
            return;
        }
        let keep: BTreeSet<&str> = shown
            .values()
            .filter_map(|v| v["paint"]["frame"]["textures"].as_array())
            .flatten()
            .filter_map(|v| v.as_str())
            .chain(
                self.models
                    .values()
                    .flat_map(|r| r.textures.values().map(|t| t.path.as_str())),
            )
            .collect();
        self.retired.retain_mut(|path| {
            if keep.contains(path.as_str()) {
                return true;
            }
            retire.push(std::mem::take(path));
            false
        });
    }
    // 4a6f30/4a83b0: unlike .moc, once a .moc3 has been drawn its
    // manager advances even when there is no visible record this frame.
    pub(super) fn update(&mut self, live: &mut Live) -> Result<()> {
        for (id, s) in &mut live.slots {
            if !s.cubism3 || !s.activated || s.release != 0 {
                continue;
            }
            let Some(r) = self.models.get_mut(id).filter(|r| r.matches(s)) else {
                continue;
            };
            if let Rig::Three { model, tracks } = &mut r.model {
                if !files(s).all(|file| tracks.contains_key(&file)) {
                    continue;
                }
                motion3::sample(model, tracks, s, live.now)?;
                cubism::evaluate(model, s);
            }
        }
        Ok(())
    }
    pub(super) fn draw(
        &mut self,
        live: &mut Live,
        next: &mut Layers,
        size: [u32; 2],
        canvas: [u32; 2],
        range: Option<(i32, i32)>,
    ) -> Result<()> {
        let mut ticks = 0usize;
        for (&handle, obj) in &live.objects {
            if range.is_some_and(|(first, count)| {
                let delta = i64::from(handle as i32) - i64::from(first);
                delta < 0 || delta >= i64::from(count)
            }) {
                continue;
            }
            let Some(slot) = obj.slot else { continue };
            let Some(s) = live.slots.get_mut(&slot) else {
                continue;
            };
            if s.cubism3 {
                ticks += 1;
            }
            if s.release != 0 {
                continue;
            }
            let model = self
                .models
                .get_mut(&slot)
                .filter(|r| r.matches(s))
                .context("AGE Live2D model not resident")?;
            let frame = model.frame(s, obj, size, canvas, live.now)?;
            if frame.parts.is_empty() {
                continue;
            }
            let id = *self.ids.entry(handle).or_insert_with(|| {
                let id = 0x5800_0000 + self.next;
                self.next = (self.next + 1) & 0x00ff_ffff;
                id
            });
            next.insert(id,json!({"id":id,"order":[handle as i32,-6],"rect":[0,0,size[0],size[1]],"paint":{"kind":"mesh","frame":frame}}));
        }
        // All released slots become unavailable immediately. Counting
        // after the walk avoids invalidating the record iterator.
        for _ in 0..ticks.min(2) {
            live.tick_releases();
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "age_live_player_tests.rs"]
mod tests;
