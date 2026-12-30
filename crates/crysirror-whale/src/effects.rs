// SPDX-License-Identifier: MPL-2.0
//! `effect`: from the picture that shows to the one the commands made.
use crate::{
    image::Sheet,
    stage::{Stage, canvas, curve},
    value::decode,
    world::World,
    files::{Answer, Halt},
    flow::Args,
};
use crysirror_scene::named_wipe::{self, Progress};
use serde_json::{Value as Json, json};
use std::sync::Arc;

/// A picture as it was when a command asked for it.
#[derive(Clone)]
pub(crate) struct Frozen {
    pub stage: Stage,
    pub words: Vec<Json>,
}
impl Frozen {
    /// Its layers on black ground, in pixels of the canvas.
    pub fn paint(&self) -> Json {
        let size = self.stage.size.map(|n| (f64::from(n) * self.stage.scale).round() as i32);
        let ground = json!({"rect": [0, 0, size[0], size[1]], "paint": {"kind": "solid", "color": [0, 0, 0, 255]}});
        let mut layers = vec![ground];
        layers.extend(self.stage.scene(self.words.clone()));
        canvas(size, layers)
    }
}

pub(crate) struct Turn {
    kind: i32,
    name: String,
    begin: u64,
    time: u64,
    ease: i32,
    rule: Option<Arc<Sheet>>,
    soft: i32,
    old: Frozen,
    new: Frozen,
}

impl Turn {
    pub fn over(&self, now: u64) -> bool {
        now >= self.begin + self.time
    }
    pub fn frame(&self, now: u64) -> Vec<Json> {
        let t = (now.saturating_sub(self.begin) as f64 / self.time as f64).min(1.0);
        let k = curve(self.ease, t);
        let [w, h] = self.new.stage.size.map(|n| (f64::from(n) * self.new.stage.scale).round());
        let whole = |frozen: &Frozen| json!({"rect": [0, 0, w, h], "paint": frozen.paint()});
        let faded = |mut layer: Json, k: f64| {
            layer["opacity"] = json!((k * 255.0).round().clamp(0.0, 255.0) as u8);
            layer
        };
        match self.kind {
            2 => {
                let at = Progress { forth: k, back: curve(-self.ease, 1.0 - t), mirrored: curve(self.ease, 1.0 - t) };
                let pieces = named_wipe::pieces(&self.name, [w, h], at).unwrap_or_default();
                let mut out = vec![];
                for piece in pieces {
                    let mut layer = whole(if piece.new { &self.new } else { &self.old });
                    let [l, t, r, b] = piece.to;
                    if r <= l || b <= t {
                        continue;
                    }
                    layer["rect"] = json!([l, t, r - l, b - t]);
                    let [l, t, r, b] = piece.from;
                    layer["uv"] = json!([l / w, t / h, r / w, b / h]);
                    if let Some((right, reach)) = piece.corner {
                        layer["filter"] = corner(right, reach);
                    }
                    out.push(faded(layer, piece.opacity));
                }
                out
            }
            3 => {
                let Some(rule) = self.rule.as_ref().and_then(|rule| rule.asset()) else { return vec![whole(&self.new)] };
                let soft = f64::from(self.soft.max(1));
                let slope = 255.0 / soft;
                let mut new = whole(&self.new);
                let offset = k * f64::from(self.soft + 255) * slope;
                new["filter"] = json!({"mask": {"asset": rule, "channel": "red", "scale": -slope, "offset": offset}});
                vec![whole(&self.old), new]
            }
            4 => {
                // Coarser up to the middle and finer from there on.
                let cell = 1.0 + f64::from(self.soft.clamp(1, 128)) * (1.0 - (2.0 * k - 1.0).abs());
                let coarse = |mut layer: Json| {
                    layer["filter"] = json!({"distortion": {"kind": "quantized", "steps": [w / cell, h / cell], "phase": [0.0, 0.0]}});
                    layer
                };
                vec![coarse(whole(&self.old)), faded(coarse(whole(&self.new)), k)]
            }
            _ => vec![whole(&self.old), faded(whole(&self.new), k)],
        }
    }
}

const CORNER: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform vec4 uA;
void main() {
    vec2 at = vTextureCoord;
    float x = uA.x > 0.5 ? 1.0 - at.x : at.x;
    vec4 own = texture2D(uSampler, at);
    gl_FragColor = x + at.y < uA.y ? own : vec4(0.0);
}";
fn corner(right: bool, reach: f64) -> Json {
    let params = [f32::from(u8::from(right)), reach as f32, 0.0, 0.0];
    json!({"program": {"glsl": CORNER, "params": params.map(f32::to_bits), "images": []}})
}

impl World {
    /// number, time, easing, a name or a picture, softness.
    pub fn effect(&mut self, args: &Args) -> Answer {
        if let Some(turn) = &self.turn {
            let hurried = self.settings.on("EffectCancel") && (self.input.clicked() || self.input.hurries());
            if !turn.over(self.now) && !hurried {
                return Err(Halt::Wait);
            }
            self.input.forget();
            self.turn = None;
            return Ok(());
        }
        let modes = self.modes;
        let (kind, time) = (args.int(1)?, args.int(2)?);
        if modes.skip || modes.fast || modes.jump != 0 || kind == 0 || time <= 0 {
            self.commit();
            return Ok(());
        }
        let file = args.text(4)?;
        let mut kind = kind;
        let mut rule = None;
        if kind == 3 {
            rule = self.files.sheet(crate::image::Want::plain(&file))?;
            if rule.is_none() {
                log::warn!("Whale: no picture {} for an effect", decode(&file));
                kind = 1;
            }
        }
        let name = decode(&file);
        if kind == 2 && !named_wipe::exists(&name) {
            log::warn!("Whale: no effect {name}");
            kind = 1;
        }
        self.input.forget();
        let old = self.frozen();
        self.commit();
        let new = self.frozen();
        self.turn = Some(Turn {
            kind,
            name,
            begin: self.now,
            time: (time | 2) as u64,
            ease: args.int(3)?,
            rule,
            soft: (args.int(5)? - 1) & 0x1ff,
            old,
            new,
        });
        Err(Halt::Wait)
    }
}
