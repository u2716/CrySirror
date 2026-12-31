// SPDX-License-Identifier: MPL-2.0
//! 445B10 / 4603A0 spawn a fixed pool. 445CD0 uses a line strip,
//! whereas 4605D0 emits a triangle strip with transparent endpoints.
use super::*;

const POOL: usize = 10_000;
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Rain {
    wide: bool,
    pitch: i32,
    count: usize,
    angle: i32,
    spread: i32,
    #[serde(default)]
    preset_angles: bool,
    speed: i32,
    intensity: i32,
    preload: i32,
    active: usize,
    clock: u32,
    drops: Vec<Streak>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Streak {
    z: f32,
    pos: [f32; 2],
    velocity: [f32; 2],
    flank: [f32; 2],
    alpha: u8,
    visible: bool,
    width: f32,
}
fn sample(random: &mut (u32, u32), clock: u32, n: u32) -> u32 {
    let result = rand(&mut random.0)
        .wrapping_add(clock & 65535)
        .wrapping_add(random.1);
    random.1 = random.1.wrapping_add(1);
    result % n
}

impl Rain {
    pub(super) fn start(current: &mut Option<Rain>, wide: bool, args: [i32; 7]) -> Result<()> {
        let [pitch, count, angle, spread, intensity, speed, preload] = args;
        ensure!(
            intensity > 0 && preload >= 0,
            "invalid PJADV rain intensity or lead time"
        );
        let rain = current.get_or_insert_with(|| Self {
            wide,
            pitch,
            count: 0,
            angle,
            spread,
            preset_angles: false,
            speed,
            intensity,
            preload,
            active: 0,
            clock: 0,
            drops: Vec::new(),
        });
        rain.preset_angles = false;
        rain.pitch = pitch;
        rain.count = count.clamp(0, POOL as i32) as usize;
        rain.angle = angle;
        rain.spread = spread;
        rain.intensity = intensity;
        rain.speed = speed;
        Ok(())
    }
    pub(super) fn preset(wide: bool) -> Result<Self> {
        let mut rain = None;
        Self::start(&mut rain, wide, [0, 256, 0, 0, 200, 2000, 0])?;
        let mut rain = rain.context("rain initialization")?;
        rain.preset_angles = true;
        Ok(rain)
    }
    pub(super) fn valid(&self) -> bool {
        matches!(self.drops.len(), 0 | POOL)
            && self.count <= POOL
            && self.active <= self.drops.len()
            && self.intensity > 0
            && self.preload >= 0
    }
    pub(super) fn tick(&mut self, dt: u32, random: &mut (u32, u32)) {
        self.clock = self.clock.wrapping_add(dt);
        let step = if self.drops.is_empty() {
            self.drops.reserve_exact(POOL);
            for _ in 0..POOL {
                let mut d = Streak::default();
                d.z = (rand(&mut random.0) as f32 / 32768. - 0.7) * 2000.;
                // The native initialiser samples an additional per-streak
                // value even though 460840 overwrites the display colour.
                sample(random, self.clock, self.intensity as u32);
                if self.wide {
                    d.width = (sample(random, self.clock, 100) + 50) as f32 / 100.;
                }
                d.reset(
                    &mut random.0,
                    self.speed,
                    self.angle,
                    self.spread,
                    self.preset_angles,
                );
                self.drops.push(d);
            }
            if self.preload != 0 {
                self.active = self.count;
                self.preload as f32
            } else {
                1.
            }
        } else {
            1.
        };
        self.active = (self.active + 1).min(self.count);
        let (sin, cos) = (self.pitch as f32 * 6.28 / 3600.).sin_cos();
        for (i, d) in self.drops.iter_mut().enumerate() {
            if i >= self.active && !d.visible {
                continue;
            }
            if d.alpha == 0 {
                d.alpha = if d.z > -700. {
                    100 + sample(random, self.clock, 50) as u8
                } else {
                    50 + sample(random, self.clock, 78) as u8
                };
            }
            d.pos[0] += d.velocity[0] * step;
            d.pos[1] += d.velocity[1] * step;
            let dist = -(d.z * cos + (d.pos[1] - d.velocity[1]) * sin);
            if d.pos[1] > 800. || (dist > 0. && (dist * 0.0045).recip() > 1.2) {
                d.reset(
                    &mut random.0,
                    self.speed,
                    self.angle,
                    self.spread,
                    self.preset_angles,
                );
            } else {
                d.visible = d.quad(sin, cos, self.wide).is_some();
            }
        }
    }

    pub(super) fn draw(&self, layers: &mut Layers, size: [u32; 2]) {
        let (sin, cos) = (self.pitch as f32 * 6.28 / 3600.).sin_cos();
        for pass in 0..2 {
            let mut vertices = Vec::new();
            let mut indices = Vec::new();
            for d in self
                .drops
                .iter()
                .filter(|d| d.visible && i32::from(d.z > -700.) == pass)
            {
                let Some(quad) = d.quad(sin, cos, self.wide) else {
                    continue;
                };
                let base = vertices.len() as u32;
                let gray = crysirror_image::color::srgb8_to_linear(d.alpha);
                for (point, level) in quad.into_iter().zip([0., gray, gray, 0.]) {
                    vertices.push(json!({"position":[point[0],point[1],0.5,1.0],"uv":[0.,0.],
                        "color":[level,level,level,1.0]}));
                }
                indices.extend([0, 1, 2, 2, 1, 3].map(|v| base + v));
            }
            if vertices.is_empty() {
                continue;
            }
            let id = 812800 + pass as u32;
            let part = json!({"texture":null,"vertices":vertices,"indices":indices});
            layers.insert(id,json!({"id":id,"order":[pass-1,id],"rect":[0,0,size[0],size[1]],
                "blend":"screen","paint":{"kind":"projected_mesh","frame":{"size":size,"parts":[part]}}}));
        }
    }
}
impl Streak {
    fn reset(&mut self, seed: &mut u32, speed: i32, angle: i32, spread: i32, preset: bool) {
        let mut unit = || rand(seed) as f32 / 32768.;
        // 4459A0 / 460220 initialise the actual floating-point angle
        // fields directly. F0000101 never calls the degree setters.
        let jitter = unit() - 0.5;
        let a = if preset {
            90. + jitter * 10.
        } else {
            (900. - angle as f32 + jitter * spread as f32) * std::f32::consts::TAU / 3600.
        };
        let (sin, cos) = a.sin_cos();
        let y = -500. - unit() * 2000.;
        let mut x = (unit() - 0.5) * 2000.;
        if sin != 0. {
            x += y * cos / sin.abs();
        }
        let v = speed as f32 * 0.1 + (unit() - 0.5) * 0.4;
        self.pos = [x, y];
        self.velocity = [v * cos, v * sin];
        self.flank = [self.width * sin, self.width * cos];
        self.visible = false;
    }
    fn quad(&self, sin: f32, cos: f32, wide: bool) -> Option<[[f32; 2]; 4]> {
        // The wide controller still uses (512,307) as its projection
        // origin, independently of its 1280x720 clipping rectangle.
        let (cx, cy, w, h) = if wide {
            (512., 307., 1280., 720.)
        } else {
            (400., 300., 800., 600.)
        };
        let [x, y] = self.pos;
        let [dx, dy] = self.velocity;
        let [fx, fy] = self.flank;
        let project = |x: f32, y: f32| {
            let depth = -self.z * cos - y * sin;
            let scale = if depth > 0. {
                (depth * 0.0045).recip()
            } else {
                0.
            };
            [cx + x * scale * 1.5, cy + (y * cos - self.z * sin) * scale]
        };
        let a = project(x, y);
        let b = project(x - dx, y - dy);
        let inside = |[x, y]: [f32; 2]| x > 0. && x < w && y > 0. && y < h;
        if !inside(a) && !inside(b) {
            return None;
        }
        if wide {
            let (x, y) = (x - dx / 3., y - dy / 3.);
            Some([a, project(x - fx, y - fy), project(x + fx, y + fy), b])
        } else {
            // D3D7 line interpolation is represented as a pixel-wide
            // strip on the shared triangle backend.
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len = dx.hypot(dy);
            if len < 1. {
                return None;
            }
            Some([
                a,
                [
                    a[0] + dx * 0.25 - dy / len * 0.5,
                    a[1] + dy * 0.25 + dx / len * 0.5,
                ],
                [
                    a[0] + dx * 0.75 + dy / len * 0.5,
                    a[1] + dy * 0.75 - dx / len * 0.5,
                ],
                b,
            ])
        }
    }
}
