// SPDX-License-Identifier: MPL-2.0
//! The main screen as engine layers: every layer and background is its own
//! texture, mixed by the GPU.
use crate::{
    layers::{Bend, Body, Entry, Layer, Stage, View},
    player::Player,
    surface::{Rect, Surface, turned_bounds},
};
use anyhow::Result;
use crysirror_core::{image_processing::ImageResource, service::HostServices, state::ClientId};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

/// Engine blend of a native mode, and whether the source counts as opaque.
pub(crate) fn blend(mode: u8) -> (&'static str, bool) {
    match mode {
        0 | 13 => ("normal", true),
        4 | 17 => ("add", true),
        5 | 18 => ("subtract", true),
        6 | 19 => ("multiply", true),
        10 | 20 => ("screen", true),
        11 | 12 => ("source_over", false),
        _ => ("normal", false),
    }
}

struct Upload {
    version: u64,
    asset: String,
    used: u64,
    bytes: usize,
}

/// Pixels of a bitmap as they were at one version.
#[derive(Debug)]
struct Picture {
    client: ClientId,
    size: [u32; 2],
    rgba: Arc<[u8]>,
    opaque: bool,
}
impl ImageResource for Picture {
    fn client(&self) -> ClientId {
        self.client
    }
    fn size(&self) -> [u32; 2] {
        self.size
    }
    fn rgba(&self) -> Arc<[u8]> {
        self.rgba.clone()
    }
    fn opaque(&self) -> bool {
        self.opaque
    }
}

/// Textures kept that nothing shows at the moment.
const HOLD: usize = 128 << 20;

#[derive(Default)]
pub(crate) struct Composer {
    uploads: BTreeMap<(i32, bool), Upload>,
    /// Textures that go once the engine shows the next scene.
    gone: Vec<String>,
    round: u64,
    /// What the engine shows now, by engine layer.
    shown: BTreeMap<u32, Json>,
}

fn uv(surface: &Surface, part: Rect) -> Json {
    let (w, h) = (f64::from(surface.width), f64::from(surface.height));
    json!([
        f64::from(part.left) / w,
        f64::from(part.top) / h,
        f64::from(part.right) / w,
        f64::from(part.bottom) / h,
    ])
}

impl Composer {
    /// The texture of a bitmap, uploaded again when it has changed.
    pub fn asset(&mut self, h: &mut dyn HostServices, client: ClientId, id: i32, surface: &Surface, opaque: bool) -> Result<String> {
        let round = self.round;
        if let Some(upload) = self.uploads.get_mut(&(id, opaque))
            && upload.version == surface.version
        {
            upload.used = round;
            return Ok(upload.asset.clone());
        }
        let size = [surface.width as u32, surface.height as u32];
        let rgba = surface.upload(opaque);
        let bytes = rgba.len();
        let opaque_now = rgba.chunks_exact(4).all(|p| p[3] == 255);
        let picture = Picture { client, size, rgba, opaque: opaque_now };
        let asset = h.publish_image_resource(client, 1, Arc::new(picture))?.path.relative().to_owned();
        let upload = Upload { version: surface.version, asset: asset.clone(), used: round, bytes };
        if let Some(old) = self.uploads.insert((id, opaque), upload) {
            self.gone.push(old.asset);
        }
        Ok(asset)
    }

    fn layer(&mut self, h: &mut dyn HostServices, client: ClientId, stage: &Stage, id: i32, layer: &Layer) -> Result<Option<Json>> {
        if layer.opacity == 0 {
            return Ok(None);
        }
        let (blend, opaque) = blend(layer.mode);
        let [x, y] = layer.at;
        let [w, height] = layer.size();
        let mut json = json!({"rect": [x, y, w, height], "opacity": layer.opacity, "blend": blend});
        match &layer.body {
            Body::Picture(p) => {
                let Some(surface) = stage.surfaces.get(&p.source) else { return Ok(None) };
                let part = p.part.cut(surface.bounds());
                if part.empty() {
                    return Ok(None);
                }
                json["paint"] = json!({"kind": "image", "asset": self.asset(h, client, p.source, surface, opaque)?});
                if part != surface.bounds() {
                    json["uv"] = uv(surface, part);
                }
                if part != p.part {
                    // The part has moved over an edge of the source.
                    let (sx, sy) = (part.left - p.part.left, part.top - p.part.top);
                    json["rect"] = json!([x + sx, y + sy, part.width(), part.height()]);
                }
                if p.turned() {
                    // Pictures larger than the screen are cut natively as well.
                    let _ = turned_bounds;
                    json["transform"] = json!({
                        "scale_x": p.zoom, "scale_y": p.zoom,
                        "rotate": -f64::from(p.angle) / 512.0 * std::f64::consts::TAU,
                        "pivot_x": p.pivot[0], "pivot_y": p.pivot[1],
                    });
                }
            }
            Body::Solid { colour: [r, g, b], .. } => {
                json["blend"] = json!(match layer.mode {
                    2 => "add",
                    3 => "subtract",
                    _ => "normal",
                });
                json["paint"] = json!({"kind": "solid", "color": [r, g, b, 255]});
            }
        }
        json["key"] = json!([id, 0]);
        Ok(Some(json))
    }

    fn background(&mut self, h: &mut dyn HostServices, client: ClientId, stage: &Stage, view: &View, [w, height]: [i32; 2]) -> Result<Vec<Json>> {
        let covered = View { background: view.cover, offset: [0; 2], bend: None, layers: vec![], ..*view };
        let view = if stage.surfaces.contains_key(&view.cover) { &covered } else { view };
        let [r, g, b, _] = crate::surface::rgba(view.colour);
        let colour = json!({
            "rect": [0, 0, w, height], "key": [0, 1],
            "paint": {"kind": "solid", "color": [r, g, b, 255]},
        });
        let mut out = vec![];
        let Some(surface) = stage.surfaces.get(&view.background) else { return Ok(vec![colour]) };
        let paint = json!({"kind": "image", "asset": self.asset(h, client, view.background, surface, true)?});
        let whole = [surface.width, surface.height];
        let mut picture = json!({"key": [0, 2], "paint": paint});
        match view.bend {
            None => {
                picture["rect"] = json!([-view.offset[0], -view.offset[1], whole[0], whole[1]]);
                let covers = (0..2).all(|i| {
                    view.offset[i] >= 0 && view.offset[i] + [w, height][i] <= whole[i]
                });
                if !covers {
                    out.push(colour);
                }
            }
            Some(Bend::Part { at, size, from }) => {
                out.push(colour);
                picture["rect"] = json!([at[0], at[1], size[0], size[1]]);
                picture["uv"] = uv(surface, from);
            }
            Some(Bend::Turn { at, angle, zoom }) => {
                out.push(colour);
                picture["rect"] = json!([at[0], at[1], whole[0], whole[1]]);
                picture["transform"] = json!({
                    "scale_x": zoom, "scale_y": zoom,
                    "rotate": -f64::from(angle) / 512.0 * std::f64::consts::TAU,
                    "pivot_x": view.pivot[0], "pivot_y": view.pivot[1],
                });
            }
        }
        out.push(picture);
        Ok(out)
    }

    /// A screen as engine layers, bottom to top.
    fn view(&mut self, h: &mut dyn HostServices, client: ClientId, stage: &Stage, id: i32) -> Result<Vec<Json>> {
        let Some(screen) = stage.screens.get(&id) else { return Ok(vec![]) };
        let size = [screen.canvas.width, screen.canvas.height];
        let Some(view) = &screen.view else {
            let asset = self.asset(h, client, id, &screen.canvas, true)?;
            return Ok(vec![json!({
                "key": [id, 0], "rect": [0, 0, size[0], size[1]],
                "paint": {"kind": "image", "asset": asset},
            })]);
        };
        let mut out = if view.no_background { vec![] } else { self.background(h, client, stage, view, size)? };
        if !view.hide_own {
            self.list(h, client, stage, &view.layers, &mut out)?;
        }
        if !view.hide_overlay {
            self.list(h, client, stage, screen.overlay.as_deref().unwrap_or_default(), &mut out)?;
        }
        Ok(out)
    }
    fn list(&mut self, h: &mut dyn HostServices, client: ClientId, stage: &Stage, list: &[Entry], out: &mut Vec<Json>) -> Result<()> {
        for entry in list.iter().rev() {
            if let Some(layer) = stage.layers.get(&entry.layer).filter(|layer| layer.visible) {
                out.extend(self.layer(h, client, stage, entry.layer, layer)?);
            }
        }
        Ok(())
    }

    /// The operations that turn what is shown into a scene.
    fn change(&mut self, scene: Vec<Json>) -> Vec<Json> {
        let mut next = BTreeMap::new();
        let mut operations = vec![];
        for (order, mut layer) in scene.into_iter().enumerate() {
            let id = order as u32 + 1;
            if let Some(fields) = layer.as_object_mut() {
                fields.remove("key");
            }
            layer["id"] = json!(id);
            layer["order"] = json!([0, order]);
            if self.shown.get(&id) != Some(&layer) {
                operations.push(json!({"op": "put", "layer": layer}));
            }
            next.insert(id, layer);
        }
        for id in self.shown.keys().filter(|id| !next.contains_key(id)) {
            operations.push(json!({"op": "remove", "id": id}));
        }
        self.shown = next;
        operations
    }

    /// Forgets the textures of bitmaps that are gone, and the oldest of those
    /// not in use when they are too many.
    fn clean(&mut self, stage: &Stage) {
        let round = self.round;
        let lives = |id: i32| stage.surfaces.contains_key(&id) || stage.screens.contains_key(&id);
        let mut idle: Vec<_> = self.uploads.iter().filter(|(_, upload)| upload.used != round).map(|(key, upload)| (upload.used, *key)).collect();
        idle.sort_unstable_by_key(|(used, _)| std::cmp::Reverse(*used));
        let mut held = 0;
        for (_, key) in idle {
            held += self.uploads[&key].bytes;
            if !lives(key.0) || held > HOLD {
                self.gone.extend(self.uploads.remove(&key).map(|upload| upload.asset));
            }
        }
    }
}

/// Pictures of a running transition, as bitmaps with numbers of their own.
pub(crate) const OLD: i32 = -1;
pub(crate) const NEW: i32 = -2;

impl Player {
    /// Shows the main screen as it is now.
    pub fn show(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.composer.round += 1;
        let mut scene = vec![];
        for (id, pane) in self.stage.panes.shown() {
            self.pane_scene(h, id, &pane, &mut scene)?;
        }
        if let Some((_, handle)) = self.widgets.shown
            && let Some(layer) = self.stage.layers.get(&handle)
        {
            // A tip has a window of its own natively, over all others.
            scene.extend(self.composer.layer(h, self.client, &self.stage, handle, layer)?);
        }
        self.movie_scene(h, &mut scene)?;
        if let Some(sheet) = &self.system.sheet {
            sheet.scene(&mut scene);
        }
        let operations = self.composer.change(scene);
        self.composer.clean(&self.stage);
        if !operations.is_empty() {
            let batch = serde_json::to_vec(&json!({"layers": operations}))?;
            h.submit_engine(self.client, 1, &batch)?;
        }
        for asset in std::mem::take(&mut self.composer.gone) {
            h.release_image_resource(self.client, &asset)?;
        }
        Ok(())
    }

    /// What a screen shows now, bottom to top.
    pub(crate) fn screen_layers(&mut self, h: &mut dyn HostServices, id: i32) -> Result<Vec<Json>> {
        let Some(screen) = self.stage.screens.get(&id) else { return Ok(vec![]) };
        let size = [screen.canvas.width, screen.canvas.height];
        let changing = self.running.as_ref().is_some_and(|running| running.screen == id);
        if screen.frozen && !changing {
            // Held back updates leave the picture of the moment it was asked.
            let asset = self.composer.asset(h, self.client, id, &screen.canvas, true)?;
            return Ok(vec![json!({
                "rect": [0, 0, size[0], size[1]],
                "paint": {"kind": "image", "asset": asset},
            })]);
        }
        Ok(match self.running.take_if(|running| running.screen == id) {
            Some(mut running) => {
                let progress = running.transition.progress(self.now);
                let mut assets = [String::new(), String::new()];
                for (slot, (id, picture)) in
                    assets.iter_mut().zip([(OLD, &running.old), (NEW, &running.new)])
                {
                    if let Some(picture) = picture {
                        *slot = self.composer.asset(h, self.client, id, picture, true)?;
                    }
                }
                let mut planes = BTreeMap::new();
                if let crate::transition::Kind::Rule { plane, .. } = running.transition.kind
                    && let Some(surface) = self.stage.surfaces.get(&plane)
                {
                    planes.insert(plane, self.composer.asset(h, self.client, plane, surface, true)?);
                }
                let random = &mut self.system;
                let parts = running.transition.frame(
                    progress,
                    size,
                    &mut || random.fraction(),
                    |plane| planes.get(&plane).cloned(),
                )?;
                self.running = Some(running);
                parts
                    .into_iter()
                    .map(|part| {
                        let mut json = part.json;
                        if json.get("paint").is_none() {
                            let asset = &assets[usize::from(part.new)];
                            json["paint"] = json!({"kind": "image", "asset": asset});
                        }
                        json
                    })
                    .collect()
            }
            None => self.composer.view(h, self.client, &self.stage, id)?,
        })
    }
}
