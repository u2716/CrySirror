// SPDX-License-Identifier: MPL-2.0
//! 2007 ADVScript2, BeginSand/EndSand. The emitter advances once per
//! presentation frame, including the 1000 pre-roll iterations at creation.
//! Native units are sixteenths of a pixel and 512 ticks per turn.
use super::*;
use serde_json::json;

#[derive(Serialize, Deserialize)]
struct Grain {
    image: usize,
    position: [i32; 2],
    delta: [i32; 2],
    angle: i32,
    scale: i32,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Sand {
    paths: [String; 3],
    grains: Vec<Grain>,
    #[serde(default)]
    rng: super::fx::Random,
    speed: i32,
    count: usize,
    rotation: i32,
}
impl Sand {
    pub fn start(
        paths: [String; 3],
        [rotation, speed, count, _reserved]: [i32; 4],
    ) -> Result<Self> {
        // 5B4B90 consumes four stack arguments but never inspects the last.
        ensure!(
            (0..=32767).contains(&speed) && (0..=4096).contains(&count),
            "invalid sand parameters"
        );
        let mut effect = Self {
            paths,
            grains: Vec::new(),
            rng: Default::default(),
            speed,
            count: count as usize,
            rotation: rotation & 255,
        };
        for _ in 0..1000 {
            effect.step();
        }
        Ok(effect)
    }
    pub fn valid(&self) -> bool {
        self.count <= 4096
            && self.grains.len() <= self.count + 171
            && (0..=32767).contains(&self.speed)
            && (0..256).contains(&self.rotation)
            && self
                .paths
                .iter()
                .all(|p| VfsPath::new(Mount::Asset, p).is_ok())
            && self.grains.iter().all(|g| {
                g.image < 3
                    && (0..20480).contains(&g.scale)
                    && (0..512).contains(&g.angle)
                    && g.position.iter().all(|x| x.unsigned_abs() < 200000)
                    && g.delta.iter().all(|x| x.unsigned_abs() < 65536)
            })
    }
    fn random(&mut self, n: i32) -> i32 {
        self.rng.0.signed_remainder(n)
    }
    fn spawn(&mut self) {
        let image = self.random(3) as usize;
        let angle = (self.random(40) - 20) & 511;
        let scale = self.random(20480);
        let m = scale / 8;
        let position = match self.random(4) {
            0 => [-m, self.random(600)],
            1 => [800 + m, self.random(600)],
            2 => [self.random(800), -m],
            _ => [self.random(800), 600 + m],
        }
        .map(|v| v * 16);
        let v = self.speed;
        let speed = match image {
            0 => v - v / 4 + self.random(v / 2),
            1 => v / 2 - v / 8 + self.random(v / 4),
            _ => v / 3 - v / 8 + self.random(v / 4),
        };
        // 0x5b44f0 uses signed arithmetic shifts before negating X.
        let wave =
            |a: i32| (((a & 511) as f64 * std::f64::consts::TAU / 512.).sin() * 65536.) as i64;
        let delta = [
            -((wave(angle + 384) * speed as i64) >> 16) as i32,
            ((wave(angle + 256) * speed as i64) >> 16) as i32,
        ];
        self.random(8 >> image); // phase increment, amplitude initialized to zero
        if speed > 0 {
            self.grains.push(Grain {
                image,
                position,
                delta,
                angle,
                scale,
            });
        }
    }
    pub fn step(&mut self) {
        if self.grains.len() <= self.count {
            let divisor = if self.grains.len() < self.count / 3 {
                128
            } else {
                24
            };
            let burst = self.random((self.count / divisor) as i32).max(5);
            for _ in 0..burst {
                self.spawn();
            }
        }
        self.grains.retain_mut(|g| {
            for (x, d) in g.position.iter_mut().zip(g.delta) {
                *x = x.saturating_add(d);
            }
            let [x, y] = g.position.map(|x| x / 16);
            let m = g.scale / 8;
            (if (128..384).contains(&g.angle) {
                x >= -m
            } else {
                x <= 800 + m
            }) && (if g.angle < 256 { y >= -m } else { y <= 600 + m })
        });
    }
    pub(crate) fn range(behind: bool) -> std::ops::RangeInclusive<u32> {
        let base = if behind { 510000 } else { 210000 };
        base..=base + 4096 + 170
    }

    #[cfg(test)]
    pub fn draw(&self, out: &mut crate::scene::Layers) {
        self.draw_plane(out, false);
    }

    fn draw_plane(&self, out: &mut crate::scene::Layers, behind: bool) {
        let base = *Self::range(behind).start();
        // 4AB87F registers BeginSand as ordinary scene slot 9998.
        let z = if behind { 9998 - 100000 } else { 9998 };
        let angle = self.rotation as f32 * std::f32::consts::TAU / 256.;
        for (i, g) in self.grains.iter().enumerate() {
            let [x, y] = g.position.map(|x| x / 16);
            let scale = g.scale as f32 / 1024.;
            let radius = (scale * 46.) as i32;
            if x + 32 + radius < 0
                || y + 32 + radius < 0
                || x + 32 - radius >= 800
                || y + 32 - radius >= 600
                || scale == 0.
            {
                continue;
            }
            let id = base + i as u32;
            out.insert(id,json!({"id":id,"order":[z,id],"rect":[x,y,64,64],
                "transform":{"scale_x":scale,"scale_y":scale,"pivot_x":32,"pivot_y":32,"rotate":angle},
                "paint":{"kind":"image","asset":self.paths[g.image]}}));
        }
    }
}

// 4EC770 and 4ECF50: the old and new scene lists can refer to the
// same live emitter. Advance it only once, even during a paired wipe.
impl ContextState {
    pub(crate) fn set_sand(&mut self, next: Option<Sand>) {
        if self.sand_presented {
            self.old_sand = self.sand.take();
        }
        self.sand_presented = false;
        self.sand = next;
    }
    pub(crate) fn finish_sand_frame(&mut self, scene: &crate::scene::Scene) {
        if scene.neko_screen_phase().is_none() {
            self.old_sand = None;
            self.sand_presented = self.sand.is_some();
        }
    }
    pub(crate) fn sand_valid(&self) -> bool {
        self.sand.iter().chain(&self.old_sand).all(Sand::valid)
    }
    pub(crate) fn draw_sand(&self, scene: &crate::scene::Scene, out: &mut crate::scene::Layers) {
        use crate::scene::Scene;
        let current = self.sand.as_ref();
        let old = if self.sand_presented {
            current
        } else {
            self.old_sand.as_ref()
        };
        let Some((kind, step)) = scene.neko_screen_phase() else {
            if let Some(s) = current {
                s.draw_plane(out, false);
            }
            return;
        };
        if Scene::neko_paired(kind) {
            let outgoing = Scene::neko_outgoing(kind);
            if let Some(s) = old {
                s.draw_plane(out, !outgoing);
            }
            if let Some(s) = current {
                s.draw_plane(out, outgoing);
            }
        } else if let Some(s) = if step < 512 { old } else { current } {
            s.draw_plane(out, false);
        }
    }
}
