// SPDX-License-Identifier: MPL-2.0
//! What the program draws on its bitmaps, kept as the things that were drawn.
//! Each becomes a layer of the engine.
use crysirror_core::{image_processing::ImageResource, state::ClientId};
use serde_json::{Value as Json, json};
use std::sync::{Arc, Mutex};

/// Names of uploaded pictures that nothing shows any more.
pub type Bin = Arc<Mutex<Vec<String>>>;

#[derive(Debug)]
pub struct Pixels {
    pub client: ClientId,
    pub size: [u32; 2],
    pub rgba: Arc<[u8]>,
}
impl ImageResource for Pixels {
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
        self.rgba.chunks_exact(4).all(|p| p[3] == 255)
    }
}

/// An uploaded picture. The engine keeps it as long as something draws it.
#[derive(Debug)]
pub struct Picture {
    pub asset: String,
    pub size: [i32; 2],
    pub opaque: bool,
    pub pixels: Arc<[u8]>,
    pub bin: Bin,
}
impl Drop for Picture {
    fn drop(&mut self) {
        if let Ok(mut bin) = self.bin.lock() {
            bin.push(std::mem::take(&mut self.asset));
        }
    }
}
impl Picture {
    pub fn alpha(&self, [x, y]: [i32; 2]) -> u8 {
        let [w, h] = self.size;
        if (0..w).contains(&x) && (0..h).contains(&y) { self.pixels[((y * w + x) * 4 + 3) as usize] } else { 0 }
    }
}

/// Left, top, width and height.
pub type Rect = [i32; 4];

pub fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let from = [a[0].max(b[0]), a[1].max(b[1])];
    let to = [(a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3])];
    (from[0] < to[0] && from[1] < to[1]).then(|| [from[0], from[1], to[0] - from[0], to[1] - from[1]])
}

#[derive(Clone, Debug)]
pub struct Art {
    pub rect: Rect,
    pub paint: Json,
    /// Part of the picture in pixels, and the size of the picture.
    pub source: Option<(Rect, [i32; 2])>,
    pub opaque: bool,
    /// Outside of it nothing shows.
    pub clip: Option<Rect>,
    /// Other properties of the layer.
    pub more: Vec<(&'static str, Json)>,
    pub held: Vec<Arc<Picture>>,
}

impl Art {
    pub fn new(rect: Rect, paint: Json) -> Self {
        Self { rect, paint, source: None, opaque: false, clip: None, more: vec![], held: vec![] }
    }
    pub fn picture(picture: &Arc<Picture>, at: [i32; 2]) -> Self {
        let [w, h] = picture.size;
        Self {
            opaque: picture.opaque,
            held: vec![picture.clone()],
            ..Self::new([at[0], at[1], w, h], json!({"kind": "image", "asset": picture.asset}))
        }
    }
    /// A part at its own size; what lies outside of the picture is left out.
    pub fn part(picture: &Arc<Picture>, source: Rect, at: [i32; 2]) -> Option<Self> {
        let [w, h] = picture.size;
        let own = overlap(source, [0, 0, w, h])?;
        let at = [at[0] + own[0] - source[0], at[1] + own[1] - source[1]];
        Some(Self {
            rect: [at[0], at[1], own[2], own[3]],
            source: Some((own, picture.size)),
            ..Self::picture(picture, at)
        })
    }
    pub fn solid(rect: Rect, [r, g, b]: [u8; 3], alpha: u8) -> Self {
        Self { opaque: alpha == 255, ..Self::new(rect, json!({"kind": "solid", "color": [r, g, b, alpha]})) }
    }
    pub fn with(mut self, name: &'static str, value: Json) -> Self {
        self.opaque = false;
        self.more.push((name, value));
        self
    }
    pub fn moved(mut self, [x, y]: [i32; 2]) -> Self {
        self.rect = [self.rect[0] + x, self.rect[1] + y, self.rect[2], self.rect[3]];
        if let Some(clip) = &mut self.clip {
            *clip = [clip[0] + x, clip[1] + y, clip[2], clip[3]];
        }
        self
    }
    /// Cuts it to an area. `None` when nothing is left.
    pub fn cut(mut self, area: Rect) -> Option<Self> {
        let clip = overlap(self.clip.unwrap_or(self.rect), area)?;
        self.clip = (clip != self.rect).then_some(clip);
        Some(self)
    }
    fn shown(&self) -> Rect {
        self.clip.unwrap_or(self.rect)
    }
    pub fn json(&self) -> Json {
        let mut json = json!({"rect": self.rect, "paint": self.paint});
        if let Some(([x, y, w, h], whole)) = self.source {
            let [iw, ih] = whole.map(f64::from);
            json["uv"] = json!([
                f64::from(x) / iw,
                f64::from(y) / ih,
                f64::from(x + w) / iw,
                f64::from(y + h) / ih,
            ]);
        }
        if let Some([x, y, w, h]) = self.clip {
            json["source_crop"] = json!([x - self.rect[0], y - self.rect[1], w, h]);
        }
        for (name, value) in &self.more {
            json[*name] = value.clone();
        }
        json
    }
}

/// Drawings on one bitmap, bottom to top.
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub size: [i32; 2],
    pub arts: Vec<Art>,
}

impl Sheet {
    pub fn filled(size: [i32; 2], colour: [u8; 3]) -> Self {
        Self { size, arts: vec![Art::solid([0, 0, size[0], size[1]], colour, 255)] }
    }
    pub fn whole(&self) -> Rect {
        [0, 0, self.size[0], self.size[1]]
    }
    pub fn draw(&mut self, art: Art) {
        let Some(art) = art.cut(self.whole()) else { return };
        if art.opaque {
            // What is under it never shows again.
            let over = art.shown();
            self.arts.retain(|under| overlap(under.shown(), over) != Some(under.shown()));
        }
        self.arts.push(art);
    }
    /// All of it as one drawing.
    pub fn snapshot(&self, at: [i32; 2]) -> Art {
        let mut layers = numbered(std::iter::once(&Art::solid(self.whole(), [0; 3], 0)).chain(&self.arts));
        layers.iter_mut().skip(1).for_each(|layer| layer["parent"] = json!(1));
        let paint = json!({"kind": "snapshot", "size": self.size, "layers": layers});
        Art {
            opaque: self.arts.first().is_some_and(|art| art.opaque && art.shown() == self.whole()),
            held: self.arts.iter().flat_map(|art| art.held.iter().cloned()).collect(),
            ..Art::new([at[0], at[1], self.size[0], self.size[1]], paint)
        }
    }
    /// A part of all of it.
    pub fn region(&self, source: Rect, at: [i32; 2]) -> Art {
        Art {
            rect: [at[0], at[1], source[2], source[3]],
            source: Some((source, self.size)),
            ..self.snapshot(at)
        }
    }
}

/// Gives layers the numbers and the order the engine asks for.
fn numbered<'a>(arts: impl Iterator<Item = &'a Art>) -> Vec<Json> {
    arts.enumerate()
        .map(|(i, art)| {
            let mut layer = art.json();
            layer["id"] = json!(i as u32 + 1);
            layer["order"] = json!([0, i]);
            layer
        })
        .collect()
}

/// Sends the difference between what the engine shows and a new scene.
#[derive(Default)]
pub struct Composer {
    shown: Vec<Json>,
    /// The pictures in it stay until they are replaced.
    held: Vec<Arc<Picture>>,
}
impl Composer {
    pub fn change(&mut self, sheet: &Sheet) -> Vec<Json> {
        let scene = numbered(sheet.arts.iter());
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
        self.held = sheet.arts.iter().flat_map(|art| art.held.iter().cloned()).collect();
        operations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_drawings_replace_what_they_cover() {
        let mut sheet = Sheet::filled([100, 50], [255; 3]);
        sheet.draw(Art::solid([10, 10, 5, 5], [0; 3], 128));
        sheet.draw(Art::solid([90, 40, 20, 20], [1; 3], 255));
        assert_eq!((sheet.arts.len(), sheet.arts[2].shown()), (3, [90, 40, 10, 10]));
        sheet.draw(Art::solid([0, 0, 50, 50], [2; 3], 255));
        assert_eq!(sheet.arts.len(), 3);
        sheet.draw(Art::solid([0, 0, 100, 50], [3; 3], 255));
        assert_eq!(sheet.arts.len(), 1);
        assert!(sheet.snapshot([0; 2]).opaque);
        sheet.draw(Art::solid([200, 0, 5, 5], [0; 3], 255));
        assert_eq!(sheet.arts.len(), 1);
    }

    #[test]
    fn a_dropped_picture_is_given_back() {
        let bin = Bin::default();
        let picture = Arc::new(Picture {
            asset: "a".into(),
            size: [2, 1],
            opaque: false,
            pixels: vec![0, 0, 0, 255, 0, 0, 0, 9].into(),
            bin: bin.clone(),
        });
        assert_eq!((picture.alpha([1, 0]), picture.alpha([2, 0])), (9, 0));
        let part = Art::part(&picture, [1, 0, 5, 5], [10, 10]).unwrap();
        assert_eq!(part.rect, [10, 10, 1, 1]);
        assert_eq!(part.json()["uv"], json!([0.5, 0.0, 1.0, 1.0]));
        drop(picture);
        assert!(bin.lock().unwrap().is_empty());
        drop(part);
        assert_eq!(*bin.lock().unwrap(), ["a"]);
    }
}
