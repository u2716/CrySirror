// SPDX-License-Identifier: MPL-2.0
//! How one screen of the third version goes over into the next, and the light
//! that lies over a screen. What a change does to each pixel is the same as in
//! the versions before.
use super::scene::SIZE;
use crate::{
    files::Image,
    shape::{FRAME, ONE, Shape, glsl, trail},
    stage::{filtered, shown},
};
use crysirror_runtime::classic::sheet::{Art, Sheet};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

/// How many earlier pictures of a trail one program adds up.
const STEPS: usize = 16;

/// Pictures that are drawn larger and bent, over what they left before.
const SMEAR: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler;
uniform vec4 uA; uniform vec4 uFrom[16]; uniform vec4 uTo[16]; uniform vec4 uBend[16];
void main() {
    vec2 p = vTextureCoord * uA.xy;
    vec4 all = vec4(0.0);
    for (int i = 0; i < 16; i++) {
        vec4 s = uFrom[i]; vec4 t = uTo[i]; vec4 b = uBend[i];
        if (b.z > 0.0 && t.z > 0.0 && t.w > 0.0) {
            vec2 k = s.zw / t.zw;
            vec2 d = p - t.xy - t.zw * 0.5;
            vec2 e = b.xy * k.x;
            vec2 q = s.xy + s.zw * 0.5 + d * k;
            q.x += d.x * d.y * 0.00106812 * e.y + d.x * d.x * 0.000915527 * e.x;
            q.y += d.y * d.y * 0.000915527 * e.y + d.x * (p.y - b.w) * 0.00130272 * e.x;
            bool gone = q.x < 0.0 || q.y < 0.0 || q.x >= uA.x || q.y >= uA.y;
            vec4 c = gone ? vec4(0.0, 0.0, 0.0, 1.0) : texture2D(uSampler, q / uA.xy);
            all = mix(all, c, b.z);
        }
    }
    gl_FragColor = all;
}";

/// The pattern tells how long each pixel keeps the old picture.
const RULE: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform sampler2D uRule; uniform vec4 uA;
void main() {
    float old = clamp(texture2D(uRule, vTextureCoord).r + uA.x, 0.0, 1.0);
    gl_FragColor = texture2D(uSampler, vTextureCoord) * (1.0 - old);
}";

/// Whether a change looks here as in the original.
pub(crate) fn known(kind: &str) -> bool {
    matches!(
        kind,
        "Normal" | "Ratio" | "StepRatio" | "Override" | "XsRatio" | "SdtRatio" | "OrsdtRatio" | "Carten" | "Pattern"
            | "Mozaik" | "MergeBlack" | "MergeWhite" | "MergeColor" | "XsMergeBlack" | "Stretch" | "StretchAnti"
            | "OverStretchAnti" | "XsOverStretchAnti" | "QubeStretchAnti"
    ) || Shape { kind: kind.to_owned(), more: vec![0; 24], ..Shape::default() }.program(0, SIZE, 0).is_some()
}

/// Source and target of each step, and how it is bent and how much it shows.
type Step = [[f32; 4]; 3];

fn steps(shape: &Shape, time: i32, past: u64, part: f32) -> Vec<Step> {
    let (all, _) = trail(past / FRAME + 1, |ago| weight(shape, earlier(time, ago, part)));
    let step = |(ago, level): (u64, f32)| {
        let time = earlier(time, ago, part);
        let ratio = shape.ratio(time) as f32 / ONE as f32;
        let [from, to] = if shape.kind == "QubeStretchAnti" {
            let own = Shape { kind: "StretchAnti".into(), ..shape.clone() };
            own.stretch(time)
        } else {
            shape.stretch(time).or_else(|| shape.stretch_box(time, SIZE))
        }?;
        let bend = |from: usize, to: usize| {
            let own = shape.more(from) as f32 + (shape.more(to) - shape.more(from)) as f32 * ratio;
            (own * std::f32::consts::PI / 2048.0).sin()
        };
        let qube = shape.kind == "QubeStretchAnti";
        let [x, y] = if qube { [bend(15, 18), bend(16, 19)] } else { [0.0; 2] };
        let middle = if shape.more(21) != 0 { to[1] + to[3] / 2.0 } else { shape.more(14) as f32 };
        Some([from, to, [x, y, level, if qube { middle } else { 0.0 }]])
    };
    all.into_iter().filter_map(step).collect()
}
/// The time of a change so many milliseconds before.
fn earlier(time: i32, ago: u64, part: f32) -> i32 {
    (time as f32 - (ago * FRAME) as f32 * part).max(0.0) as i32
}
/// How much a single picture of a change covers of what is there.
fn weight(shape: &Shape, time: i32) -> f32 {
    if shape.kind == "QubeStretchAnti" {
        let (from, to) = (shape.more(9) as f32, shape.more(10) as f32);
        return (from + (to - from) * shape.ratio(time) as f32 / ONE as f32) / 256.0;
    }
    shape.level(time) as f32 / ONE as f32
}

fn whole(sheet: &Sheet, filter: Json) -> Art {
    filtered(sheet.snapshot([0; 2]), Some(filter))
}
fn floats(glsl: &str, values: impl IntoIterator<Item = f32>) -> Json {
    let values: Vec<u32> = values.into_iter().map(f32::to_bits).collect();
    json!({"program": {"glsl": glsl, "params": values}})
}

/// The change from what is there to a screen, so many milliseconds after it
/// began. All of them cover the screen here.
pub(crate) fn mixed(mut old: Sheet, new: &Sheet, shape: &Shape, rule: Option<&Image>, past: u64, length: u64) -> Sheet {
    let part = ONE as f32 / length.max(1) as f32;
    let time = ((past as f32 * part) as i32).min(ONE);
    let ratio = shape.ratio(time).clamp(0, ONE);
    let level = ratio as f32 / ONE as f32;
    let size = SIZE.map(|n| n as f32);
    match &*shape.kind {
        "Normal" => return new.clone(),
        "Ratio" | "StepRatio" | "Override" | "XsRatio" | "SdtRatio" | "OrsdtRatio" => old.draw(shown(new.snapshot([0; 2]), level)),
        "MergeBlack" | "MergeWhite" | "MergeColor" | "XsMergeBlack" => {
            let colour = if shape.kind == "MergeWhite" { [255; 3] } else { [0; 3] };
            old = new.clone();
            old.draw(Art::solid(old.whole(), colour, (255.0 * (1.0 - level)).round() as u8));
        }
        "Carten" => {
            let body = "float a = uB.y < 1.5 ? p.x : p.y; float all = uB.y < 1.5 ? uA.x : uA.y;
                if (mod(uB.y, 2.0) > 0.5) a = all - 1.0 - a;
                c *= clamp(((all + 128.0) * uB.x - a) / 128.0, 0.0, 1.0);";
            old.draw(whole(new, glsl(SIZE, [level, shape.more(2) as f32, 0., 0., 0., 0., 0.], "", body)));
        }
        "Mozaik" => {
            let block = ((256 - (ratio >> 5)) / 8 + 1) as f32;
            let body = "c = at(floor(p / uB.x) * uB.x);";
            old.draw(whole(new, glsl(SIZE, [block, 0., 0., 0., 0., 0., 0.], "", body)));
        }
        "Pattern" => match rule {
            Some(rule) => {
                let values = [2.0 * level - 1.0, 0.0, 0.0, 0.0].map(f32::to_bits);
                let filter = json!({"program": {"glsl": RULE, "params": values, "images": [rule.picture.asset]}});
                let mut art = whole(new, filter);
                art.held.push(rule.picture.clone());
                old.draw(art);
            }
            None => old.draw(shown(new.snapshot([0; 2]), 1.0 - level)),
        },
        "Stretch" | "StretchAnti" | "OverStretchAnti" | "XsOverStretchAnti" | "QubeStretchAnti" => {
            let mut all = steps(shape, time, past, part);
            all.resize(STEPS, Step::default());
            let own = [size[0], size[1], 0.0, 0.0].into_iter();
            let values = own.chain((0..3).flat_map(|i| all.iter().flat_map(move |step| step[i])));
            old.draw(whole(new, floats(SMEAR, values)));
        }
        _ => {
            let clock = past;
            let (all, left) = trail(past / FRAME + 1, |ago| weight(shape, earlier(time, ago, part)));
            if left <= 0.0 {
                old.arts.clear();
            }
            for (ago, level) in all {
                let own = shape.program(earlier(time, ago, part), SIZE, clock.saturating_sub(ago * FRAME));
                old.draw(shown(filtered(new.snapshot([0; 2]), own), level));
            }
        }
    }
    old
}

/// Light over a whole screen that flickers or comes and goes in waves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Light {
    pub since: u64,
    /// How long one flash is away, how much longer that may take, and how many
    /// there are, or none for no end.
    pub length: i32,
    pub wait: i32,
    pub count: i32,
    pub strength: i32,
    /// 0 flashes, 1 is a wave.
    pub mode: i32,
    pub period: i32,
    pub swing: i32,
    pub colours: [i32; 2],
}
impl Default for Light {
    fn default() -> Self {
        let colours = [0x80_8080; 2];
        Self { since: u64::MAX, length: 100, wait: 50, count: 0, strength: 8, mode: 0, period: 1000, swing: 0, colours }
    }
}
/// A number from nothing to one that looks like chance.
fn chance(n: u64) -> f32 {
    let n = (n ^ 0x9E37_79B9).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let n = (n ^ n >> 31).wrapping_mul(0x94D0_49BB_1331_11EB);
    (n >> 40) as f32 / (1u64 << 24) as f32
}
impl Light {
    /// What each colour is multiplied with now.
    pub fn factor(&self, now: u64) -> [f32; 3] {
        let past = now.saturating_sub(self.since);
        let parts = |colour: i32| {
            let [r, g, b] = super::scene::rgb(colour);
            [r, g, b].map(f32::from)
        };
        let (colour, more) = if self.mode == 1 {
            let wave = (past as f32 / self.period.max(1) as f32 * std::f32::consts::TAU).cos();
            let [a, b] = self.colours.map(parts);
            let own = std::array::from_fn(|i| b[i] + (a[i] - b[i]) * (1.0 - wave) / 2.0);
            (own, -wave * self.swing as f32)
        } else {
            // One flash in each of these stretches, not always at the same time.
            let slot = (self.length + self.length / 4 + self.wait / 2).max(1) as u64;
            let n = past / slot;
            let at = (chance(n ^ self.since) * (self.length / 2 + self.wait).max(0) as f32) as u64;
            let own = (past % slot).checked_sub(at.min(slot.saturating_sub(60))).filter(|own| *own < 60);
            let Some(own) = own.filter(|_| self.count <= 0 || n < self.count as u64) else { return [1.0; 3] };
            let strength = self.strength.clamp(1, 16) as f32 * 16.0;
            let add = strength * (1.0 + chance(n ^ self.since ^ 0x55)) / 2.0;
            ([138.0, 128.0, 126.0], if own < 30 { add } else { add / 2.0 })
        };
        colour.map(|own| own / 128.0 * (1.0 + more / 256.0))
    }
}
/// A screen under all of its lights.
pub(crate) fn lit(sheet: Sheet, lights: &[Light], now: u64) -> Sheet {
    let factor = lights.iter().fold([1.0; 3], |all: [f32; 3], own| {
        let own = own.factor(now);
        std::array::from_fn(|i| all[i] * own[i])
    });
    if factor.iter().all(|n| (n - 1.0).abs() < 1.0 / 512.0) {
        return sheet;
    }
    let mut out = Sheet::filled(SIZE, [0; 3]);
    let [r, g, b] = factor;
    out.draw(whole(&sheet, glsl(SIZE, [r, g, b, 0., 0., 0., 0.], "", "c.rgb = min(c.rgb * uB.xyz, vec3(c.a));")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stretch(kind: &str, more: Vec<i32>) -> Shape {
        Shape {
            kind: kind.into(),
            places: [[0, 0, 1280, 720], [0, 0, 1280, 720], [0; 4]],
            curve: vec![[0, 0], [256, 8192]],
            more,
            ..Shape::default()
        }
    }

    #[test]
    fn a_trail_is_as_long_as_it_shows() {
        let own = stretch("OverStretchAnti", vec![0, 0, 1280, 720, 0, 0, 640, 360, 0, 8192, 8192, 0]);
        let all = steps(&own, ONE / 2, 500, ONE as f32 / 1000.0);
        // Where each picture covers everything only the last one is seen.
        assert_eq!(all, [[[0.0, 0.0, 960.0, 540.0], [0.0, 0.0, 1280.0, 720.0], [0.0, 0.0, 1.0, 0.0]]]);
        let own = stretch("OverStretchAnti", vec![0, 0, 1280, 720, 0, 0, 640, 360, 0, 2048, 2048, 0]);
        assert!(steps(&own, ONE / 2, 500, ONE as f32 / 1000.0).len() > 4);
    }

    #[test]
    fn a_cube_turns_away() {
        let mut more = vec![0, 0, 1280, 720, 2400, 0, 400, 720, 0, 64, 4, 192, 252, 512, 360, 0, 0, 0, 400, 0, 0, 1];
        let all = steps(&stretch("QubeStretchAnti", more.clone()), ONE, 1000, ONE as f32 / 1000.0);
        let last = all.last().unwrap();
        assert_eq!(last[0], [2400.0, 0.0, 400.0, 720.0]);
        assert!((last[2][0] - 0.5758).abs() < 0.001 && last[2][3] == 360.0);
        more[10] = 64;
        assert_eq!(weight(&stretch("QubeStretchAnti", more), ONE), 0.25);
    }

    #[test]
    fn a_wave_of_light_goes_from_one_colour_to_the_other() {
        let own = Light { since: 0, mode: 1, period: 6000, colours: [0x80_8080, 0x40_8080], ..Light::default() };
        assert_eq!(own.factor(0), [0.5, 1.0, 1.0]);
        assert_eq!(own.factor(3000), [1.0; 3]);
        assert_eq!(own.factor(6000), [0.5, 1.0, 1.0]);
    }

    #[test]
    fn flashes_are_short_and_end() {
        let own = Light { since: 0, count: 3, ..Light::default() };
        let bright = (0..2000).filter(|now| own.factor(*now) != [1.0; 3]).count();
        assert!((90..=180).contains(&bright), "{bright}");
        assert!((600..2000).all(|now| own.factor(now) == [1.0; 3]));
    }

    #[test]
    fn unknown_changes_are_told() {
        assert!(["XsRasterNoize", "XsSrcRotate", "MulHorz", "Invert", "Pattern"].iter().all(|own| known(own)));
        assert!(!known("TelevisionWipe"));
    }
}
