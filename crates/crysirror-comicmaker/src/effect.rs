// SPDX-License-Identifier: MPL-2.0
//! The ways a picture takes the place of another, step by step as the program
//! does them, drawn by the engine from both.
use crate::sheet::{Picture, Rect, Sheet, overlap};
use serde_json::json;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Fade,
    FromLeft,
    FromTop,
    Panels,
    Mosaic,
    Wave,
    /// Grows from the middle. Both kinds with this name do.
    Zoom,
    Blind,
    Square,
}
impl Kind {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "fadein" => Self::Fade,
            "leftto" => Self::FromLeft,
            "topto" => Self::FromTop,
            "rndpanel" => Self::Panels,
            "mosaic" => Self::Mosaic,
            "wave" => Self::Wave,
            "zoomup" | "zoomdown" => Self::Zoom,
            "blind" => Self::Blind,
            "square" => Self::Square,
            _ => return None,
        })
    }
}

pub(crate) struct Effect {
    kind: Kind,
    area: Rect,
    old: Sheet,
    new: Sheet,
    from: u64,
    /// The third generation takes longer over its mosaic.
    third: bool,
    /// Says at which step a pixel changes.
    rule: Option<Arc<Picture>>,
}

/// Sides of the blocks of each step; the new picture begins in the second list.
const MOSAICS: [[&[i32]; 2]; 2] = [[&[2, 4, 8], &[16, 8, 4]], [&[2, 4, 8, 16, 32], &[32, 16, 8, 4]]];

impl Effect {
    pub fn new(kind: Kind, area: Rect, old: Sheet, new: Sheet, now: u64, third: bool) -> Self {
        let area = overlap(area, new.whole()).unwrap_or(new.whole());
        Self { kind, area, old, new, from: now, third, rule: None }
    }
    /// Steps, and the milliseconds of each.
    fn steps(&self) -> (i32, u64) {
        let [_, _, w, h] = self.area;
        // Lines of two pixels start one after another and go on every tenth.
        let lines = |n: i32| (n / 2 + 9) / 10 + 9;
        match self.kind {
            Kind::Fade => (8, 150),
            Kind::FromLeft => (lines(w), 40),
            Kind::FromTop => (lines(h), 40),
            Kind::Panels => (12, 30),
            Kind::Mosaic if self.third => (9, 200),
            Kind::Mosaic => (6, 100),
            Kind::Wave => (20, 100),
            Kind::Zoom => (7, 100),
            Kind::Blind | Kind::Square => (10, 40),
        }
    }
    fn step(&self, now: u64) -> i32 {
        (now.saturating_sub(self.from) / self.steps().1) as i32
    }
    pub fn done(&self, now: u64) -> bool {
        self.step(now) >= self.steps().0
    }
    /// The picture that this kind needs to be drawn, one byte a pixel in the
    /// size of the whole bitmap.
    pub fn wanted(&self, random: &mut dyn FnMut(i32) -> i32) -> Option<([i32; 2], Vec<u8>)> {
        if self.rule.is_some() {
            return None;
        }
        let [x, y, w, h] = self.area;
        let line = |n: i32| 9 - n / 2 % 10 + n / 20;
        let blind = |n: i32| n / 2 % 10;
        let level: Box<dyn Fn(i32, i32) -> i32> = match self.kind {
            Kind::FromLeft => Box::new(move |x, _| line(x)),
            Kind::FromTop => Box::new(move |_, y| line(y)),
            Kind::Blind => Box::new(move |_, y| blind(y)),
            Kind::Square => Box::new(move |x, y| blind(x).min(blind(y))),
            Kind::Panels => {
                let mut order: Vec<i32> = (0..144).collect();
                for i in 0..144 {
                    order.swap(i, random(143).clamp(0, 143) as usize);
                }
                let mut steps = vec![254u8; (w * h).max(0) as usize];
                for (turn, panel) in order.into_iter().enumerate().rev() {
                    let [pw, ph] = [w / 12, h / 12];
                    let left = panel / 12 * pw;
                    let top = panel % 12 * ph;
                    // The last ones of a row are larger, wherever they come to lie.
                    let right = left + pw + if turn / 12 == 11 { w % 12 } else { 0 };
                    let bottom = top + ph + if turn % 12 == 11 { h % 12 } else { 0 };
                    for y in top..bottom.min(h) {
                        let row = (y * w) as usize;
                        steps[row + left as usize..row + right.min(w) as usize].fill((turn / 12) as u8);
                    }
                }
                Box::new(move |x, y| i32::from(steps[(y * w + x) as usize]))
            }
            _ => return None,
        };
        let [sw, sh] = self.new.size;
        let mut out = Vec::with_capacity((sw * sh * 4) as usize);
        for py in 0..sh {
            for px in 0..sw {
                let inside = (x..x + w).contains(&px) && (y..y + h).contains(&py);
                let step = if inside { level(px - x, py - y).clamp(0, 254) as u8 } else { 255 };
                out.extend([step, step, step, 255]);
            }
        }
        Some((self.new.size, out))
    }
    pub fn set_rule(&mut self, rule: Arc<Picture>) {
        self.rule = Some(rule);
    }

    pub fn frame(&self, now: u64) -> Sheet {
        let step = self.step(now).min(self.steps().0 - 1);
        let mut out = self.old.clone();
        let [x, y, w, h] = self.area;
        match self.kind {
            Kind::Fade => {
                let over = self.new.region(self.area, [x, y]);
                out.draw(over.with("opacity", json!((32 * (step + 1) - 1).min(255))));
            }
            Kind::Mosaic => {
                let [old, new] = MOSAICS[usize::from(self.third)];
                let step = step as usize;
                let (from, block) = match old.get(step) {
                    Some(block) => (&self.old, *block),
                    None => (&self.new, new[(step - old.len()).min(new.len() - 1)]),
                };
                let steps = self.new.size.map(|n| (f64::from(n) / f64::from(block)).max(1.0));
                let over = from.region(self.area, [x, y]);
                let blocks = json!({"distortion": {"kind": "quantized", "steps": steps, "phase": [0.0, 0.0]}});
                out.draw(over.with("filter", blocks));
            }
            Kind::Wave => {
                // Rows of two pixels swing by a sine of twenty rows that moves
                // up by two each time. What leaves on one side comes back on
                // the other.
                let i = 19 - step;
                let reach = 2 * i;
                let wide = Sheet {
                    size: [w + 2 * reach, h],
                    arts: [-w, 0, w]
                        .into_iter()
                        .filter_map(|by| self.new.region(self.area, [reach + by, 0]).cut([0, 0, w + 2 * reach, h]))
                        .collect(),
                };
                let over = wide.region([reach, 0, w, h], [x, y]);
                let swing = json!({"distortion": {
                    "kind": "wave",
                    "amplitude": -f64::from(reach) / f64::from(w + 2 * reach),
                    "cycles": f64::from(h) / 40.0,
                    "phase": f64::from(reach % 20) / 20.0,
                }});
                out.draw(over.with("filter", swing));
            }
            Kind::Zoom => {
                let part = 8 - step;
                let size = [w / part, h / part];
                let at = [x + (w - size[0]) / 2, y + (h - size[1]) / 2];
                let mut over = self.new.region(self.area, at);
                over.rect = [at[0], at[1], size[0], size[1]];
                out.draw(over);
            }
            Kind::FromLeft | Kind::FromTop | Kind::Panels | Kind::Blind | Kind::Square => {
                if let Some(rule) = &self.rule {
                    let mut over = self.new.snapshot([0; 2]);
                    over.held.push(rule.clone());
                    let mask = json!({"mask": {
                        "asset": rule.asset, "channel": "red", "scale": -255.0, "offset": 255.0 * f64::from(step + 1),
                    }});
                    out.draw(over.with("filter", mask));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wipe_starts_at_its_tenth_line() {
        let sheet = Sheet::filled([40, 4], [0; 3]);
        let effect = Effect::new(Kind::FromLeft, [0, 0, 40, 4], sheet.clone(), sheet, 100, false);
        let (size, rule) = effect.wanted(&mut |_| 0).unwrap();
        assert_eq!((size, effect.steps()), ([40, 4], (11, 40)));
        let level = |x: usize| rule[x * 4];
        assert_eq!([level(0), level(18), level(20), level(38)], [9, 0, 10, 1]);
        assert!(!effect.done(539));
        assert!(effect.done(540));
    }

    #[test]
    fn every_kind_changes_its_area_only() {
        let old = Sheet::filled([60, 60], [0; 3]);
        let new = Sheet::filled([60, 60], [255; 3]);
        for name in ["FadeIn", "Mosaic", "Wave", "ZoomUp", "RndPanel", "Square"] {
            let kind = Kind::named(name).unwrap();
            let effect = Effect::new(kind, [10, 20, 24, 24], old.clone(), new.clone(), 0, true);
            if let Some((_, rule)) = effect.wanted(&mut |n| n / 2) {
                assert_eq!(rule[0], 255);
                assert!((0..24 * 24).all(|i| rule[((20 + i / 24) * 60 + 10 + i % 24) * 4] < 12), "{name}");
            } else {
                let over = effect.frame(0).arts[1].rect;
                assert_eq!(overlap(over, [10, 20, 24, 24]), Some(over), "{name}");
            }
        }
    }
}
