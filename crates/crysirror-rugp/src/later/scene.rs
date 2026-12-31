// SPDX-License-Identifier: MPL-2.0
//! What a screen of the third version is made of: a place, a camera and
//! figures that stand before it, and how one screen goes over into the next.
use super::flares::{Breath, Lines};
use super::hud::{Course, Hud};
use super::model::Model;
use super::shots::{Aim, Guns};
use super::{
    dust::{Clouds, Emitter, Stand},
    fades::{self, Light},
    film::Films,
    snow::{Air, Fall},
};
use crate::{
    files::{Answer, Files, Halt, Image, Life, Wink},
    model::Object,
    shape::Shape,
    shapes::{Move, Pace, Way},
};
use crysirror_runtime::classic::{
    fonts::Fonts,
    sheet::{Art, Sheet},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const SIZE: [i32; 2] = [1280, 720];
/// How far a place lies behind the camera, and the zoom that shows it as it is.
pub(crate) const FAR: f32 = 720.0;
/// How high the camera is over the ground.
pub(crate) const EYES: f32 = 1550.0;
/// Nothing of a model that is nearer than that is seen.
const NEAR: f32 = 64.0;
/// Parts of a full turn in the scripts.
const TURN: f32 = 65536.0;

pub(crate) type Point = [f32; 3];

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn between<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| mix(a[i], b[i], t))
}
/// Red, green and blue of a number, which holds blue in the lowest bits.
pub(crate) fn rgb(colour: i32) -> [u8; 3] {
    let [b, g, r, _] = colour.to_le_bytes();
    [r, g, b]
}

/// Where something is and how it is turned.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pose {
    pub at: Point,
    /// Roll, pitch and bank.
    pub turn: Point,
    pub zoom: f32,
}
impl Pose {
    fn mix(self, to: Self, t: f32) -> Self {
        Self { at: between(self.at, to.at, t), turn: between(self.turn, to.turn, t), zoom: mix(self.zoom, to.zoom, t) }
    }
}

/// On its way from one pose to another.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Travel {
    pub from: Pose,
    pub to: Pose,
    pub since: u64,
    pub delay: u64,
    pub time: u64,
    /// The power of its curve, and whether it is slow in the beginning.
    pub curve: (i32, bool),
}
impl Travel {
    fn at(&self, now: u64) -> Pose {
        let past = now.saturating_sub(self.since + self.delay) as f32;
        let t = if self.time == 0 { 1.0 } else { (past / self.time as f32).min(1.0) };
        let (power, rising) = self.curve;
        let t = if rising { t.powi(power) } else { 1.0 - (1.0 - t).powi(power) };
        self.from.mix(self.to, t)
    }
    fn over(&self, now: u64) -> bool {
        now >= self.since + self.delay + self.time
    }
}

/// A movement that is added to a pose.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Sway {
    /// The object that knows it.
    pub key: String,
    pub since: u64,
    pub skip: u64,
    /// Of time, places and angles.
    pub scale: Point,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tint {
    pub colour: [u8; 3],
    pub amount: f32,
}

/// A number that changes to another one.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Level {
    pub from: f32,
    pub to: f32,
    pub since: u64,
    pub time: u64,
}
impl Level {
    pub fn fixed(n: f32) -> Self {
        Self { from: n, to: n, since: 0, time: 0 }
    }
    pub fn at(&self, now: u64) -> f32 {
        if self.time == 0 {
            return self.to;
        }
        mix(self.from, self.to, (now.saturating_sub(self.since) as f32 / self.time as f32).min(1.0))
    }
}

/// How a mouth follows the voice.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lips {
    /// It is closed up to this loudness, and half as fast below the other.
    pub shut: i32,
    pub full: i32,
    /// Steps in a millisecond, in parts of 65536.
    pub rate: u32,
}
impl Default for Lips {
    fn default() -> Self {
        Self { shut: 256, full: 1536, rate: 983 }
    }
}
/// What was spoken so far.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Speech {
    last: u64,
    lag: u64,
}
impl Speech {
    /// The step of the mouth at a time since the voice began.
    pub fn step(&mut self, lips: Lips, past: u64, loud: i32) -> Option<u32> {
        if loud <= lips.shut {
            return None;
        }
        let past = past + 50;
        if loud < lips.full {
            self.lag += past.saturating_sub(self.last) / 2;
        }
        self.last = past;
        Some((past.saturating_sub(self.lag) * u64::from(lips.rate) >> 16) as u32)
    }
}

/// A figure, or whatever stands in a box of its own.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Body {
    pub base: Option<String>,
    /// Mouth, ground of the eyes, left, right and both eyes, brows, cheeks
    /// and others.
    pub face: [Option<String>; 8],
    pub pose: Pose,
    pub travel: Option<Travel>,
    pub sways: Vec<Sway>,
    pub opacity: Level,
    pub size: f32,
    /// Added to its distance when they are put in order.
    pub behind: i32,
    /// It does not move with the camera.
    pub fixed: bool,
    pub shade: Tint,
    /// Adds its light to what is behind.
    pub glows: bool,
    pub breathes: bool,
    /// The step of its mouth while it speaks, and what its mouth goes by.
    #[serde(skip)]
    pub talks: Option<u32>,
    #[serde(default)]
    pub lips: Lips,
    /// Eyes that a script closed, for the face that it had then.
    #[serde(default)]
    pub wink: Option<(Wink, [Option<String>; 8])>,
    /// Its corners, where they are not those of the picture.
    pub corners: Option<[Point; 4]>,
    pub colours: Option<[[u8; 4]; 4]>,
    /// Points that fly out of it.
    pub emitters: BTreeMap<i32, Emitter>,
    /// Light that its own bright parts give.
    pub glow: Option<Glow>,
    /// It has a camera of its own, which never moves.
    #[serde(default)]
    pub apart: bool,
    /// The box that it goes along with, from which its place counts.
    pub with: Option<String>,
}
impl Body {
    pub fn new(base: Option<String>, at: Point) -> Self {
        Self {
            base,
            face: Default::default(),
            pose: Pose { at, turn: [0.0; 3], zoom: 1.0 },
            travel: None,
            sways: vec![],
            opacity: Level::fixed(1.0),
            size: 1.0,
            behind: 0,
            fixed: false,
            shade: Tint::default(),
            glows: false,
            breathes: false,
            talks: None,
            lips: Lips::default(),
            wink: None,
            corners: None,
            colours: None,
            emitters: BTreeMap::new(),
            glow: None,
            apart: false,
            with: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Camera {
    /// Its zoom is how far it lies before a picture that is shown as it is.
    pub pose: Pose,
    pub travel: Option<Travel>,
    pub sways: Vec<Sway>,
    /// The place need not cover the screen.
    pub free: bool,
    pub height: f32,
}
impl Default for Camera {
    fn default() -> Self {
        let pose = Pose { at: [0.0; 3], turn: [0.0; 3], zoom: FAR };
        Self { pose, travel: None, sways: vec![], free: false, height: EYES }
    }
}

/// Light that runs over from the bright parts of a screen.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Glow {
    /// What a colour has to be more than, from nothing to one.
    pub over: Point,
    pub strength: Point,
    /// How much of the screen itself stays.
    pub stays: f32,
}
impl Default for Glow {
    fn default() -> Self {
        Self { over: [0.0; 3], strength: [0.0; 3], stays: 1.0 }
    }
}
/// The original takes what is over the limit, makes it four and sixteen times
/// smaller and adds half of each.
const GLOW: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform vec4 uOver; uniform vec4 uStrength;
vec3 over(vec2 at) { return max(texture2D(uSampler, clamp(at, 0.0, 1.0)).rgb - uOver.rgb, 0.0); }
void main() {
    vec2 dot = vec2(1.0 / 1280.0, 1.0 / 720.0);
    vec3 near = vec3(0.0);
    vec3 far = vec3(0.0);
    for (int y = 0; y < 3; y++) { for (int x = 0; x < 3; x++) {
        near += over(vTextureCoord + (vec2(float(x), float(y)) - 1.0) * 2.0 * dot) / 9.0;
    } }
    for (int y = 0; y < 8; y++) { for (int x = 0; x < 8; x++) {
        vec2 by = vec2(float(x), float(y)) - 3.5;
        vec2 tent = (4.0 - abs(by)) / 16.0;
        far += over(vTextureCoord + by * 4.0 * dot) * tent.x * tent.y;
    } }
    vec4 own = texture2D(uSampler, vTextureCoord);
    vec3 sum = min(own.rgb * uOver.a + (near + far) * 0.5 * uStrength.rgb, 1.0);
    gl_FragColor = vec4(sum, max(own.a * uOver.a, max(sum.r, max(sum.g, sum.b))));
}";

impl Glow {
    fn over(self, sheet: &Sheet) -> Art {
        let ([r, g, b], [x, y, z]) = (self.over, self.strength);
        let values = [r, g, b, self.stays, x, y, z, 0.0].map(f32::to_bits);
        sheet.snapshot([0; 2]).with("filter", json!({"program": {"glsl": GLOW, "params": values}}))
    }
}

/// The points of a source, four times larger than they were counted.
fn cloud(image: Image, body: &Body, opacity: f32) -> Art {
    let [l, t, r, b] = [-2.0, -2.0, SIZE[0] as f32 + 2.0, SIZE[1] as f32 + 2.0];
    let points = [[l, t, 0.0], [r, t, 0.0], [r, b, 0.0], [l, b, 0.0]];
    let mut art = quad(points, None, &[image], SIZE.map(|n| n as f32));
    if let Some(glow) = body.glow {
        let mut own = Sheet { size: SIZE, arts: vec![] };
        own.draw(art);
        art = glow.over(&own);
    }
    if opacity < 1.0 {
        art = art.with("opacity", json!((opacity * 255.0).round() as u8));
    }
    if body.glows { art.with("blend", crate::stage::added()) } else { art }
}

/// Light over the whole screen.
fn over(image: Image) -> Art {
    let [w, h] = SIZE.map(|n| n as f32);
    quad([[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]], None, &[image], [w, h]).with("blend", crate::stage::added())
}

/// An effect of guns on a box.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Volley {
    pub run: i32,
    /// The effect, and the box or the place that it was added to.
    pub key: String,
    pub on: String,
    pub guns: Guns,
}

/// Everything that a screen shows but the controls over it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Composition {
    pub place: Option<Body>,
    /// It lies at the distance where it is shown as it is, whatever the zoom.
    pub apart: bool,
    pub camera: Camera,
    pub bodies: Vec<(String, Body)>,
    pub fog: Option<(Level, [u8; 3])>,
    pub light: Option<Level>,
    pub glow: Option<Glow>,
    /// Colour, how strong near and far, and where near and far are.
    pub air: Option<([u8; 3], [f32; 2], [f32; 2])>,
    /// What lies over all of it, but not over the controls.
    pub lights: Vec<Light>,
    pub wind: Air,
    pub fall: Option<Fall>,
    /// What is fired, after the box that it is drawn with.
    #[serde(default)]
    pub shots: Vec<Volley>,
    /// Instruments, whose boxes may come later.
    #[serde(default)]
    pub huds: BTreeMap<String, Hud>,
    /// Lines of light and breath, by the boxes that they belong to.
    #[serde(default)]
    pub lines: BTreeMap<String, Lines>,
    #[serde(default)]
    pub breath: BTreeMap<String, Breath>,
    /// Heading, pitch, bank and height of the view when the camera is at rest.
    #[serde(default)]
    pub course: [f32; 4],
}

/// Turns a point by three angles, each a part of a whole turn.
pub(crate) fn turned(p: Point, turn: Point) -> Point {
    let [a, b, c] = turn.map(|own| (own / TURN * std::f32::consts::TAU).sin_cos());
    // Around the axis that points away, then up and across.
    let (x, y) = (p[0] * c.1 - p[1] * c.0, p[0] * c.0 + p[1] * c.1);
    let (y, z) = (y * b.1 - p[2] * b.0, y * b.0 + p[2] * b.1);
    let (x, z) = (x * a.1 + z * a.0, z * a.1 - x * a.0);
    [x, y, z]
}

/// How far a time is on a stretch of a way.
fn paced(pace: &Pace, t: f32) -> f32 {
    match pace {
        Pace::Even => t,
        Pace::Square { slowing: true } => 1.0 - (1.0 - t).powi(2),
        Pace::Square { slowing: false } => t * t,
        Pace::Curve(points) => {
            let next = points.iter().position(|own| own[0] >= t);
            let Some(i) = next.filter(|i| *i > 0) else { return points.first().map_or(t, |_| t) };
            let (a, b) = (points[i - 1], points[i]);
            let part = (t - a[0]) / (b[0] - a[0]).max(1e-6);
            mix(a[1], b[1], part)
        }
    }
}
/// The place on a way after a time.
pub(crate) fn along(way: &Way, past: u64) -> Point {
    let length: i64 = way.parts.iter().map(|own| i64::from(own.time.max(0))).sum();
    let mut left = past as i64;
    if length > 0 && left >= length && way.loops[1] < 0 && way.loops[0] != 1 {
        left %= length;
    }
    let mut from = way.from.map(|n| n as f32);
    for part in &way.parts {
        let to = part.to.map(|n| n as f32);
        if left < i64::from(part.time) {
            let t = paced(&part.pace, left as f32 / part.time as f32);
            let mut points = vec![from];
            points.extend(part.bends.iter().map(|own| own.map(|n| n as f32)));
            points.push(to);
            while points.len() > 1 {
                points = points.windows(2).map(|own| between(own[0], own[1], t)).collect();
            }
            from = points[0];
            break;
        }
        left -= i64::from(part.time.max(0));
        from = to;
    }
    from.map(|n| n * way.scale)
}

impl Files {
    /// The way that a curve of a movement leads to.
    fn way(&mut self, own: &crate::model::Pointer, past: u64) -> Answer<Point> {
        let Some(refer) = own else { return Ok([0.0; 3]) };
        if let Some(Object::Way(way)) = refer.inner.get() {
            return Ok(along(way, past));
        }
        let key = self.world.key(refer);
        Ok(match self.object(&key)?.as_deref() {
            Some(Object::Way(way)) => along(way, past),
            _ => [0.0; 3],
        })
    }
    fn sway(&mut self, own: &Sway, now: u64) -> Answer<(Point, Point)> {
        let object = self.object(&own.key)?;
        let Some(Object::Move(object)) = object.as_deref() else { return Ok(([0.0; 3], [0.0; 3])) };
        let past = (now.saturating_sub(own.since) as f32 * own.scale[0]) as u64 + own.skip;
        let Move { curves, .. } = object;
        let at = self.way(&curves[0], past)?.map(|n| n * own.scale[1]);
        let turn = self.way(&curves[1], past)?.map(|n| n * own.scale[2]);
        Ok((at, turn))
    }
    fn swayed(&mut self, mut pose: Pose, sways: &[Sway], now: u64) -> Answer<Pose> {
        for own in sways {
            let (at, turn) = self.sway(own, now)?;
            for i in 0..3 {
                pose.at[i] += at[i];
                pose.turn[i] += turn[i];
            }
        }
        Ok(pose)
    }
}

/// Where pictures come from.
pub(crate) struct Looks<'a> {
    pub files: &'a mut Files,
    pub films: &'a mut Films,
    pub clouds: &'a mut Clouds,
    pub fonts: &'a mut Fonts,
    pub models: &'a BTreeMap<String, Model>,
}
impl Looks<'_> {
    pub fn image(&mut self, key: &str, now: u64, life: Life) -> Answer<Option<Image>> {
        if !key.ends_with(":CPmVideoRef") {
            return self.files.moving_image(key, now, life);
        }
        let object = self.files.object(key)?;
        let Some(Object::Showing { film: Some(film), .. }) = object.as_deref() else { return Ok(None) };
        let film = self.files.world.key(film);
        if film.ends_with(":CRsi") { self.films.image(self.files, &film, now) } else { Ok(None) }
    }
}

/// The camera as it is at a moment.
struct View {
    pose: Pose,
    height: f32,
}
impl View {
    /// Where a point of the room is on the screen, and how far away.
    fn project(&self, p: Point, own: [f32; 2]) -> Option<[f32; 3]> {
        let f = self.pose.zoom.max(1.0);
        let near = (f / 7.0 + 6.0 / 7.0).clamp(180.0, 1440.0).min(p[2].max(1.0));
        let d = p[2].max(near);
        let x = (p[0] - own[0] * d / 8192.0) * f / d + SIZE[0] as f32 / 2.0;
        let y = (p[1] - own[1] * d / 8192.0) * f / d + SIZE[1] as f32 / 2.0;
        (x.is_finite() && y.is_finite()).then_some([x, y, d])
    }
    /// A point of the world from the camera, turned with it.
    fn before(&self, p: Point) -> Point {
        let own: Point = std::array::from_fn(|i| p[i] - self.pose.at[i] + if i == 1 { self.height } else { 0.0 });
        let [x, y, _] = turned([own[0], own[1], 0.0], [0.0, 0.0, -self.pose.turn[2]]);
        [x, y, own[2]]
    }
    /// The same on the screen, and how large the world is there.
    fn seen(&self, p: Point) -> Option<(Point, f32)> {
        let own = self.before(p);
        if own[2] <= 1.0 {
            return None;
        }
        Some((self.project(own, [self.pose.turn[0], self.pose.turn[1]])?, self.pose.zoom / own[2]))
    }
}

/// Keeps the angles so that a picture of a size covers the screen.
fn covered(turn: f32, zoom: f32, d: f32, half: f32, screen: f32) -> f32 {
    let room = (half * 8192.0 / d - screen / 2.0 * 8192.0 / zoom).max(0.0);
    turn.clamp(-room, room)
}

/// A quad on the screen with pictures one over the other.
fn quad(points: [[f32; 3]; 4], colours: Option<[[u8; 4]; 4]>, images: &[Image], whole: [f32; 2]) -> Art {
    let mut parts = vec![];
    for image in images {
        let [w, h] = image.size.map(|n| n.max(1) as f32);
        let part = [image.at[0] as f32 / w, image.at[1] as f32 / h];
        let size = [image.picture.size[0] as f32 / w, image.picture.size[1] as f32 / h];
        let corner = |u: f32, v: f32| {
            let top = between(points[0], points[1], u);
            let own = between(top, between(points[3], points[2], u), v);
            [own[0], own[1]]
        };
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let vertices: Vec<Json> = corners
            .iter()
            .enumerate()
            .map(|(i, uv)| {
                let [x, y] = corner(part[0] + size[0] * uv[0], part[1] + size[1] * uv[1]);
                let colour = colours.map_or([1.0; 4], |own| {
                    let [r, g, b, a] = own[i].map(|n| f32::from(n) / 255.0);
                    [r.powf(2.2), g.powf(2.2), b.powf(2.2), a]
                });
                json!({"position": [x, y, 0.5, 1.0], "uv": uv, "color": colour})
            })
            .collect();
        parts.push(json!({"vertices": vertices, "indices": [0, 1, 2, 0, 2, 3], "texture": image.picture.asset}));
    }
    Art {
        held: images.iter().map(|own| own.picture.clone()).collect(),
        ..Art::new([0, 0, SIZE[0], SIZE[1]], json!({"kind": "projected_mesh", "frame": {"size": whole, "parts": parts}}))
    }
}

fn tinted(art: Art, tint: Tint) -> Art {
    if tint.amount <= 0.0 {
        return art;
    }
    let colour = tint.colour.map(|n| f32::from(n) / 255.0);
    art.with("filter", json!({"color_rate": tint.amount.min(1.0), "color": colour}))
}

impl Composition {
    pub fn body(&mut self, key: &str) -> Option<&mut Body> {
        self.bodies.iter_mut().find(|(own, _)| own == key).map(|(_, body)| body)
    }
    /// Puts a body there, where the one before in its box was.
    pub fn enter(&mut self, key: &str, body: Body) -> &mut Body {
        let at = match self.bodies.iter().position(|(own, _)| own == key) {
            Some(at) => {
                self.bodies[at].1 = body;
                at
            }
            None => {
                self.bodies.push((key.to_owned(), body));
                self.bodies.len() - 1
            }
        };
        &mut self.bodies[at].1
    }
    /// Movements begin when the screen comes up.
    pub fn begin(&mut self, now: u64) {
        let bodies = self.bodies.iter_mut().map(|(_, own)| own).chain(&mut self.place);
        for own in bodies {
            own.travel.iter_mut().filter(|own| own.since == u64::MAX).for_each(|own| own.since = now);
            own.sways.iter_mut().filter(|own| own.since == u64::MAX).for_each(|own| own.since = now);
            if own.opacity.since == u64::MAX {
                own.opacity.since = now;
            }
        }
        let camera = &mut self.camera;
        camera.travel.iter_mut().filter(|own| own.since == u64::MAX).for_each(|own| own.since = now);
        camera.sways.iter_mut().filter(|own| own.since == u64::MAX).for_each(|own| own.since = now);
        self.lights.iter_mut().filter(|own| own.since == u64::MAX).for_each(|own| own.since = now);
        for own in self.fog.iter_mut().map(|own| &mut own.0).chain(&mut self.light) {
            if own.since == u64::MAX {
                own.since = now;
            }
        }
    }
    /// Movements that are over leave where they went to.
    pub fn settle(&mut self, now: u64) {
        let settle = |pose: &mut Pose, travel: &mut Option<Travel>| {
            if let Some(own) = travel.take_if(|own| own.since != u64::MAX && own.over(now)) {
                *pose = own.to;
            }
        };
        settle(&mut self.camera.pose, &mut self.camera.travel);
        self.bodies.iter_mut().for_each(|(_, own)| settle(&mut own.pose, &mut own.travel));
    }
    /// All movements end at once.
    pub fn finish(&mut self) {
        let end = |travel: &mut Option<Travel>| travel.iter_mut().for_each(|own| (own.since, own.delay, own.time) = (0, 0, 0));
        end(&mut self.camera.travel);
        self.bodies.iter_mut().for_each(|(_, own)| end(&mut own.travel));
    }
    pub fn moving(&self, now: u64) -> bool {
        let mut all = self.bodies.iter().map(|(_, own)| &own.travel).chain([&self.camera.travel]);
        all.any(|own| own.as_ref().is_some_and(|own| !own.over(now)))
    }

    /// All clocks go on by so much, as after a save.
    pub fn shift(&mut self, by: u64) {
        let on = |since: &mut u64| {
            if *since != u64::MAX {
                *since = since.wrapping_add(by);
            }
        };
        for (_, own) in &mut self.bodies {
            own.travel.iter_mut().for_each(|own| on(&mut own.since));
            own.sways.iter_mut().for_each(|own| on(&mut own.since));
            own.wink.iter_mut().for_each(|(own, _)| on(&mut own.since));
        }
        self.camera.travel.iter_mut().for_each(|own| on(&mut own.since));
        self.camera.sways.iter_mut().for_each(|own| on(&mut own.since));
        self.lights.iter_mut().for_each(|own| on(&mut own.since));
        self.huds.values_mut().for_each(|own| own.shift(on));
        self.breath.values_mut().for_each(|own| on(&mut own.since));
    }

    fn images(files: &mut Looks, body: &Body, now: u64) -> Answer<Vec<Image>> {
        let mut out = vec![];
        let wink = body.wink.as_ref().filter(|(_, face)| *face == body.face).map(|(own, _)| *own);
        let life = Life { talks: body.talks, wink };
        for key in body.base.iter().chain(body.face.iter().flatten()) {
            if let Some(image) = files.image(key, now, life)? {
                out.push(image);
            }
        }
        Ok(out)
    }
    /// The model that a body is, if it is one, with the pictures on it.
    fn model(looks: &mut Looks, body: &Body) -> Answer<Option<(Model, Vec<Option<Image>>)>> {
        let Some(key) = &body.base else { return Ok(None) };
        let own = match looks.models.get(key) {
            Some(own) => own.clone(),
            None if key.contains("ModelQsT") => {
                let object = looks.files.object(key)?;
                let Some(Object::Mesh(mesh)) = object.as_deref() else { return Ok(None) };
                let world = looks.files.world.clone();
                let names: Vec<Option<String>> = mesh.parts.iter().map(|part| part.picture.as_ref().or(mesh.picture.as_ref()).map(|own| world.key(own))).collect();
                let mut sizes = vec![];
                for name in &names {
                    let image = match name {
                        Some(name) => looks.files.image(name)?,
                        None => None,
                    };
                    sizes.push(image.map(|own| own.size.map(|n| n.max(1) as f32)));
                }
                Model::of(mesh, |n| names[n].clone(), |n| sizes[n])
            }
            None => return Ok(None),
        };
        let mut images = vec![];
        for strip in &own.strips {
            images.push(match &strip.picture {
                Some(name) => looks.files.image(name)?,
                None => None,
            });
        }
        Ok(Some((own, images)))
    }
    fn solid(
        (model, images): (Model, Vec<Option<Image>>), body: &Body, own: Pose, view: &View, opacity: f32,
        air: Option<([u8; 3], [f32; 2], [f32; 2])>, now: u64,
    ) -> Option<Art> {
        let still = body.fixed || body.apart;
        let height = if body.fixed { 0.0 } else if body.apart { EYES } else { view.height };
        let stand = if still { View { pose: Pose { at: [0.0; 3], turn: [0.0; 3], ..view.pose }, height } } else { View { pose: view.pose, height } };
        let scale = body.size * own.zoom;
        let faces = model.faces(now, NEAR, |p| {
            let p = turned(p.map(|n| n * scale), own.turn);
            stand.before(std::array::from_fn(|i| p[i] + own.at[i]))
        });
        let turn = [stand.pose.turn[0], stand.pose.turn[1]];
        let mut parts: Vec<(usize, Vec<Json>, Vec<usize>)> = vec![];
        for face in faces {
            // Neighbours with one picture are one part.
            if parts.last().is_none_or(|(strip, ..)| *strip != face.strip) {
                parts.push((face.strip, vec![], vec![]));
            }
            let (_, vertices, indices) = parts.last_mut()?;
            let first = vertices.len();
            let points: Option<Vec<Point>> = face.corners.iter().map(|(p, _)| stand.project(*p, turn)).collect();
            let Some(points) = points else { continue };
            let [r, g, b] = model.strips[face.strip].colour.map_or([1.0; 3], |own| own.map(|n| (f32::from(n) / 255.0).powf(2.2)));
            for ([x, y, d], (_, uv)) in points.iter().zip(&face.corners) {
                vertices.push(json!({"position": [x, y, 0.5, d], "uv": uv, "color": [r, g, b, 1.0]}));
            }
            indices.extend((2..points.len()).flat_map(|i| [first, first + i - 1, first + i]));
        }
        if parts.is_empty() {
            return None;
        }
        let parts: Vec<Json> = parts.into_iter().map(|(strip, vertices, indices)| {
            let texture = images[strip].as_ref().map(|own| own.picture.asset.clone());
            json!({"vertices": vertices, "indices": indices, "texture": texture})
        }).collect();
        let frame = json!({"size": SIZE.map(|n| n as f32), "parts": parts});
        let mut art = Art::new([0, 0, SIZE[0], SIZE[1]], json!({"kind": "projected_mesh", "frame": frame}))
            .with("sampling", json!({"address_u": "repeat", "address_v": "repeat"}));
        art.held = images.into_iter().flatten().map(|own| own.picture).collect();
        let mut shade = body.shade;
        if let Some((colour, strong, reach)) = air.filter(|_| shade.amount <= 0.0) {
            let t = ((own.at[2] - stand.pose.at[2] - reach[0]) / (reach[1] - reach[0]).max(1.0)).clamp(0.0, 1.0);
            shade = Tint { colour, amount: mix(strong[0], strong[1], t) };
        }
        art = tinted(art, shade);
        if opacity < 1.0 {
            let mut own = Sheet { size: SIZE, arts: vec![] };
            own.draw(art);
            art = own.snapshot([0; 2]).with("opacity", json!((opacity * 255.0).round() as u8));
        }
        Some(if body.glows { art.with("blend", crate::stage::added()) } else { art })
    }
    /// The lines and the breath of a box, or of what has none.
    fn blow(&self, looks: &mut Looks, on: Option<&str>, own: Pose, view: &View, now: u64) -> Vec<Art> {
        let mine = |key: &str| match on {
            Some(on) => key == on,
            None => !self.bodies.iter().any(|(own, _)| own == key),
        };
        let angle = self.wind.angle / 4096.0 * std::f32::consts::TAU;
        // Metres in a second are millimetres in a millisecond.
        let gust = self.wind.gusts * (now as f32 * 0.000_401_5).sin() / 256.0;
        let wind = [angle.cos() * (self.wind.wind / 256.0 + gust), 0.0, angle.sin() * self.wind.wind / 256.0];
        let mut out = vec![];
        for (_, breath) in self.breath.iter().filter(|(key, _)| mine(key)) {
            let at = turned(breath.at, own.turn);
            let from = std::array::from_fn(|i| own.at[i] + at[i]);
            out.extend(looks.clouds.3.breath(breath, from, wind, |p| view.seen(p), now));
        }
        for (_, lines) in self.lines.iter().filter(|(key, _)| mine(key)) {
            out.extend(looks.clouds.3.lines(lines, now));
        }
        out
    }
    /// What the guns on a box show.
    fn fire(&self, looks: &mut Looks, on: Option<&str>, poses: &[Pose], view: &View, now: u64) -> Vec<Art> {
        let of_place = |own: &str| !self.bodies.iter().any(|(key, _)| key == own);
        let eye = |p: Point| {
            let at = turned(p, view.pose.turn);
            std::array::from_fn(|i| view.pose.at[i] + at[i] - if i == 1 { view.height } else { 0.0 })
        };
        let world = |own: &Option<String>, room: i32, p: Point, start: bool| -> Point {
            let found = own.as_ref().filter(|_| room == 0);
            match found.and_then(|key| self.bodies.iter().position(|(own, _)| own == key)) {
                Some(i) => {
                    let at = turned(p, poses[i].turn);
                    std::array::from_fn(|j| poses[i].at[j] + at[j])
                }
                None if start && (room == 2 || found.is_some_and(|key| key.ends_with(":CParseBgBox"))) => eye(p),
                None => p,
            }
        };
        let seen = |p: Point| view.seen(p);
        let mut out = vec![];
        for own in self.shots.iter().filter(|own| if of_place(&own.on) { on.is_none() } else { on == Some(own.on.as_str()) }) {
            let aims: BTreeMap<i32, Aim> = own.guns.guns.iter().map(|(id, gun)| {
                let [a, b] = gun.rooms;
                (*id, (world(&gun.from, a, gun.start, true), world(&gun.to, b, gun.aim, false)))
            }).collect();
            out.extend(looks.clouds.2.draw(own.run, &own.guns, &aims, seen, now));
        }
        out
    }
    /// Everything as drawings, back to front.
    pub fn draw(&self, looks: &mut Looks, now: u64) -> Answer<Sheet> {
        let mut sheet = Sheet::filled(SIZE, [0; 3]);
        let camera = &self.camera;
        let pose = camera.travel.as_ref().map_or(camera.pose, |own| own.at(now));
        let mut view = View { pose: looks.files.swayed(pose, &camera.sways, now)?, height: camera.height };
        let mut waits = false;
        if let Some(place) = &self.place {
            let roll = match &place.base {
                Some(key) => looks.films.1.draw(looks.files, key, now)?,
                None => None,
            };
            let images = if roll.is_some() { vec![] } else { Self::images(looks, place, now)? };
            roll.into_iter().flatten().for_each(|art| sheet.draw(art));
            if let Some(first) = images.first() {
                let half = first.size.map(|n| n as f32 / 2.0 * place.size);
                let far = if self.apart { FAR } else { view.pose.zoom.max(1.0) };
                let at = place.pose.at;
                let d = far + at[2] - view.pose.at[2];
                if !camera.free {
                    for i in 0..2 {
                        view.pose.turn[i] = covered(view.pose.turn[i], view.pose.zoom, d.max(1.0), half[i], SIZE[i] as f32);
                    }
                }
                let [x, y] = [at[0] - view.pose.at[0], at[1] - view.pose.at[1]];
                let corners = [[x - half[0], y - half[1]], [x + half[0], y - half[1]], [x + half[0], y + half[1]], [x - half[0], y + half[1]]];
                let turn = [view.pose.turn[0], view.pose.turn[1]];
                let points = corners.map(|[x, y]| {
                    let [x, y, _] = turned([x, y, 0.0], [0.0, 0.0, -view.pose.turn[2]]);
                    view.project([x, y, d], turn).unwrap_or_default()
                });
                sheet.draw(tinted(quad(points, None, &images, SIZE.map(|n| n as f32)), place.shade));
            }
        }
        let mut before = None;
        if let Some(fall) = &self.fall {
            let [roll, pitch, bank] = view.pose.turn;
            let fall = Fall { air: self.wind, ..*fall };
            match looks.clouds.1.image(&fall, [roll, pitch, bank, view.pose.zoom], now) {
                Err(Halt::Wait) => waits = true,
                Err(other) => return Err(other),
                Ok([front, back]) => {
                    sheet.draw(over(back));
                    before = Some(over(front));
                }
            }
        }
        let mut order: Vec<(f32, usize)> = vec![];
        let mut poses = vec![];
        for (_, body) in &self.bodies {
            let own = body.travel.as_ref().map_or(body.pose, |own| own.at(now));
            poses.push(looks.files.swayed(own, &body.sways, now)?);
        }
        let find = |key: &String| self.bodies.iter().position(|(own, _)| own == key);
        for (i, (_, body)) in self.bodies.iter().enumerate() {
            let mut own = poses[i];
            let mut next = body.with.as_ref();
            // One may go along with another one that goes along itself.
            for _ in 0..4 {
                let Some(j) = next.and_then(find).filter(|j| *j != i) else { break };
                let other = self.bodies[j].1.travel.as_ref().map_or(self.bodies[j].1.pose, |own| own.at(now));
                let other = looks.files.swayed(other, &self.bodies[j].1.sways, now)?;
                let at = turned(own.at, other.turn);
                own.at = std::array::from_fn(|i| other.at[i] + at[i]);
                own.turn = std::array::from_fn(|i| other.turn[i] + own.turn[i]);
                next = self.bodies[j].1.with.as_ref();
            }
            poses[i] = own;
            order.push((own.at[2] + body.behind as f32, i));
        }
        // The farther ones first.
        order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let course = {
            let [roll, pitch, bank, height] = self.course;
            let old = camera.travel.as_ref().map_or(camera.pose, |own| own.at(now.saturating_sub(16)));
            let [turn, y] = [view.pose.turn, view.pose.at];
            Course {
                turn: [turn[0] + roll * 16.0, turn[1] + pitch * 16.0, turn[2] + bank * 16.0],
                height: 1000.0 * height - 10.0 * y[1],
                climb: (old.at[1] - pose.at[1]) * 0.01,
            }
        };
        if !self.shots.is_empty() {
            self.fire(looks, None, &poses, &view, now).into_iter().for_each(|art| sheet.draw(art));
        }
        for (_, i) in order {
            let (body, own) = (&self.bodies[i].1, poses[i]);
            let opacity = body.opacity.at(now).clamp(0.0, 1.0);
            if opacity <= 0.0 {
                continue;
            }
            for emitter in body.emitters.values() {
                let eye = if body.fixed { Pose { at: [0.0; 3], turn: [0.0; 3], ..view.pose } } else { view.pose };
                let from = emitter.from.as_ref().and_then(find).map_or(own, |i| poses[i]);
                let stand = Stand { body: from, eye, height: if body.fixed { 0.0 } else { view.height } };
                match looks.clouds.image(emitter, stand, now) {
                    Err(Halt::Wait) => waits = true,
                    Err(other) => return Err(other),
                    Ok(None) => {}
                    Ok(Some(image)) => sheet.draw(cloud(image, body, opacity)),
                }
            }
            let key = &self.bodies[i].0;
            if let Some(hud) = self.huds.get(key) {
                let kind = key.rsplit(':').next().unwrap_or_default();
                let Some(points) = Self::outline(body, own, &view, hud.corners(kind), [body.size * own.zoom; 2]) else { continue };
                let edge = |i: usize, more: fn(f32, f32) -> f32| points.iter().map(|p| p[i]).reduce(more).unwrap_or(0.0).trunc();
                let area = [edge(0, f32::min), edge(1, f32::min), edge(0, f32::max), edge(1, f32::max)];
                match hud.draw(looks, key, area, course, now) {
                    Err(Halt::Wait) => waits = true,
                    Err(other) => return Err(other),
                    Ok(arts) if opacity < 1.0 => {
                        let mut own = Sheet { size: SIZE, arts: vec![] };
                        arts.into_iter().for_each(|art| own.draw(art));
                        sheet.draw(own.snapshot([0; 2]).with("opacity", json!((opacity * 255.0).round() as u8)));
                    }
                    Ok(arts) => arts.into_iter().for_each(|art| sheet.draw(art)),
                }
                continue;
            }
            let found = match Self::model(looks, body) {
                Ok(Some(model)) => Ok(Self::solid(model, body, own, &view, opacity, self.air, now)),
                Ok(None) => Self::images(looks, body, now).map(|images| Self::figure(body, own, &view, &images, opacity, self.air, now)),
                Err(other) => Err(other),
            };
            match found {
                Err(Halt::Wait) => {
                    waits = true;
                    continue;
                }
                other => other?.into_iter().for_each(|art| sheet.draw(art)),
            }
            self.blow(looks, Some(key), own, &view, now).into_iter().for_each(|art| sheet.draw(art));
            if !self.shots.is_empty() {
                self.fire(looks, Some(key), &poses, &view, now).into_iter().for_each(|art| sheet.draw(art));
            }
        }
        if waits {
            return Err(Halt::Wait);
        }
        let camera = Pose { at: view.pose.at, turn: [0.0; 3], zoom: 1.0 };
        self.blow(looks, None, camera, &view, now).into_iter().for_each(|art| sheet.draw(art));
        if let Some(art) = before {
            sheet.draw(art);
        }
        let whole = [0, 0, SIZE[0], SIZE[1]];
        let mut veil = |colour: [u8; 3], amount: f32| {
            if amount > 0.0 {
                sheet.draw(Art::solid(whole, colour, (amount.min(1.0) * 255.0).round() as u8));
            }
        };
        if let Some((level, colour)) = &self.fog {
            veil(*colour, level.at(now));
        }
        if let Some(level) = &self.light {
            let own = level.at(now);
            veil(if own < 0.0 { [0; 3] } else { [255; 3] }, own.abs());
        }
        if let Some(glow) = self.glow {
            let art = glow.over(&sheet);
            sheet = Sheet::filled(SIZE, [0; 3]);
            sheet.draw(art);
        }
        Ok(fades::lit(sheet, &self.lights, now))
    }

    /// Where the corners of a body are on the screen.
    fn outline(body: &Body, own: Pose, view: &View, corners: [Point; 4], scale: [f32; 2]) -> Option<[Point; 4]> {
        let still = body.fixed || body.apart;
        let (at, turn) = if still { ([0.0; 3], [0.0; 2]) } else { (view.pose.at, [view.pose.turn[0], view.pose.turn[1]]) };
        let d = own.at[2] - at[2];
        if d <= 0.0 {
            return None;
        }
        let up = match (body.fixed, body.apart) {
            (true, _) => 0.0,
            (_, true) => EYES,
            _ => view.height,
        };
        let mut points = [[0.0; 3]; 4];
        for (to, corner) in points.iter_mut().zip(corners) {
            let mut p = turned([corner[0] * scale[0], corner[1] * scale[1], corner[2]], own.turn);
            p = [p[0] + own.at[0] - at[0], p[1] + own.at[1] - at[1] + up, p[2] + d];
            if !still {
                let z = p[2];
                p = turned([p[0], p[1], 0.0], [0.0, 0.0, -view.pose.turn[2]]);
                p[2] = z;
            }
            *to = view.project(p, turn)?;
        }
        Some(points)
    }
    fn figure(
        body: &Body, own: Pose, view: &View, images: &[Image], opacity: f32,
        air: Option<([u8; 3], [f32; 2], [f32; 2])>, now: u64,
    ) -> Option<Art> {
        let first = images.first()?;
        let facts = first.facts;
        let d = own.at[2] - if body.fixed || body.apart { 0.0 } else { view.pose.at[2] };
        let mut scale = [body.size * own.zoom * facts.scale; 2];
        if body.breathes {
            scale[1] *= 1.0 + 0.002 * (now as f32 / 3500.0 * std::f32::consts::TAU).sin();
        }
        let [w, h] = facts.place;
        let plain = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]].map(|p| [p[0] - facts.anchor[0], p[1] - facts.anchor[1], 0.0]);
        let points = match body.corners {
            Some(own_corners) => Self::outline(body, own, view, own_corners, [1.0; 2])?,
            None => Self::outline(body, own, view, plain, scale)?,
        };
        let mut shade = body.shade;
        if let Some((colour, strong, reach)) = air.filter(|_| shade.amount <= 0.0) {
            let t = ((d - reach[0]) / (reach[1] - reach[0]).max(1.0)).clamp(0.0, 1.0);
            shade = Tint { colour, amount: mix(strong[0], strong[1], t) };
        }
        let mut art = tinted(quad(points, body.colours, images, SIZE.map(|n| n as f32)), shade);
        if opacity < 1.0 && images.len() > 1 {
            // The parts are one before they become thinner.
            let mut own = Sheet { size: SIZE, arts: vec![] };
            own.draw(art);
            art = own.snapshot([0; 2]);
        }
        if opacity < 1.0 {
            art = art.with("opacity", json!((opacity * 255.0).round() as u8));
        }
        if body.glows {
            art = art.with("blend", crate::stage::added());
        }
        Some(art)
    }
}

/// One screen going over into another.
#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub from: Composition,
    /// How long the new screen stays before anything goes on.
    pub hold: u64,
    pub since: u64,
    pub time: u64,
    /// How, or nothing for the new one coming through.
    pub fade: Option<Arc<Shape>>,
    /// The picture that a pattern goes by.
    pub rule: Option<String>,
    /// It is the old screen that goes away, and nothing new comes yet.
    pub leaves: bool,
    /// What that left on the screen.
    pub before: Option<Box<Change>>,
}
impl Change {
    /// The screen in the middle of it.
    pub fn draw(&self, to: &Composition, looks: &mut Looks, now: u64) -> Answer<Sheet> {
        let old = match &self.before {
            Some(own) => own.draw(&own.from, looks, own.since + own.time)?,
            None => self.from.draw(looks, now)?,
        };
        let new = if self.leaves { self.from.draw(looks, now)? } else { to.draw(looks, now)? };
        let past = now.saturating_sub(self.since).min(self.time);
        let plain = || Arc::new(Shape { kind: "Ratio".to_owned(), ..Shape::default() });
        let shape = self.fade.clone().unwrap_or_else(plain);
        let rule = match &self.rule {
            Some(key) => looks.files.image(key)?,
            None => None,
        };
        Ok(fades::mixed(old, &new, &shape, rule.as_ref(), past, self.time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::Stretch;

    fn view(zoom: f32) -> View {
        View { pose: Pose { at: [0.0; 3], turn: [0.0; 3], zoom }, height: EYES }
    }

    #[test]
    fn a_point_is_nearer_to_the_middle_the_farther_it_is() {
        let own = view(420.0);
        assert_eq!(own.project([0.0, 0.0, 192.0], [0.0; 2]), Some([640.0, 360.0, 192.0]));
        assert_eq!(own.project([100.0, 0.0, 420.0], [0.0; 2]), Some([740.0, 360.0, 420.0]));
        assert_eq!(own.project([100.0, 0.0, 840.0], [0.0; 2]), Some([690.0, 360.0, 840.0]));
        // Eight degrees and a bit to the right, whatever the distance.
        assert_eq!(own.project([0.0, 0.0, 500.0], [8192.0, 0.0]).map(|p| p[0]), Some(220.0));
    }

    #[test]
    fn the_place_always_covers_the_screen() {
        assert_eq!(covered(500.0, 720.0, 720.0, 640.0, 1280.0), 0.0);
        let room = covered(1e9, 720.0, 720.0, 1000.0, 1280.0);
        assert!((room - 4096.0).abs() < 0.01);
        // There the edge of the picture is on the edge of the screen.
        let edge = view(720.0).project([1000.0, 0.0, 720.0], [room, 0.0]).unwrap();
        assert!((edge[0] - 1280.0).abs() < 0.01);
    }

    #[test]
    fn a_quarter_turn_and_none() {
        let own = turned([1.0, 0.0, 0.0], [0.0, 0.0, TURN / 4.0]);
        assert!((own[0].abs() < 1e-6) && (own[1] - 1.0).abs() < 1e-6);
        assert_eq!(turned([3.0, 4.0, 5.0], [0.0; 3]), [3.0, 4.0, 5.0]);
    }

    #[test]
    fn ways_bend_and_go_on() {
        let part = |time, to, bends| Stretch { time, to, bends, pace: Pace::Even };
        let parts = vec![part(100, [100, 0, 0], vec![]), part(100, [100, 100, 0], vec![[200, 0, 0]])];
        let way = Way { from: [0; 3], parts, loops: [1, -1], scale: 1.0, kind: 0, flags: 0 };
        assert_eq!(along(&way, 50), [50.0, 0.0, 0.0]);
        assert_eq!(along(&way, 150), [150.0, 25.0, 0.0]);
        assert_eq!(along(&way, 999), [100.0, 100.0, 0.0]);
    }

    #[test]
    fn a_mouth_follows_the_loudness() {
        let (mut own, lips) = (Speech::default(), Lips::default());
        assert_eq!(own.step(lips, 100, 256), None);
        assert_eq!(own.step(lips, 950, 2000), Some(14));
        // Half as fast while the voice is low.
        assert_eq!(own.step(lips, 1950, 600), Some(22));
        assert_eq!(own.step(lips, 2950, 2000), Some(37));
    }

    #[test]
    fn movements_wait_for_their_screen() {
        let pose = |x| Pose { at: [x, 0.0, 0.0], turn: [0.0; 3], zoom: 1.0 };
        let mut own = Composition::default();
        let mut body = Body::new(None, [0.0; 3]);
        body.travel = Some(Travel { from: pose(0.0), to: pose(10.0), since: u64::MAX, delay: 0, time: 100, curve: (1, false) });
        own.enter("a", body);
        own.settle(5000);
        assert!(own.bodies[0].1.travel.is_some());
        own.begin(5000);
        assert_eq!(own.bodies[0].1.travel.as_ref().map(|own| own.at(5050).at[0]), Some(5.0));
        assert!(own.moving(5050));
        own.settle(5100);
        assert_eq!((own.bodies[0].1.pose.at[0], own.moving(5100)), (10.0, false));
    }
}
