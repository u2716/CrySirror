// SPDX-License-Identifier: MPL-2.0
//! The opening of 君が望む永遠, which its library draws by itself: cuts that
//! follow each other at fixed times of the music.
use crate::{
    files::{Answer, Files, Image},
    shape::{FRAME, ONE, Shape, glsl, trail},
    stage::{filtered, shown, stretched},
};
use crysirror_runtime::classic::sheet::{Art, Rect, Sheet};
use serde_json::json;

/// The pictures begin this long after the music.
const LATE: i64 = 150;
const WHOLE: Rect = [0, 0, 800, 600];
/// Fast in the beginning and slow in the end.
const SLOWING: [i32; 17] =
    [0, 842, 1692, 2492, 3242, 3942, 4592, 5192, 5742, 6242, 6692, 7092, 7442, 7742, 7992, 8192, 8192];
/// Where the pictures of single frames are.
const CUTS: &str = "LData/ACD007専用管理";
const DEMO: &str = "Data/25特殊背景/デモ";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    /// A road, with flashes of other pictures in it.
    Road,
    Still(&'static str),
    Eyes,
    Rush,
    Turn,
    Look,
    Hands,
    Title,
    Face(usize),
    /// Frames of one of two takes: the first and the last, and the time.
    Run(bool, usize, usize, i32),
    Strips,
    Faces,
    Photo,
}
type Plan = &'static [(i32, Cut)];
const HOLD: &str = "サビ前止め絵";
const MAIN: Plan = &[
    (0, Cut::Road),
    (12250, Cut::Eyes),
    (12550, Cut::Rush),
    (13000, Cut::Turn),
    (13400, Cut::Look),
    (13900, Cut::Hands),
    (14350, Cut::Title),
    (31800, Cut::Face(0)),
    (45600, Cut::Face(1)),
    (59600, Cut::Face(2)),
    (66700, Cut::Face(3)),
    (72350, Cut::Run(false, 0, 7, 350)),
    (72700, Cut::Run(true, 0, 7, 350)),
    (73050, Cut::Run(false, 7, 16, 420)),
    (73470, Cut::Run(true, 7, 16, 420)),
    (73890, Cut::Still(HOLD)),
    (74620, Cut::Strips),
    (88040, Cut::Faces),
    (102_000, Cut::Photo),
    (122_000, Cut::Photo),
];
/// Another cut of it to another music.
const TRIAL: Plan = &[
    (0, Cut::Still("copy001")),
    (27939, Cut::Eyes),
    (28238, Cut::Rush),
    (28685, Cut::Turn),
    (29083, Cut::Look),
    (29581, Cut::Hands),
    (30029, Cut::Title),
    (47391, Cut::Face(0)),
    (61122, Cut::Face(1)),
    (75052, Cut::Face(2)),
    (82117, Cut::Face(3)),
    (87739, Cut::Run(false, 0, 7, 350)),
    (88089, Cut::Run(true, 0, 7, 350)),
    (88435, Cut::Run(false, 7, 16, 420)),
    (88855, Cut::Run(true, 7, 16, 420)),
    (89275, Cut::Still(HOLD)),
    (89997, Cut::Strips),
    (103_350, Cut::Faces),
    (117_240, Cut::Photo),
    (137_240, Cut::Photo),
];

/// A cut that shows one of four.
struct Face {
    /// The wide picture that slides, the near one, the one beside it and the
    /// words.
    pictures: [&'static str; 4],
    words: [i32; 2],
    /// Where in the near picture it begins, and what it shows in the end.
    from: [i32; 2],
    to: [i32; 2],
    near: i32,
    all: i32,
    /// How long things come and go.
    comes: i32,
    goes: [i32; 2],
    ripple: i32,
    /// The middle of the picture that stands beside it.
    side: i32,
    /// Where the wide picture begins and ends.
    slide: [[i32; 2]; 2],
}
const FACES: [Face; 4] = [
    Face {
        pictures: ["デモ遙", "デモC1", "デモC1S", "ops/ops001"],
        words: [100, 340],
        from: [19, -293],
        to: [-1200, -600],
        near: 3000,
        all: 13500,
        comes: 4096,
        goes: [2560, 1280],
        ripple: 2000,
        side: 600,
        slide: [[400, 0], [0, 0]],
    },
    Face {
        pictures: ["デモ水月", "デモC2", "デモC2S", "ops/ops002"],
        words: [500, 350],
        from: [-43, -326],
        to: [-460, -600],
        near: 3000,
        all: 13650,
        comes: 4096,
        goes: [2560, 1280],
        ripple: 2000,
        side: 230,
        slide: [[0, 0], [400, 0]],
    },
    Face {
        pictures: ["デモ茜1", "デモC3", "デモC3S", "ops/ops003"],
        words: [100, 350],
        from: [28, -201],
        to: [-1200, -600],
        near: 2000,
        all: 6850,
        comes: 1500,
        goes: [1500, 960],
        ripple: 2000,
        side: 600,
        slide: [[0, 0], [0, 460]],
    },
    Face {
        pictures: ["デモ愛美1", "デモC4", "デモC4S", "ops/ops004"],
        words: [500, 360],
        from: [-29, -303],
        to: [-440, -600],
        near: 1600,
        all: 5500,
        comes: 1280,
        goes: [1280, 640],
        ripple: 1500,
        side: 220,
        slide: [[0, 410], [0, 0]],
    },
];

/// The pictures of the last cut but one, when they come and how long they
/// move.
const PEOPLE: [(&str, i32, i32); 19] = [
    ("BG_SS001", 0, 444),
    ("BG_SS002", 444, 444),
    ("BG_SS003", 889, 444),
    ("BG_SS004", 1333, 444),
    ("BG_SS005", 1778, 444),
    ("BG_SS006", 2222, 444),
    ("BG_SS007", 2667, 444),
    ("K09_a", 4445, 889),
    ("A04_b", 5334, 889),
    ("M01", 6223, 889),
    ("デモ蛍", 7112, 889),
    ("Y02_a", 8001, 889),
    ("デモ蛍文緒", 8890, 0),
    ("Data/30イベント絵/00プロローグ/OP15_遙キス用アップ", 9112, 0),
    ("Data/30イベント絵/00プロローグ/OP22_水月リング", 9334, 1053),
    ("デモ遙水月", 10610, 1550),
    ("DMT_001", 12310, 0),
    ("DMT_002", 12710, 0),
    ("DMT_003", 12910, 0),
];

/// A move of a view over a picture. What is drawn stays a little.
struct Zoom {
    from: Rect,
    to: Rect,
    place: Rect,
    levels: [i32; 2],
    curve: &'static [i32],
}
impl Zoom {
    fn shape(&self) -> Shape {
        let more = self.place.iter().chain(&self.to).copied().chain([0, self.levels[0], self.levels[1]]);
        let last = self.curve.len().saturating_sub(1).max(1) as i32;
        Shape {
            kind: "OverStretchAnti".into(),
            flags: 0,
            places: [self.from, self.place, [0; 4]],
            curve: self.curve.iter().enumerate().map(|(i, y)| [i as i32 * 256 / last, *y]).collect(),
            more: more.collect(),
        }
    }
}

/// All of a picture that may hold only a part of its size.
fn full(image: &Image) -> Art {
    if image.at == [0; 2] && image.picture.size == image.size {
        return Art::picture(&image.picture, [0; 2]);
    }
    Sheet { size: image.size, arts: vec![Art::picture(&image.picture, image.at)] }.snapshot([0; 2])
}
fn put(arts: &mut Vec<Art>, image: &Image, [x, y]: [i32; 2]) {
    arts.push(Art::picture(&image.picture, [x + image.at[0], y + image.at[1]]));
}
fn ground(colour: u8) -> Vec<Art> {
    vec![Art::solid(WHOLE, [colour; 3], 255)]
}
/// A picture that turns white where there is something in it.
fn paled(art: Art, part: f32) -> Art {
    if part >= 1.0 {
        return art;
    }
    let size = [art.rect[2], art.rect[3]];
    let body = "if (c.a > 0.0) c = vec4(vec3(1.0 - uB.x * c.a) + c.rgb * uB.x, 1.0);";
    filtered(art, Some(glsl(size, [part.max(0.0), 0., 0., 0., 0., 0., 0.], "", body)))
}
/// Moves a view over a picture, `past` of `length`; `since` is how long it
/// has been drawing.
fn zoom(arts: &mut Vec<Art>, image: &Image, own: &Zoom, past: i32, since: i32, length: i32) {
    let shape = own.shape();
    let time = |ago: u64| (i64::from(past - ago as i32) * i64::from(ONE) / i64::from(length)).clamp(0, ONE.into()) as i32;
    let frames = since.max(0) as u64 / FRAME + 1;
    let (trail, _) = trail(frames, |ago| shape.level(time(ago * FRAME)) as f32 / ONE as f32);
    for (ago, part) in trail {
        if let Some([a, b]) = shape.stretch(time(ago * FRAME)) {
            arts.extend(stretched(full(image), image.size, a, b, [0; 2], own.place).map(|art| shown(art, part)));
        }
    }
}
/// How much is left of something that a growing part is taken from in each
/// frame.
fn wears(past: i32, part: impl Fn(i32) -> f32) -> f32 {
    (0..=past / FRAME as i32).map(|n| 1.0 - part(n * FRAME as i32).clamp(0.0, 1.0)).product()
}

/// The opening while it runs.
#[derive(Clone, Debug)]
pub(crate) struct Movie {
    pub since: u64,
    pub trial: bool,
    /// What was there before.
    pub old: Vec<Art>,
    /// What is under it in the end.
    pub boxes: [usize; 2],
}

impl Movie {
    fn plan(&self) -> Plan {
        if self.trial { TRIAL } else { MAIN }
    }
    pub fn music(&self) -> &'static str {
        if self.trial { "Data/40BGM/002_OpRumblingDm" } else { "Data/40BGM/002_OpRumbling" }
    }
    /// What it shows now. `None` when it is over.
    pub fn frame(&self, files: &mut Files, now: u64) -> Answer<Option<Vec<Art>>> {
        let time = now.saturating_sub(self.since) as i64 - LATE;
        if time < 0 {
            return Ok(Some(self.old.clone()));
        }
        // Asks for one of the next pictures already.
        let ahead = 60 * (1 + now as i64 / 16 % 12);
        let _ = self.at(files, (time + ahead) as i32);
        self.at(files, time as i32)
    }
    fn at(&self, files: &mut Files, time: i32) -> Answer<Option<Vec<Art>>> {
        let plan = self.plan();
        let next = plan.iter().position(|(at, _)| time < *at);
        let Some(next) = next else { return Ok(None) };
        let (from, cut) = plan[next - 1];
        let mut roll = Roll { files, old: &self.old };
        Ok(Some(roll.cut(cut, time - from)?))
    }
}

struct Roll<'a> {
    files: &'a mut Files,
    old: &'a [Art],
}
impl Roll<'_> {
    fn image(&mut self, name: &str) -> Answer<Image> {
        let key = if name.starts_with("Data/") { format!("{name}.rip") } else { format!("{DEMO}/{name}.rip") };
        self.load(&key)
    }
    fn still(&mut self, name: &str) -> Answer<Image> {
        self.load(&format!("{CUTS}/{name}.rip"))
    }
    fn load(&mut self, key: &str) -> Answer<Image> {
        let found = self.files.image(key)?;
        Ok(found.ok_or_else(|| anyhow::anyhow!("no picture {key}"))?)
    }
    fn cut(&mut self, cut: Cut, t: i32) -> Answer<Vec<Art>> {
        let mut arts = ground(0);
        match cut {
            Cut::Road => return self.road(t),
            Cut::Still(name) => {
                let image = self.image(name)?;
                put(&mut arts, &image, [0; 2]);
            }
            Cut::Eyes => {
                let own = [self.still("Cut4/A-0001")?, self.still(&format!("Cut4/B-{:04}", (t / 48).min(5) + 1))?];
                own.iter().for_each(|image| put(&mut arts, image, [140, 15]));
            }
            Cut::Rush => {
                let n = (t / 88).min(4);
                let image = self.still("Cut5/A-0001")?;
                let shape = Zoom {
                    from: [80, 60, 640, 480],
                    to: WHOLE,
                    place: WHOLE,
                    levels: [ONE; 2],
                    curve: &[],
                };
                zoom(&mut arts, &image, &shape, 128 * n, 0, ONE);
                let over = self.still(&format!("Cut5/B-{:04}", n + 1))?;
                put(&mut arts, &over, [0; 2]);
            }
            Cut::Turn => {
                let image = self.still(&format!("C3T/3AT-{:02}", (t / 65).min(5) + 1))?;
                put(&mut arts, &image, [49, 52]);
            }
            Cut::Look => {
                let image = self.still(&format!("Cut4/A-{:04}", (t / 44).min(10) + 2))?;
                put(&mut arts, &image, [140, 15]);
            }
            Cut::Hands => {
                let image = self.still(&format!("Cut5/A-{:04}", (t / 38).min(13) + 6))?;
                put(&mut arts, &image, [0; 2]);
            }
            Cut::Title => return self.title(t),
            Cut::Face(n) => return self.face(&FACES[n], t),
            Cut::Run(second, first, last, time) => {
                let n = first + (t * (last - first) as i32 / time) as usize;
                let number = [1, 10, 11, 12, 13, 14, 15, 24, 25, 26, 27, 28, 29, 30, 31, 32][n.min(last - 1)];
                let image = self.still(&format!("Cut7{}/a-{number:04}", if second { "2" } else { "" }))?;
                put(&mut arts, &image, [0; 2]);
            }
            Cut::Strips => return self.strips(t),
            Cut::Faces => return self.people(t),
            Cut::Photo => return self.photo(t),
        }
        Ok(arts)
    }
    fn road(&mut self, t: i32) -> Answer<Vec<Art>> {
        let mut arts = self.old.to_vec();
        let flash = [(6700, 6800, "DMH_001"), (8350, 8550, "DMH_002"), (10400, 11200, "DMH_003"), (11200, i32::MAX, "DMH_004")];
        let mut since = t;
        for (from, to, name) in flash.into_iter().rev() {
            if t < from {
                continue;
            }
            let image = self.image(name)?;
            put(&mut arts, &image, [0; 2]);
            if t < to {
                return Ok(arts);
            }
            since = t - to;
            break;
        }
        let shape = Zoom {
            from: [80, 0, 720, 540],
            to: [0, 180, 560, 420],
            place: WHOLE,
            levels: [800, 4096],
            curve: &[],
        };
        let image = self.image("血の歩道")?;
        zoom(&mut arts, &image, &shape, t, since, 10400);
        Ok(arts)
    }
    fn title(&mut self, t: i32) -> Answer<Vec<Art>> {
        const GOES: i32 = 14750;
        let fades = |t: i32| ((t - GOES) / 8).clamp(0, 255);
        if fades(t) == 255 {
            return Ok(ground(255));
        }
        let mut arts = if t < 3000 {
            ground(255)
        } else {
            let light = if t < GOES { (255 - (t - 3000) / 16).max(0) } else { fades(t) } as u8;
            let mut arts = ground(light);
            let image = self.still(&format!("rd/k3A_{:04}", (t / 60) % 16 + 1))?;
            put(&mut arts, &image, [108, 16]);
            if light > 0 {
                let over = Art::solid([108, 16, image.size[0], image.size[1]], [light & 0xFE; 3], 255);
                arts.push(over.with("blend", json!("add")));
            }
            arts
        };
        let shape = Zoom {
            from: [100, 34, 600, 204],
            to: [0, 0, 800, 272],
            place: [0, 164, 800, 272],
            levels: [ONE; 2],
            curve: &[],
        };
        let mut own = vec![];
        zoom(&mut own, &self.image("OpTitle")?, &shape, t, 0, 17150);
        let left = if t < GOES { 1.0 } else { wears(t - GOES, |t| fades(GOES + t) as f32 / 256.0) };
        arts.extend(own.into_iter().map(|art| paled(art, left)));
        Ok(arts)
    }
    fn face(&mut self, own: &Face, t: i32) -> Answer<Vec<Art>> {
        let mut arts = ground(255);
        let left = |t: i32, time: i32| (t as f32 / time as f32).clamp(0.0, 1.0);
        if t <= own.near {
            let image = self.image(own.pictures[1])?;
            let half = image.size.map(|n| n / 2);
            let shape = Zoom {
                from: [half[0] + own.from[0], half[1] + own.from[1], 12, 12],
                to: [half[0] + own.to[0], half[1] + own.to[1], 1600, 1200],
                place: WHOLE,
                levels: [800, 5000],
                curve: &SLOWING,
            }
            .shape();
            let time = |ago: u64| (((t - (ago * FRAME) as i32).max(0)) * ONE / own.near).min(ONE);
            let (trail, _) = trail(t as u64 / FRAME + 1, |ago| shape.level(time(ago)) as f32 / ONE as f32);
            // What the picture leaves beside it turns white.
            let mut before = t as u64 / FRAME + 1;
            for (ago, part) in trail {
                let at = (t - (ago * FRAME) as i32).max(0);
                let white = 1.0 - (1.0 - (207 * at / 3000) as f32 / 256.0).powi((before - ago) as i32);
                before = ago;
                let wide = 192 * at / 3000;
                let areas = match own.side {
                    230 => vec![[592 - wide, 0, wide + 208, 600], [0, 0, ((wide + 208) / 2 - 160).max(0), 600]],
                    220 => vec![[420, 0, 380, 600]],
                    _ => vec![[0, 0, wide + if own.near == 3000 { 168 } else { 208 }, 600]],
                };
                for area in areas.into_iter().filter(|area| area[2] > 0) {
                    arts.push(Art::solid(area, [255; 3], (white * 255.0) as u8));
                }
                if let Some([a, b]) = shape.stretch(time(ago)) {
                    let art = stretched(full(&image), image.size, a, b, [0; 2], WHOLE);
                    arts.extend(art.map(|art| shown(art, part)));
                }
            }
            return Ok(arts);
        }
        let past = t - own.near;
        let rest = own.all - t;
        let [wide, _, small, words] = own.pictures;
        let [wide, small, words] = [self.image(wide)?, self.image(small)?, self.image(words)?];
        let at = [0, 1].map(|n| {
            let [from, to] = [own.slide[0][n], own.slide[1][n]];
            from + (to - from) * past / (own.all - own.near)
        });
        let part = left(past, own.comes).min(left(rest, own.goes[0]));
        let band = [0, 80, 800, 440];
        let art = Art::picture(&wide.picture, [wide.at[0] - at[0], 80 + wide.at[1] - at[1]]);
        arts.extend(art.cut(band).map(|art| shown(art, part)));
        let art = Art::picture(&small.picture, [own.side - small.size[0] / 2 + small.at[0], small.at[1]]);
        arts.push(paled(art, left(rest, own.goes[1])));
        // The words come out of a ripple.
        let power = ((own.ripple - past) * ONE / own.ripple).clamp(0, ONE);
        let size = words.size;
        let mut art = full(&words).moved(own.words);
        if power > 0 {
            let more = vec![192, 64, 128, 0, 0, 0, 0, size[0] / 2, size[1] / 2];
            let shape = Shape { kind: "SdtCircleRaster".into(), more, ..Shape::default() };
            art = filtered(art, shape.program(power, size, t as u64));
        }
        arts.push(art);
        Ok(arts)
    }
    fn strips(&mut self, t: i32) -> Answer<Vec<Art>> {
        const STEP: i32 = 56;
        const FADES: i32 = 164 * STEP;
        let mut arts = ground(0);
        if t >= 12400 {
            let n = (t - 12466).div_euclid(66).min(10);
            if n >= 0 {
                let image = self.still(&format!("Cut4B/A-{:04}", n + 2))?;
                put(&mut arts, &image, [166, 0]);
                return Ok(arts);
            }
        }
        if t >= FADES {
            let image = self.still("Cut4B/A-0001")?;
            let [w, h] = image.size.map(|n| n / 2);
            let shape = Zoom {
                from: [w - 400, h - 300, 800, 600],
                to: [w - 320, h - 240, 640, 480],
                place: WHOLE,
                levels: [600, 4096],
                curve: &[],
            };
            zoom(&mut arts, &image, &shape, t - FADES, t - FADES, 3216);
            return Ok(arts);
        }
        let n = t / STEP;
        let (own, frame) = (n / 23, n % 23);
        let mut strip = |all: &mut Self, own: i32, frame: i32| -> Answer {
            let image = all.still(&format!("1-{}/a-{frame:04}", 7 - own))?;
            let x = if own % 2 == 1 { 800 - image.size[0] } else { 0 };
            put(&mut arts, &image, [x, 0]);
            Ok(())
        };
        if own < 7 {
            strip(self, own, frame)?;
        }
        if own > 0 && frame < 4 {
            strip(self, own - 1, frame + 23)?;
        }
        if n / 64 < 3 && n % 64 >= 10 {
            let image = self.image(&format!("ops/ops{:03}", 5 + n / 64))?;
            put(&mut arts, &image, [400 - image.size[0] / 2, 320]);
        }
        Ok(arts)
    }
    fn people(&mut self, t: i32) -> Answer<Vec<Art>> {
        let n = PEOPLE.iter().rposition(|(_, at, _)| *at <= t).unwrap_or(0);
        // The first comes out of the last cut, and others out of each other.
        let mut arts = match n {
            0 => self.strips(13192)?,
            7 => ground(255),
            1..=15 => self.person(n - 1, PEOPLE[n].1 - 4, true)?,
            _ => vec![],
        };
        arts.extend(self.person(n, t, false)?);
        if n < 6 {
            let image = self.image("ops/ops008")?;
            put(&mut arts, &image, [400 - image.size[0] / 2, 320]);
        }
        Ok(arts)
    }
    /// One of the pictures; the last frame of it without a trail.
    fn person(&mut self, n: usize, t: i32, last: bool) -> Answer<Vec<Art>> {
        let (name, from, length) = PEOPLE[n];
        let image = self.image(name)?;
        let mut arts = vec![];
        if length == 0 {
            arts.extend(ground(255));
            let art = Art::picture(&image.picture, image.at);
            let part = if n == 18 { 1.0 - ((t - from) as f32 / 1024.0) } else { 1.0 };
            if t - from < 1000 || n != 18 {
                arts.push(shown(art, part.clamp(0.0, 1.0)));
            }
            return Ok(arts);
        }
        let mut shape = Zoom {
            from: WHOLE,
            to: [80, 60, 640, 480],
            place: WHOLE,
            levels: [1024, 6144],
            curve: &SLOWING,
        };
        match n {
            5 => (shape.from, shape.to) = ([0, 100, 800, 520], [80, 0, 640, 60]),
            6 => (shape.from, shape.to, shape.levels) = ([0, 200, 800, 400], [80, 0, 640, 480], [400, 10000]),
            _ => {}
        }
        // One of them stands still and turns white.
        let past = if n == 6 { t.min(3107) } else { t } - from;
        if last {
            shape.levels = [ONE; 2];
        }
        zoom(&mut arts, &image, &shape, past, past, length);
        if n == 6 && t >= 3111 {
            let white = ((t - 3111) as f32 / 394.0).clamp(0.0, 1.0);
            arts.push(Art::solid(WHOLE, [255; 3], (white * 255.0) as u8));
        }
        Ok(arts)
    }
    /// A picture that turns into an old photograph.
    fn photo(&mut self, t: i32) -> Answer<Vec<Art>> {
        let mut arts = ground(if t < 2400 { 255 } else { 0 });
        if t < 12000 {
            let image = self.image("Data/30イベント絵/00プロローグ/OP16_c写真現像")?;
            let shape = Zoom {
                from: [80, 60, 640, 480],
                to: WHOLE,
                place: WHOLE,
                levels: [ONE; 2],
                curve: &[],
            };
            let mut own = vec![];
            zoom(&mut own, &image, &shape, t, 0, 12000);
            arts.extend(own.into_iter().map(|art| shown(art, (t as f32 / 2400.0).min(1.0))));
        }
        if t >= 7000 {
            let image = self.image("OP16_c写真現像_セピア")?;
            let art = Art::picture(&image.picture, image.at);
            arts.push(shown(art, ((t - 7000) as f32 / 5000.0).min(1.0)));
        }
        if t >= 14000 {
            let dark = ((t - 14000) as f32 / 6000.0).min(1.0);
            arts.push(Art::solid(WHOLE, [0; 3], (dark * 255.0) as u8));
        }
        let words = match t {
            3000..8500 => "ops/ops009",
            11000.. => "ops/ops010",
            _ => return Ok(arts),
        };
        let image = self.image(words)?;
        put(&mut arts, &image, [0, 1].map(|n| [400, 300][n] - image.size[n] / 2));
        Ok(arts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cuts_follow_each_other() {
        for plan in [MAIN, TRIAL] {
            assert_eq!(plan[0].0, 0);
            assert!(plan.windows(2).all(|two| two[0].0 < two[1].0));
        }
        assert!(PEOPLE.windows(2).all(|two| two[0].1 + two[0].2.min(1) < two[1].1));
    }
    #[test]
    fn a_view_moves_from_one_place_to_another() {
        let shape = Zoom { from: [80, 60, 640, 480], to: WHOLE, place: WHOLE, levels: [0, ONE], curve: &[] }.shape();
        assert_eq!(shape.stretch(0).unwrap()[0], [80.0, 60.0, 640.0, 480.0]);
        assert_eq!(shape.stretch(ONE / 2).unwrap(), [[40.0, 30.0, 720.0, 540.0], [0.0, 0.0, 800.0, 600.0]]);
        assert_eq!([0, ONE / 2, ONE].map(|t| shape.level(t)), [0, ONE / 2, ONE]);
        let slow = Zoom { from: WHOLE, to: WHOLE, place: WHOLE, levels: [0, ONE], curve: &SLOWING }.shape();
        assert_eq!([0, ONE / 2, ONE].map(|t| slow.ratio(t)), [0, 5742, ONE]);
    }
    #[test]
    fn what_wears_off_is_gone_in_the_end() {
        assert_eq!(wears(0, |_| 0.0), 1.0);
        assert!(wears(66, |_| 0.5) == 0.125 && wears(1000, |t| t as f32 / 1000.0) < 0.001);
    }
}
