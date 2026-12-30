// SPDX-License-Identifier: MPL-2.0
//! Native particle fields (0x4807f0) and the independent speed-line and
//! radial-line receivers (0x4860b0 / 0x484ad0). The shared VFX sampler
//! supplies bounded deterministic samples for a frame.
use super::*;
use crysirror_scene::animation::ScalarTween;
use crysirror_vfx::random_f32;
use serde_json::Value;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Ramp {
    values: Vec<f32>,
    curves: Vec<ScalarTween>,
}
impl Ramp {
    pub fn set(&mut self, now: u64, time: i32, targets: &[i32]) -> Result<()> {
        self.tick(now);
        self.values.resize(targets.len(), 0.);
        self.curves = self
            .values
            .iter()
            .zip(targets)
            .map(|(&v, &target)| {
                ScalarTween::new(v, target as f32, now, duration(time), Default::default())
            })
            .collect::<Result<_>>()?;
        self.tick(now);
        Ok(())
    }
    fn tick(&mut self, now: u64) {
        for (v, t) in self.values.iter_mut().zip(&self.curves) {
            *v = t.sample(now);
        }
        if self.curves.first().is_some_and(|c| c.complete(now)) {
            self.curves.clear();
        }
    }
    pub fn busy(&self) -> bool {
        !self.curves.is_empty()
    }
}

// 0x47c456 reads the final sampling divisor, viewport edges and matte RGB
// from the tracks at +0x538, +0x554..+0x5a8 and +0x5c4..+0x5fc.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Effects {
    pub fields: BTreeMap<i32, Emitter>,
    pub lines: [Option<Lines>; 2],
    pub registers: [Ramp; 3],
    now: u64,
}

impl Effects {
    // 0x47d68e downsamples both axes by (amount + 1) and expands again.
    pub fn pixel_size(&self) -> f32 {
        self.registers[0]
            .values
            .first()
            .copied()
            .unwrap_or(0.)
            .trunc()
            .max(0.)
            + 1.
    }

    // 0x47c62f clears the destination in the selected colour, then sets
    // the clip rectangle. Cover the four exterior strips before the UI.
    pub fn matte(&self, out: &mut Vec<Value>, [w, h]: [u32; 2]) {
        let [left, top, right, bottom] = self.registers[1].values.as_slice() else {
            return;
        };
        let [x, y, r, b] = [*left, *top, *right, *bottom].map(|v| v as i32);
        if r <= x || b <= y {
            return;
        }
        let [x, r] = [x, r].map(|v| (v.max(0) as u32).min(w));
        let [y, b] = [y, b].map(|v| (v.max(0) as u32).min(h));
        let [red, green, blue] =
            [0, 1, 2].map(|i| self.registers[2].values.get(i).copied().unwrap_or(0.) as i32 as u8);
        for rect in [
            [0, 0, w, y],
            [0, b, w, h - b],
            [0, y, x, b - y],
            [r, y, w - r, b - y],
        ] {
            if rect[2] > 0 && rect[3] > 0 {
                out.push(
                    json!({"rect":rect,"paint":{"kind":"solid","color":[red,green,blue,255]}}),
                );
            }
        }
    }

    pub fn busy(&self, op: u16) -> bool {
        match op {
            283 => self.registers[0].busy(),
            284 | 285 => self.lines[usize::from(op - 284)]
                .as_ref()
                .is_some_and(|line| line.params.busy()),
            286 | 287 => self.registers[usize::from(op - 285)].busy(),
            _ => false,
        }
    }
    pub fn animating(&self) -> bool {
        self.fields
            .values()
            .any(|f| !f.paused && (f.alpha.busy() || f.count > 0))
            || self
                .lines
                .iter()
                .flatten()
                .any(|l| l.params.busy() || l.visible())
    }
    pub fn tick(&mut self, now: u64) {
        self.now = now;
        for r in &mut self.registers {
            r.tick(now);
        }
        for f in self.fields.values_mut() {
            f.alpha.tick(f.clock(now));
        }
        for l in self.lines.iter_mut().flatten() {
            l.params.tick(now);
        }
    }
    pub fn emit(&self, out: &mut Vec<Value>) {
        for (&id, f) in &self.fields {
            f.draw(out, id as u32, self.now);
        }
        for (i, l) in self.lines.iter().enumerate() {
            if let Some(l) = l {
                l.draw(out, i != 0, self.now);
            }
        }
    }
    pub fn set_lines(
        &mut self,
        op: u16,
        now: u64,
        path: String,
        args: &[Argument],
    ) -> Result<bool> {
        let n = if op == 263 { 11 } else { 13 };
        ensure!(
            args.len() == n && args.iter().all(|x| x.tag == 0),
            "invalid line arguments"
        );
        let line = self.lines[usize::from(op - 263)].get_or_insert_with(|| Lines {
            path,
            params: Ramp::default(),
        });
        let values: Vec<_> = args[1..n - 1].iter().map(|x| x.value).collect();
        line.params.set(now, args[0].value, &values)?;
        Ok(args[n - 1].value != 0 && line.params.busy())
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Lines {
    path: String,
    params: Ramp,
}
impl Lines {
    fn visible(&self) -> bool {
        let v = &self.params.values;
        v.len() >= 9 && v[0] > 0. && v[v.len() - 4] > 0.
    }
    fn draw(&self, out: &mut Vec<Value>, radial: bool, now: u64) {
        if !self.visible() {
            return;
        }
        let v = &self.params.values;
        let last = v.len();
        let color = v[last - 3..]
            .iter()
            .map(|x| (*x / 255.).clamp(0., 1.))
            .collect::<Vec<_>>();
        let alpha = (v[last - 4] * 2.55).round() as u8;
        for i in 0..(v[0] as u64).min(256) {
            let lane = |k| random_f32(73, i, k);
            let phase = (lane(0) + now as f32 * 0.001).fract();
            let (x, y, a, length, width) = if radial {
                let angle = std::f32::consts::TAU * lane(1);
                let r = v[3] + (v[4] - v[3]) * phase;
                (
                    v[1] + r * angle.cos(),
                    v[2] + r * angle.sin(),
                    angle,
                    v[5],
                    v[6],
                )
            } else {
                let angle = v[1].to_radians();
                let distance = (phase - 0.5) * 1500.;
                let cross = (lane(1) - 0.5) * 1200.;
                (
                    v[2] + distance * angle.cos() - cross * angle.sin(),
                    v[3] + distance * angle.sin() + cross * angle.cos(),
                    angle,
                    v[4],
                    // SpeedLine.spm has a 500 by 20 source. The following
                    // word is opacity, independent of the strip width.
                    v[4] * (20. / 500.),
                )
            };
            out.push(json!({"rect":[x.round() as i32,y.round() as i32,length.abs().max(1.) as i32,width.abs().max(1.) as i32],"opacity":alpha,"paint":{"kind":"image","asset":self.path},"transform":{"pivot_x":0,"pivot_y":0,"rotate":a},"filter":{"multiply":color}}));
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Emitter {
    parts: Vec<([i32; 4], Value)>,
    start: u64,
    count: u32,
    interval: u64,
    life: [u64; 2],
    rects: [[i32; 4]; 2],
    velocity: [i32; 4],
    polar: bool,
    scale: [i32; 4],
    angles: [i32; 2],
    spin: [i32; 2],
    rgb: Option<[i32; 3]>,
    mode: i32,
    pub alpha: Ramp,
    pub paused: bool,
    frozen: u64,
    paused_ms: u64,
}
impl Emitter {
    pub fn new(atlas: &Atlas, now: u64, count: i32, interval: i32) -> Result<Self> {
        ensure!((0..=4096).contains(&count), "invalid particle count");
        let (index, _) = atlas.sheet.sample(0, 0)?;
        let parts = Sprite::new(atlas, index, 0, 0)?.parts;
        ensure!(
            (count as usize).saturating_mul(parts.len()) <= 4096,
            "particle layer limit"
        );
        Ok(Self {
            parts,
            start: now,
            count: count as u32,
            interval: duration(interval),
            life: [1000; 2],
            rects: [[0; 4]; 2],
            velocity: [0; 4],
            polar: false,
            scale: [100; 4],
            angles: [0; 2],
            spin: [0; 2],
            rgb: None,
            mode: 3,
            alpha: Ramp {
                values: vec![100.],
                ..Default::default()
            },
            paused: false,
            frozen: 0,
            paused_ms: 0,
        })
    }
    pub fn command(&mut self, op: u16, args: &[Argument], now: u64) -> Result<bool> {
        match op {
            146 => self.life = integer::<2>(args)?.map(|v| duration(v).max(1)),
            147 | 148 => self.rects[usize::from(op - 147)] = integer(args)?,
            149 | 150 => {
                self.velocity = integer(args)?;
                self.polar = op == 150;
            }
            151 => self.scale = integer(args)?,
            152 => self.angles = integer(args)?,
            153 => self.spin = integer(args)?,
            154 => self.rgb = Some(integer(args)?),
            155 => {
                let [time, mode, alpha, wait] = integer(args)?;
                ensure!((0..=6).contains(&mode), "bad particle blend");
                self.mode = mode;
                self.alpha.set(self.clock(now), time, &[alpha])?;
                return Ok(wait != 0 && !self.paused && self.alpha.busy());
            }
            156 => {
                let [flag] = integer(args)?;
                self.pause(now, flag != 0);
            }
            _ => bail!("unknown emitter command"),
        }
        Ok(false)
    }
    pub fn pause(&mut self, now: u64, flag: bool) {
        if flag && !self.paused {
            self.frozen = now;
        }
        if !flag && self.paused {
            self.paused_ms = self
                .paused_ms
                .saturating_add(now.saturating_sub(self.frozen));
        }
        self.paused = flag;
    }
    fn clock(&self, now: u64) -> u64 {
        (if self.paused { self.frozen } else { now }).saturating_sub(self.paused_ms)
    }
    fn draw(&self, out: &mut Vec<Value>, seed: u32, now: u64) {
        let elapsed = self.clock(now).saturating_sub(self.start);
        for i in 0..self.count.min(4096) {
            let Some(age) = elapsed.checked_sub(self.interval.saturating_mul(u64::from(i))) else {
                break;
            };
            let lerp = |a: f32, b: f32, f: f32| a + (b - a) * f;
            let life = lerp(
                self.life[0] as f32,
                self.life[1] as f32,
                random_f32(seed, i.into(), 0),
            )
            .max(1.) as u64;
            let id = (age / life)
                .wrapping_mul(self.count.into())
                .wrapping_add(i.into());
            let sample = |k, a: i32, b: i32| lerp(a as f32, b as f32, random_f32(seed, id, k));
            let t = (age % life) as f32 / life as f32;
            let seconds = (age % life) as f32 / 1000.;
            let [a, b, c, d] = self.velocity;
            let speed = sample(1, a, b) * 0.6;
            let v = sample(2, c, d);
            let velocity = if self.polar {
                [speed * v.to_radians().cos(), speed * v.to_radians().sin()]
            } else {
                [speed, v * 0.6]
            };
            let position = |axis: usize| {
                let coord = |r: [i32; 4]| sample(3 + axis as u32, r[axis], r[axis + 2]);
                lerp(coord(self.rects[0]), coord(self.rects[1]), t) + velocity[axis] * seconds
            };
            let angle = (sample(5, self.angles[0], self.angles[1])
                + sample(6, self.spin[0], self.spin[1]) * seconds * 0.6)
                .to_radians();
            let [a, b, c, d] = self.scale;
            let scale = lerp(sample(7, a, b), sample(8, c, d), t) / 100.;
            let alpha = (self.alpha.values.first().copied().unwrap_or(0.) * 2.55).round() as u8;
            for ([x, y, w, h], base) in &self.parts {
                let mut layer = base.clone();
                layer["rect"] = json!([
                    (position(0) + *x as f32) as i32,
                    (position(1) + *y as f32) as i32,
                    w,
                    h
                ]);
                layer["transform"] = json!({"rotate":angle,"scale_x":scale,"scale_y":scale,"pivot_x":w/2,"pivot_y":h/2});
                if let Some(rgb) = self.rgb {
                    layer["filter"]["multiply"] = json!(rgb.map(|x| (x as u8) as f32 / 255.));
                }
                layer["opacity"] = json!(alpha);
                if self.mode == 6 {
                    out.push(layer.clone());
                }
                if matches!(self.mode, 4 | 6) {
                    layer["blend"] = json!("add");
                }
                if self.mode == 5 {
                    layer["blend"] = json!("subtract");
                }
                out.push(layer);
            }
        }
    }
}

#[test]
fn sampling_viewport_and_matte_are_independent() -> Result<()> {
    let mut fx = Effects::default();
    fx.registers[0].set(0, 100, &[6])?;
    fx.registers[1].set(0, 0, &[-5, 20, 90, 75])?;
    fx.registers[2].set(0, 50, &[1, 170, 255])?;
    fx.tick(500);
    assert_eq!(fx.pixel_size(), 4.);
    assert!(fx.busy(283) && !fx.busy(286) && !fx.busy(287));
    let mut layers = vec![];
    fx.matte(&mut layers, [100, 80]);
    assert_eq!(layers.len(), 3);
    assert_eq!(layers[0]["rect"], json!([0, 0, 100, 20]));
    assert_eq!(layers[1]["rect"], json!([0, 75, 100, 5]));
    assert_eq!(layers[2]["rect"], json!([90, 20, 10, 55]));
    assert_eq!(layers[2]["paint"]["color"], json!([1, 170, 255, 255]));
    fx.registers[1].set(500, 0, &[0; 4])?;
    fx.tick(1000);
    fx.matte(&mut layers, [100, 80]);
    assert_eq!(layers.len(), 3);
    assert!(!fx.busy(283));
    Ok(())
}
