// SPDX-License-Identifier: MPL-2.0
//! What the program calls its screen: a canvas and pictures stacked on it by
//! order numbers, each its own engine layer.
use crate::files::Picture;
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

/// One drawn thing, placed from the corner of its layer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Art {
    pub at: [i32; 2],
    pub size: [i32; 2],
    pub paint: Json,
    /// Part of the picture in pixels: left, top, width, height.
    pub source: Option<[i32; 4]>,
    /// Size of the whole picture `source` is a part of.
    pub whole: [i32; 2],
    pub opaque: bool,
}

impl Art {
    pub fn picture(picture: &Picture) -> Self {
        Self {
            at: [0; 2],
            size: picture.size,
            paint: json!({"kind": "image", "asset": picture.asset}),
            source: None,
            whole: picture.size,
            opaque: !picture.alpha,
        }
    }
    /// A part of a picture at its own size.
    pub fn part(picture: &Picture, source: [i32; 4], at: [i32; 2]) -> Self {
        Self { at, size: [source[2], source[3]], source: Some(source), ..Self::picture(picture) }
    }
    pub fn solid(size: [i32; 2], [r, g, b]: [u8; 3], alpha: u8) -> Self {
        Self {
            at: [0; 2],
            size,
            paint: json!({"kind": "solid", "color": [r, g, b, alpha]}),
            source: None,
            whole: size,
            opaque: alpha == 255,
        }
    }
    pub fn moved(mut self, at: [i32; 2]) -> Self {
        self.at = at;
        self
    }
    pub fn json(&self, origin: [i32; 2], alpha: i32) -> Json {
        let [w, h] = self.size;
        let mut json = json!({
            "rect": [origin[0] + self.at[0], origin[1] + self.at[1], w, h],
            "paint": self.paint,
        });
        if alpha < 255 {
            json["opacity"] = json!(alpha);
        }
        if let Some([x, y, sw, sh]) = self.source {
            let [iw, ih] = self.whole.map(f64::from);
            json["uv"] = json!([
                f64::from(x) / iw,
                f64::from(y) / ih,
                f64::from(x + sw) / iw,
                f64::from(y + sh) / ih,
            ]);
        }
        json
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Layer {
    pub at: [i32; 2],
    pub order: i32,
    pub alpha: i32,
    pub shown: bool,
    pub size: [i32; 2],
    pub art: Vec<Art>,
    serial: u64,
}

pub(crate) const CANVAS: [i32; 2] = [640, 480];

/// Names of layers: a group of the running screen and a number in it.
pub(crate) type Id = (u8, i32);

#[derive(Clone, Default)]
pub(crate) struct Stage {
    /// Blitted pictures under all layers; they stay between screens.
    canvas: Vec<Art>,
    layers: BTreeMap<Id, Layer>,
    serial: u64,
    /// Something differs from what was shown last.
    pub changed: bool,
}

impl Stage {
    pub fn blit(&mut self, art: Art) {
        let covers = (0..2).all(|i| art.at[i] <= 0 && art.at[i] + art.size[i] >= CANVAS[i]);
        if covers && art.opaque {
            self.canvas.clear();
        }
        self.canvas.push(art);
        self.changed = true;
    }
    pub fn blit_picture(&mut self, picture: &Option<Arc<Picture>>, at: [i32; 2]) {
        if let Some(picture) = picture {
            self.blit(Art::picture(picture).moved(at));
        }
    }
    pub fn blacken(&mut self) {
        self.blit(Art::solid(CANVAS, [0; 3], 255));
    }
    /// The scene that shows now stays under everything.
    pub fn keep(&mut self, scene: &[Json]) {
        self.canvas = vec![Art {
            at: [0; 2],
            size: CANVAS,
            paint: snapshot(scene),
            source: None,
            whole: CANVAS,
            opaque: true,
        }];
        self.changed = true;
    }
    /// Puts a layer over those of the same order. A name is used once.
    pub fn add(&mut self, id: Id, at: [i32; 2], order: i32, size: [i32; 2], art: Vec<Art>) {
        self.serial += 1;
        let serial = self.serial;
        self.layers.insert(id, Layer { at, order, alpha: 255, shown: true, size, art, serial });
        self.changed = true;
    }
    pub fn add_picture(&mut self, id: Id, at: [i32; 2], order: i32, picture: &Option<Arc<Picture>>) {
        if let Some(picture) = picture {
            self.add(id, at, order, picture.size, vec![Art::picture(picture)]);
        }
    }
    pub fn remove(&mut self, id: Id) {
        self.changed |= self.layers.remove(&id).is_some();
    }
    pub fn clear(&mut self) {
        self.layers.clear();
        self.changed = true;
    }
    pub fn get(&self, id: Id) -> Option<&Layer> {
        self.layers.get(&id)
    }
    pub fn edit(&mut self, id: Id) -> Option<&mut Layer> {
        self.changed = true;
        self.layers.get_mut(&id)
    }
    pub fn place(&mut self, id: Id, at: [i32; 2]) {
        if self.layers.get(&id).is_some_and(|layer| layer.at != at)
            && let Some(layer) = self.edit(id)
        {
            layer.at = at;
        }
    }
    pub fn shift(&mut self, id: Id, by: [i32; 2]) {
        if let Some(layer) = self.edit(id) {
            layer.at = [layer.at[0] + by[0], layer.at[1] + by[1]];
        }
    }
    pub fn fade(&mut self, id: Id, alpha: i32) {
        if self.layers.get(&id).is_some_and(|layer| layer.alpha != alpha)
            && let Some(layer) = self.edit(id)
        {
            layer.alpha = alpha;
        }
    }
    pub fn fade_by(&mut self, id: Id, by: i32) {
        if let Some(layer) = self.edit(id) {
            layer.alpha = (layer.alpha + by).clamp(0, 255);
        }
    }
    pub fn order(&mut self, id: Id, order: i32) {
        self.serial += 1;
        let serial = self.serial;
        if let Some(layer) = self.edit(id)
            && layer.order != order
        {
            (layer.order, layer.serial) = (order, serial);
        }
    }
    pub fn show(&mut self, id: Id, shown: bool) {
        if self.layers.get(&id).is_some_and(|layer| layer.shown != shown)
            && let Some(layer) = self.edit(id)
        {
            layer.shown = shown;
        }
    }
    pub fn redraw(&mut self, id: Id, art: Vec<Art>) {
        if self.layers.get(&id).is_some_and(|layer| layer.art != art)
            && let Some(layer) = self.edit(id)
        {
            layer.art = art;
        }
    }

    /// Everything as engine layers, bottom to top, up to an order number.
    pub fn scene(&self, limit: i32) -> Vec<Json> {
        let mut scene: Vec<Json> = self.canvas.iter().map(|art| art.json([0; 2], 255)).collect();
        let covers = |art: &Art, at: [i32; 2]| {
            art.opaque && (0..2).all(|i| at[i] + art.at[i] <= 0 && at[i] + art.at[i] + art.size[i] >= CANVAS[i])
        };
        let mut layers: Vec<&Layer> = self
            .layers
            .values()
            .filter(|layer| layer.shown && layer.alpha > 0 && layer.order <= limit)
            .collect();
        layers.sort_by_key(|layer| (layer.order, layer.serial));
        for layer in layers {
            for art in &layer.art {
                // What lies under a whole picture does not show.
                if layer.alpha >= 255 && covers(art, layer.at) {
                    scene.clear();
                }
                scene.push(art.json(layer.at, layer.alpha));
            }
        }
        scene
    }
}

/// A scene drawn as one picture, for effects on all of it.
pub(crate) fn snapshot(scene: &[Json]) -> Json {
    let ground = json!({
        "rect": [0, 0, CANVAS[0], CANVAS[1]],
        "paint": {"kind": "solid", "color": [0, 0, 0, 255]},
    });
    let mut layers = numbered([&[ground], scene].concat());
    layers.iter_mut().skip(1).for_each(|layer| layer["parent"] = json!(1));
    json!({"kind": "snapshot", "size": CANVAS, "layers": layers})
}

/// Gives layers the numbers and the order the engine asks for.
pub(crate) fn numbered(scene: Vec<Json>) -> Vec<Json> {
    scene
        .into_iter()
        .enumerate()
        .map(|(i, mut layer)| {
            layer["id"] = json!(i as u32 + 1);
            layer["order"] = json!([0, i]);
            layer
        })
        .collect()
}

/// Sends the difference between what the engine shows and a new scene.
#[derive(Default)]
pub(crate) struct Composer {
    shown: Vec<Json>,
}

impl Composer {
    pub fn change(&mut self, scene: Vec<Json>) -> Vec<Json> {
        let scene = numbered(scene);
        let mut operations: Vec<Json> = scene
            .iter()
            .enumerate()
            .filter(|(i, layer)| self.shown.get(*i) != Some(layer))
            .map(|(_, layer)| json!({"op": "put", "layer": layer}))
            .collect();
        for i in scene.len()..self.shown.len() {
            operations.push(json!({"op": "remove", "id": i as u32 + 1}));
        }
        self.shown = scene;
        operations
    }
    /// What the engine shows, bottom to top.
    pub fn shown(&self) -> &[Json] {
        &self.shown
    }
}
