// SPDX-License-Identifier: MPL-2.0
//! What the changes of the picture look like at a moment, as the original
//! computes it for each pixel.
use crate::model::Fade;
use crysirror_runtime::classic::sheet::Rect;
use serde_json::{Value as Json, json};

/// All of a ratio, and of a time.
pub(crate) const ONE: i32 = 0x2000;
/// How long the original shows one frame of a change, as far as that matters:
/// some draw over what their last frame left.
pub(crate) const FRAME: u64 = 33;

/// A change without its boxes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shape {
    pub kind: String,
    /// 1 maps the places through the screen, 0x10 draws the source anew first.
    pub flags: u16,
    pub places: [Rect; 3],
    pub curve: Vec<[i32; 2]>,
    pub more: Vec<i32>,
}

impl Shape {
    pub fn new(fade: &Fade) -> Self {
        Self {
            kind: fade.name.trim_start_matches("CFade").to_owned(),
            flags: fade.flags,
            places: fade.places.map(|own| own.map(i32::from)),
            curve: fade.curve.iter().map(|own| own.map(i32::from)).collect(),
            more: fade.more.clone(),
        }
    }
    pub fn more(&self, i: usize) -> i32 {
        self.more.get(i).copied().unwrap_or(0)
    }
    /// The ratio at a part of the time.
    pub fn ratio(&self, time: i32) -> i32 {
        let Some(last) = self.curve.last() else { return time };
        let at = time.clamp(0, ONE);
        let next = self.curve.iter().position(|[x, _]| x * 32 > at);
        match next {
            None => last[1],
            Some(0) => self.curve[0][1],
            Some(i) => {
                let ([x, y], [to, end]) = (self.curve[i - 1], self.curve[i]);
                y + (end - y) * (at - x * 32) / ((to - x) * 32).max(1)
            }
        }
    }
    /// It changes how its box is drawn instead of drawing.
    pub fn hooks(&self) -> bool {
        self.kind.starts_with("Xs")
    }
    fn between(&self, from: usize, to: usize, ratio: i32) -> f32 {
        let (from, to) = (self.more(from) as f32, self.more(to) as f32);
        from + (to - from) * ratio as f32 / ONE as f32
    }
    /// How much of a picture that stays on its last one shows.
    pub fn level(&self, time: i32) -> i32 {
        match &*self.kind {
            "XsOverStretchAnti" => {
                let ratio = self.ratio(time);
                self.more(13) + (ratio * (self.more(14) - self.more(13)) + 4096) / ONE
            }
            "OverStretchAnti" => {
                self.more(9) + (self.ratio(time) * (self.more(10) - self.more(9)) + 4096) / ONE
            }
            "VertScrollStretch" => self.more(4) + (time * (self.more(5) - self.more(4)) + 4096) / ONE,
            _ if self.waves() && self.more(8) & 0x80 != 0 => {
                self.more(2) + (time * (self.more(3) - self.more(2)) + 4096) / ONE
            }
            _ => ONE,
        }
        .clamp(0, ONE)
    }
    fn waves(&self) -> bool {
        self.kind == "XsRasterNoize" || self.kind.contains("Raster") && self.kind.starts_with("Xs")
    }
    /// Where a part of the source goes when it is stretched: the source and
    /// the target, in parts of pixels.
    pub fn stretch(&self, time: i32) -> Option<[[f32; 4]; 2]> {
        let ratio = self.ratio(time) as f32 / ONE as f32;
        let mix = |from: [i32; 4], to: [i32; 4]| {
            std::array::from_fn(|i| from[i] as f32 * (1.0 - ratio) + to[i] as f32 * ratio)
        };
        let four = |at: usize| std::array::from_fn(|i| self.more(at + i));
        let sized = |mut own: [i32; 4], other: [i32; 4]| {
            if own[2] == 0 {
                own[2] = other[2];
            }
            if own[3] == 0 {
                own[3] = other[3];
            }
            own
        };
        let source = self.places[0];
        match &*self.kind {
            "Stretch" | "StretchAnti" | "OverStretchAnti" | "SdtSpriteStretch" | "SdtSpriteStretchAnti" => {
                let place = sized(self.places[1], source);
                let to = if self.kind.starts_with("Sdt") { place } else { sized(four(0), source) };
                let part = if self.kind.starts_with("Sdt") { source } else { sized(four(4), source) };
                Some([mix(source, part), mix(place, to)])
            }
            _ => None,
        }
    }
    /// The same for the box of a certain size that draws itself stretched.
    pub fn stretch_box(&self, time: i32, size: [i32; 2]) -> Option<[[f32; 4]; 2]> {
        if self.kind != "XsOverStretchAnti" {
            return None;
        }
        let ratio = self.ratio(time) as f32 / ONE as f32;
        let whole = [0, 0, size[0], size[1]];
        let four = |at: usize| -> [i32; 4] {
            std::array::from_fn(|i| {
                let own = self.more(at + i);
                if i > 1 && own == 0 { whole[i] } else { own }
            })
        };
        let mix = |to: [i32; 4]| std::array::from_fn(|i| whole[i] as f32 * (1.0 - ratio) + to[i] as f32 * ratio);
        Some([mix(four(8)), mix(four(4))])
    }

    /// The program that draws a picture of a size at a time. The clock goes
    /// on by itself.
    pub fn program(&self, time: i32, size: [i32; 2], clock: u64) -> Option<Json> {
        let ratio = self.ratio(time);
        let part = ratio as f32 / ONE as f32;
        let wave = |freq: usize| {
            let power = ratio as f32 * self.more(freq + 1) as f32 / 32.0;
            let phase = ((clock as i64 * i64::from(self.more(freq + 2))) >> 4).rem_euclid(4096) as f32;
            [self.more(freq) as f32, power, phase]
        };
        // How far a line moves.
        const LINE: &str = "float by(float c) { return floor(uB.y * wave(uB.z + c * uB.x) / 1048576.0 + 0.5); }";
        let (values, helper, body): ([f32; 7], &str, &str) = match &*self.kind {
            "Invert" => ([part, 0., 0., 0., 0., 0., 0.], "", "c.rgb += (vec3(c.a) - 2.0 * c.rgb) * uB.x;"),
            "MulHorz" => {
                let far = (ratio >> 6) as f32;
                ([far, 0., 0., 0., 0., 0., 0.], "", "c = (c + at(vec2(min(p.x + uB.x, uA.x - 1.0), p.y))) / 2.0;")
            }
            "Mozaik" => {
                let block = ((256 - (ratio >> 5)) / 8 + 1) as f32;
                let body = "c = at(floor(p / uB.x) * uB.x); c.rgb *= uB.y;";
                ([block, part, 0., 0., 0., 0., 0.], "", body)
            }
            "HorzLine" => {
                let rows = (ratio >> 8) as f32;
                ([rows, 0., 0., 0., 0., 0., 0.], "", "if (mod(p.y, 32.0) > uB.x) c = vec4(0.0);")
            }
            "RSideCarten" => {
                let edge = ((size[0] + 128) * (ratio >> 5) / 256 - 128) as f32;
                let body = "c *= clamp((uB.x + 128.0 - p.x) / 128.0, 0.0, 1.0);";
                ([edge, 0., 0., 0., 0., 0., 0.], "", body)
            }
            "MergeWhite" => ([part, 0., 0., 0., 0., 0., 0.], "", "c.rgb = mix(vec3(c.a), c.rgb, uB.x);"),
            "SdtMulQube" => {
                // Each frame spreads what the last one left.
                let frames = (time as f32 * self.more(0).max(1) as f32 / ONE as f32).clamp(0.0, 64.0);
                let wide = [(frames * 1.69).sqrt(), (frames * 0.25).sqrt()];
                let body = "if (uB.x > 0.05) { vec4 all = vec4(0.0); float sum = 0.0;
                    for (int j = -3; j <= 3; j++) for (int i = -6; i <= 6; i++) {
                        vec2 o = vec2(float(i) / 3.0, float(j) / 1.5);
                        float k = exp(-dot(o, o) / 2.0); sum += k;
                        all += at(clamp(p + o * uB.xy, vec2(0.0), uA.xy - 1.0)) * k; }
                    c = all / sum; }";
                ([wide[0], wide[1], 0., 0., 0., 0., 0.], "", body)
            }
            "XsHRasterHOffset" | "XsRaster" => {
                let [freq, power, phase] = wave(4);
                ([freq, power, phase, 0., 0., 0., 0.], LINE, "c = turn(vec2(p.x + by(p.y), p.y));")
            }
            "XsHRasterVOffset" => {
                let [freq, power, phase] = wave(4);
                ([freq, power, phase, 0., 0., 0., 0.], LINE, "c = turn(vec2(p.x, p.y + by(p.y)));")
            }
            "XsSqrRaster_HRasterH_VRasterV" => {
                let [freq, power, phase] = wave(4);
                let body = "float y = mod(p.y + by(p.x), uA.y); c = turn(vec2(p.x + by(y), y));";
                ([freq, power, phase, 0., 0., 0., 0.], LINE, body)
            }
            "XsSqrRaster_HRasterV_VRasterH" => {
                let [freq, power, phase] = wave(4);
                ([freq, power, phase, 0., 0., 0., 0.], LINE, "c = turn(vec2(p.x + by(p.x), p.y + by(p.y)));")
            }
            "XsCircleRaster" | "SdtCircleRaster" => {
                let (at, from) = if self.kind == "XsCircleRaster" { (4, 11) } else { (0, 7) };
                let [freq, power, phase] = wave(at);
                let centre = [self.more(from) as f32, self.more(from + 1) as f32];
                let body = "vec2 d = p - uC.xy; float s = uB.y * wave(uB.x * length(d) - uB.z) / 268435456.0;
                    c = turn(p + floor(d * s + 0.5));";
                ([freq, power, phase, 0., centre[0], centre[1], 0.], "", body)
            }
            "XsRasterNoize" => {
                let kind = self.more(13);
                let [freq, power, mut phase] = wave(4);
                if kind == 6 {
                    phase = ratio as f32 * self.more(6) as f32 / 2.0;
                }
                let centre = [self.more(11) as f32, self.more(12) as f32];
                // What each pixel is moved by, from its place and distance.
                let body = match kind {
                    1 => "v = d * uB.y * round2(uB.z + 16.0 * uB.x * r * d.y).y / 65536.0;",
                    2 => "v = round2(uB.z + uB.x) * uB.y * r / 16384.0;",
                    3 => "v = round2(uB.z + uB.x * uB.x * r) * uB.y / 256.0;",
                    4 => "v = d * round2(uB.z + uB.y * r / 256.0 + uB.x);",
                    5 => "v = d * round2(uB.z + uB.x * r) * uB.y / 65536.0;",
                    6 => {
                        "vec2 t = round2((uB.z + uB.y * r / 256.0) / 16.0);
                        v = vec2(d.x * t.x - d.y * t.y, d.y * t.x + d.x * t.y) - d;"
                    }
                    7 => "v = d * uB.y * round2(uB.z + uB.x * r).y / 16384.0;",
                    8 => "v = d * round2(uB.x + uB.y * uB.z).yx * uB.y / 4096.0;",
                    9 => "v = round2(uB.z + uB.x) * uB.y * r / 4096.0;",
                    _ => "v = d * uB.y * round2(uB.z + 16.0 * uB.x * d.y * (d.x + d.y)).y / 65536.0;",
                };
                return Some(glsl(size, [freq, power, phase, 0., centre[0], centre[1], 0.], "", &format!(
                    "vec2 d = p - uC.xy; float r = length(d); vec2 v; {body} c = turn(p + floor(v));"
                )));
            }
            "XsSrcRotate" => {
                let turn = self.between(8, 9, ratio) * std::f32::consts::TAU / 4096.0;
                let zoom = self.between(10, 11, ratio) / 4096.0;
                let centre = [self.between(4, 6, ratio), self.between(5, 7, ratio)];
                let edge = if self.more(12) == 2 { 1.0 } else { 0.0 };
                let body = "vec2 d = p - uC.xy;
                    vec2 q = floor(uC.xy + vec2(d.x * uB.x - d.y * uB.y, d.y * uB.x + d.x * uB.y));
                    bool gone = q.x < 0.0 || q.y < 0.0 || q.x >= uA.x || q.y >= uA.y;
                    c = uB.z > 0.5 && gone ? vec4(0.0, 0.0, 0.0, 1.0) : turn(q);";
                let values = [turn.cos() * zoom, turn.sin() * zoom, edge, 0., centre[0], centre[1], 0.];
                (values, "", body)
            }
            "VertScrollStretch" => {
                // The picture lies on a ground that goes away from the eye.
                let (far, back) = (part, 1.0 - part);
                let slope = [back * self.more(2) as f32 / 65536.0, back * self.more(3) as f32 / 65536.0];
                let body = "float n = p.y; float end = uB.x + 1.0 / max(uB.w, 1e-6);
                    float m = min(n, end);
                    float y = uB.x * uB.y + m + uB.w * (uB.x * m - m * (m - 1.0) / 2.0);
                    float x = uC.x * uC.y * n + p.x * max(0.0, 1.0 - uC.x * n);
                    bool gone = x < 0.0 || y < 0.0 || x >= uA.x || y >= uA.y;
                    c = gone ? vec4(0.0) : at(vec2(x, y));";
                let values = [self.more(0) as f32, far, 0., slope[1], slope[0], self.more(1) as f32, 0.];
                (values, "", body)
            }
            _ => return None,
        };
        Some(glsl(size, values, helper, body))
    }
}

/// Programs see the pixel `p` of a picture of size `uA`, in values from
/// `uB.x` on, and change `c`.
pub(crate) fn glsl(size: [i32; 2], values: [f32; 7], helper: &str, body: &str) -> Json {
    let text = format!(
        "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform vec4 uA; uniform vec4 uB; uniform vec4 uC;
        float wave(float a) {{ return sin(mod(a, 4096.0) * 6.283185307 / 4096.0) * 4096.0; }}
        vec2 round2(float a) {{ float t = mod(a, 4096.0) * 6.283185307 / 4096.0; return vec2(cos(t), sin(t)); }}
        vec4 at(vec2 p) {{ return texture2D(uSampler, (floor(p) + 0.5) / uA.xy); }}
        vec4 turn(vec2 p) {{ return at(mod(p, uA.xy)); }}
        {helper}
        void main() {{ vec2 p = floor(vTextureCoord * uA.xy); vec4 c = at(p); {body} gl_FragColor = c; }}"
    );
    let [a, b, c, d, e, f, g] = values;
    let all = [size[0] as f32, size[1] as f32, 0., 0., a, b, c, d, e, f, g, 0.];
    json!({"program": {"glsl": text, "params": all.map(f32::to_bits), "nearest": true}})
}

/// Pictures that a change with a trail has left over each other: how long ago
/// and how much of each shows, the oldest first. The last value tells how much
/// of what was there before is left.
pub(crate) fn trail(frames: u64, level: impl Fn(u64) -> f32) -> (Vec<(u64, f32)>, f32) {
    let mut out = vec![];
    let mut left = 1.0;
    let (mut ago, mut size) = (0, 1);
    while ago < frames && out.len() < 16 && left > 1.0 / 255.0 {
        let mut through = 1.0;
        for own in ago..(ago + size).min(frames) {
            through *= 1.0 - level(own).clamp(0.0, 1.0);
        }
        out.push((ago, 1.0 - through));
        left *= through;
        ago += size;
        if out.len() >= 6 && out.len() % 2 == 0 {
            size *= 2;
        }
    }
    out.reverse();
    if left <= 1.0 / 255.0 {
        left = 0.0;
        if let Some(first) = out.first_mut() {
            first.1 = 1.0;
        }
    }
    (out, left)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_is_followed_between_its_points() {
        let shape = Shape { curve: vec![[0, 0], [128, 8192], [256, 4096]], ..Shape::default() };
        assert_eq!([0, 2048, 4096, 6144, 8192, 9999].map(|t| shape.ratio(t)), [0, 4096, 8192, 6144, 4096, 4096]);
    }

    #[test]
    fn what_a_trail_leaves_adds_up() {
        let (all, left) = trail(3, |_| 0.5);
        assert_eq!((all.len(), left), (3, 0.125));
        let (all, left) = trail(1000, |_| 0.5);
        assert!(all.len() < 16 && left == 0.0 && all[0].1 == 1.0);
        let (all, left) = trail(4000, |_| 0.001);
        assert!(all.len() <= 16 && left < 1.0);
    }

    #[test]
    fn stretching_goes_from_one_place_to_the_other() {
        let shape = Shape {
            kind: "StretchAnti".into(),
            places: [[0, 0, 800, 600], [0; 4], [0; 4]],
            curve: vec![[0, 0], [256, 8192]],
            more: vec![0, 0, 800, 600, 80, 40, 640, 480],
            ..Shape::default()
        };
        assert_eq!(shape.stretch(0).unwrap(), [[0., 0., 800., 600.]; 2]);
        assert_eq!(shape.stretch(8192).unwrap(), [[80., 40., 640., 480.], [0., 0., 800., 600.]]);
    }
}
