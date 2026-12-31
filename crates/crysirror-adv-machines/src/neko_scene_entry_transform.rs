// SPDX-License-Identifier: MPL-2.0
//! Texture-local entry effects, before the sprite's authored pose.
//! The two factories start at 5AEBA0 (2007) and 502787 (2017).
use super::*;
use glam::{Mat4, Vec3};

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::neko::actions) struct Entry {
    pub(super) duration: u32,
    pub(super) elapsed: u32,
    // Earlier snapshots contained just the linear opacity controller.
    #[serde(default = "fade")]
    pub(super) selector: u8,
    #[serde(default)]
    legacy: bool,
    #[serde(default)]
    pub(super) size: Option<[i32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) map: Option<noise::Frame>,
}

fn fade() -> u8 {
    1
}

impl Entry {
    pub(in crate::neko::actions) fn image(
        selector: i32,
        ms: i32,
        fps: Option<u32>,
        legacy: bool,
    ) -> Result<Option<Self>> {
        if selector == 0 {
            return Ok(None);
        }
        ensure!(
            (1..=if legacy { 37 } else { 43 }).contains(&selector),
            "unsupported Neko {} image entry effect {selector}",
            if legacy { 2007 } else { 2017 }
        );
        Ok(Some(Self {
            duration: Actions::entry_ticks(1, ms, fps)?,
            elapsed: 0,
            selector: selector as u8,
            legacy,
            size: None,
            map: None,
        }))
    }

    pub(in crate::neko::actions) fn valid(&self) -> bool {
        self.elapsed < self.duration
            && self
                .map
                .as_ref()
                .is_none_or(|m| self.selector >= 42 && m.tick <= self.elapsed)
            && (1..=if self.legacy { 37 } else { 43 }).contains(&self.selector)
            && self
                .size
                .is_none_or(|size| size.into_iter().all(|n| (1..=16384).contains(&n)))
    }

    pub(super) fn sized(&mut self, sp: &Sprite) {
        self.size = if self.selector >= 42 {
            sp.size
        } else {
            sp.crop.map(|[_, _, w, h]| [w, h]).or(sp.size)
        };
    }

    fn mode(&self) -> u8 {
        // 5AF40C[21] starts Move1. 502E7B[21..25] inserts Zoom11/12
        // and their fades before Move1. Keep the native ID in the save.
        if self.legacy && self.selector >= 22 {
            self.selector + 4
        } else {
            self.selector
        }
    }

    pub(super) fn phase(&self, end: i32) -> i32 {
        (i64::from(self.elapsed) * i64::from(end) / i64::from(self.duration)) as i32
    }

    pub(super) fn alpha(&self, alpha: u8) -> u8 {
        // 5B74A3 -> 47212D / 4A8C55..4A8C70 and the 2007
        // 418BF0 / 41AD1F..41AD3A quantize twice, in this order.
        if self.selector >= 42 {
            if self.phase(256) == 0 { 0 } else { alpha }
        } else if self.selector & 1 == 0 {
            alpha
        } else {
            ((i32::from(alpha) * self.phase(256)) >> 8) as u8
        }
    }

    // 512 phases per turn, signed 16.16 values at 73EAF8.
    fn sine(phase: i32) -> i32 {
        (((phase & 511) as f64 * std::f64::consts::TAU / 512.).sin() * 65536.) as i32
    }

    fn transform(&self, w: f32, h: f32) -> Mat4 {
        let sin = |phase| Self::sine(phase) as f32 / 65536.;
        let mut pivot = Vec3::new(w * 0.5, h * 0.5, 0.);
        let mut scale = [1.; 2];
        let mut rotation = Mat4::IDENTITY;
        match self.mode() {
            // 41ADC0..41C0B0 / 4A8D5E..4AA322. Zoom3/4 use
            // cosine (459EA0) with distinct starting phases.
            2..=3 => scale = [self.phase(1024) as f32 / 1024.; 2],
            4..=5 => scale = [2. - self.phase(1024) as f32 / 1024.; 2],
            6..=9 => {
                let start = if self.mode() < 8 { 0 } else { 256 };
                scale = [1. + 0.7 * sin(start + self.phase(384) + 128); 2];
            }
            // 41C4E0..41E190 / 4AA68F..4AC0B3. The two axes use
            // opposite phases, so their sum stays two.
            10..=17 => {
                let phase = match self.mode() {
                    10..=11 => self.phase(512),
                    12..=13 => self.phase(512) + 256,
                    14..=15 => self.phase(128) + 128,
                    _ => self.phase(128) + 384,
                };
                let a = if self.mode() < 14 { 0.6 } else { 1. };
                scale = [1. + a * sin(phase), 1. + a * sin(phase + 256)];
            }
            // 41E5B0/41ED10 and 4AC40A/4ACAB8 anchor to top/bottom.
            // 4AD18D/4AD88A add left/right in the newer factory.
            18..=25 => {
                let axis = usize::from(self.mode() < 22);
                pivot[axis] = if self.mode() & 2 != 0 {
                    0.
                } else {
                    [w, h][axis]
                };
                scale[axis] = sin(self.phase(128));
            }
            // 5C6F50..5C8280 / 5B8E88..5BA5E1. Negate half-height
            // before the multiply and arithmetic right shift, including
            // at fractional negative displacements.
            26..=37 => {
                let phase = match self.mode() {
                    26..=29 => self.phase(1024) >> 2,
                    30..=33 => self.phase(1024) >> 1,
                    34..=35 => self.phase(128) + 128,
                    _ => self.phase(128) + 384,
                };
                let dy = if matches!(self.mode(), 26 | 27 | 30 | 31) {
                    -1
                } else {
                    1
                } * (h as i32 / 2);
                return Mat4::from_translation(Vec3::Y * ((dy * Self::sine(phase)) >> 16) as f32);
            }
            // 41F490..4203C0 and 4AE07C..4AEFA5: two table lookups.
            // At 4AF155..4AF1B2 RotateFade2 has a unit scale matrix,
            // unlike 4203C0 and 4AEA58 which shrink from twice the size.
            38..=41 => {
                let step = self.phase(1024);
                let angle = (Self::sine(step / 8) * 1024) >> 16;
                let (c, s) = (sin(angle + 128), sin(angle));
                rotation.x_axis.x = c;
                rotation.x_axis.y = s;
                rotation.y_axis.x = -s;
                rotation.y_axis.y = c;
                let t = step as f32 / 1024.;
                scale = [match self.mode() {
                    38 | 39 => t,
                    41 if !self.legacy => 1.,
                    _ => 2. - t,
                }; 2];
            }
            _ => return Mat4::IDENTITY,
        }
        Mat4::from_translation(pivot)
            * rotation
            * Mat4::from_scale(Vec3::new(scale[0], scale[1], 1.))
            * Mat4::from_translation(-pivot)
    }

    pub(in crate::neko::actions) fn apply(&self, layer: &mut serde_json::Value) {
        if self.selector >= 42 {
            self.apply_map(layer);
            return;
        }
        if self.selector == 1 {
            return;
        }
        let field = |key: &str| layer["transform"][key].as_f64().unwrap_or(0.) as f32;
        let pivot = Vec3::new(field("pivot_x"), field("pivot_y"), 0.);
        let angle = field("rotate");
        let [w, h] = [2usize, 3].map(|i| layer["rect"][i].as_f64().unwrap_or(1.) as f32);
        let [x, y] = self.size.map_or([w, h], |size| size.map(|v| v as f32));
        let effect = self.transform(x, y);
        if effect.determinant() == 0. {
            // The host accepts collapsed scales, but rejects a singular
            // local matrix. Keep the layer in the bank for future rekeys.
            layer["transform"]["scale_x"] = json!(0.);
            return;
        }
        // Scene::layers already scaled the rectangle. Convert source-local
        // displacement back to that basis and retain the authored pivot.
        let size = Vec3::new(w / x, h / y, 1.);
        let local = Mat4::from_translation(pivot)
            * Mat4::from_rotation_z(angle)
            * Mat4::from_translation(-pivot)
            * Mat4::from_scale(size)
            * effect
            * Mat4::from_scale(size.recip());
        layer["transform"] = json!({"local_matrix":local.to_cols_array()});
    }
}
