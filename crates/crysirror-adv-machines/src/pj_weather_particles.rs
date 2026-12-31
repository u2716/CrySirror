// SPDX-License-Identifier: MPL-2.0
//! PJADV weather tables. The two controllers share the camera projection,
//! but only snow supports pre-roll, and petal rows have their own frame clocks.
use super::*;

const COUNT: usize = 256;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Sheet {
    path: String,
    size: [u32; 2],
    wide: bool,
}

impl Sheet {
    fn valid(&self) -> bool {
        if self.path.is_empty() {
            self.size == [0; 2]
        } else {
            self.path.len() <= 4096 && self.size.iter().all(|v| (1..=16384).contains(v))
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Drop {
    xyz: [f32; 3],
    velocity: [f32; 2],
    target: [f32; 2],
    visible: bool,
    alpha: f32,
}

fn unit(seed: &mut u32) -> f32 {
    rand(seed) as f32 / 32768.
}

fn approach(value: &mut f32, target: f32, rate: f32) {
    *value += (target - *value) * rate;
}

impl Drop {
    // 447B10 (snow) and 446AC0 (sakura) respawn in the same depth
    // slice. Only the very first placement consumes a depth sample.
    fn spawn(&mut self, seed: &mut u32, speed: f32, bias: f32, snow: bool) {
        self.xyz[0] = (unit(seed) - 0.5) * 2000.;
        self.xyz[1] = -unit(seed) * 2000. - if snow { 500. } else { 0. };
        self.velocity = [
            (unit(seed) - 0.5) * 4. + bias,
            speed + (unit(seed) - 0.5) * 0.4,
        ];
        self.target = self.velocity;
        self.alpha = 0.;
        self.visible = false;
    }

    fn gust(&mut self, seed: &mut u32, speed: f32) {
        let u = unit(seed);
        if u > 0.994 {
            self.target[0] = (unit(seed) - 0.5) * 4.;
        } else if u > 0.986 {
            self.target[1] = speed + (unit(seed) - 0.5) * 0.4;
        }
    }

    // 44835D / 44754B: depth is a function of Y and Z. Projection
    // also drives the fade limit, clipping and the ten scale buckets.
    fn project(&self, angle: i32) -> (f32, f32) {
        let [_, y, z] = self.xyz;
        let (sin, cos) = (angle as f32 * 6.28 / 3600.).sin_cos();
        let depth = -z * cos - y * sin;
        let scale = if depth > 0. {
            (0.0045 * depth).recip()
        } else {
            0.
        };
        (scale, (y * cos - z * sin) * scale)
    }

    fn fade(&mut self, angle: i32, limit: f32, warm: bool) -> bool {
        let (scale, _) = self.project(angle);
        if scale < limit && self.xyz[1] <= 800. {
            self.alpha = if warm { 1. } else { (self.alpha + 0.1).min(1.) };
        } else if self.alpha > 0. {
            self.alpha -= 0.1;
        } else {
            return false;
        }
        self.visible = true;
        true
    }

    fn draw(
        &self,
        sheet: &Sheet,
        layers: &mut Layers,
        size: [u32; 2],
        id: u32,
        angle: i32,
        petal: Option<&Petal>,
        width: f32,
        gain: u8,
    ) {
        if !self.visible || self.alpha <= 0. || sheet.path.is_empty() {
            return;
        }
        let (scale, dy) = self.project(angle);
        let bucket = (scale * 15.).trunc().min(9.);
        if bucket < 1. {
            return;
        }
        let [w, h] = size.map(|n| n as f32);
        let aspect = if sheet.wide { 1.78 } else { 1.5 };
        let wide_petal = petal.is_some() && sheet.wide;
        let inset = if wide_petal { 32. } else { 16. };
        let x = (w * 0.5 + self.xyz[0] * scale * aspect - inset).trunc();
        let y = (h * 0.5 + dy - inset).trunc();
        if x <= -2. * inset || y <= -2. * inset || x >= w || y >= h {
            return;
        }
        let side = if wide_petal {
            width * scale * 1.5
        } else {
            width * (bucket + 1.) / 10.
        };
        let alpha = (self.alpha * gain as f32).clamp(0., 255.) as u8;
        // The two native passes split at Z=-700 (448020 / 448080).
        let order = if self.xyz[2] < -700. { -1 } else { 0 };
        let mut layer = json!({"id":id,"rect":[x,y,side,side],"order":[order,id],
            "paint":{"kind":"image","asset":sheet.path,"tint":[255,255,255,alpha]}});
        if let Some(p) = petal {
            layer["uv"] = json!(p.uv(sheet));
            layer["transform"] = json!({"pivot_x":side/2., "pivot_y":side/2.,
                "rotate":p.angle, "scale_x":1., "scale_y":1.});
        }
        layers.insert(id, layer);
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Snow {
    sheet: Sheet,
    drops: Vec<Drop>,
    angle: i32,
    speed: f32,
    limit: f32,
    count: usize,
    active: usize,
    fade_ms: u32,
    elapsed: u32,
}

impl Snow {
    pub(super) fn start(current: &mut Option<Self>, [preset, angle, fade]: [i32; 3]) -> Result<()> {
        ensure!(
            preset >= 0 && preset % 100 <= 8 && fade >= 0,
            "invalid PJADV snow parameters"
        );
        // 40E660 presets select speed/count independently. A second
        // call changes live settings without re-seeding 256 particles.
        let s = current.get_or_insert_with(|| Self {
            sheet: Sheet::default(),
            drops: Vec::new(),
            angle: 0,
            speed: 12.,
            limit: 12.,
            count: COUNT,
            active: 0,
            fade_ms: 0,
            elapsed: 0,
        });
        if preset >= 100 {
            s.limit = 24.;
        }
        s.count = [32, 128, 256][(preset % 100 % 3) as usize];
        s.speed = [6., 12., 24.][(preset % 100 / 3) as usize];
        s.angle = angle;
        s.fade_ms = fade as u32;
        Ok(())
    }

    pub(super) fn valid(&self) -> bool {
        self.sheet.valid()
            && matches!(self.drops.len(), 0 | COUNT)
            && self.active <= self.drops.len()
            && self.count <= COUNT
    }
    pub(super) fn pending(&self) -> Option<&'static str> {
        self.sheet.path.is_empty().then_some("snow.epa")
    }
    pub(super) fn bind(&mut self, path: String, size: [u32; 2], canvas: [u32; 2]) -> Result<()> {
        ensure!(size[0] == size[1], "unexpected PJADV snow sheet {size:?}");
        self.sheet = Sheet {
            path,
            size,
            wide: canvas == [1280, 720],
        };
        Ok(())
    }

    pub(super) fn tick(&mut self, dt: u32, seed: &mut u32) {
        if self.sheet.path.is_empty() {
            return;
        }
        if self.drops.is_empty() {
            self.drops = (0..COUNT)
                .map(|_| {
                    let mut d = Drop::default();
                    d.xyz[2] = (unit(seed) - 0.7) * 2000.;
                    d.spawn(seed, self.speed, 0., true);
                    d
                })
                .collect();
            // 448198 calls 447BD0 once with an initial step of 100
            // when a timed fade was requested.
            if self.fade_ms != 0 {
                self.active = self.count;
                for d in &mut self.drops {
                    for i in 0..2 {
                        d.xyz[i] += d.velocity[i] * 100.;
                    }
                    if !d.fade(self.angle, self.limit, true) {
                        d.spawn(seed, self.speed, 0., true);
                    }
                }
            }
        }
        self.elapsed = self.elapsed.saturating_add(dt);
        self.active = (self.active + 1).min(self.count);
        for (i, d) in self.drops.iter_mut().enumerate() {
            if i >= self.active && !d.visible {
                continue;
            }
            for j in 0..2 {
                d.xyz[j] += d.velocity[j];
                approach(&mut d.velocity[j], d.target[j], 0.02);
            }
            d.gust(seed, self.speed);
            if !d.fade(self.angle, self.limit, false) {
                d.spawn(seed, self.speed, 0., true);
            }
        }
    }

    pub(super) fn draw(&self, layers: &mut Layers, size: [u32; 2]) {
        let gain = if self.fade_ms == 0 {
            255
        } else {
            ((self.elapsed as u64 * 255 + self.fade_ms as u64 / 2) / self.fade_ms as u64).min(255)
                as u8
        };
        for (i, d) in self.drops.iter().enumerate().take(self.active) {
            d.draw(
                &self.sheet,
                layers,
                size,
                812200 + i as u32,
                self.angle,
                None,
                self.sheet.size[0] as f32,
                gain,
            );
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Petal {
    drop: Drop,
    variant: u32,
    frame: u32,
    period: u32,
    phase: u32,
    state: u32,
    angle: f32,
    spin: f32,
    base_spin: f32,
}

impl Petal {
    fn spawn(&mut self, seed: &mut u32, speed: f32, wind: f32, wide: bool) {
        self.drop
            .spawn(seed, speed, if wide { wind } else { 0. }, false);
        self.state = 0;
        self.spin = (unit(seed) - 0.5) * if wide { 0.175 } else { 0.314 };
        self.base_spin = self.spin;
    }

    // 446E50 selects one of two pages of 4 x 4 frames. 461B64
    // (wide) has an explicit UV table and 1-pixel gutters.
    fn uv(&self, sheet: &Sheet) -> [f32; 4] {
        // LYRSADV 4b1a58: five 16-frame tables over two physical pages.
        // 498c00..498d7f trace a nine-frame strip forward and back.
        if sheet.size == [254, 508] {
            let frame = self.frame.min(16 - self.frame);
            let cell = frame + 9 * (self.variant % 2);
            let x = 1 + 42 * (cell % 6);
            let y = 1 + 42 * (cell / 6) + 126 * ((self.variant / 2) % 2) + 254 * (self.variant / 4);
            return [
                x as f32 / 254.,
                y as f32 / 508.,
                (x + 40) as f32 / 254.,
                (y + 40) as f32 / 508.,
            ];
        }
        if sheet.size == [254, 1016] {
            let x = 1 + 63 * (self.frame % 4);
            let y = 1 + 63 * (self.frame / 4) + 254 * self.variant;
            return [
                x as f32 / 254.,
                y as f32 / 1016.,
                (x + 63) as f32 / 254.,
                (y + 63) as f32 / 1016.,
            ];
        }
        let wide = sheet.wide;

        let (col, row, side) = if wide {
            (
                (self.frame % 4) * 63 + 1,
                (self.frame / 4) * 63 + 1 + self.variant * 256,
                63,
            )
        } else {
            (
                (self.frame % 4) * 64,
                (self.variant * 2 + self.frame / 4) * 64,
                64,
            )
        };
        [
            col as f32 / 256.,
            row as f32 / 512.,
            (col + side) as f32 / 256.,
            (row + side) as f32 / 512.,
        ]
    }

    // State machine at 44738E / 461FC5. The gust and tumble phases
    // have separate convergence rates and use distinct CRT samples.
    fn tick(&mut self, seed: &mut u32, speed: f32, wind: f32, angle: i32, wide: bool) {
        self.phase += 1;
        if self.phase == self.period {
            self.phase = 0;
            self.frame = (self.frame + 1) % if wide { 16 } else { 8 };
        }
        let d = &mut self.drop;
        for i in 0..2 {
            d.xyz[i] += d.velocity[i];
        }
        self.angle += self.spin;
        let u = unit(seed);
        if matches!(self.state, 0 | 1 | 3) {
            let gust = self.state == 1;
            approach(
                &mut d.velocity[0],
                if gust { wind } else { d.target[0] },
                if gust { 0.2 } else { 0.02 },
            );
            approach(&mut d.velocity[1], d.target[1], 0.02);
            let tumble = self.state == 3;
            let rate = if wide {
                0.02
            } else if tumble {
                0.2
            } else {
                0.1
            };
            approach(
                &mut self.spin,
                if tumble {
                    self.base_spin * 3.
                } else {
                    self.base_spin
                },
                rate,
            );
        }
        self.state = match self.state {
            0 if u > 0.5 => 1,
            1 if u > 0.99 => 2,
            1 if u > 0.9 => 0,
            2 => {
                d.target[1] *= 3.;
                3
            }
            3 if u > 0.95 => 4,
            4 => {
                d.target[1] /= 3.;
                0
            }
            _ => self.state,
        };
        d.gust(seed, speed);
        if !d.fade(angle, 1.2, false) {
            self.spawn(seed, speed, wind, wide);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Petals {
    #[serde(default)]
    seasonal: Option<(bool, i32, i32, i32, i32)>,
    sheet: Sheet,
    drops: Vec<Petal>,
    kind: i32,
    width: i32,
    speed: f32,
    count: usize,
    active: usize,
    clock: u32,
}

impl Petals {
    // 417d6b / 417c33 -> 461510 setters 3,9,4,8,10,11,5.
    pub(super) fn seasonal(
        confetti: bool,
        [angle, width, speed, wind, spin, period, count]: [i32; 7],
    ) -> Result<Self> {
        let mut petals = Self::new([1, width, speed, count])?;
        ensure!(period > 0, "invalid seasonal period");
        petals.seasonal = Some((confetti, angle, wind, spin, period));
        Ok(petals)
    }
    fn variants(&self) -> u32 {
        match self.seasonal {
            Some((true, ..)) => 5,
            Some(_) => 4,
            None if self.sheet.wide => 2,
            None => 4,
        }
    }

    pub(super) fn new([kind, width, speed, count]: [i32; 4]) -> Result<Self> {
        ensure!(
            (1..=4).contains(&kind) && (1..=16384).contains(&width),
            "invalid PJADV petal parameters"
        );
        Ok(Self {
            sheet: Sheet::default(),
            drops: vec![],
            seasonal: None,
            kind,
            width,
            speed: speed as f32 * 0.1,
            count: count.clamp(0, 256) as usize,
            active: 0,
            clock: 0,
        })
    }
    pub(super) fn valid(&self) -> bool {
        self.sheet.valid()
            && matches!(self.drops.len(), 0 | COUNT)
            && self.count <= COUNT
            && self.active <= self.drops.len()
            && (1..=4).contains(&self.kind)
            && (1..=16384).contains(&self.width)
            && self.drops.iter().all(|d| {
                d.period > 0
                    && d.phase < d.period
                    && d.state <= 4
                    && d.variant < self.variants()
                    && d.frame < if self.sheet.wide { 16 } else { 8 }
            })
    }
    pub(super) fn pending(&self) -> Option<&'static str> {
        if let Some((confetti, ..)) = self.seasonal {
            return self.sheet.path.is_empty().then_some(if confetti {
                "sys_confetti.epa"
            } else {
                "sys_leaf.epa"
            });
        }
        self.sheet.path.is_empty().then_some(match self.kind {
            2 => "sakura2.epa",
            3 => "sakura3.epa",
            _ => "sakura.epa",
        })
    }
    pub(super) fn bind(&mut self, path: String, size: [u32; 2], canvas: [u32; 2]) -> Result<()> {
        let expected = match self.seasonal {
            Some((true, ..)) => [254, 508],
            Some(_) => [254, 1016],
            None => [256, 512],
        };
        ensure!(size == expected, "unverified PJADV petal atlas {size:?}");
        self.sheet = Sheet {
            path,
            size,
            wide: canvas == [1280, 720],
        };
        Ok(())
    }
    fn angle(&self) -> i32 {
        if let Some((_, angle, ..)) = self.seasonal {
            return angle;
        }
        if self.kind == 2 { 900 } else { 0 }
    }
    pub(super) fn tick(&mut self, dt: u32, random: &mut (u32, u32)) {
        if self.sheet.path.is_empty() {
            return;
        }
        self.clock = self.clock.wrapping_add(dt);
        let wide = self.sheet.wide;
        let angle = self.angle();
        let wind = match self.kind {
            2 => 0.,
            4 => -10.,
            _ => 10.,
        };
        let wind = self.seasonal.map_or(wind, |params| params.2 as f32);
        let variants = self.variants();
        if self.drops.is_empty() {
            let mut mixed = |seed: &mut u32, n: u32| {
                let v = rand(seed)
                    .wrapping_add(self.clock & 65535)
                    .wrapping_add(random.1);
                random.1 = random.1.wrapping_add(1);
                v % n
            };
            self.drops = (0..COUNT)
                .map(|_| {
                    let mut p = Petal::default();
                    p.drop.xyz[2] = (unit(&mut random.0) - 0.7) * 2000.;
                    p.spawn(&mut random.0, self.speed, wind, wide);
                    p.variant = mixed(&mut random.0, variants);
                    if let Some((confetti, _, _, spin, period)) = self.seasonal {
                        p.spin = p.spin / 0.175 * spin as f32 / 1000.;
                        p.base_spin = p.spin;
                        p.period = if confetti {
                            1 + mixed(&mut random.0, period.max(1) as u32)
                        } else {
                            period
                                .saturating_sub(12)
                                .saturating_add(mixed(&mut random.0, 24) as i32)
                                .max(1) as u32
                        };
                    } else if wide {
                        // A 256x512 source has only two physical 256px pages.
                        p.variant %= 2;
                        p.period = 8 + mixed(&mut random.0, 24);
                    } else {
                        p.period = 2 + mixed(&mut random.0, 4);
                    }
                    p
                })
                .collect();
        }
        self.active = (self.active + 1).min(self.count);
        for p in self.drops.iter_mut().take(self.active) {
            p.tick(&mut random.0, self.speed, wind, angle, wide);
        }
    }
    pub(super) fn draw(&self, layers: &mut Layers, size: [u32; 2]) {
        for (i, p) in self.drops.iter().enumerate().take(self.active) {
            p.drop.draw(
                &self.sheet,
                layers,
                size,
                812500 + i as u32,
                self.angle(),
                Some(p),
                self.width as f32,
                255,
            );
        }
    }
}
