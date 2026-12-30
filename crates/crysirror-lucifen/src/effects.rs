// SPDX-License-Identifier: MPL-2.0
//! Named effects of a screen: moves written as short programs, changes of the
//! background, shaking, and things that fall over the picture.
use crate::{
    layers::{Bend, Body, Entry, Home, Layer, Pick, View},
    motion::{Clock, ease, waypoints},
    player::{Answer, Args, Halt, Player, given},
    surface::{Kernel, Mapping, Place, Rect, Surface, turn},
};
use anyhow::{Context, Result};
use std::{collections::BTreeMap, sync::Arc};

const COPY: Kernel = Kernel::Mode { mode: 0, opacity: 255, hold_alpha: false };

/// One command of a move program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Go {
    Time(i32),
    Loop,
    /// How time bends; none swings softly.
    Ease(Option<f64>),
    /// In, or out.
    Fade(bool),
    /// To the front, or behind.
    Order(bool),
    Move { rise: [i32; 2], dip: [i32; 2], by: [i32; 2] },
}

/// Sizes a program's places are worked out from.
#[derive(Clone, Copy, Debug)]
struct Ground {
    screen: [i32; 2],
    own: [i32; 2],
    /// Where a layer belongs; none for backgrounds, which move the other way.
    home: Option<[i32; 2]>,
}

/// A move program and the state it ends in.
#[derive(Clone, Debug)]
struct Path {
    steps: Vec<Go>,
    end: [i32; 2],
    opacity: Option<u8>,
    order: Option<bool>,
}

impl Path {
    fn parse(text: &str, ground: Ground, at: [i32; 2]) -> Option<Self> {
        let text = text.as_bytes();
        let mut out = Self { steps: vec![], end: at, opacity: None, order: None };
        let mut n = 0;
        let number = |n: &mut usize| {
            let from = *n;
            let mut value = 0_i32;
            while let Some(c) = text.get(*n).filter(|c| c.is_ascii_digit()) {
                value = value.saturating_mul(10).saturating_add(i32::from(c - b'0'));
                *n += 1;
            }
            (*n > from).then_some(value)
        };
        let ([w, h], own) = (ground.screen, ground.own);
        while let Some(&c) = text.get(n) {
            match c {
                b' ' => n += 1,
                b'0'..=b'9' => out.steps.push(Go::Time(number(&mut n)?)),
                b'L' | b'b' | b'f' | b'i' | b'o' => {
                    n += 1;
                    out.steps.push(match c {
                        b'L' => Go::Loop,
                        b'i' | b'o' => {
                            out.opacity = Some(if c == b'i' { 255 } else { 0 });
                            Go::Fade(c == b'i')
                        }
                        _ => {
                            out.order = Some(c == b'f');
                            Go::Order(c == b'f')
                        }
                    });
                }
                b'a' => {
                    n += 1;
                    let from = n;
                    n += usize::from(matches!(text.get(n), Some(b'+' | b'-')));
                    let digits = n;
                    while text.get(n).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                        n += 1;
                    }
                    let power = std::str::from_utf8(&text[from..n]).ok()?.parse().ok();
                    out.steps.push(Go::Ease(power.filter(|_| n > digits)));
                }
                _ => {
                    let (mut by, mut rise, mut dip) = ([0; 2], [0; 2], [0; 2]);
                    let [x, y] = out.end;
                    let start = n;
                    while let Some(&c) = text.get(n) {
                        n += 1;
                        let mut home = |x_to: i32| {
                            by = [x_to - x, ground.home.map_or(by[1], |home| home[1] - y)];
                        };
                        match (c, ground.home) {
                            (b'!', layer) => {
                                n += 1;
                                match (text.get(n - 1), layer) {
                                    (Some(b'l'), Some(_)) => home(-own[0]),
                                    (Some(b'l'), None) => by[0] = -(w + x),
                                    (Some(b'r'), Some(_)) => home(w),
                                    (Some(b'r'), None) => by[0] = own[0] - x,
                                    (Some(b'c'), layer) => by = [layer.map_or(0, |home| home[0]) - x, h - y],
                                    (Some(b'u'), _) => by[1] = -(h + y),
                                    (Some(b'd'), _) => by[1] = own[1] - y,
                                    _ => {
                                        by[1] = h - y;
                                        n -= 1;
                                    }
                                }
                            }
                            (b'l', Some(at)) => home(at[0] - (w >> 2)),
                            (b'l', None) => by[0] = -x,
                            (b'r', Some(at)) => home(at[0] + (w >> 2)),
                            (b'r', None) => by[0] = own[0] - x - w,
                            (b'c', Some(at)) => home(at[0]),
                            (b'c', None) => by = [((own[0] - w) >> 1) - x, ((own[1] - h) >> 1) - y],
                            (b'u', _) => by[1] = -y,
                            (b'd', _) => by[1] = own[1] - y - h,
                            (b'<' | b'>' | b'-' | b'+' | b'$' | b'%' | b'[' | b']' | b'^' | b'_', _) => {
                                let times = number(&mut n).unwrap_or(1);
                                let axis = usize::from(matches!(c, b'-' | b'+' | b'%' | b'^' | b'_'));
                                match c {
                                    b'<' | b'-' => by[axis] -= 25 * times,
                                    b'>' | b'+' => by[axis] += 25 * times,
                                    _ => {
                                        rise[axis] += 50 * times;
                                        match c {
                                            b'$' | b'%' => dip[axis] -= 25 * times,
                                            b'[' | b'^' => dip[axis] -= 50 * times,
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            _ => {
                                n -= 1;
                                break;
                            }
                        }
                    }
                    if n == start {
                        return None;
                    }
                    out.end = [x + by[0], y + by[1]];
                    out.steps.push(Go::Move { rise, dip, by });
                }
            }
        }
        (!out.steps.is_empty()).then_some(out)
    }
}

/// How far a move is at a time.
fn along(t: i32, total: i32, soft: bool, rise: [i32; 2], dip: [i32; 2], by: [i32; 2]) -> [i32; 2] {
    let part = |n: i32| -> i32 {
        if soft {
            let turned = (1.0 - (f64::from(t) / f64::from(total) * std::f64::consts::PI).cos()) / 2.0;
            (f64::from(n) * turned) as i32
        } else {
            (i64::from(t) * i64::from(n) / i64::from(total)) as i32
        }
    };
    std::array::from_fn(|i| {
        let (out, way, top, low) = (part(by[i]), part(2 * rise[i]), rise[i], dip[i]);
        out + if way == 0 {
            0
        } else if low != 0 && way <= -2 * low {
            if way <= -low { -way } else { way + 2 * low }
        } else {
            let (way, top) = (way + 2 * low, top + low);
            if way <= top { way } else { 2 * top - way }
        }
    })
}

/// A program as it runs.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    path: Path,
    at: usize,
    since: Option<u64>,
    from: [i32; 2],
    time: i32,
    ease: Option<f64>,
    fade: Option<bool>,
}
/// What one step of a program asks for.
struct Tick {
    order: Vec<bool>,
    at: Option<[i32; 2]>,
    opacity: Option<u8>,
    over: bool,
}
impl Run {
    fn new(path: Path, time: i32) -> Self {
        Self { path, at: 0, since: None, from: [0; 2], time, ease: None, fade: None }
    }
    fn tick(&mut self, now: u64, place: [i32; 2]) -> Tick {
        let mut out = Tick { order: vec![], at: None, opacity: None, over: true };
        let since = match self.since {
            Some(since) => since,
            None => {
                self.fade = None;
                let mut turns = 0;
                loop {
                    match self.path.steps.get(self.at) {
                        None => return out,
                        Some(Go::Move { .. }) => break,
                        Some(Go::Time(ms)) => self.time = (*ms).max(1),
                        Some(Go::Ease(power)) => self.ease = *power,
                        Some(Go::Fade(shown)) => self.fade = Some(*shown),
                        Some(Go::Order(front)) => out.order.push(*front),
                        Some(Go::Loop) => {
                            (self.at, self.ease) = (0, None);
                            turns += 1;
                            // A program without a move would turn forever.
                            if turns > 1 {
                                return out;
                            }
                            continue;
                        }
                    }
                    self.at += 1;
                }
                (self.since, self.from) = (Some(now), place);
                now
            }
        };
        let Some(Go::Move { rise, dip, by }) = self.path.steps.get(self.at).copied() else { return out };
        let mut t = now.saturating_sub(since).min(i32::MAX as u64) as i32;
        if t >= self.time - 1 {
            t = self.time;
            self.since = None;
            self.at += 1;
        }
        if let Some(power) = self.ease {
            t = ease(f64::from(t), f64::from(self.time), power) as i32;
        }
        let way = along(t, self.time, self.ease.is_none(), rise, dip, by);
        out.at = Some([self.from[0] + way[0], self.from[1] + way[1]]);
        out.opacity = self.fade.map(|shown| {
            let level = (255 * i64::from(t) / i64::from(self.time)) as u8;
            if shown { level } else { 255 - level }
        });
        out.over = false;
        out
    }
}

/// Fades an effect in and out around its time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Swell {
    state: u8,
    total: u64,
    rise: u64,
    fall: u64,
    top: i32,
    now: i32,
    since: u64,
}
impl Swell {
    fn new(top: i32, total: i32, rise: i32, fall: i32) -> Self {
        let ms = |n: i32| n.max(0) as u64;
        Self { state: 0, total: ms(total), rise: ms(rise), fall: ms(fall), top, now: 0, since: 0 }
    }
    /// Strength at a time, none at the end.
    fn level(&mut self, t: u64) -> Option<i32> {
        self.now = match self.state {
            0 if t < self.rise => (t as i64 * i64::from(self.top) / self.rise as i64) as i32,
            0 | 1 => {
                self.state = 1;
                if self.total != 0 && t >= self.rise + self.total {
                    self.state = 2;
                }
                self.top
            }
            _ => {
                if self.state == 2 {
                    (self.state, self.since) = (3, t);
                }
                let t = t - self.since;
                if t >= self.fall {
                    return None;
                }
                self.top - (i64::from(self.top) * t as i64 / self.fall as i64) as i32
            }
        };
        Some(self.now)
    }
    fn stop(&mut self) -> i32 {
        if self.state > 1 {
            return 1;
        }
        if self.state == 0 {
            self.top = self.now;
        }
        self.state = 2;
        0
    }
}

/// Sort of thing that falls.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fall {
    Paper,
    Light,
    Snow,
    Rain,
}
impl Fall {
    /// Files, cells in each, the file in the middle, and limits of the sway.
    fn shape(self) -> (&'static str, i32, i32, i32, [f64; 3]) {
        match self {
            Self::Paper => ("SYS\\PAPER_{}.ELG", 8, 24, 4, [3.0, 0.5, 0.6]),
            Self::Light => ("SYS\\GR_LT{}.ELG", 3, 5, 1, [5.0, 0.5, 0.6]),
            Self::Snow => ("SYS\\SNOW_{}.ELG", 5, 1, 2, [1.5, 0.2, 0.3]),
            Self::Rain => ("", 6, 1, 2, [0.0; 3]),
        }
    }
}
#[derive(Clone, Debug)]
struct Flake {
    /// One in the screen's own list, one above it.
    layers: [i32; 2],
    size: [i32; 2],
    speed: [f64; 2],
    sway: f64,
    at: [f64; 2],
    cell: i32,
    phase: i32,
    falls: bool,
}

enum Kind {
    /// A layer follows a program.
    Layer { layer: i32, run: Run },
    /// The background follows one; a picture of the screen may stand for it.
    Move { run: Run, kept: Option<(View, i32)> },
    Zoom { from: [i32; 4], to: [i32; 4], ms: i32, ease: f64 },
    Turn { from: ([i32; 3], f64), to: ([i32; 3], f64), ms: i32, ease: f64 },
    /// Rows swing to the sides.
    Rows { cover: i32, length: i32, period: i32, clear: bool, swell: Swell },
    /// Rows and columns waver by a table.
    Haze { cover: i32, table: Vec<f64>, period: i32, clear: bool, swell: Swell },
    /// The picture is drawn over itself again and again.
    Blur { cover: i32, source: i32, way: Way, ms: i32, opacity: u8, smooth: bool, ease: f64, every: u64, last: Option<u64>, close: bool, state: u8 },
    Anime(Anime),
    Shake { home: [i32; 2], ms: Option<u32>, cycles: i32, reach: [f64; 2], rest: f64, turn: bool },
    Noise { source: Arc<Surface>, surface: i32, layers: [i32; 2], shown: [bool; 2], last: Option<u64> },
    Fall { sort: Fall, flakes: Vec<Flake>, pictures: Vec<i32>, shown: [bool; 2], stops: bool, last: Option<u64> },
}
pub(crate) enum Way {
    Points(Vec<[f64; 3]>, bool),
    Turn { at: [i32; 2], zoom: [f64; 2], angle: [i32; 2] },
}
/// Whole pictures that replace the background one after another.
pub(crate) struct Anime {
    sheet: i32,
    folder: String,
    cover: i32,
    step: usize,
    since: Option<u64>,
    loops: bool,
    /// -1 ready, 0 over, 1 plays, 2 rests.
    state: i32,
    /// Where a marked part begins, and whether to leave it.
    mark: Option<usize>,
    leave: bool,
}

pub(crate) struct Effect {
    screen: i32,
    clock: Clock,
    kind: Kind,
}
impl Effect {
    fn sort(&self) -> i32 {
        match self.kind {
            Kind::Layer { .. } => 14001,
            Kind::Anime(_) => 15000,
            Kind::Shake { .. } | Kind::Noise { .. } | Kind::Fall { .. } => 14003,
            _ => 14000,
        }
    }
}

/// A step of an animation whose pictures are files.
#[derive(Clone, Debug)]
pub(crate) struct Frame {
    /// Negative for a command.
    picture: i32,
    /// Time, or the command: 0 ends the part, 1 marks, 2 goes back.
    ms: i32,
    at: [i32; 2],
}
pub(crate) struct Script {
    size: [i32; 2],
    frames: Vec<Frame>,
    starts: Vec<usize>,
    names: Vec<String>,
}
impl Script {
    pub fn parse(b: &[u8]) -> Result<Self> {
        let mut at = 0;
        let mut take = |n: usize| -> Result<&[u8]> {
            let part = b.get(at..at + n).context("truncated Lucifen animation script")?;
            at += n;
            Ok(part)
        };
        let word = |b: &[u8]| i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let half = |b: &[u8]| i32::from(i16::from_le_bytes([b[0], b[1]]));
        anyhow::ensure!(take(4)? == b"LAD\0", "not a Lucifen animation script");
        let head = take(12)?;
        let (size, parts) = ([half(head), half(&head[2..])], half(&head[6..]).max(0) as usize);
        anyhow::ensure!(parts > 0, "Lucifen animation script without parts");
        let names = word(take(4)?).max(0) as usize;
        take(names)?;
        let count = word(take(4)?).max(0) as usize;
        let mut frames = vec![];
        for _ in 0..count {
            let f = take(16)?;
            frames.push(Frame { picture: word(f), ms: word(&f[4..]), at: [half(&f[8..]), half(&f[10..])] });
        }
        frames.push(Frame { picture: -1, ms: -1, at: [0; 2] });
        let count = word(take(4)?).max(0);
        let mut names = vec![];
        for _ in 0..count {
            let n = half(take(2)?).max(0) as usize;
            let name = take(n)?;
            let name = name.split(|c| *c == 0).next().unwrap_or(name);
            names.push(crate::memory::decode(name).into_owned());
            take(4)?;
        }
        let mut starts = vec![0];
        for (n, frame) in frames.iter().enumerate() {
            if starts.len() == parts {
                break;
            }
            if frame.picture < 0 && frame.ms <= 0 {
                starts.push(n + 1);
            }
        }
        anyhow::ensure!(starts.len() == parts, "Lucifen animation script parts");
        Ok(Self { size, frames, starts, names })
    }
    fn part(&self, step: usize) -> usize {
        self.starts.partition_point(|start| *start <= step).saturating_sub(1)
    }
}

#[derive(Default)]
pub(crate) struct Effects {
    pub list: BTreeMap<i32, Effect>,
    pub scripts: BTreeMap<i32, Script>,
}

/// Draws rows of a source, each from another place.
fn rows(to: &mut Surface, from: &Surface, offset: [i32; 2], empty: Option<[u8; 4]>, place: impl Fn(i32) -> [i32; 2]) {
    let (w, h) = (to.width, to.height);
    for y in 0..h {
        let [x, row] = place(y);
        for column in 0..w {
            let at = [column + x, row];
            let inside = at[0] >= 0 && at[0] < w && at[1] >= 0 && at[1] < h;
            let [u, v] = [at[0] + offset[0], at[1] + offset[1]];
            if inside && from.bounds().holds(u, v) {
                to.put(column, y, from.sample(u, v).colour);
            } else if let Some(empty) = empty {
                to.put(column, y, empty);
            }
        }
    }
    to.version += 1;
}

impl Player {
    fn ground_of(&self, screen: i32) -> Option<Ground> {
        let from = self.stage.screens.get(&screen)?;
        let own = self.stage.surfaces.get(&from.view.as_ref()?.background)?;
        Some(Ground { screen: [from.canvas.width, from.canvas.height], own: [own.width, own.height], home: None })
    }
    fn layer_ground(&self, id: i32) -> Option<Ground> {
        let layer = self.stage.layers.get(&id)?;
        let (Home::Own(screen) | Home::Overlay(screen)) = layer.home?;
        let canvas = &self.stage.screens.get(&screen)?.canvas;
        let (screen, own) = ([canvas.width, canvas.height], layer.size());
        let home = match &layer.body {
            Body::Picture(p) => self.stage.surfaces.get(&p.source)?.origin,
            _ => [(screen[0] - own[0]) >> 1, (screen[1] - own[1]) >> 1],
        };
        Some(Ground { screen, own, home: Some(home) })
    }
    fn order_layer(&mut self, id: i32, front: bool) {
        let usual = self.effects.get("sp_move").map(|own| own[usize::from(!front)]).unwrap_or(0);
        if let Some(home) = self.stage.layers.get(&id).and_then(|layer| layer.home)
            && let Some(list) = self.stage.list_mut(home)
        {
            crate::layers::reorder(list, id, usual as u32, false, !front);
        }
    }
    fn end_path(&mut self, id: i32, path: &Path) {
        if let Some(layer) = self.stage.layers.get_mut(&id) {
            layer.at = path.end;
            if let Some(opacity) = path.opacity {
                layer.opacity = opacity;
            }
        }
        if let Some(front) = path.order {
            self.order_layer(id, front);
        }
    }
    fn view_of(&mut self, screen: i32) -> Option<&mut View> {
        self.stage.screens.get_mut(&screen)?.view.as_mut()
    }
    fn hidden(&mut self, surface: Surface) -> i32 {
        let id = self.add_surface(surface);
        self.stage.tags.remove(&id);
        id
    }
    /// A bitmap that hides the background until the effect ends.
    fn cover(&mut self, screen: i32, copy: bool) -> Option<i32> {
        let canvas = &self.stage.screens.get(&screen)?.canvas;
        let mut own = Surface::new(canvas.width, canvas.height, 32)?;
        let view = self.stage.screens.get(&screen)?.view.as_ref()?;
        own.fill(view.colour, None);
        if copy && let Some(source) = self.stage.surfaces.get(&view.background) {
            let [x, y] = view.offset;
            let from = Rect::new(x, y, x + own.width, y + own.height);
            own.draw(source, Place { from: Some(from), ..Place::default() }, COPY);
        }
        let id = self.hidden(own);
        self.view_of(screen)?.cover = id;
        Some(id)
    }
    fn uncover(&mut self, screen: i32, cover: i32) {
        if let Some(view) = self.view_of(screen)
            && view.cover == cover
        {
            view.cover = 0;
        }
        self.stage.surfaces.remove(&cover);
    }

    /// Where a zoom looks, as left, top, width and height of the background.
    fn zoomed(&self, screen: i32, at: [i32; 2], zoom: f64) -> Option<[i32; 4]> {
        let ground = self.ground_of(screen).filter(|_| zoom != 0.0)?;
        let mut out = [0; 4];
        for n in 0..2 {
            let mut size = (f64::from(ground.screen[n]) / zoom) as i32;
            let mut from = (at[n] - (size >> 1)).max(0);
            if from + size > ground.own[n] {
                from = ground.own[n] - size;
                if from < 0 {
                    (from, size) = (0, ground.own[n]);
                }
            }
            (out[n], out[n + 2]) = (from, size);
        }
        Some(out)
    }
    fn look_at(&mut self, screen: i32, [x, y, w, h]: [i32; 4]) {
        let Some(canvas) = self.stage.screens.get(&screen).map(|s| [s.canvas.width, s.canvas.height]) else { return };
        if let Some(view) = self.view_of(screen) {
            view.bend = Some(Bend::Part { at: [0; 2], size: canvas, from: Rect::new(x, y, x + w, y + h) });
        }
    }

    /// `[name, …]`: usual values, or the end of an effect at once.
    pub fn effect_now(&mut self, a: &Args) -> Answer {
        let name = self.text(a[0])?;
        let float = |player: &Self, at: i32| -> Result<f64> {
            Ok(if at == 0 { 0.0 } else { crate::memory::float_prefix(&player.text(at)?) })
        };
        match name.as_str() {
            "sp_move" if a[1] == 0 => {
                self.effects.insert(name, a[2..].to_vec());
            }
            "sp_move" => {
                let Some(ground) = self.layer_ground(a[2]) else { return Ok(1) };
                let at = self.stage.layers.get(&a[2]).map_or([0; 2], |layer| layer.at);
                let Some(path) = Path::parse(&self.text(a[3])?, ground, at) else { return Ok(2) };
                if let Some(layer) = self.stage.layers.get_mut(&a[2]) {
                    layer.at = path.end;
                }
                self.set(a[4], path.end[0])?;
                self.set(a[5], path.end[1])?;
                self.set(a[6], path.opacity.map_or(-1, i32::from))?;
                self.set(a[7], path.order.map_or(0, |front| 2 - i32::from(front)))?;
            }
            "bg_move" => {
                let Some(ground) = self.ground_of(a[1]) else { return Ok(-1) };
                let at = self.view_of(a[1]).map_or([0; 2], |view| view.offset);
                let Some(path) = Path::parse(&self.text(a[2])?, ground, at) else { return Ok(2) };
                if let Some(view) = self.view_of(a[1]) {
                    view.offset = path.end;
                }
                self.set(a[3], path.end[0])?;
                self.set(a[4], path.end[1])?;
            }
            "bg_zoom" => {
                let zoom = float(self, a[4])?;
                let Some(part) = self.zoomed(a[1], [a[2], a[3]], zoom) else { return Ok(2) };
                for (at, value) in a[5..9].iter().zip(part) {
                    self.set(*at, value)?;
                }
                self.look_at(a[1], part);
            }
            "bg_blur" => {
                let (zoom, angle) = (float(self, a[4])?, float(self, a[5])?);
                let Some(ground) = self.ground_of(a[1]) else { return Ok(2) };
                if zoom == 0.0 {
                    return Ok(1);
                }
                let whole = |n: f64| (n + 0.5) as i32;
                let (x, y) = (f64::from(a[2]), f64::from(a[3]));
                let out = if angle == 0.0 {
                    let size = ground.own.map(|n| whole(f64::from(n) / zoom));
                    let out = [whole(x - x / zoom), whole(y - y / zoom), size[0], size[1]];
                    if size[0] <= 0 || size[1] <= 0 {
                        return Ok(4);
                    }
                    self.look_at(a[1], out);
                    out
                } else {
                    let turned = (angle * -512.0) as i32;
                    let (sin, cos) = turn(turned);
                    let Some(view) = self.view_of(a[1]) else { return Ok(2) };
                    let (x, y) = (x - f64::from(view.pivot[0]), y - f64::from(view.pivot[1]));
                    let at = [
                        (x - (y * sin + x * cos) * zoom) as i32,
                        ((x * sin - y * cos - 1.0) * zoom + y) as i32,
                    ];
                    view.bend = (zoom > 0.0).then_some(Bend::Turn { at, angle: turned, zoom });
                    [at[0], at[1], turned, 0]
                };
                for (at, value) in a[6..10].iter().zip(out) {
                    self.set(*at, value)?;
                }
            }
            _ => {
                self.effects.insert(name, a[1..].to_vec());
            }
        }
        Ok(0)
    }

    /// `[screen, name, …]` starts an effect; answers its number.
    pub fn start_effect(&mut self, a: &Args) -> Answer {
        let screen = a[0];
        if self.stage.screens.get(&screen).is_none_or(|s| s.view.is_none()) {
            return Ok(0);
        }
        let name = self.text(a[1])?;
        let p: [i32; 18] = std::array::from_fn(|n| a[n + 2]);
        let Some(kind) = self.effect(screen, &name, &p)? else { return Ok(0) };
        let id = self.handle();
        self.shows.list.insert(id, Effect { screen, clock: Clock::default(), kind });
        Ok(id)
    }
    fn effect(&mut self, screen: i32, name: &str, p: &[i32; 18]) -> Answer<Option<Kind>> {
        let float = |player: &Self, at: i32, usual: f64| -> Result<f64> {
            Ok(if at == 0 { usual } else { crate::memory::float_prefix(&player.text(at)?) })
        };
        Ok(Some(match name {
            "sp_move" => {
                let Some(ground) = self.layer_ground(p[0]) else { return Ok(None) };
                let at = self.stage.layers.get(&p[0]).map_or([0; 2], |layer| layer.at);
                let Some(path) = Path::parse(&self.text(p[1])?, ground, at) else { return Ok(None) };
                if p[2] == 0 {
                    self.end_path(p[0], &path);
                    return Ok(None);
                }
                Kind::Layer { layer: p[0], run: Run::new(path, p[2]) }
            }
            "bg_move" => {
                let Some(ground) = self.ground_of(screen) else { return Ok(None) };
                let Some(view) = self.view_of(screen) else { return Ok(None) };
                let at = view.offset;
                let Some(path) = Path::parse(&self.text(p[0])?, ground, at) else { return Ok(None) };
                if p[1] == 0 {
                    if let Some(view) = self.view_of(screen) {
                        view.offset = path.end;
                    }
                    return Ok(None);
                }
                let mut kept = None;
                if given(p[2]).is_some() && p[3] != 0 {
                    // The whole picture moves, with everything on it.
                    let overlay = p[4] != 0;
                    let Some(mut picture) = Surface::new(ground.screen[0], ground.screen[1], 32) else { return Ok(None) };
                    self.stage.compose(screen, &mut picture, Pick::All, overlay);
                    let picture = self.hidden(picture);
                    if let Some(view) = self.view_of(screen) {
                        kept = Some((view.clone(), picture));
                        (view.background, view.hide_own, view.bend) = (picture, true, None);
                        view.hide_overlay |= overlay;
                    }
                }
                Kind::Move { run: Run::new(path, p[1]), kept }
            }
            "bg_zoom" => {
                let zoom = float(self, p[2], 0.0)?;
                let Some(to) = self.zoomed(screen, [p[0], p[1]], zoom) else { return Ok(None) };
                if p[4] == 0 {
                    self.look_at(screen, to);
                    return Ok(None);
                }
                let ease = float(self, p[3], 0.0)?;
                let Some(ground) = self.ground_of(screen) else { return Ok(None) };
                let Some(view) = self.view_of(screen) else { return Ok(None) };
                let from = match view.bend {
                    Some(Bend::Part { from, .. }) => [from.left, from.top, from.width(), from.height()],
                    _ => [view.offset[0], view.offset[1], ground.screen[0], ground.screen[1]],
                };
                Kind::Zoom { from, to, ms: p[4], ease }
            }
            "bg_rot" => {
                let zoom = float(self, p[3], 0.0)?;
                let ease = float(self, p[4], 0.0)?;
                let Some(view) = self.view_of(screen).filter(|_| zoom != 0.0) else { return Ok(None) };
                let to = ([p[0], p[1], p[2]], zoom);
                if p[5] == 0 {
                    view.bend = Some(Bend::Turn { at: [p[0], p[1]], angle: p[2], zoom });
                    return Ok(None);
                }
                let from = match view.bend {
                    Some(Bend::Turn { at, angle, zoom }) => ([at[0], at[1], angle], zoom),
                    _ => ([0; 3], 1.0),
                };
                Kind::Turn { from, to, ms: p[5], ease }
            }
            "bg_rast" => {
                let clear = p[6] != 0;
                let Some(cover) = self.cover(screen, !clear) else { return Ok(None) };
                let swell = Swell::new(p[0], p[3], p[4], p[5]);
                Kind::Rows { cover, length: p[1].max(1), period: p[2].max(1), clear, swell }
            }
            "bg_haze" => {
                let Some(waves) = waypoints(&self.text(p[0])?) else { return Ok(None) };
                let length = p[1].clamp(1, 65_536);
                let table = (0..length).map(|n| {
                    let n = f64::from(512 * n / length);
                    let sum: f64 = waves.iter().map(|[turns, start, high]| high * turn((start + turns * n) as i32).1).sum();
                    sum / waves.len() as f64
                });
                let (table, clear) = (table.collect(), p[6] != 0);
                let Some(cover) = self.cover(screen, !clear) else { return Ok(None) };
                let swell = Swell::new(512, p[3], p[4], p[5]);
                Kind::Haze { cover, table, period: p[2].max(1), clear, swell }
            }
            "bg_blur" => {
                let (way, n) = if p[0] != 0 {
                    let points = waypoints(&self.text(p[0])?).filter(|points| points.len() > 1);
                    let Some(points) = points else { return Ok(None) };
                    (Way::Points(points, p[1] != 0), 2)
                } else {
                    let angle = [float(self, p[4], 0.0)?, float(self, p[6], 0.0)?].map(|n| (n * -512.0) as i32);
                    let zoom = [float(self, p[3], 1.0)?, float(self, p[5], 1.0)?];
                    (Way::Turn { at: [p[1], p[2]], zoom, angle }, 7)
                };
                let o = |i: usize| p.get(n + i).copied().unwrap_or(0);
                let ease = float(self, o(2), 0.0)?;
                let source = if o(3) != 0 {
                    let name = self.text(o(3))?;
                    let Some(picture) = self.files.picture(&name, 32)? else { return Ok(None) };
                    (*picture).clone()
                } else {
                    let Some(view) = self.view_of(screen) else { return Ok(None) };
                    let background = view.background;
                    let Some(own) = self.stage.surfaces.get(&background) else { return Ok(None) };
                    Surface { alpha: false, ..own.clone() }
                };
                let mut source = source;
                for (n, down) in [(4, false), (5, true)] {
                    if o(n) != 0 {
                        source.mirror(!down, None);
                    }
                }
                let source = self.hidden(source);
                let cover = if o(6) != 0 {
                    self.view_of(screen).map_or(0, |view| view.background)
                } else {
                    let Some(cover) = self.cover(screen, true) else { return Ok(None) };
                    cover
                };
                Kind::Blur {
                    cover,
                    source,
                    way,
                    ms: o(0).max(1),
                    opacity: o(1) as u8,
                    smooth: o(7) & 255 != 0,
                    ease,
                    every: o(8).max(0) as u64,
                    last: None,
                    close: o(9) != 0,
                    state: u8::from(o(9) != 0),
                }
            }
            "bg_anime" => {
                let folder = if p[1] == 0 { return Ok(None) } else { self.text(p[1])? };
                let Some(script) = self.shows.scripts.get(&p[0]) else { return Ok(None) };
                let [w, h] = script.size;
                let mut anime = Anime {
                    sheet: p[0],
                    folder: folder.trim_end_matches(['\\', '/']).to_owned(),
                    cover: 0,
                    step: 0,
                    since: None,
                    loops: p[4] & 255 != 0,
                    state: 0,
                    mark: None,
                    leave: false,
                };
                if p[2] >= 0 {
                    anime.seek(script, p[2], p[3]);
                    self.anime_ready(&anime, true)?;
                }
                let Some(cover) = Surface::new(w, h, 32) else { return Ok(None) };
                anime.cover = self.hidden(cover);
                if p[2] >= 0 && p[5] != 0 {
                    self.anime_play(screen, &mut anime)?;
                }
                Kind::Anime(anime)
            }
            "quake" => {
                let Some(view) = self.view_of(screen) else { return Ok(None) };
                let home = view.offset;
                if p[0] == 0 || p[6] == 0 {
                    return Ok(None);
                }
                let ms = (p[0] != -1).then_some(p[0] as u32);
                let reach = [f64::from(p[2]), f64::from(p[3])];
                Kind::Shake { home, ms, cycles: p[1], reach, rest: float(self, p[4], 0.0)?, turn: false }
            }
            "noise" => {
                let Some(source) = self.files.picture("sys/noise.elg", 32)? else { return Ok(None) };
                let Some(canvas) = self.stage.screens.get(&screen).map(|s| [s.canvas.width, s.canvas.height]) else {
                    return Ok(None);
                };
                let shown = [p[2] != 0, p[3] != 0];
                let Some(surface) = Surface::new(canvas[0], canvas[1], 32) else { return Ok(None) };
                let surface = self.hidden(surface);
                let layers = self.pair(screen, surface, None, p[1], p[0] as u8);
                self.show_pair(layers, shown);
                Kind::Noise { source, surface, layers, shown, last: None }
            }
            "paper" => self.start_fall(screen, Fall::Paper, p)?,
            "light" => self.start_fall(screen, Fall::Light, p)?,
            "snow" => self.start_fall(screen, Fall::Snow, p)?,
            "rain" => self.start_fall(screen, Fall::Rain, p)?,
            _ => return Err(anyhow::anyhow!("unknown Lucifen effect {name}").into()),
        }))
    }

    /// Two layers of a picture: in the screen's own list and above it.
    fn pair(&mut self, screen: i32, surface: i32, part: Option<Rect>, priority: i32, opacity: u8) -> [i32; 2] {
        [Home::Own(screen), Home::Overlay(screen)].map(|home| {
            let Some(source) = self.stage.surfaces.get(&surface) else { return 0 };
            let Some(layer) = Layer::picture(surface, source, part, [0; 2], i32::MIN) else { return 0 };
            self.place_layer(home, Layer { opacity, ..layer }, priority)
        })
    }
    fn place_layer(&mut self, home: Home, layer: Layer, priority: i32) -> i32 {
        let id = self.handle();
        self.stage.layers.insert(id, layer);
        self.stage.add(home, Entry { layer: id, priority: priority as u32, group: 0 }, true);
        id
    }
    fn show_pair(&mut self, layers: [i32; 2], shown: [bool; 2]) {
        for (id, shown) in layers.into_iter().zip(shown) {
            if let Some(layer) = self.stage.layers.get_mut(&id) {
                layer.visible = shown;
            }
        }
    }

    /// `[count, priority, step, scattered, own, above]`
    fn start_fall(&mut self, screen: i32, sort: Fall, p: &[i32; 18]) -> Answer<Kind> {
        let (file, kinds, cells, middle, _) = sort.shape();
        let mut pictures = vec![];
        if !file.is_empty() {
            let mut own = vec![];
            for n in 0..kinds {
                let name = file.replace("{}", &n.to_string());
                own.push(self.files.picture(&name, 32)?.with_context(|| format!("no file {name}"))?);
            }
            pictures = own.into_iter().map(|own| self.hidden((*own).clone())).collect();
        }
        let shown = [p[4] != 0, p[5] != 0];
        let mut flakes = vec![];
        for _ in 0..p[0].clamp(0, 10_000) {
            let kind = (self.system.fraction() * f64::from(kinds)) as i32;
            let mut chance = || self.system.fraction();
            let k = f64::from(kind);
            let (speed, sway) = match sort {
                Fall::Paper => {
                    let heavy = if kind >= 4 { 4.3 } else { 0.0 };
                    ([0.0, chance() * 4.0 + heavy + k * 0.8 + 7.9], chance())
                }
                Fall::Light => {
                    let side = chance() * 0.2 + k * 0.8 + 1.9;
                    let side = if chance() < 0.5 { -side } else { side };
                    ([side, -(chance() * 2.0 + k * 0.8 + 1.9)], chance())
                }
                Fall::Snow => ([0.0, chance() * 0.6 + k * 2.4 + 5.7], chance()),
                Fall::Rain => ([0.0, 225.0 - 30.0 * k + chance() * 15.0], 0.0),
            };
            let priority = p[1] + p[2] * (middle - kind);
            let (layers, size) = match pictures.get(kind as usize) {
                Some(surface) => {
                    let whole = self.size_of(*surface);
                    let size = [whole[0] / cells, whole[1]];
                    let part = Rect::new(0, 0, size[0], size[1]);
                    (self.pair(screen, *surface, Some(part), priority, 255), size)
                }
                None => {
                    let size = [1, ((1.0 - k * 0.1) * 200.0) as i32];
                    let colour = ((0x82 - 0x14 * kind) << 24) | 0xA0_AAEB;
                    let layers = [Home::Own(screen), Home::Overlay(screen)]
                        .map(|home| self.place_layer(home, Layer::solid(size, colour, [0; 2], i32::MIN), priority));
                    (layers, size)
                }
            };
            flakes.push(Flake { layers, size, speed, sway, at: [0.0; 2], cell: 0, phase: 0, falls: false });
        }
        let canvas = self.stage.screens.get(&screen).map_or([0; 2], |s| [s.canvas.width, s.canvas.height]);
        let scattered = p[3] != 0;
        for (n, flake) in flakes.iter_mut().enumerate() {
            if scattered || n == 0 {
                self.drop_flake(flake, sort, canvas, shown, scattered);
            }
        }
        Ok(Kind::Fall { sort, flakes, pictures, shown, stops: false, last: None })
    }
    fn drop_flake(&mut self, flake: &mut Flake, sort: Fall, [w, h]: [i32; 2], shown: [bool; 2], scattered: bool) {
        let mut chance = || self.system.fraction();
        flake.at[0] = f64::from(w) * chance();
        let along = if scattered { f64::from(h) * chance() } else { 0.0 };
        flake.at[1] = if sort == Fall::Light { f64::from(h) - along } else { along - f64::from(flake.size[1]) };
        flake.cell = (chance() * f64::from(sort.shape().2)) as i32;
        flake.phase = (chance() * 510.0) as i32;
        flake.falls = true;
        self.show_pair(flake.layers, shown);
        self.put_flake(flake, sort);
    }
    fn put_flake(&mut self, flake: &Flake, sort: Fall) {
        for id in flake.layers {
            let Some(layer) = self.stage.layers.get_mut(&id) else { continue };
            layer.at = flake.at.map(|n| n as i32);
            if let Body::Picture(p) = &mut layer.body {
                let x = flake.cell * flake.size[0];
                p.part = Rect::new(x, 0, x + flake.size[0], flake.size[1]);
            }
            if sort == Fall::Light {
                layer.opacity = flake.phase.min(510 - flake.phase).clamp(0, 255) as u8;
            }
        }
    }
    /// One step of everything that falls. True when all of it is gone.
    fn tick_fall(&mut self, screen: i32, sort: Fall, flakes: &mut [Flake], shown: [bool; 2], stops: bool) -> bool {
        let canvas = self.stage.screens.get(&screen).map_or([0; 2], |s| [s.canvas.width, s.canvas.height]);
        let (_, _, cells, _, [most, bend, turn]) = sort.shape();
        let mut gone = 0;
        for flake in flakes.iter_mut() {
            if !flake.falls {
                if stops {
                    gone += 1;
                } else if self.system.fraction() < if matches!(sort, Fall::Snow | Fall::Rain) { 0.002 } else { 0.1 } {
                    self.drop_flake(flake, sort, canvas, shown, false);
                }
                continue;
            }
            flake.at[0] += flake.speed[0];
            flake.at[1] += flake.speed[1];
            flake.speed[0] = (flake.speed[0] + flake.sway).clamp(-most, most);
            flake.sway = (flake.sway + (self.system.fraction() - 0.5) * turn).clamp(-bend, bend);
            let past = if sort == Fall::Light {
                flake.at[1] < -f64::from(flake.size[1])
            } else {
                flake.at[1] >= f64::from(canvas[1])
            };
            if past && stops {
                flake.falls = false;
                gone += 1;
            } else if past {
                flake.at[0] = f64::from(canvas[0]) * self.system.fraction();
                flake.at[1] = match sort {
                    Fall::Light => f64::from(canvas[1]),
                    Fall::Rain => -f64::from(flake.size[1]) * self.system.fraction(),
                    _ => -f64::from(flake.size[1]),
                };
            }
            flake.cell = (flake.cell + 1) % cells;
            flake.phase = if flake.phase + 32 >= 510 { 0 } else { flake.phase + 32 };
            self.put_flake(flake, sort);
        }
        stops && gone == flakes.len()
    }

    pub fn tick_effects(&mut self) -> Result<()> {
        let now = self.now;
        let ids: Vec<i32> = self.shows.list.iter().filter(|(_, e)| e.clock.running()).map(|(id, _)| *id).collect();
        for id in ids {
            // A layer that is gone takes its effect along.
            let Some(mut effect) = self.shows.list.remove(&id) else { continue };
            let time = effect.clock.elapsed(now);
            let over = match self.tick_effect(&mut effect, time) {
                Ok(over) => over,
                Err(Halt::Wait) => false,
                Err(Halt::Fail(error)) => return Err(error),
            };
            if over { self.close_effect(effect) } else { drop(self.shows.list.insert(id, effect)) }
        }
        Ok(())
    }
    fn tick_effect(&mut self, effect: &mut Effect, time: u64) -> Answer<bool> {
        let screen = effect.screen;
        if !self.stage.screens.contains_key(&screen) {
            return Ok(true);
        }
        let part = |ms: i32, power: f64| ease(time as f64, f64::from(ms), power) / f64::from(ms);
        Ok(match &mut effect.kind {
            Kind::Layer { layer, run } => {
                let id = *layer;
                let Some(at) = self.stage.layers.get(&id).map(|layer| layer.at) else { return Ok(true) };
                let tick = run.tick(time, at);
                for front in tick.order {
                    self.order_layer(id, front);
                }
                if let Some(layer) = self.stage.layers.get_mut(&id) {
                    layer.at = tick.at.unwrap_or(layer.at);
                    layer.opacity = tick.opacity.unwrap_or(layer.opacity);
                }
                tick.over
            }
            Kind::Move { run, .. } => {
                let Some(view) = self.view_of(screen) else { return Ok(true) };
                let tick = run.tick(time, view.offset);
                view.offset = tick.at.unwrap_or(view.offset);
                tick.over
            }
            Kind::Zoom { from, to, ms, ease } => {
                if time >= *ms as u64 {
                    return Ok(true);
                }
                let t = part(*ms, *ease);
                let now = std::array::from_fn(|n| (f64::from(to[n] - from[n]) * t + f64::from(from[n])) as i32);
                self.look_at(screen, now);
                false
            }
            Kind::Turn { from, to, ms, ease } => {
                if time >= *ms as u64 {
                    return Ok(true);
                }
                let t = part(*ms, *ease);
                let [x, y, angle] =
                    std::array::from_fn(|n| (f64::from(to.0[n] - from.0[n]) * t + f64::from(from.0[n])) as i32);
                let zoom = (to.1 - from.1) * t + from.1;
                if let Some(view) = self.view_of(screen) {
                    view.bend = Some(Bend::Turn { at: [x, y], angle, zoom });
                }
                false
            }
            Kind::Rows { cover, length, period, clear, swell } => {
                let Some(level) = swell.level(time) else { return Ok(true) };
                let phase = (time % *period as u64 * 512 / *period as u64) as f64;
                let step = 512.0 / f64::from(*length);
                self.redraw(screen, *cover, *clear, |y| {
                    let swing = turn((phase + f64::from(y) * step) as i32).0;
                    [-((f64::from(level) * swing).floor() as i32), y]
                });
                false
            }
            Kind::Haze { cover, table, period, clear, swell } => {
                let Some(level) = swell.level(time) else { return Ok(true) };
                let count = table.len();
                let start = (count as u64 * (time % *period as u64) / *period as u64) as usize;
                self.redraw(screen, *cover, *clear, |y| {
                    let by = (table[(start + y as usize) % count] as i32 * level) >> 9;
                    [by, y + by]
                });
                false
            }
            Kind::Blur { cover, source, way, ms, opacity, smooth, ease, every, last, close, state } => {
                if *state == 2 || last.is_some_and(|last| time < last + (*every).max(1)) || time < 16 {
                    return Ok(false);
                }
                *last = Some(time);
                let t = if time >= *ms as u64 { 1.0 } else { part(*ms, *ease) };
                self.smear(*cover, *source, way, t, *opacity, *smooth);
                if time >= *ms as u64 {
                    if *close {
                        return Ok(true);
                    }
                    *state = 2;
                }
                false
            }
            Kind::Anime(anime) => {
                if anime.state == 1 {
                    let since = *anime.since.get_or_insert(time);
                    self.anime_step(anime, time, time - since)?;
                }
                false
            }
            Kind::Shake { home, ms, cycles, reach, rest, turn: side } => {
                let left = match ms {
                    None => 1.0,
                    Some(ms) => {
                        if time >= u64::from(*ms) {
                            return Ok(true);
                        }
                        1.0 - (1.0 - *rest) * (time as f64 / f64::from(*ms))
                    }
                };
                let by = match (*cycles, *ms) {
                    (1.., Some(ms)) => {
                        let swing = turn((f64::from(*cycles) * 512.0 * (time as f64 / f64::from(ms))) as i32).0;
                        reach.map(|n| n * swing * left)
                    }
                    _ => {
                        let mut chance = || self.system.fraction();
                        // The longer way changes sides each time.
                        let long = if *side { 1.0 } else { -1.0 };
                        let by = if reach[0] == reach[1] {
                            [chance() - 0.5, chance() - 0.5]
                        } else if reach[0] < reach[1] {
                            [chance() - 0.5, chance() * long]
                        } else {
                            [chance() * long, chance() - 0.5]
                        };
                        [by[0] * reach[0] * left, by[1] * reach[1] * left]
                    }
                };
                *side = !*side;
                let at = [home[0] + by[0] as i32, home[1] + by[1] as i32];
                if let Some(view) = self.view_of(screen) {
                    view.offset = at;
                }
                false
            }
            Kind::Noise { source, surface, last, .. } => {
                if last.is_some_and(|last| time < last + 100) {
                    return Ok(false);
                }
                *last = Some(time);
                let count = i64::from(source.width) * i64::from(source.height);
                let mut at = (self.system.fraction() * count as f64) as i64;
                if let Some(to) = self.stage.surfaces.get_mut(surface) {
                    for y in 0..to.height {
                        for x in 0..to.width {
                            let from = [(at % i64::from(source.width)) as i32, (at / i64::from(source.width)) as i32];
                            to.put(x, y, source.sample(from[0], from[1]).colour);
                            at = if at + 1 >= count { 0 } else { at + 1 };
                        }
                    }
                    to.version += 1;
                }
                false
            }
            Kind::Fall { sort, flakes, shown, stops, last, .. } => {
                if last.is_some_and(|last| time < last + 80) {
                    return Ok(false);
                }
                *last = Some(time);
                self.tick_fall(screen, *sort, flakes, *shown, *stops)
            }
        })
    }
    fn redraw(&mut self, screen: i32, cover: i32, clear: bool, place: impl Fn(i32) -> [i32; 2]) {
        let Some(view) = self.view_of(screen).map(|view| view.clone()) else { return };
        let Some(mut to) = self.stage.surfaces.remove(&cover) else { return };
        if let Some(from) = self.stage.surfaces.get(&view.background) {
            let empty = clear.then(|| crate::surface::rgba(view.colour));
            rows(&mut to, from, view.offset, empty, place);
        }
        self.stage.surfaces.insert(cover, to);
    }
    fn smear(&mut self, cover: i32, source: i32, way: &Way, t: f64, opacity: u8, smooth: bool) {
        let Some(mut to) = self.stage.surfaces.remove(&cover) else { return };
        if let Some(from) = self.stage.surfaces.get(&source) {
            let kernel = Kernel::Mode { mode: if from.alpha { 2 } else { 1 }, opacity, hold_alpha: false };
            let (at, zoom, angle) = match way {
                Way::Turn { at, zoom, angle } => (
                    at.map(f64::from),
                    (zoom[1] - zoom[0]) * t + zoom[0],
                    (f64::from(angle[1] - angle[0]) * t + f64::from(angle[0])) as i32,
                ),
                Way::Points(points, curved) => {
                    let place = f64::from(points.len() as u32 - 1) * t;
                    let n = (place as usize).min(points.len() - 2);
                    let s = place - n as f64;
                    let mut out: [f64; 3] = std::array::from_fn(|i| (points[n + 1][i] - points[n][i]) * s + points[n][i]);
                    if *curved && points.len() > 2 {
                        for (i, out) in out.iter_mut().take(2).enumerate() {
                            let values: Vec<f64> = points.iter().map(|p| p[i]).collect();
                            *out = crate::motion::spline_at(&values, n, s);
                        }
                    }
                    ([out[0].trunc(), out[1].trunc()], out[2], 0)
                }
            };
            if let Some(map) = Mapping::turned(at, at, angle, zoom) {
                let whole = to.bounds();
                to.warp(from, from.bounds(), whole, |x, y| Some(map.at(x, y)), smooth, kernel);
            }
        }
        self.stage.surfaces.insert(cover, to);
    }

    /// Ends an effect and leaves what it was to lead to.
    fn close_effect(&mut self, effect: Effect) {
        let screen = effect.screen;
        let mut layers = vec![];
        match effect.kind {
            Kind::Layer { layer, run } => {
                if run.at < run.path.steps.len() {
                    self.end_path(layer, &run.path);
                }
            }
            Kind::Move { run, kept } => {
                if let Some(view) = self.view_of(screen) {
                    if let Some((old, picture)) = &kept {
                        if view.background == *picture {
                            view.background = old.background;
                        }
                        (view.hide_own, view.hide_overlay, view.bend) = (old.hide_own, old.hide_overlay, old.bend);
                    }
                    view.offset = run.path.end;
                }
                if let Some((_, picture)) = kept {
                    self.stage.surfaces.remove(&picture);
                }
            }
            Kind::Zoom { to, .. } => self.look_at(screen, to),
            Kind::Turn { to: ([x, y, angle], zoom), .. } => {
                if let Some(view) = self.view_of(screen) {
                    view.bend = (zoom > 0.0).then_some(Bend::Turn { at: [x, y], angle, zoom });
                }
            }
            Kind::Rows { cover, .. } | Kind::Haze { cover, .. } => self.uncover(screen, cover),
            Kind::Blur { cover, source, .. } => {
                if self.view_of(screen).is_none_or(|view| view.background != cover) {
                    self.uncover(screen, cover);
                }
                self.stage.surfaces.remove(&source);
            }
            Kind::Anime(anime) => self.anime_off(screen, &anime),
            Kind::Shake { home, .. } => {
                if let Some(view) = self.view_of(screen) {
                    view.offset = home;
                }
            }
            Kind::Noise { surface, layers: own, .. } => {
                layers.extend(own);
                self.stage.surfaces.remove(&surface);
            }
            Kind::Fall { flakes, pictures, .. } => {
                layers.extend(flakes.iter().flat_map(|flake| flake.layers));
                for picture in pictures {
                    self.stage.surfaces.remove(&picture);
                }
            }
        }
        for layer in layers {
            self.stage.detach(layer);
            self.stage.layers.remove(&layer);
        }
    }
    pub fn end_effect(&mut self, id: i32) -> bool {
        self.shows.list.remove(&id).map(|effect| self.close_effect(effect)).is_some()
    }
    pub fn end_effects(&mut self, sort: i32) {
        let ids: Vec<i32> =
            self.shows.list.iter().filter(|(_, e)| sort == -1 || e.sort() == sort).map(|(id, _)| *id).collect();
        for id in ids {
            self.end_effect(id);
        }
    }
    pub fn hold_effects(&mut self, id: i32, sort: i32, pause: bool) -> bool {
        let mut any = false;
        for (own, effect) in &mut self.shows.list {
            if (id == -1 || *own == id) && (sort == -1 || effect.sort() == sort) {
                any = true;
                if pause { effect.clock.pause(self.now) } else { effect.clock.resume(self.now) }
            }
        }
        any
    }

    /// `[effect, …]` changes a running effect.
    pub fn change_effect(&mut self, a: &Args) -> Answer {
        let Some(mut effect) = self.shows.list.remove(&a[0]) else { return Ok(-1) };
        let screen = effect.screen;
        let mut over = false;
        let done = match &mut effect.kind {
            Kind::Rows { swell, .. } | Kind::Haze { swell, .. } => Ok(swell.stop()),
            Kind::Blur { cover, source, way, opacity, smooth, close, state, .. } => {
                if *close {
                    over = true;
                } else {
                    self.smear(*cover, *source, way, 1.0, *opacity, *smooth);
                    *state = 2;
                }
                Ok(0)
            }
            Kind::Anime(anime) => self.anime_change(screen, anime, a),
            Kind::Noise { layers, shown, .. } => {
                *shown = [a[1] != 0, a[2] != 0];
                self.show_pair(*layers, *shown);
                Ok(1)
            }
            Kind::Fall { flakes, shown, stops, .. } => {
                if a[1] == 0 {
                    *stops = true;
                } else {
                    *shown = [a[2] != 0, a[3] != 0];
                    for flake in flakes.iter() {
                        self.show_pair(flake.layers, shown.map(|shown| shown && flake.falls));
                    }
                }
                Ok(1)
            }
            _ => Ok(-2),
        };
        if over {
            self.close_effect(effect);
        } else {
            self.shows.list.insert(a[0], effect);
        }
        done
    }
    /// `[effect, …]` asks about a running effect.
    pub fn ask_effect(&mut self, a: &Args) -> Answer {
        let Some(effect) = self.shows.list.get(&a[0]) else { return Ok(-1) };
        let values: Vec<i32> = match &effect.kind {
            Kind::Layer { run, .. } => {
                let end = &run.path;
                let order = end.order.map_or(0, |front| 2 - i32::from(front));
                vec![end.end[0], end.end[1], end.opacity.map_or(-1, i32::from), order]
            }
            Kind::Move { run, .. } => run.path.end.to_vec(),
            Kind::Zoom { to, .. } => to.to_vec(),
            Kind::Rows { swell, .. } | Kind::Haze { swell, .. } => return Ok(swell.state.into()),
            Kind::Blur { state, .. } => return Ok((*state).into()),
            Kind::Anime(anime) => {
                return Ok(self.shows.scripts.get(&anime.sheet).map_or(-1, |script| anime.ask(script, a[1])));
            }
            _ => return Ok(-2),
        };
        for (at, value) in a[1..].iter().zip(values) {
            self.set(*at, value)?;
        }
        Ok(0)
    }

    // Backgrounds that play.

    /// Loads the picture of the present step, and the next ones ahead.
    fn anime_ready(&mut self, anime: &Anime, wait: bool) -> Answer<()> {
        let Some(script) = self.shows.scripts.get(&anime.sheet) else { return Ok(()) };
        let names: Vec<String> = script.frames[anime.step..]
            .iter()
            .filter_map(|frame| script.names.get(usize::try_from(frame.picture).ok()?))
            .take(6)
            .map(|name| format!("{}\\{name}", anime.folder))
            .collect();
        for (n, name) in names.iter().enumerate() {
            match self.files.picture(name, 32) {
                Err(Halt::Wait) if n > 0 || !wait => {}
                done => drop(done?),
            }
        }
        Ok(())
    }
    /// Shows the present step, following commands on the way.
    fn anime_show(&mut self, anime: &mut Anime) -> Answer<()> {
        let mut turned = false;
        loop {
            let Some(script) = self.shows.scripts.get(&anime.sheet) else { return Ok(()) };
            let Some(frame) = script.frames.get(anime.step).filter(|_| anime.step + 1 < script.frames.len()) else {
                if anime.loops && !turned {
                    (anime.step, anime.mark, turned) = (0, None, true);
                    continue;
                }
                anime.state = 0;
                return Ok(());
            };
            if frame.picture >= 0 {
                let name = script.names.get(frame.picture as usize).context("animation picture number")?;
                let (name, at) = (format!("{}\\{name}", anime.folder), frame.at);
                self.anime_ready(anime, false)?;
                let picture = self.files.picture(&name, 32)?;
                if let Some(picture) = picture
                    && let Some(to) = self.stage.surfaces.get_mut(&anime.cover)
                {
                    to.draw(&picture, Place { at, ..Place::default() }, if picture.alpha { Kernel::Mode { mode: 2, opacity: 255, hold_alpha: false } } else { COPY });
                }
                return Ok(());
            }
            match frame.ms {
                1 => {
                    (anime.mark, anime.leave) = (Some(anime.step), false);
                }
                2 if anime.leave => (anime.mark, anime.leave) = (None, false),
                2 => {
                    if let Some(mark) = anime.mark {
                        anime.step = mark;
                    }
                }
                _ => {}
            }
            anime.step += 1;
        }
    }
    fn anime_play(&mut self, screen: i32, anime: &mut Anime) -> Answer<()> {
        let from = anime.step;
        if let Err(halt) = self.anime_show(anime) {
            anime.step = from;
            return Err(halt);
        }
        if let Some(view) = self.view_of(screen)
            && view.background != anime.cover
        {
            (view.background, view.offset, view.bend) = (anime.cover, [0; 2], None);
        }
        (anime.state, anime.since) = (1, None);
        Ok(())
    }
    fn anime_step(&mut self, anime: &mut Anime, time: u64, passed: u64) -> Answer<()> {
        let Some(script) = self.shows.scripts.get(&anime.sheet) else { return Ok(()) };
        let ms = script.frames.get(anime.step).map_or(0, |frame| frame.ms.max(0)) as u64;
        if ms == 0 || passed < ms {
            return Ok(());
        }
        let from = (anime.step, anime.mark, anime.leave);
        anime.step += 1;
        if let Err(halt) = self.anime_show(anime) {
            (anime.step, anime.mark, anime.leave) = from;
            return Err(halt);
        }
        anime.since = Some(time);
        Ok(())
    }
    fn anime_off(&mut self, screen: i32, anime: &Anime) {
        if let Some(view) = self.view_of(screen)
            && view.background == anime.cover
        {
            (view.background, view.offset) = (0, [0; 2]);
        }
        self.stage.surfaces.remove(&anime.cover);
    }
    fn anime_change(&mut self, screen: i32, anime: &mut Anime, a: &Args) -> Answer {
        match (a[1], anime.state) {
            (0, _) => {
                let Some(script) = self.shows.scripts.get(&anime.sheet) else { return Ok(1) };
                anime.seek(script, a[2], a[3]);
                self.anime_ready(anime, false)?;
            }
            (1, -1) => self.anime_play(screen, anime)?,
            (2, 1) => anime.state = 2,
            (3, 2) => (anime.state, anime.since) = (1, None),
            (4, _) => {
                (anime.state, anime.mark) = (0, None);
                if let Some(view) = self.view_of(screen)
                    && view.background == anime.cover
                {
                    view.background = 0;
                }
            }
            (5, _) if anime.mark.is_some() => anime.leave = true,
            (0..=5, _) => return Ok(3),
            _ => return Ok(2),
        }
        Ok(0)
    }

    /// Native functions 0x1FE to 0x202.
    pub fn script_call(&mut self, id: u32, a: &Args) -> Answer {
        let one = a[0];
        let load = |player: &mut Self, at: i32| -> Answer<Option<Script>> {
            let name = player.text(at)?;
            let Some(bytes) = player.files.bytes(&name)? else { return Ok(None) };
            Ok(Some(Script::parse(&bytes).with_context(|| name.clone())?))
        };
        match id {
            0x1FE => {
                let Some(script) = load(self, one)? else { return Ok(0) };
                let handle = self.handle();
                self.shows.scripts.insert(handle, script);
                Ok(handle)
            }
            0x1FF | 0x200 => {
                let own = if id == 0x200 { 0 } else { self.machine.memory.get(one as u32)? };
                if id == 0x1FF && own == 0 {
                    return Ok(1);
                }
                self.end_scripts(own);
                if id == 0x200 {
                    self.shows.scripts.clear();
                    return Ok(0);
                }
                let found = self.shows.scripts.remove(&own).is_some();
                if found {
                    self.set(one, 0)?;
                }
                Ok(if found { 0 } else { 2 })
            }
            0x201 => {
                if !self.shows.scripts.contains_key(&one) {
                    return Ok(-2);
                }
                let Some(script) = load(self, a[1])? else { return Ok(1) };
                self.end_scripts(one);
                self.shows.scripts.insert(one, script);
                Ok(0)
            }
            _ => Ok(self.shows.scripts.get(&one).map_or(0, |script| match a[1] {
                0 => script.starts.len() as i32,
                1 => script.frames.len() as i32,
                2 => script.size[0],
                3 => script.size[1],
                _ => 0,
            })),
        }
    }
    /// Ends what plays a script, or any with 0.
    fn end_scripts(&mut self, script: i32) {
        let uses = |e: &Effect| matches!(&e.kind, Kind::Anime(anime) if script == 0 || anime.sheet == script);
        let ids: Vec<i32> = self.shows.list.iter().filter(|(_, e)| uses(e)).map(|(id, _)| *id).collect();
        for id in ids {
            self.end_effect(id);
        }
    }
}

impl Anime {
    fn seek(&mut self, script: &Script, part: i32, step: i32) {
        let part = usize::try_from(part).ok().filter(|part| *part < script.starts.len()).unwrap_or(0);
        self.step = script.starts[part];
        let end = script.starts.get(part + 1).copied().unwrap_or(script.frames.len());
        if let Ok(step) = usize::try_from(step)
            && step > self.step
            && step < end
        {
            self.step = step;
        }
        (self.mark, self.state) = (None, -1);
    }
    fn ask(&self, script: &Script, what: i32) -> i32 {
        let marked = |from: usize, end: usize| {
            for (n, frame) in script.frames[..end.min(script.frames.len())].iter().enumerate().skip(from) {
                if frame.picture < 0 {
                    match frame.ms {
                        ..=0 => return -1,
                        1 => return n as i32,
                        _ => {}
                    }
                }
            }
            -1
        };
        let part = script.part(self.step);
        match what {
            0 => self.state,
            1 => (self.mark.is_some() && !self.leave).into(),
            2 => part as i32,
            3 => self.step as i32,
            4 => marked(self.step + 1, script.frames.len()),
            5 => script.starts[part + 1..].iter().map(|start| marked(*start, script.frames.len())).find(|n| *n >= 0).unwrap_or(-1),
            _ => -1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER: Ground = Ground { screen: [800, 600], own: [200, 500], home: Some([300, 100]) };

    #[test]
    fn programs_lead_to_places() -> Result<()> {
        let path = Path::parse("f i 500 !l c>2 a-1.5 +", LAYER, [10, 20]).context("path")?;
        assert_eq!(path.steps, [
            Go::Order(true),
            Go::Fade(true),
            Go::Time(500),
            Go::Move { rise: [0; 2], dip: [0; 2], by: [-210, 80] },
            Go::Move { rise: [0; 2], dip: [0; 2], by: [550, 0] },
            Go::Ease(Some(-1.5)),
            Go::Move { rise: [0; 2], dip: [0; 2], by: [0, 25] },
        ]);
        assert_eq!((path.end, path.opacity, path.order), ([350, 125], Some(255), Some(true)));
        let ground = Ground { screen: [800, 600], own: [1600, 600], home: None };
        assert_eq!(Path::parse("a0 r", ground, [0; 2]).context("path")?.end, [800, 0]);
        assert!(Path::parse("x", LAYER, [0; 2]).is_none());
        Ok(())
    }

    #[test]
    fn jumps_come_back() {
        let rise = [0, 50];
        assert_eq!(along(0, 100, false, rise, [0; 2], [0; 2]), [0, 0]);
        assert_eq!(along(50, 100, false, rise, [0; 2], [0; 2]), [0, 50]);
        assert_eq!(along(100, 100, false, rise, [0; 2], [10, 0]), [10, 0]);
        assert_eq!(along(100, 100, true, [0; 2], [0; 2], [10, 4]), [10, 4]);
    }

    #[test]
    fn runs_until_the_program_ends() -> Result<()> {
        let path = Path::parse("100 > 200 <", LAYER, [0; 2]).context("path")?;
        let mut run = Run::new(path, 1);
        assert_eq!(run.tick(0, [0; 2]).at, Some([0, 0]));
        assert_eq!(run.tick(100, [0; 2]).at, Some([25, 0]));
        assert_eq!(run.tick(120, [25, 0]).at, Some([25, 0]));
        assert_eq!(run.tick(320, [25, 0]).at, Some([0, 0]));
        assert!(run.tick(330, [0; 2]).over);
        Ok(())
    }
}
