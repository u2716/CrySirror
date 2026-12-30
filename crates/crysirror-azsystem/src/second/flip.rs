// SPDX-License-Identifier: MPL-2.0
//! The nineteen ways from the picture that was shown to a new one, drawn by
//! the GPU from both.
use super::scene::{Scene, Upload};
use serde_json::{Value as Json, json};
use std::rc::Rc;

/// How to change, as the native call passes it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Turn {
    pub kind: i32,
    pub time: i32,
    pub values: [i32; 2],
    /// Levels that say when each pixel changes, for two of the kinds.
    pub map: String,
}

pub(crate) struct Flip {
    turn: Turn,
    old: Scene,
    new: Scene,
    size: [i32; 2],
    begin: u64,
    steps: i32,
    step: i32,
    map: String,
    rule: Option<Rc<Upload>>,
    noise: i32,
}

/// Order in which the lines of sixteen change.
const ORDER: [i32; 16] = [15, 10, 7, 12, 6, 1, 14, 8, 2, 3, 11, 9, 4, 0, 13, 5];

fn or(value: i32, usual: i32) -> i32 {
    if value > 0 { value } else { usual }
}

impl Flip {
    /// Nothing when the new picture shows at once.
    pub fn new(turn: Turn, map: Option<String>, old: Scene, new: Scene, size: [i32; 2], now: u64) -> Option<Self> {
        let [p1, p2] = turn.values;
        let steps = match turn.kind {
            1 | 2 | 15 => 255,
            3..=8 | 17 => or(p1, if turn.kind == 17 { 16 } else { 32 }),
            9..=12 => {
                let (along, usual) = if turn.kind < 11 { (size[0], 20) } else { (size[1], 15) };
                let interval = or(p2, usual);
                (along + interval - 1) / interval + interval / or(p1, 1)
            }
            13 | 14 => 16,
            16 => 2 * or(p1, 32),
            18 | 19 if map.is_some() => 510,
            _ => return None,
        };
        (turn.time > 0).then(|| Self {
            turn,
            old,
            new,
            size,
            begin: now,
            steps,
            step: 0,
            map: map.unwrap_or_default(),
            rule: None,
            noise: now as i32,
        })
    }
    /// Levels of the kinds that change by lines, for the caller to upload.
    pub fn levels(&self) -> Option<Vec<u8>> {
        let [w, h] = self.size;
        let [p1, p2] = self.turn.values;
        let strip = |d: i32, usual: i32| d / or(p2, usual) + d % or(p2, usual) / or(p1, 1);
        let turn = |x: i32, y: i32| match self.turn.kind {
            9 => strip(x, 20),
            10 => strip(w - 1 - x, 20),
            11 => strip(y, 15),
            12 => strip(h - 1 - y, 15),
            13 => ORDER.iter().position(|n| *n == y % 16).unwrap_or(0) as i32,
            14 => ORDER.iter().position(|n| *n == x % 16).unwrap_or(0) as i32,
            _ => y % 2 * self.steps,
        };
        matches!(self.turn.kind, 9..=15).then(|| {
            let levels = (0..w * h).map(|i| (turn(i % w, i / w) * 255 / self.steps).clamp(0, 255) as u8);
            levels.flat_map(|level| [level, level, level, 255]).collect()
        })
    }
    pub fn set_levels(&mut self, rule: Rc<Upload>) {
        self.map = rule.name.clone();
        self.rule = Some(rule);
    }
    /// Moves on with the clock. False once only the new picture is left.
    pub fn advance(&mut self, now: u64) -> bool {
        let gone = now.saturating_sub(self.begin) as i64;
        self.step = (gone * i64::from(self.steps) / i64::from(self.turn.time)).min(i64::from(self.steps)) as i32;
        self.noise = self.noise.wrapping_mul(214_013).wrapping_add(2_531_011);
        self.step < self.steps
    }
    fn random(&self, shift: u32, reach: i32) -> i32 {
        (self.noise >> shift & 0x7fff) % reach.max(1) - reach / 2
    }

    pub fn frame(&self) -> Scene {
        let (step, steps, [w, h]) = (self.step, self.steps, self.size);
        let [p1, p2] = self.turn.values;
        let old = || json!({"rect": [0, 0, w, h], "paint": self.old.paint(self.size)});
        let at = |[x, y]: [i32; 2]| json!({"rect": [x, y, w, h], "paint": self.new.paint(self.size)});
        let new = || at([0; 2]);
        let faded = |mut layer: Json, alpha: i32| {
            layer["opacity"] = json!(alpha.clamp(0, 255));
            layer
        };
        let added = |mut layer: Json| {
            layer["blend"] = json!("add");
            layer
        };
        let masked = |mut layer: Json, scale: f64, offset: f64| {
            layer["filter"] = json!({"mask": {"asset": self.map, "channel": "red", "scale": scale, "offset": offset}});
            layer
        };
        let coarse = |mut layer: Json, cell: i32| {
            if cell > 1 {
                let cells = self.size.map(|n| f64::from(n) / f64::from(cell));
                layer["filter"] = json!({"distortion": {"kind": "quantized", "steps": cells, "phase": [0.0, 0.0]}});
            }
            layer
        };
        let reach = or(p2, 32);
        let alone = |place: [i32; 2]| vec![at(place)];
        let layers = match self.turn.kind {
            1 => vec![old(), faded(new(), 255 * step / steps)],
            2 if p1 != 0 => vec![new(), added(faded(old(), 255 - 255 * step / steps))],
            2 => vec![old(), added(faded(new(), 255 * step / steps))],
            3 => alone([self.random(16, reach), self.random(8, reach)]),
            4 => alone([self.random(16, reach), 0]),
            5 => alone([0, self.random(16, reach)]),
            6 => {
                let far = reach * (steps - step + 1) / steps;
                alone([[0, -far], [far, 0], [0, far], [-far, 0]][step as usize % 4])
            }
            7 | 8 => {
                let far = reach - step * reach / steps;
                let far = if step % 2 == 0 { far } else { -far };
                alone(if self.turn.kind == 7 { [far, 0] } else { [0, far] })
            }
            9..=14 => {
                // The pixel of a level shows from the step it stands for.
                let scale = -f64::from(steps);
                vec![old(), masked(new(), scale, 255.0 * (f64::from(step) + 1.25))]
            }
            15 => {
                let left = w - w * step / steps;
                let row = |from: i32, scale: f64, offset: f64| {
                    let sheet = super::scene::over(self.size, 0, &alone([from, 0]));
                    masked(json!({"rect": [0, 0, w, h], "paint": sheet}), scale, offset)
                };
                vec![old(), row(-left, -1.0, 255.0), row(left, 1.0, 0.0)]
            }
            16 if step < steps / 2 => vec![coarse(old(), step + 1)],
            16 => vec![coarse(new(), steps - step)],
            17 if step % 2 == 0 => vec![new()],
            17 => vec![old()],
            _ => vec![new(), masked(old(), 1.0, f64::from(255 - step))],
        };
        let keep = self.old.keep.iter().chain(&self.new.keep).chain(&self.rule).cloned().collect();
        Scene { layers, keep }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flip(kind: i32) -> Option<Flip> {
        let turn = Turn { kind, time: 1000, ..Turn::default() };
        Flip::new(turn, Some("map".into()), Scene::default(), Scene::default(), [64, 48], 500)
    }
    #[test]
    fn every_kind_ends_on_time() {
        for kind in 1..=19 {
            let mut flip = flip(kind).unwrap();
            assert!(flip.advance(501) && flip.advance(1499), "{kind}");
            assert!(!flip.frame().layers.is_empty() && !flip.advance(1500));
        }
        assert!(flip(0).is_none() && flip(20).is_none());
    }
    #[test]
    fn strips_run_across() {
        let levels = flip(9).unwrap().levels().unwrap();
        assert!(levels[0] < levels[4 * 19] && levels[4 * 20] > levels[0]);
    }
}
