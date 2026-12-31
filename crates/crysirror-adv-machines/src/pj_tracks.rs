// SPDX-License-Identifier: MPL-2.0
//! Additional PJADV sprite properties. Keep unclamped values across keys.
//! Native addresses in this file refer to tsadv 110331.
use super::*;
use crate::scene::Layers;
use serde_json::{Value, json};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::pajamas) struct Channels(BTreeMap<i32, Properties>);

#[derive(Clone, Serialize, Deserialize)]
struct Properties {
    // Offsets from the regular uniform 040106 track. A following
    // uniform delta affects both axes while preserving their difference.
    scale: [f64; 2],
    tilt: [f64; 2],
    rgb: [i32; 3],
    scroll: [f64; 2],
    ripple: [f64; 3],
    phase: f64,
}

impl Default for Properties {
    fn default() -> Self {
        Self {
            scale: [0.; 2],
            tilt: [0.; 2],
            rgb: [255; 3],
            scroll: [0.; 2],
            ripple: [0.; 3],
            phase: 0.,
        }
    }
}

impl Channels {
    pub(in crate::pajamas) fn tilt(&mut self, slot: i32, xy: [f64; 2]) {
        self.0.entry(slot).or_default().tilt = xy;
    }
    pub(in crate::pajamas) fn scroll(&mut self, slot: i32, xy: [f64; 2]) {
        self.0.entry(slot).or_default().scroll = xy;
    }
    pub(in crate::pajamas) fn ripple(&mut self, slot: i32, v: [f64; 3]) {
        self.0.entry(slot).or_default().ripple = v;
    }
    pub(in crate::pajamas) fn set_scale(&mut self, slot: i32, x: i32, y: i32) -> Result<()> {
        ensure!(
            x.unsigned_abs() <= 65536
                && y.unsigned_abs() <= 65536
                && (i64::from(y) - i64::from(x)).abs() <= 65536,
            "PJ scale range"
        );
        self.0.entry(slot).or_default().scale = [0., f64::from(y) - f64::from(x)];
        Ok(())
    }
    pub(in crate::pajamas) fn tint(&mut self, slot: i32, color: [i32; 3]) {
        self.0.entry(slot).or_default().rgb = color;
    }
    pub(in crate::pajamas) fn uniform(&mut self, slot: i32) {
        if let Some(p) = self.0.get_mut(&slot) {
            p.scale = [0.; 2];
        }
    }
    pub(in crate::pajamas) fn remove(&mut self, slot: i32) {
        self.0.remove(&slot);
    }
    pub(in crate::pajamas) fn copy(&mut self, src: i32, dst: i32) {
        if let Some(p) = self.0.get(&src).cloned() {
            self.0.insert(dst, p);
        } else {
            self.remove(dst);
        }
    }
    pub(in crate::pajamas) fn valid(&self) -> bool {
        self.0.iter().all(|(slot, p)| {
            (0..=65535).contains(slot)
                && p.phase.is_finite()
                && p.scale
                    .iter()
                    .chain(&p.tilt)
                    .chain(&p.scroll)
                    .chain(&p.ripple)
                    .all(|x| x.is_finite() && x.abs() <= 65536.)
        })
    }
    // 437160 advances the phase once per displayed frame. The two
    // snapshot draws inside a transition must not advance it twice.
    pub(in crate::pajamas) fn tick(&mut self) -> bool {
        let mut dirty = false;
        for p in self.0.values_mut() {
            let [amplitude, frequency, speed] = p.ripple;
            if amplitude != 0. && frequency != 0. && speed != 0. {
                p.phase = (p.phase + speed * frequency / 33.29999923706055)
                    .rem_euclid(std::f64::consts::TAU);
                dirty = true;
            }
        }
        dirty
    }
    pub(in crate::pajamas) fn decorate(&self, layers: &mut Layers) {
        for (&slot, p) in &self.0 {
            let Some(l) = layers.get_mut(&(100002 + slot as u32)) else {
                continue;
            };
            if l["paint"]["kind"] != "image" {
                continue;
            }
            for (i, v) in p.rgb.iter().enumerate() {
                let c = l["paint"]["tint"][i].as_u64().unwrap_or(255);
                l["paint"]["tint"][i] = json!(c * (*v).clamp(0, 255) as u64 / 255);
            }
            for i in 0..2 {
                let key = ["scale_x", "scale_y"][i];
                if p.scale[i] != 0. {
                    let base = l["transform"][key].as_f64().unwrap_or(1.);
                    l["transform"][key] = json!(base + p.scale[i] / 100.);
                }
                if p.tilt[i] != 0. {
                    l["transform"][["rotate_x", "rotate_y"][i]] = json!(p.tilt[i].to_radians());
                }
            }
            if p.scroll != [0.; 2] {
                let mut uv = uv_rect(l);
                for i in 0..2 {
                    let span = l["rect"][2 + i].as_f64().unwrap_or(1.).max(1.);
                    let shift = p.scroll[i] * (uv[i + 2] - uv[i]) / span;
                    uv[i] -= shift;
                    uv[i + 2] -= shift;
                }
                l["uv"] = json!(uv);
            }
            if p.ripple[0] != 0. {
                p.draw_ripple(l);
            }
        }
    }
}

fn uv_rect(layer: &Value) -> [f64; 4] {
    std::array::from_fn(|i| {
        layer["uv"][i]
            .as_f64()
            .unwrap_or(if i < 2 { 0. } else { 1. })
    })
}

pub(crate) fn draw_mark_ripple(layer: &mut Value, ripple: [f32; 3], phase: f64) {
    Properties {
        ripple: ripple.map(f64::from),
        phase,
        ..Properties::default()
    }
    .draw_ripple(layer);
}

impl Properties {
    // 438677 -> 437160. Each source row is a separate horizontal
    // strip at sin(phase + row * frequency) * amplitude. Keep UVs and
    // geometry separate so adjacent strips never interpolate their offsets.
    fn draw_ripple(&self, l: &mut Value) {
        let [amp, freq, _] = self.ripple;
        let [u, v, r, b] = uv_rect(l);
        let w = l["rect"][2].as_f64().unwrap_or(1.).clamp(1., 16384.);
        let h = l["rect"][3].as_f64().unwrap_or(1.).clamp(1., 16384.) as u32;
        let rgba: [f32; 4] = std::array::from_fn(|i| {
            let c = l["paint"]["tint"][i].as_u64().unwrap_or(255) as u8;
            if i == 3 {
                c as f32 / 255.
            } else {
                crysirror_image::color::srgb8_to_linear(c)
            }
        });
        let mut vertices = Vec::with_capacity(h as usize * 4);
        let mut indices = Vec::with_capacity(h as usize * 6);
        let margin = amp.abs().ceil().min((16384. - w) * 0.5);
        for row in 0..h {
            let x = margin + amp * (self.phase + freq * row as f64).sin();
            for y in [row, row + 1] {
                let sy = v + (b - v) * y as f64 / h as f64;
                for (px, sx) in [(x, u), (x + w, r)] {
                    vertices.push(json!({"position":[px,y,0.5,1.],"uv":[sx,sy],"color":rgba}));
                }
            }
            indices.extend([0, 1, 2, 2, 1, 3].map(|k| row * 4 + k));
        }
        let mut part = json!({"texture":l["paint"]["asset"]});
        part["vertices"] = Value::Array(vertices);
        part["indices"] = Value::Array(indices.into_iter().map(Value::from).collect());
        let width = (w + margin * 2.) as u32;
        l["rect"][0] = json!(l["rect"][0].as_f64().unwrap_or(0.) - margin);
        l["rect"][2] = json!(width);
        if let Some(x) = l["transform"]["pivot_x"].as_f64() {
            l["transform"]["pivot_x"] = json!(x + margin);
        }
        l.as_object_mut().unwrap().remove("uv");
        l["paint"] = json!({"kind":"projected_mesh","frame":{"size":[width,h]}});
        l["paint"]["frame"]["parts"] = Value::Array(vec![part]);
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::pajamas) enum Property {
    Tilt([f64; 3], [i32; 3]),
    Crop([i32; 4], [i32; 4]),
    Scale(usize, f64, f64),
    Color([i32; 3], [i32; 3]),
    Scroll([f64; 2], [i32; 2]),
    Ripple([f64; 3], [f64; 3]),
}

pub(super) fn ratio(n: i32, d: i32) -> f64 {
    n as f64 / if d == 0 { 1. } else { d as f64 }
}

impl Property {
    pub(super) fn new(
        s: &State,
        slot: i32,
        previous: &[Keyframe],
        kind: u32,
        [a, b, c, d]: [i32; 4],
    ) -> Result<Self> {
        let sp = &s.scene.sprites[&slot];
        let mut p = s.pj.channels.0.get(&slot).cloned().unwrap_or_default();
        let mut angle = s.pj.transforms.get(&slot).map_or(0, |x| x[2]) as f64;
        let mut crop = sp
            .crop
            .or_else(|| sp.size.map(|[w, h]| [0, 0, w, h]))
            .map(|[x, y, w, h]| [x, y, x + w, y + h]);
        // 42F692 initializes the next record from the preceding endpoint.
        for k in previous.iter().filter(|x| x.slot == slot) {
            match k.action.as_ref() {
                Some(Action::Property(v)) => match *v {
                    Self::Scale(i, start, delta) => {
                        *p.scale.get_mut(i).context("invalid saved scale axis")? = start + delta
                    }
                    Self::Tilt(start, delta) => {
                        p.tilt = std::array::from_fn(|i| start[i] + delta[i] as f64);
                        angle = start[2] + delta[2] as f64;
                    }
                    Self::Color(start, delta) => p.rgb = ints(start, delta, 1.),
                    Self::Scroll(start, delta) => {
                        p.scroll = std::array::from_fn(|i| start[i] + delta[i] as f64)
                    }
                    Self::Ripple(start, delta) => {
                        p.ripple = std::array::from_fn(|i| start[i] + delta[i])
                    }
                    Self::Crop(start, delta) => crop = Some(ints(start, delta, 1.)),
                },
                None if k.channel == 2 => angle = k.from.saturating_add(k.delta) as f64,
                _ => {}
            }
        }
        Ok(match kind {
            0x040109 => Self::Tilt([p.tilt[0], p.tilt[1], angle], [a, b, c]),
            0x04010a => Self::Crop(crop.context("missing source rectangle")?, [a, b, c, d]),
            0x040111 | 0x040112 => {
                let axis = usize::from(kind == 0x040112);
                Self::Scale(axis, p.scale[axis], ratio(a, b))
            }
            0x040116 => Self::Color(p.rgb, [a, b, c]),
            0x040117 => Self::Scroll(p.scroll, [a, b]),
            0x040118 => Self::Ripple(p.ripple, [a as f64, ratio(b, c), d as f64]),
            _ => bail!("unsupported sprite channel {kind:#x}"),
        })
    }
    pub(super) fn apply(
        &self,
        scene: &mut Scene,
        transforms: &mut BTreeMap<i32, [i32; 4]>,
        channels: &mut Channels,
        slot: i32,
        t: f64,
    ) -> Result<()> {
        let sp = scene
            .sprites
            .get_mut(&slot)
            .context("missing sprite for animation")?;
        let p = channels.0.entry(slot).or_default();
        match *self {
            // 42FE6B -> 4287A0. Components are angles, not RGB.
            Self::Tilt(start, d) => {
                p.tilt = std::array::from_fn(|i| (start[i] + d[i] as f64 * t).rem_euclid(360.));
                transforms.entry(slot).or_insert([0, 0, 0, 100])[2] =
                    (start[2] + d[2] as f64 * t).rem_euclid(360.).round() as i32;
            }
            // 42FF31 -> 429230. Interpolate LTRB, not XYWH.
            Self::Crop(start, d) => {
                let [x, y, r, b] = ints(start, d, t);
                let [w, h] = sp.size.context("missing atlas dimensions")?;
                ensure!(
                    x >= 0 && y >= 0 && r > x && b > y && r <= w && b <= h,
                    "invalid animated source rectangle"
                );
                sp.crop = Some([x, y, r - x, b - y]);
            }
            // 42EC60 -> 43004E / 4300B1 -> 428030.
            Self::Scale(axis, start, d) => {
                ensure!(
                    axis < 2 && (start + d * t).abs() <= 65536.,
                    "invalid axis scale"
                );
                p.scale[axis] = start + d * t;
            }
            // 4302B6 -> 4295D0. The hardware path packs clamped RGB.
            Self::Color(start, d) => p.rgb = ints(start, d, t),
            // 43032D -> 4297F0. 436AE4 subtracts this from UVs.
            Self::Scroll(start, d) => {
                p.scroll = std::array::from_fn(|i| start[i] + d[i] as f64 * t)
            }
            // 4303C7 -> 4298D0. Only the third channel uses MulDiv.
            Self::Ripple(start, d) => {
                let values = [
                    start[0] + d[0] * t,
                    start[1] + d[1] * t,
                    start[2] + (d[2] * t).round(),
                ];
                ensure!(
                    values.iter().all(|x| x.abs() <= 65536.),
                    "invalid line displacement"
                );
                p.ripple = values;
            }
        }
        Ok(())
    }
}

fn ints<const N: usize>(start: [i32; N], d: [i32; N], t: f64) -> [i32; N] {
    std::array::from_fn(|i| start[i].saturating_add((d[i] as f64 * t).round() as i32))
}
