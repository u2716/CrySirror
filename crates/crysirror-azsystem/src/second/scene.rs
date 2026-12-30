// SPDX-License-Identifier: MPL-2.0
//! What a screen shows: numbered things with a depth, each a drawing of
//! pictures and letters, and scenes frozen out of them.
use crate::{files::Picture, stage::Art};
use serde_json::{Value as Json, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// The farthest depth. Things of a larger depth lie under those of a smaller.
pub(crate) const FAR: i32 = 0xf_ffff;

/// Pixels that did not come from a file of the game. They have a name of
/// their own until they are uploaded.
pub(crate) struct Upload {
    pub name: String,
    pub size: [i32; 2],
    pub rgba: RefCell<Vec<u8>>,
    pub asset: RefCell<Option<String>>,
}

/// A drawing, from its corner.
#[derive(Clone, Default)]
pub(crate) struct Look {
    pub size: [i32; 2],
    pub art: Vec<Art>,
    /// A filter over all of it.
    pub filter: Option<Json>,
    pub keep: Vec<Rc<Upload>>,
}

impl Look {
    pub fn picture(picture: &Picture) -> Self {
        Self { size: picture.size, art: vec![Art::picture(picture)], ..Self::default() }
    }
    pub fn solid(size: [i32; 2], colour: [u8; 3]) -> Self {
        Self { size, art: vec![Art::solid(size, colour, 255)], ..Self::default() }
    }
    pub fn upload(upload: &Rc<Upload>) -> Self {
        let art = Art {
            at: [0; 2],
            size: upload.size,
            paint: json!({"kind": "image", "asset": upload.name}),
            source: None,
            whole: upload.size,
            opaque: false,
        };
        Self { size: upload.size, art: vec![art], keep: vec![upload.clone()], ..Self::default() }
    }
    pub fn scene(scene: &Scene, size: [i32; 2]) -> Self {
        let art = Art {
            at: [0; 2],
            size,
            paint: scene.paint(size),
            source: None,
            whole: size,
            opaque: true,
        };
        Self { size, art: vec![art], filter: None, keep: scene.keep.clone() }
    }
    /// One picture out of the whole drawing, for what cannot be done part by
    /// part.
    pub fn flat(&self) -> Self {
        let whole = |art: &Art| art.at == [0; 2] && art.size == self.size && art.source.is_none();
        if self.art.len() == 1 && self.filter.is_none() && whole(&self.art[0]) {
            return self.clone();
        }
        let art = Art {
            at: [0; 2],
            size: self.size,
            paint: over(self.size, 0, &self.layers([0; 2])),
            source: None,
            whole: self.size,
            opaque: false,
        };
        Self { size: self.size, art: vec![art], filter: None, keep: self.keep.clone() }
    }
    pub fn paint_layers(&self) -> Vec<Json> {
        self.layers([0; 2])
    }
    fn layers(&self, at: [i32; 2]) -> Vec<Json> {
        let filter = self.filter.as_ref();
        let layer = |art: &Art| {
            let mut layer = art.json(at, 255);
            if let Some(filter) = filter {
                layer["filter"] = filter.clone();
            }
            layer
        };
        self.art.iter().map(layer).collect()
    }
    /// Puts another drawing on this one.
    pub fn blit(&mut self, at: [i32; 2], other: &Self) {
        let other = if other.filter.is_some() || self.filter.is_some() { other.flat() } else { other.clone() };
        if self.filter.is_some() {
            *self = self.flat();
        }
        self.art.extend(other.art.into_iter().map(|mut art| {
            art.at = [art.at[0] + at[0], art.at[1] + at[1]];
            art
        }));
        self.keep.extend(other.keep);
    }
    /// The drawing at another size.
    pub fn stretched(&self, size: [i32; 2]) -> Self {
        let mut look = self.flat();
        look.art[0].size = size;
        look.size = size;
        look
    }
    /// A part of the drawing as one of its own.
    pub fn cut(&self, [x, y]: [i32; 2], size: [i32; 2]) -> Self {
        let mut look = self.flat();
        let art = &mut look.art[0];
        (art.source, art.whole, art.size) = (Some([x, y, size[0], size[1]]), self.size, size);
        look.size = size;
        look
    }
    pub fn filtered(&self, filter: Json) -> Self {
        let mut look = if self.filter.is_some() { self.flat() } else { self.clone() };
        look.filter = Some(filter);
        look
    }
}

/// A thing on the screen. It exists for its task whether it shows or not.
#[derive(Clone)]
pub(crate) struct Node {
    pub task: u32,
    pub at: [i32; 2],
    pub z: i32,
    pub registered: bool,
    pub look: Look,
    /// Alpha, red, green, blue.
    pub diffuse: [i32; 4],
    pub rotate: f32,
    pub scale: [f32; 2],
    pub method: i32,
    pub serial: u64,
    /// A script object may leave it where it moved it.
    pub stays: bool,
}

impl Node {
    pub fn new(task: u32, look: Look) -> Self {
        Self {
            task,
            at: [0; 2],
            z: 0,
            registered: false,
            look,
            diffuse: [255; 4],
            rotate: 0.0,
            scale: [1.0; 2],
            method: 0,
            serial: 0,
            stays: false,
        }
    }
    pub fn inside(&self, [x, y]: [i32; 2]) -> bool {
        let [w, h] = self.look.size;
        (self.at[0]..self.at[0] + w).contains(&x) && (self.at[1]..self.at[1] + h).contains(&y)
    }
    fn json(&self, out: &mut Vec<Json>) {
        let [alpha, tint @ ..] = self.diffuse;
        let turned = self.rotate != 0.0 || self.scale != [1.0; 2];
        let tinted = tint != [255; 3];
        let whole = turned || tinted || self.method != 0 || alpha < 255 && self.look.art.len() > 1;
        if !whole && self.look.filter.is_none() || self.look.art.len() == 1 && !tinted {
            let from = out.len();
            out.extend(self.look.layers(self.at));
            out[from..].iter_mut().for_each(|layer| self.finish(layer, turned));
            return;
        }
        let mut look = self.look.flat();
        if tinted {
            look = look.filtered(json!({"multiply": tint.map(|n| n as f32 / 255.0)}));
        }
        let mut layers = look.layers(self.at);
        layers.iter_mut().for_each(|layer| self.finish(layer, turned));
        out.append(&mut layers);
    }
    fn finish(&self, layer: &mut Json, turned: bool) {
        if self.diffuse[0] < 255 {
            layer["opacity"] = json!(self.diffuse[0].max(0));
        }
        if turned {
            let [w, h] = self.look.size.map(|n| n as f32);
            layer["transform"] = json!({
                "pivot_x": w / 2.0, "pivot_y": h / 2.0, "rotate": self.rotate.to_radians(),
                "scale_x": self.scale[0], "scale_y": self.scale[1],
            });
        }
        let stored = |mode: &str| json!({"stored_byte": {"mode": mode}});
        match self.method {
            1 => layer["blend"] = json!("add"),
            2 => layer["blend"] = json!("subtract"),
            3 => layer["blend"] = json!("modulate"),
            4 => layer["blend"] = json!("screen"),
            5 => layer["blend"] = stored("darken"),
            6 => layer["blend"] = stored("lighten"),
            _ => {}
        }
    }
}

/// Numbered things of all tasks.
#[derive(Default)]
pub(crate) struct Stage {
    pub nodes: BTreeMap<u32, Node>,
    serial: u64,
}

impl Stage {
    pub fn show(&mut self, id: u32, at: [i32; 2], z: i32) {
        self.serial += 1;
        let serial = self.serial;
        if let Some(node) = self.nodes.get_mut(&id) {
            (node.at, node.z, node.registered, node.serial) = (at, z, true, serial);
        }
    }
    pub fn hide(&mut self, id: u32) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.registered = false;
        }
    }
    /// What a task shows between two depths.
    pub fn scene(&self, task: u32, [near, far]: [i32; 2]) -> Scene {
        let shows = |node: &&Node| {
            node.task == task && node.registered && node.diffuse[0] > 0 && (near..=far).contains(&node.z)
        };
        let mut nodes: Vec<&Node> = self.nodes.values().filter(shows).collect();
        nodes.sort_by_key(|node| (-node.z, node.serial));
        let mut scene = Scene::default();
        for node in nodes {
            node.json(&mut scene.layers);
            scene.keep.extend(node.look.keep.iter().cloned());
        }
        scene
    }
}

/// Layers bottom to top, with the pixels they need.
#[derive(Clone, Default)]
pub(crate) struct Scene {
    pub layers: Vec<Json>,
    pub keep: Vec<Rc<Upload>>,
}

/// Layers as one picture, on a black ground of some opacity.
pub(crate) fn over(size: [i32; 2], alpha: u8, layers: &[Json]) -> Json {
    let ground = json!({
        "rect": [0, 0, size[0], size[1]],
        "paint": {"kind": "solid", "color": [0, 0, 0, alpha]},
    });
    let mut layers = crate::stage::numbered([&[ground], layers].concat());
    layers.iter_mut().skip(1).for_each(|layer| layer["parent"] = json!(1));
    json!({"kind": "snapshot", "size": size, "layers": layers})
}

impl Scene {
    pub fn paint(&self, size: [i32; 2]) -> Json {
        over(size, 255, &self.layers)
    }
}

const LUMA: [f64; 3] = [0.298_9, 0.586_6, 0.114_5];
const HEAD: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform vec4 uA;
float level(vec3 c) { return dot(c, vec3(0.2989, 0.5866, 0.1145)); }
void main() { vec4 c = texture2D(uSampler, vTextureCoord); ";

/// Filters the program has for its surfaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Filter {
    Gray,
    Sepia,
    /// Towards a colour, by the light of each pixel.
    Tint([i32; 3]),
    Saturation(i32),
    Brightness([i32; 3]),
    Inverse,
    AlphaInverse,
    Interlace([i32; 2]),
    Blur([i32; 2]),
}

impl Filter {
    /// The filter of a picture's record: a kind and its values.
    pub fn of_record([kind, a, b, c, _]: [i32; 5]) -> Option<Self> {
        match kind {
            1 => Some(Self::Gray),
            2 => Some(Self::Sepia),
            3 => Some(Self::Brightness([a, b, c])),
            _ => None,
        }
    }
    pub fn json(self) -> Json {
        let program = |body: &str, values: [f32; 4]| {
            json!({"program": {"glsl": format!("{HEAD}{body} }}"), "params": values.map(f32::to_bits), "nearest": true}})
        };
        let tint = |[r, g, b]: [i32; 3], knee: f32| {
            let body = "float v = level(c.rgb); float k = uA.w;
                vec3 t = v < k ? uA.rgb * v / k : min(uA.rgb + (v - k) / (1.0 - k), vec3(1.0));
                gl_FragColor = vec4(t, c.a);";
            program(body, [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, knee])
        };
        match self {
            Self::Gray => json!({"mono": 1.0, "luma_weights": LUMA}),
            Self::Sepia => {
                let body = "float v = level(c.rgb); float k = 128.0 / 255.0;
                    vec3 t = v < k ? uA.rgb * v / k : uA.rgb + (vec3(1.0) - uA.rgb) * (v - k) / (1.0 - k);
                    gl_FragColor = vec4(t, c.a);";
                program(body, [160.0 / 255.0, 128.0 / 255.0, 97.0 / 255.0, 0.0])
            }
            Self::Tint(colour) => {
                let level = (0..3).map(|i| LUMA[i] * f64::from(colour[i])).sum::<f64>() / 255.0;
                tint(colour, (level as f32).clamp(1.0 / 255.0, 254.0 / 255.0))
            }
            Self::Saturation(n) => program(
                "float v = level(c.rgb);
                gl_FragColor = vec4(clamp(vec3(v) + (c.rgb - vec3(v)) * uA.x, 0.0, 1.0), c.a);",
                [(n + 1) as f32 / 256.0, 0.0, 0.0, 0.0],
            ),
            Self::Brightness(values) => {
                json!({"multiply": values.map(|n| (n.clamp(0, 255) + 1) as f32 / 256.0)})
            }
            Self::Inverse => program("gl_FragColor = vec4(1.0) - c;", [0.0; 4]),
            Self::AlphaInverse => program("gl_FragColor = vec4(c.rgb, 1.0 - c.a);", [0.0; 4]),
            Self::Interlace([_, h]) => program(
                "float odd = mod(floor(vTextureCoord.y * uA.x), 2.0);
                gl_FragColor = vec4(odd > 0.5 ? c.rgb * 0.5 : c.rgb, c.a);",
                [h as f32, 0.0, 0.0, 0.0],
            ),
            Self::Blur([w, h]) => json!({"distortion": {
                "kind": "nine_tap", "offset": [1.0 / w.max(1) as f32, 1.0 / h.max(1) as f32],
                "center_weight": 1.0 / 9.0, "neighbor_weight": 1.0 / 9.0,
            }}),
        }
    }
}
