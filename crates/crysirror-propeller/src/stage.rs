// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::image_processing::RgbaImage;
use crysirror_resource::{DecodeContext, io::read_all_checked};
use serde_json::Value;
use std::collections::BTreeSet;
type Key = (String, i32);
pub(super) type Decoded = (Key, RgbaImage, [u32; 2]);
struct Texture {
    path: String,
    size: [u32; 2],
}
struct Sequence {
    start: u64,
    first: i32,
    last: i32,
    step: u64,
    repeat: bool,
}
struct Motion {
    start: u64,
    duration: u64,
    from: f32,
    to: f32,
}
pub(super) struct Sprite {
    pub asset: String,
    pub visible: bool,
    pub disabled: bool,
    pub(super) frame: i32,
    pub(super) blend: i32,
    mask: Option<Box<Sprite>>,
    wave: [i32; 3],
    curve: f32,
    ease: f32,
    seq: Option<Sequence>,
    // x, y, scale x/y, rotation, opacity, source rectangle, blur
    pub(super) values: [f32; 11],
    tracks: BTreeMap<usize, Motion>,
    pub label: String,
    pub color: [u8; 4],
    pub font: i32,
}
impl Default for Sprite {
    fn default() -> Self {
        Self {
            asset: String::new(),
            visible: true,
            disabled: false,
            frame: 1,
            blend: 0,
            mask: None,
            wave: [0; 3],
            curve: 0.,
            ease: 0.,
            seq: None,
            values: [0., 0., 1., 1., 0., 1., 0., 0., 0., 0., 0.],
            tracks: BTreeMap::new(),
            label: String::new(),
            color: [255; 4],
            font: 20,
        }
    }
}
impl Sprite {
    fn key(&self) -> Key {
        (self.asset.clone(), self.frame)
    }
    fn set(&mut self, i: usize, v: f32) {
        self.tracks.remove(&i);
        self.values[i] = v
    }
    fn tween(&mut self, i: usize, target: f32, ms: i32, now: u64) {
        if ms <= 0 {
            self.set(i, target)
        } else {
            self.tracks.insert(
                i,
                Motion {
                    start: now,
                    duration: ms as u64,
                    from: self.values[i],
                    to: target,
                },
            );
        }
    }
    fn update(&mut self, now: u64) {
        let mut offset = [0.; 2];
        self.tracks.retain(|&i, t| {
            let p = (now.saturating_sub(t.start) as f32 / t.duration as f32).min(1.);
            let q = if i < 2 {
                let r = if self.ease < 0. {
                    1. - (1. - p).powf(1. - self.ease)
                } else {
                    p.powf(1. + self.ease)
                };
                let phase = if self.ease < 0. { 1. - r } else { r };
                let bend = phase - (phase * std::f32::consts::FRAC_PI_2).sin();
                offset[1 - i] = (t.to - t.from) * bend * self.curve * if i == 0 { -1. } else { 1. };
                r
            } else {
                p
            };
            self.values[i] = t.from + (t.to - t.from) * q;
            p < 1.
        });
        self.values[0] += offset[0];
        self.values[1] += offset[1];
        if let Some(s) = &self.seq {
            let elapsed = now.saturating_sub(s.start) / s.step;
            let count = u64::from(s.first.abs_diff(s.last)) + 1;
            if !s.repeat && elapsed >= count {
                self.frame = s.last;
                self.seq = None
            } else {
                self.frame = s.first + (s.last - s.first).signum() * (elapsed % count) as i32
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Stage {
    pub wide: bool,
    pub compact: bool,
    pub previews: Vec<(Key, i32, i32)>,
    pub backdrop: Option<Arc<dyn crysirror_core::image_processing::ImageResource>>,
    pub alignment: [bool; 2],
    pub cells: [i32; 2],
    pub sprites: BTreeMap<i32, Sprite>,
    textures: BTreeMap<Key, Texture>,
    pub shown: BTreeMap<i32, Value>,
    pub text: String,
    pub gbk: bool,
    pub ruby: Vec<message::Ruby>,
    pub hide_text: bool,
    pub font_position: Option<[i32; 2]>,
    pub transparency: i32,
    pub read_color: bool,
    pub fonts: Vec<String>,
    pub overlay: Vec<(String, i32, i32, i32)>,
    pub movie: Option<(String, bool)>,
    pub speaker: String,
    pub message: Args,
    pub name: Args,
    pub colors: BTreeMap<i32, [u8; 4]>,
    pub auto_at: u64,
    pub reveal: Option<(usize, u64, u64)>,
    pub transition: Option<transition::Transition>,
    transition_active: bool,
    pub now: u64,
    pub tone: i32,
}
impl Stage {
    pub fn can_interrupt_movie(&self, pressed: u64) -> bool {
        matches!(self.movie, Some((_, true)))
            && pressed & (buttons::ENTER | buttons::MOUSE_LEFT | buttons::ESCAPE | buttons::SPACE)
                != 0
    }
    pub fn select_next_font(&mut self) {
        if !self.fonts.is_empty() {
            self.fonts.rotate_left(1)
        }
    }
    pub fn visible(&self, id: i32) -> bool {
        self.sprites
            .get(&id)
            .is_some_and(|s| s.visible && !s.asset.is_empty() && s.values[5] > 0.)
    }
    pub fn hit(&self, id: i32, x: i32, y: i32) -> bool {
        let Some(s) = self.sprites.get(&id) else {
            return false;
        };
        let Some(t) = self.textures.get(&s.key()) else {
            return false;
        };
        if s.disabled {
            return false;
        }
        let [a, b, sx, sy, _, _, left, top, right, bottom, ..] = s.values;
        let (w, h) = if right > left && bottom > top {
            (right - left, bottom - top)
        } else {
            (t.size[0] as f32, t.size[1] as f32)
        };
        let (dx, dy) = (x as f32 - a, y as f32 - b);
        dx >= 0. && dy >= 0. && dx < w * sx && dy < h * sy
    }
    pub fn animating(&self, id: i32, _now: u64) -> bool {
        self.sprites.get(&id).is_some_and(|s| s.seq.is_some())
    }
    pub fn finish(&mut self, id: i32) {
        if let Some(s) = self.sprites.get_mut(&id)
            && let Some(anim) = s.seq.take()
        {
            s.frame = anim.last
        }
    }
    pub fn update(&mut self, now: u64) {
        self.now = now;
        for s in self.sprites.values_mut() {
            s.update(now);
            if let Some(m) = &mut s.mask {
                m.update(now)
            }
        }
        if self.transition.as_ref().is_some_and(|t| now >= t.end) {
            self.transition = None
        }
    }
    pub fn image(&mut self, n: u8, a: Args, path: String, now: u64) -> Result<()> {
        let [id, x, y, z, w, k, ..] = a;
        ensure!((1..=310).contains(&id), "invalid sprite {id}");
        let s = self.sprites.entry(id).or_default();
        match n {
            0 => {
                *s = Sprite {
                    asset: key(path.split(';').next().unwrap_or_default().trim_end()),
                    ..Default::default()
                }
            }
            1 => {
                s.set(0, x as f32);
                s.set(1, y as f32)
            }
            2 => s.visible = x != 0,
            3 => {
                for (i, v) in [x, y, z, w].into_iter().enumerate() {
                    s.set(6 + i, v as f32)
                }
            }
            4 => s.set(4, x as f32),
            5 => {
                s.set(2, x as f32 / 100.);
                s.set(3, y as f32 / 100.)
            }
            6 => s.curve = x as f32 / 100.,
            7 => s.ease = x as f32 / 100.,
            8 => {
                s.tween(0, x as f32, z, now);
                s.tween(1, y as f32, z, now)
            }
            9 => {
                for (i, v) in [x, y, z, w].into_iter().enumerate() {
                    s.tween(6 + i, v as f32, k, now)
                }
            }
            10 => s.tween(4, x as f32, y, now),
            11 => {
                s.tween(2, x as f32 / 100., z, now);
                s.tween(3, y as f32 / 100., z, now)
            }
            12 => {
                ensure!(
                    (1..=65535).contains(&x) && (1..=65535).contains(&y),
                    "bad MGR sequence"
                );
                s.frame = x;
                s.seq = Some(Sequence {
                    start: now,
                    first: x,
                    last: y,
                    step: z.max(16) as u64,
                    repeat: w != 0,
                })
            }
            13 => {
                s.seq = None;
                s.frame = x.max(1)
            }
            14 => s.set(5, x.clamp(0, 100) as f32 / 100.),
            15 => s.set(10, x as f32),
            16 => s.tween(5, x.clamp(0, 100) as f32 / 100., y, now),
            17 => s.tween(10, x as f32, y, now),
            18 => {
                s.label = path;
                s.font = z.clamp(1, 200);
                s.color = self.colors.get(&w).copied().unwrap_or([255; 4]);
                s.set(0, x as f32);
                s.set(1, y as f32)
            }
            19 => {
                let source = self.sprites.get(&x).context("sprite copy source")?;
                let asset = source.asset.clone();
                let frame = source.frame;
                let dst = self.sprites.get_mut(&id).unwrap();
                dst.asset = asset;
                dst.frame = frame
            }
            20 => {
                ensure!(
                    (1..=65535).contains(&y) && (1..=65535).contains(&z),
                    "invalid effect sequence"
                );
                let seq = Sequence {
                    first: y,
                    last: z,
                    start: now,
                    step: w.max(16) as u64,
                    repeat: k != 0,
                };
                s.mask = (!path.is_empty()).then(|| {
                    Box::new(Sprite {
                        asset: key(&path),
                        frame: y,
                        seq: Some(seq),
                        ..Default::default()
                    })
                });
            }
            21 => s.wave = [x, y, z],
            22 => {
                *s = Sprite {
                    asset: key(path.split(';').next().unwrap_or_default().trim_end()),
                    ..Default::default()
                };
                s.set(0, y as f32);
                s.set(1, z as f32);
                s.set(2, w as f32 / 100.);
                s.set(3, k as f32 / 100.)
            }
            23 => s.blend = x,
            _ => bail!("unsupported sprite command 2.{n}"),
        }
        Ok(())
    }
    // 463CF0 clears all 1768 bytes of a wide sprite on a missing MGR,
    // then reports success. An existing file that fails decoding is an error.
    // 405080 does the same in the compact engine, whatever the name is: a
    // script of Bullet Butlers takes a sprite away with the name "0".
    fn clear_absent_images(&mut self, assets: &Map<String>) {
        if !self.wide && !self.compact {
            return;
        }
        let compact = self.compact;
        self.sprites.retain(|_, s| {
            s.asset.is_empty() || !(compact || s.asset.ends_with(".mgr")) || assets.contains_key(&s.asset)
        });
    }
    pub fn prepare(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        c: &Config,
        pool: &TaskPool,
    ) -> Result<Option<Task<Vec<Decoded>>>> {
        self.clear_absent_images(&c.assets);
        let mut needed = BTreeSet::new();
        if let Some(rule) = self.transition.as_ref().and_then(|t| t.rule.as_ref())
            && !self.textures.contains_key(rule)
        {
            needed.insert(rule.clone());
        }
        for s in self
            .sprites
            .values()
            .filter(|s| s.visible && !s.asset.is_empty())
        {
            if let Some(m) = &s.mask
                && !self.textures.contains_key(&m.key())
            {
                needed.insert(m.key());
            }
            let key = s.key();
            if !self.textures.contains_key(&key) {
                needed.insert(key);
            }
        }
        if needed.is_empty() {
            return Ok(None);
        }
        let mut work = vec![];
        for k in needed {
            let p = c
                .assets
                .get(&k.0)
                .with_context(|| format!("missing image {}", k.0))?;
            work.push((k, p.clone()))
        }
        let store = h.storage(id)?;
        Ok(Some(pool.spawn(move |cancel| {
            let mut result = vec![];
            let cx = DecodeContext::new(id);
            let fmt =
                crysirror_formats_arc::legacy_archive("propeller/mgr").context("MGR codec")?;
            let mut total = 0;
            for (key, path) in work {
                cancel.check()?;
                let source = store.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                let a = fmt.open(source, &cx).with_context(|| path.clone())?;
                let e = a
                    .entries()
                    .get((key.1 - 1) as usize)
                    .with_context(|| format!("{path} missing MGR frame {}", key.1))?;
                let data = read_all_checked(&*a.open(e.id, &cx)?, 64 << 20, &|| cancel.check())?;
                let img = crysirror_image::cbg::decode_image(&data).with_context(|| path)?;
                total += img.rgba.len();
                ensure!(total <= 256 << 20, "MSC image batch too large");
                let size = [img.width, img.height];
                result.push((key, RgbaImage::new(id, size, img.rgba.into())?, size))
            }
            Ok(result)
        })?))
    }
    pub fn install(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        batch: Vec<Decoded>,
    ) -> Result<()> {
        for (key, img, size) in batch {
            let path = h
                .publish_image_resource(id, 1, Arc::new(img))?
                .path
                .relative()
                .to_owned();
            self.textures.insert(key, Texture { path, size });
        }
        Ok(())
    }
    pub fn remember_backdrop(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        let (w, hgt) = if self.wide { (1024, 576) } else { (800, 600) };
        self.backdrop = None;
        for s in self
            .sprites
            .values()
            .filter(|s| s.visible && s.values[5] > 0.)
        {
            if let Some(t) = self.textures.get(&s.key())
                && t.size[0] >= w
                && t.size[1] >= hgt
            {
                self.backdrop = h.published_image_resource(client, &t.path)?;
                if self.backdrop.is_some() {
                    break;
                }
            }
        }
        Ok(())
    }
    pub fn publish(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let (cw, ch): (i32, i32) = if self.wide { (1024, 576) } else { (800, 600) };
        let mut next = BTreeMap::new();
        let font = self.fonts.first().map_or("default", String::as_str);
        if let Some([x, y]) = self.font_position {
            next.insert(850,json!({"id":850,"order":[311,0],"rect":[x,y,200,26],"paint":{"kind":"solid","color":[245,245,245,255]}}));
            next.insert(851,json!({"id":851,"order":[311,1],"rect":[x.saturating_add(3),y,194,26],"paint":{"kind":"text","font":font,"size":17,"text":font,"color":[18,18,18,255]}}));
        }
        let mut used = BTreeSet::new();
        for (i, (key, x, y)) in self.previews.iter().enumerate() {
            if let Some(tex) = self.textures.get(key) {
                let id = 880 + i as i32;
                used.insert(key.clone());
                next.insert(id,json!({"id":id,"order":[298,i],"rect":[x,y,tex.size[0],tex.size[1]],"paint":{"kind":"image","asset":tex.path}}));
            }
        }
        for (&slot, s) in &self.sprites {
            if !s.visible {
                continue;
            }
            let [x, y, sx, sy, rotate, alpha, l, t, w, b, ..] = s.values;
            let background =
                self.message[0] > 0 && (slot == self.message[0] || slot == self.name[1]);
            let alpha = if background {
                alpha * (1. - self.transparency as f32 / 100.)
            } else {
                alpha
            };
            let opacity = (alpha * 255.).round() as u8;
            if let Some(tex) = self.textures.get(&s.key()) {
                used.insert(s.key());
                let [width, height] = tex.size.map(|n| n as f32);
                let mut layer = json!({"id":slot,"order":[slot,0],"rect":[x,y,width,height],"opacity":opacity,"paint":{"kind":"image","asset":tex.path}});
                // 441DC0 and 40A590 select the operation from the low three bits.
                layer["blend"] = match s.blend {
                    1 => json!("add"),
                    2 => json!("subtract"),
                    3 => json!("multiply"),
                    4 => json!("screen"),
                    5 => json!({"stored_byte":{"mode":"lighten"}}),
                    6 => json!({"stored_byte":{"mode":"darken"}}),
                    _ => json!("normal"),
                };
                if s.values[10] != 0. {
                    let intensity = s.values[10].clamp(-100., 100.) * 0.005;
                    layer["filter"] = json!({"add":[intensity,intensity,intensity]})
                }
                if let Some(mask) = &s.mask
                    && let Some(t) = self.textures.get(&mask.key())
                {
                    used.insert(mask.key());
                    layer["filter"]["mask"] =
                        json!({"asset":t.path,"channel":"red","preserve_source_alpha":true})
                }
                let [phase, amplitude, delta] = s.wave;
                if delta > 0 && amplitude != 0 {
                    layer["filter"]["distortion"] = json!({"kind":"raster","fractions":height.min(10000.),"waves":(delta as f32*height/360.).min(1000.),"power":amplitude.clamp(-1000,1000),"progress":phase.rem_euclid(360)as f32/360.})
                }
                match self.tone {
                    1 => layer["filter"]["mono"] = json!(1.0),
                    2 => layer["filter"]["invert"] = json!(1.0),
                    3 => {
                        layer["filter"]["mono"] = json!(1.0);
                        layer["filter"]["multiply"] = json!([1., 0.88, 0.68]);
                    }
                    _ => {}
                }
                if w > l && b > t {
                    layer["source_crop"] = json!([l, t, w - l, b - t])
                }
                if rotate != 0. || sx != 1. || sy != 1. {
                    layer["transform"] = json!({"scale_x":sx,"scale_y":sy,"rotate":rotate.to_radians(),"pivot_x":width/2.,"pivot_y":height/2.})
                }
                next.insert(slot, layer);
            }
            if !s.label.is_empty() {
                next.insert(400+slot,json!({"id":400+slot,"order":[slot,1],"rect":[x,y,cw,ch],"paint":{"kind":"text","font":font,"size":s.font,"text":s.label,"color":s.color}}));
            }
        }
        for (slot, text, args) in [
            (800, self.visible_message(), self.message),
            (801, self.speaker.as_str(), self.name),
        ] {
            if self.hide_text || text.is_empty() {
                continue;
            }
            let offset = usize::from(slot == 801);
            let x = args[1 + offset];
            let y = args[2 + offset];
            let size = args[3 + offset].clamp(8, 128);
            let mut x = x;
            let mut y = y;
            if slot == 800 {
                if self.alignment[0] {
                    let units = text
                        .lines()
                        .map(|line| {
                            line.chars()
                                .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                                .sum::<i32>()
                        })
                        .max()
                        .unwrap_or(0);
                    x = x.saturating_add(
                        (self.cells[0].clamp(0, 2048) * 2 - units).max(0) * size / 4,
                    )
                }
                if self.alignment[1] {
                    y = y.saturating_add(
                        (self.cells[1].clamp(0, 2048) - text.lines().count() as i32).max(0)
                            * (size + 11)
                            / 2,
                    )
                }
            }
            let color = self
                .colors
                .get(&args[4 + offset + usize::from(slot == 800 && self.read_color)])
                .copied()
                .unwrap_or([255; 4]);
            if slot == 800 {
                let enc = if self.gbk {
                    encoding_rs::GBK
                } else {
                    encoding_rs::SHIFT_JIS
                };
                // 44AE30 draws readings one 11-pixel row above the base.
                for (i, r) in self.ruby.iter().enumerate() {
                    if r.offset + r.base.len() > text.len() {
                        break;
                    }
                    let before = text.get(..r.offset).context("invalid ruby offset")?;
                    let row = before.bytes().filter(|&b| b == b'\n').count() as i32;
                    let prefix = before.rsplit('\n').next().unwrap_or_default();
                    let (_, advance) =
                        crysirror_text::grid::encoded_cell_run(prefix, [0, 0], size, enc)?;
                    let (base, reading, _) = crysirror_text::grid::encoded_ruby_run(
                        &r.base,
                        &r.reading,
                        [0, 0],
                        size,
                        11,
                        -11,
                        enc,
                    )?;
                    let rx = x
                        .saturating_add(advance)
                        .saturating_add(reading[0].position[0] - base[0].position[0]);
                    let ry = y
                        .saturating_add(row.saturating_mul(size + 11))
                        .saturating_sub(11);
                    let id = 1000 + i as i32;
                    next.insert(id,json!({"id":id,"order":[args[0],3],"rect":[rx,ry,cw,22],"paint":{"kind":"text","font":font,"size":11,"color":color,"text":r.reading}}));
                }
            }
            next.insert(slot,json!({"id":slot,"order":[args[0],2],"rect":[x,y,(cw.saturating_sub(x)).max(1),ch],"paint":{"kind":"text","font":font,"size":size,"color":color,"text":text}}));
        }
        for (idx, (text, x, y, size)) in self.overlay.iter().enumerate() {
            let layer = 810 + idx as i32;
            if !text.is_empty() {
                next.insert(layer,json!({"id":layer,"order":[299,idx],"rect":[x,y,630,135],"paint":{"kind":"text","font":font,"size":size.clamp(&8,&80),"text":text,"color":[255,255,255,255]}}));
            }
        }
        if let Some(color) = self.transition.as_ref().and_then(|t| t.flash) {
            next.insert(900,json!({"id":900,"order":[900,0],"rect":[0,0,cw,ch],"paint":{"kind":"solid","color":color}}));
        }
        if let Some((asset, _)) = &self.movie {
            next.insert(901,json!({"id":901,"order":[901,0],"rect":[0,0,cw,ch],"paint":{"kind":"image","asset":asset}}));
        }
        let mut ops = vec![];
        for (i, v) in &next {
            if self.shown.get(i) != Some(v) {
                ops.push(json!({"op":"put","layer":v}))
            }
        }
        for i in self.shown.keys() {
            if !next.contains_key(i) {
                ops.push(json!({"op":"remove","id":i}))
            }
        }
        // Start only after the whole new scene, including a rule MGR,
        // is installed. Repeated publishes during a wait must not rewind it.
        let pending = self.transition.as_ref().is_some_and(|t| t.pending);
        if self.transition_active && (self.transition.is_none() || pending) {
            ops.push(json!({"op":"end_transition"}));
            self.transition_active = false;
        }
        if let Some(t) = &mut self.transition {
            let path = if let Some(rule) = &t.rule {
                used.insert(rule.clone());
                Some(
                    self.textures
                        .get(rule)
                        .context("missing MSC transition texture")?
                        .path
                        .as_str(),
                )
            } else {
                None
            };
            if pending && let Some(command) = t.command(path) {
                ops.push(command);
                self.transition_active = true;
            }
            t.pending = false;
        }
        if !ops.is_empty() {
            h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?
        }
        self.shown = next;
        for (key, t) in &self.textures {
            if !used.contains(key) {
                h.release_image_resource(id, &t.path)?
            }
        }
        self.textures.retain(|key, _| used.contains(key));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_wide_image_clears_only_that_sprite() -> Result<()> {
        let mut stage = Stage::default();
        stage.image(0, [1, 0, 0, 0, 0, 0, 0, 0], "im/missing.mgr".into(), 0)?;
        stage.image(0, [2, 0, 0, 0, 0, 0, 0, 0], "im/present.mgr".into(), 0)?;
        stage.sprites.entry(3).or_default().label = "caption".into();
        let assets = Map::from([("im/present.mgr".into(), "asset".into())]);
        stage.clear_absent_images(&assets);
        assert!(stage.visible(1));
        stage.wide = true;
        stage.clear_absent_images(&assets);
        assert!(!stage.sprites.contains_key(&1));
        assert!(stage.visible(2));
        assert_eq!(stage.sprites[&3].label, "caption");
        Ok(())
    }
    #[test]
    fn missing_compact_image_clears_the_sprite_whatever_its_name() -> Result<()> {
        let mut stage = Stage { compact: true, ..Default::default() };
        stage.image(0, [50, 0, 0, 0, 0, 0, 0, 0], "0".into(), 0)?;
        stage.image(0, [2, 0, 0, 0, 0, 0, 0, 0], "a/present.mgr".into(), 0)?;
        stage.clear_absent_images(&Map::from([("a/present.mgr".into(), "asset".into())]));
        assert!(!stage.sprites.contains_key(&50));
        assert!(stage.visible(2));
        Ok(())
    }
    #[test]
    fn menu_slide_keeps_hit_area_and_uses_native_easing() -> Result<()> {
        let mut s = Stage::default();
        s.image(0, [10, 0, 0, 0, 0, 0, 0, 0], "Menu\\Start.mgr".into(), 0)?;
        s.image(1, [10, 100, 20, 0, 0, 0, 0, 0], String::new(), 0)?;
        s.image(7, [10, -100, 0, 0, 0, 0, 0, 0], String::new(), 0)?;
        s.image(8, [10, 0, 20, 500, 0, 0, 0, 0], String::new(), 0)?;
        s.textures.insert(
            ("menu/start.mgr".into(), 1),
            Texture {
                path: "start".into(),
                size: [40, 30],
            },
        );
        s.update(250);
        assert!(s.hit(10, 25, 20));
        assert!(!s.hit(10, 24, 20));
        s.update(500);
        assert!(s.hit(10, 0, 20));
        assert!(!s.hit(10, 40, 20));
        s.image(0, [10, 0, 0, 0, 0, 0, 0, 0], "; hide".into(), 0)?;
        assert!(!s.visible(10));
        Ok(())
    }
    #[test]
    fn descending_sequence_and_repeat_have_different_endpoints() -> Result<()> {
        let mut s = Stage::default();
        s.image(12, [1, 3, 1, 30, 0, 0, 0, 0], String::new(), 0)?;
        s.image(12, [2, 1, 3, 30, 1, 0, 0, 0], String::new(), 0)?;
        s.update(30);
        assert_eq!(s.sprites[&1].frame, 2);
        s.update(90);
        assert_eq!(s.sprites[&1].frame, 1);
        assert!(!s.animating(1, 90));
        assert!(s.animating(2, 90));
        assert_eq!(s.sprites[&2].frame, 1);
        s.finish(2);
        assert_eq!(s.sprites[&2].frame, 3);
        Ok(())
    }
}
