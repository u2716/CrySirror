// SPDX-License-Identifier: MPL-2.0
//! Sprites as the native commands keep them: each has the state that shows
//! and the one being changed, and `draw` puts the second in place of the first.
use crate::{
    files::{Answer, Files, Halt},
    image::{Filter, Sheet, Want},
    letters::Style,
};
use anyhow::{Context, bail};
use crysirror_scene::easing::{Curve, Side, ease};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Channels of animation, by their bits.
pub(crate) mod channel {
    pub const X: usize = 0;
    pub const Y: usize = 1;
    pub const W: usize = 2;
    pub const H: usize = 3;
    pub const RX: usize = 4;
    pub const RY: usize = 5;
    pub const RZ: usize = 6;
    pub const A: usize = 7;
    pub const CELL: usize = 8;
    pub const COLOR: usize = 9;
    pub const MASK: usize = 10;
    pub const IMAGE: usize = 11;
}
use channel::*;
pub(crate) mod state;

/// Sprites that belong to the message window.
const WINDOW: i32 = 3;
const WINDOW_ONLY: i32 = 1;
const STILL: i32 = 0x10;
const FIXED: i32 = 0x20;

/// The native numbers of easing curves, from 0 to 1.
pub(crate) fn curve(code: i32, t: f64) -> f64 {
    let (side, number) = match code {
        1..=10 => (Side::Out, code),
        -10..=-1 => (Side::In, -code),
        11..=20 => (Side::InOut, code - 10),
        -20..=-11 => (Side::OutIn, -code - 10),
        _ => return t,
    };
    ease(Curve::ALL[number as usize - 1], side, t)
}

#[derive(Clone, Debug)]
pub(crate) enum Body {
    /// Nothing that can be seen.
    Empty([i32; 2]),
    Sheet(Arc<Sheet>),
    /// A canvas other sprites are drawn on.
    Group([i32; 2]),
    /// Layers drawn on a canvas in pixels of the large screen.
    Drawn { pixels: [i32; 2], layers: Arc<Vec<Json>> },
    /// A picture of the story as it was some pages ago.
    Past { pixels: [i32; 2], scene: Arc<Vec<(Kept, Arc<Sheet>)>> },
    /// A picture with texts written on it, on a canvas like `Drawn`.
    Lettered { pixels: [i32; 2], under: Arc<Sheet>, layers: Arc<Vec<Json>> },
    Film { asset: String, pixels: [i32; 2], shown: bool },
}

impl Body {
    /// In the units of scripts.
    pub fn size(&self, scale: f64) -> [i32; 2] {
        match self {
            Self::Empty(size) | Self::Group(size) => *size,
            Self::Sheet(sheet) => sheet.size(scale),
            Self::Drawn { pixels, .. } | Self::Past { pixels, .. } | Self::Lettered { pixels, .. } => pixels.map(|n| (f64::from(n) / scale + 0.5) as i32),
            Self::Film { pixels, .. } => *pixels,
        }
    }
    /// Where the picture lies in the file's own coordinates.
    pub fn offset(&self, scale: f64) -> [i32; 2] {
        let Self::Sheet(sheet) = self else { return [0; 2] };
        let unit = if sheet.high { scale } else { 1.0 };
        sheet.offset.map(|n| (f64::from(n) / unit + 0.5).floor() as i32)
    }
    /// Pixels it is drawn with, and how large each is on the screen.
    fn pixels(&self, scale: f64) -> ([f64; 2], f64) {
        match self {
            Self::Empty(size) | Self::Group(size) => (size.map(f64::from), scale),
            Self::Sheet(sheet) => (sheet.pixels.map(f64::from), if sheet.high { 1.0 } else { scale }),
            Self::Drawn { pixels, .. } | Self::Past { pixels, .. } | Self::Lettered { pixels, .. } => (pixels.map(f64::from), 1.0),
            Self::Film { pixels, .. } => (pixels.map(f64::from), scale),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Props {
    pub layer: i32,
    /// `x`, `y`, width and height as factors, turns in degrees and alpha.
    pub v: [f64; 8],
    pub centre: [i32; 2],
    pub cell: i32,
    pub cells: i32,
    pub blend: i32,
    pub op: i32,
    pub color: u32,
    mask: Option<Arc<Sheet>>,
    mask_side: i32,
    mask_level: i32,
    mask_soft: i32,
    pub body: Body,
}

/// A line of text, or the log with rows and columns of its own.
#[derive(Clone, Debug)]
pub(crate) struct Label {
    pub text: Vec<u8>,
    pub size: i32,
    pub style: Style,
    pub rows: i32,
    pub columns: i32,
    pub gap: [i32; 2],
}

/// A sprite of the story kept for a picture of it.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    pub want: Want,
    order: i32,
    pub props: Props,
}

/// One of the movements a channel goes through.
#[derive(Clone, Debug)]
struct Step {
    begin: u64,
    /// Goes away once it is done.
    once: bool,
    ends: bool,
    count: i32,
    from: f64,
    to: f64,
    time: u64,
    ease: i32,
    side: i32,
    next: Option<(Want, i32)>,
}
#[derive(Clone, Debug, Default)]
struct Track {
    steps: VecDeque<Step>,
    at: usize,
}

/// A movement as commands give it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Move {
    pub to: f64,
    pub time: i32,
    pub ease: i32,
    pub flags: i32,
    /// How long ago it began.
    pub late: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct Quake {
    pub begin: u64,
    pub time: u64,
    pub amount: i32,
    pub count: i32,
    pub ease: i32,
    /// Goes to both sides.
    pub both: bool,
}
impl Quake {
    /// Where it is now, or `None` when it is over.
    fn advance(&mut self, now: u64) -> Option<f64> {
        let time = self.time.max(4);
        while now >= self.begin + time {
            self.begin += time;
            self.count -= 1;
            if self.count == 0 {
                return None;
            }
        }
        let Some(gone) = now.checked_sub(self.begin) else { return Some(0.0) };
        let amount = f64::from(self.amount);
        let part = |quarter: u64, code: i32| {
            let within = (gone % quarter) as f64 / quarter as f64;
            let back = gone / quarter % 2 == 1;
            curve(code, if back { 1.0 - within } else { within })
        };
        if !self.both {
            return Some(if gone / (time / 2) >= 2 { 0.0 } else { amount * part(time / 2, self.ease) });
        }
        let quarter = time / 4;
        Some(match gone / quarter {
            0 | 1 => amount * part(quarter, self.ease),
            2 => -amount * part(quarter, self.ease),
            3 => {
                // The last way back comes to rest softly.
                let code = match (self.count, self.ease) {
                    (1, 1..=10) => self.ease + 10,
                    (1, -10..=-1) => 10 - self.ease,
                    (_, code) => code,
                };
                -amount * part(quarter, code)
            }
            _ => 0.0,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Sprite {
    pub front: Option<Props>,
    back: Option<Props>,
    /// The changed state has a picture of its own.
    fresh: bool,
    doomed: bool,
    ending: bool,
    pub name: Vec<u8>,
    pub stand: Option<[i32; 2]>,
    cut: Option<[i32; 4]>,
    pub order: i32,
    pub parent: i32,
    tracks: [Track; 12],
    quakes: [Option<Quake>; 2],
    shift: [f64; 2],
    /// The picture that goes away, and how much of the new one is there.
    fade: Option<(Option<Body>, f64)>,
    /// A text, drawn again on demand.
    pub text: Option<Label>,
    /// The file of the mask, and how far it is moved.
    pub masked: Option<(Vec<u8>, [i32; 2])>,
    /// Of a film: how often, in which way and how fast it is played.
    pub film: Option<[i32; 3]>,
    /// The page of the log whose picture this is.
    pub past: Option<i32>,
}

#[derive(Clone, Copy, Debug)]
struct Lens {
    front: f64,
    back: f64,
    from: f64,
    delta: f64,
    begin: u64,
    time: u64,
    ease: i32,
    moves: bool,
}
impl Lens {
    fn at(value: f64) -> Self {
        Self { front: value, back: value, from: 0.0, delta: 0.0, begin: 0, time: 0, ease: 0, moves: false }
    }
}

#[derive(Clone)]
pub(crate) struct Stage {
    pub sprites: BTreeMap<i32, Sprite>,
    pub filters: BTreeMap<i32, Filter>,
    lenses: [Lens; 4],
    pub quakes: [Option<Quake>; 2],
    /// Whom the quake of the scene moves: 1 the scene, 2 the window.
    pub quaking: i32,
    shift: [f64; 2],
    pub size: [i32; 2],
    pub scale: f64,
    pub now: u64,
    /// Text goes by without being shown.
    pub jump: bool,
    /// What settings switched off: 1 for the scene, 2 for the window.
    pub calm: i32,
    /// Pictures that are to be drawn: 1 the window, 2 its text.
    pub visible: i32,
}

/// Sprites deleted by a commit.
pub(crate) type Gone = Vec<i32>;

pub(crate) fn number(n: i32) -> anyhow::Result<i32> {
    anyhow::ensure!((0..1000).contains(&n), "there is no sprite {n}");
    Ok(n)
}

impl Stage {
    pub fn new(size: [i32; 2], scale: f64) -> Self {
        Self {
            sprites: BTreeMap::new(),
            filters: BTreeMap::new(),
            lenses: [Lens::at(0.0), Lens::at(0.0), Lens::at(100.0), Lens::at(100.0)],
            quakes: [None, None],
            quaking: 0,
            shift: [0.0; 2],
            size,
            scale,
            now: 0,
            jump: false,
            calm: 0,
            visible: 0,
        }
    }
    fn plain(&self, layer: i32, body: Body, cells: i32) -> Props {
        let [x, y] = self.size.map(|n| f64::from(n) / 2.0);
        Props {
            layer,
            v: [x, y, 1.0, 1.0, 0.0, 0.0, 0.0, 255.0],
            centre: [1; 2],
            cell: 0,
            cells,
            blend: 1,
            op: 0,
            color: 0,
            mask: None,
            mask_side: 0,
            mask_level: 0,
            mask_soft: 0,
            body,
        }
    }

    // What commands do to one sprite.

    pub fn exists(&self, n: i32) -> i32 {
        match self.sprites.get(&n) {
            Some(own) if own.seen().is_none() => 0,
            Some(own) if own.doomed || own.ending => 1,
            Some(_) => 2,
            None => 0,
        }
    }
    /// What queries of a sprite tell about.
    /// Whether a sprite has a film, even one that cannot be seen just now.
    pub fn has_film(&self, name: &str) -> bool {
        self.sprites.values().flat_map(|own| own.front.iter().chain(&own.back)).any(|props| matches!(&props.body, Body::Film { asset, .. } if asset == name))
    }
    pub fn seen(&self, n: i32) -> anyhow::Result<&Props> {
        let own = self.sprites.get(&number(n)?).and_then(Sprite::seen);
        own.with_context(|| format!("sprite {n} is not there"))
    }
    /// The state commands change, and the one that shows if both change.
    fn edit(&mut self, n: i32, f: impl Fn(&mut Props)) -> anyhow::Result<&mut Sprite> {
        let own = self.sprites.get_mut(&number(n)?).with_context(|| format!("sprite {n} is not there"))?;
        if own.back.is_none() {
            own.back = own.front.clone();
        }
        let back = own.back.as_mut().with_context(|| format!("sprite {n} is not there"))?;
        f(back);
        if own.fade.is_some()
            && let Some(front) = &mut own.front
        {
            f(front);
        }
        Ok(own)
    }
    pub fn change(&mut self, n: i32, f: impl Fn(&mut Props)) -> anyhow::Result<()> {
        self.edit(n, f).map(|_| ())
    }
    /// Sets a value that can also be moved.
    pub fn set(&mut self, n: i32, channel: usize, value: f64) -> anyhow::Result<()> {
        let own = self.edit(n, |props| props.put(channel, value))?;
        let track = &mut own.tracks[channel];
        if let Some(last) = track.steps.back_mut() {
            last.to = value;
        }
        Ok(())
    }
    /// Gives a sprite a new picture. What it had besides stays.
    pub fn show(&mut self, n: i32, body: Body, layer: i32, cells: i32, name: &[u8]) -> anyhow::Result<()> {
        number(n)?;
        if self.sprites.get(&n).is_some_and(|own| own.ending || own.doomed) {
            self.remove(n);
        }
        let plain = self.plain(layer, body, cells);
        let own = self.sprites.entry(n).or_default();
        let old = if own.fresh { own.back.take() } else { own.front.as_ref().map(|front| own.back.take().unwrap_or_else(|| front.clone())) };
        let new = match old {
            Some(old) => Props { layer, cells, body: plain.body, mask: None, cell: if cells == old.cells { old.cell } else { 0 }, ..old },
            None => {
                own.order = 0;
                own.parent = 0;
                plain
            }
        };
        own.back = Some(new);
        own.fresh = true;
        own.name = name.to_vec();
        (own.cut, own.stand, own.text) = (None, None, None);
        (own.masked, own.film, own.past) = (None, None, None);
        Ok(())
    }
    pub fn want(&self, n: i32, name: &[u8]) -> Want {
        Want { filter: self.filters.get(&n).copied().unwrap_or_default(), ..Want::plain(name) }
    }
    pub fn picture(&mut self, files: &mut Files, n: i32, name: &[u8], layer: i32, cells: i32, cut: Option<[i32; 4]>) -> Answer {
        number(n)?;
        let body = if self.jump {
            Body::Empty([1; 2])
        } else {
            match files.sheet(Want { cut, ..self.want(n, name) })? {
                Some(sheet) => Body::Sheet(sheet),
                None => {
                    log::warn!("Whale: no picture {}", crate::value::decode(name));
                    return Ok(());
                }
            }
        };
        self.show(n, body, layer, cells, name)?;
        if let Some(own) = self.sprites.get_mut(&n) {
            own.cut = cut;
        }
        Ok(())
    }
    pub fn reload(&mut self, files: &mut Files, n: i32) -> Answer {
        let Some(own) = self.sprites.get(&number(n)?) else { return Ok(()) };
        let Some(props) = own.seen() else { return Ok(()) };
        if own.name.is_empty() || !matches!(props.body, Body::Sheet(_) | Body::Empty(_)) {
            return Ok(());
        }
        let (name, layer, cells, cut, stand, order, parent) =
            (own.name.clone(), props.layer, props.cells, own.cut, own.stand, own.order, own.parent);
        let mask = own.masked.clone().map(|(name, at)| (name, props.mask_side, props.mask_level, props.mask_soft + 1, at));
        let Some(sheet) = files.sheet(Want { cut, stand, ..self.want(n, &name) })? else { return Ok(()) };
        self.show(n, Body::Sheet(sheet), layer, cells, &name)?;
        if let Some(own) = self.sprites.get_mut(&n) {
            (own.cut, own.stand, own.order, own.parent) = (cut, stand, order, parent);
        }
        if let Some((name, side, level, soft, at)) = mask {
            self.mask(files, n, &name, side, level, soft, at)?;
        }
        Ok(())
    }
    /// A person: faded over the picture before, now or after a while.
    pub fn stand(&mut self, files: &mut Files, n: i32, name: &[u8], layer: i32, size: [i32; 2], fade: i32, delay: i32) -> Answer {
        number(n)?;
        let want = Want { stand: Some(size), ..self.want(n, name) };
        if delay > 0 && !self.jump && self.sprites.get(&n).is_some_and(|own| own.seen().is_some()) {
            let begin = self.now + delay as u64;
            files.expect(want.clone());
            if let Some(own) = self.sprites.get_mut(&n) {
                own.tracks[IMAGE].steps.push_back(Step {
                    begin,
                    once: true,
                    ends: false,
                    count: 1,
                    from: 0.0,
                    to: 256.0,
                    time: (fade | 2) as u64,
                    ease: 0,
                    side: 0,
                    next: Some((want, layer)),
                });
            }
            return Ok(());
        }
        let body = if self.jump {
            Body::Empty(size)
        } else {
            match files.sheet(want)? {
                Some(sheet) => Body::Sheet(sheet),
                None => {
                    log::warn!("Whale: no picture {}", crate::value::decode(name));
                    return Ok(());
                }
            }
        };
        let fades = fade > 0 && !self.jump;
        self.end(n, IMAGE);
        let under = self.sprites.get(&n).filter(|own| !own.doomed && !own.ending);
        let under = under.and_then(|own| own.front.as_ref()).map(|front| front.body.clone());
        self.show(n, body, layer, 0, name)?;
        let now = self.now;
        if let Some(own) = self.sprites.get_mut(&n) {
            own.stand = Some(size);
            if fades {
                own.begin_fade(under, now, fade | 2);
            }
        }
        Ok(())
    }
    pub fn doom(&mut self, n: i32) {
        if let Some(own) = self.sprites.get_mut(&n) {
            own.doomed = true;
        }
    }
    fn remove(&mut self, n: i32) -> Gone {
        let mut gone = vec![];
        let mut wait = vec![n];
        while let Some(n) = wait.pop() {
            if self.sprites.remove(&n).is_some() {
                gone.push(n);
                if n != 0 {
                    wait.extend(self.sprites.iter().filter(|(_, own)| own.parent == n).map(|(n, _)| *n));
                }
            }
        }
        gone
    }
    /// Shows what was changed of one sprite.
    pub fn commit_one(&mut self, n: i32) -> Gone {
        let Some(own) = self.sprites.get_mut(&n) else { return vec![] };
        if own.doomed {
            return self.remove(n);
        }
        if let Some(back) = own.back.take() {
            own.front = Some(back);
        }
        own.fresh = false;
        vec![]
    }
    /// Takes away sprites whose last movement ended them.
    pub fn fallen(&mut self) -> Gone {
        let all = self.sprites.iter().filter(|(_, own)| own.doomed && own.ending).map(|(n, _)| *n);
        all.collect::<Vec<_>>().into_iter().flat_map(|n| self.remove(n)).collect()
    }
    pub fn commit(&mut self) -> Gone {
        for lens in &mut self.lenses {
            lens.front = lens.back;
        }
        let all: Vec<i32> = self.sprites.keys().copied().collect();
        all.into_iter().flat_map(|n| self.commit_one(n)).collect()
    }
    pub fn mask(&mut self, files: &mut Files, n: i32, name: &[u8], side: i32, level: i32, soft: i32, at: [i32; 2]) -> Answer {
        let props = self.seen(n)?;
        let (pixels, unit) = props.body.pixels(self.scale);
        let size = pixels.map(|n| n as i32);
        let Some(sheet) = files.sheet(Want::plain(name))? else { return Ok(()) };
        // The middle of the mask lies on the middle of the picture.
        let ratio = if sheet.high { 1.0 } else { self.scale } / unit;
        let mask = if sheet.pixels == size && at == [0; 2] {
            sheet
        } else {
            let place = [0, 1].map(|i| {
                let own = (f64::from(sheet.pixels[i]) * ratio) as i32;
                (at[i] + (size[i] - own) / 2, own)
            });
            files.window(&sheet, size, place)?
        };
        let own = self.sprites.get_mut(&n).context("a sprite went away")?;
        own.masked = Some((name.to_vec(), at));
        let props = if own.fresh { own.back.as_mut() } else { own.front.as_mut() };
        if let Some(props) = props {
            props.mask = Some(mask);
            props.mask_side = side;
            props.mask_level = level;
            props.mask_soft = (soft - 1) & 0x1ff;
        }
        if !own.fresh
            && let (Some(front), Some(back)) = (&own.front, &mut own.back)
        {
            let Props { mask, mask_side, mask_level, mask_soft, .. } = front.clone();
            *back = Props { mask, mask_side, mask_level, mask_soft, ..back.clone() };
        }
        Ok(())
    }

    // Movement.

    /// The value a channel is on its way to.
    pub fn target(&self, n: i32, channel: usize) -> anyhow::Result<f64> {
        let props = self.seen(n)?;
        let moving = self.sprites.get(&n).and_then(|own| own.tracks[channel].steps.back());
        Ok(moving.map_or_else(|| props.get(channel), |step| step.to))
    }
    pub fn animate(&mut self, n: i32, channel: usize, side: i32, how: Move) -> anyhow::Result<()> {
        let (jump, now) = (self.jump, self.now);
        let own = self.sprites.get_mut(&number(n)?).filter(|own| own.front.is_some() || own.back.is_some());
        let own = own.with_context(|| format!("sprite {n} is not there"))?;
        if own.front.is_none() {
            own.front = own.back.take();
            own.fresh = false;
        }
        let (count, ends) = (how.flags >> 8 & 0xff, how.flags >> 4 & 2 != 0);
        let shown = own.front.as_ref().map_or(0.0, |front| front.get(channel));
        let track = &mut own.tracks[channel];
        let mut from = track.steps.back().map_or(shown, |last| last.to);
        if track.steps.is_empty() && !jump && matches!(how.flags, 1 | 3) {
            bail!("sprite {n} has no movement to go on with");
        }
        if !track.steps.is_empty() {
            match how.flags & 0xf {
                0 => {
                    track.clear();
                    own.put(channel, from);
                }
                2 => from = shown,
                3 => {
                    track.steps.drain(..track.at);
                    track.at = 0;
                    for step in &mut track.steps {
                        (step.once, step.count) = (true, count);
                    }
                }
                _ => {}
            }
        }
        own.ending |= ends;
        if jump && count != 0 {
            if ends {
                own.doomed = true;
            } else {
                own.tracks[channel].clear();
                own.put(channel, how.to);
                own.side(channel, side);
            }
            return Ok(());
        }
        let track = &mut own.tracks[channel];
        if how.flags & 0xf == 2 {
            track.clear();
        }
        track.steps.push_back(Step {
            begin: now.saturating_add_signed(-i64::from(how.late)),
            once: how.flags >> 4 & 1 != 0,
            ends,
            count,
            from,
            to: how.to,
            time: (how.time.max(0) | 2) as u64,
            ease: how.ease,
            side,
            next: None,
        });
        Ok(())
    }
    /// Ends movements where they lead to.
    pub fn end(&mut self, n: i32, channel: usize) {
        let Some(own) = self.sprites.get_mut(&n) else { return };
        let track = std::mem::take(&mut own.tracks[channel]);
        let Some(last) = track.steps.back() else { return };
        if last.ends {
            own.doomed = true;
        }
        if channel == IMAGE {
            own.end_fade();
        } else {
            own.put(channel, last.to);
            own.side(channel, last.side);
        }
    }
    /// The channels of a sprite that move.
    pub fn moving(&self, n: i32) -> i32 {
        let Some(own) = self.sprites.get(&n) else { return 0 };
        (0..12).filter(|i| !own.tracks[*i].steps.is_empty()).map(|i| 1 << i).sum()
    }
    pub fn quake(&mut self, n: i32, axis: usize, quake: Option<Quake>) -> anyhow::Result<()> {
        let own = self.sprites.get_mut(&number(n)?).with_context(|| format!("sprite {n} is not there"))?;
        own.quakes[axis] = quake;
        own.shift[axis] = 0.0;
        Ok(())
    }
    pub fn quake_all(&mut self, axis: usize, quaking: i32, quake: Option<Quake>) {
        if quake.is_some() {
            self.quaking = quaking;
        }
        self.quakes[axis] = quake;
        self.shift[axis] = 0.0;
    }
    /// Moves the camera: `x`, `y`, and the size of the scene in percent.
    pub fn aim(&mut self, axis: usize, value: i32, time: i32, ease: i32, delay: i32) {
        let (jump, now) = (self.jump, self.now);
        let lens = &mut self.lenses[axis];
        let value = f64::from(value);
        if lens.moves {
            lens.moves = false;
            lens.back = lens.from + lens.delta;
            lens.front = lens.back;
        }
        if jump {
            (lens.front, lens.back) = (value, value);
        } else if time > 9 && value != lens.front {
            (lens.from, lens.delta) = (lens.front, value - lens.front);
            (lens.begin, lens.time, lens.ease) = (now + delay.max(0) as u64, time as u64, ease);
            lens.moves = true;
        } else {
            lens.back = value;
        }
    }
    /// Where the camera goes to.
    #[cfg(test)]
    pub fn aimed(&self) -> [i32; 4] {
        self.lenses.map(|lens| if lens.moves { lens.from + lens.delta } else { lens.back } as i32)
    }

    /// Moves everything on. True while something changes.
    pub fn advance(&mut self, files: &mut Files) -> anyhow::Result<bool> {
        let now = self.now;
        let mut busy = false;
        for (quake, shift) in self.quakes.iter_mut().zip(&mut self.shift) {
            if let Some(own) = quake {
                busy = true;
                let at = own.advance(now);
                *shift = at.unwrap_or(0.0);
                if at.is_none() {
                    *quake = None;
                }
            }
        }
        for lens in self.lenses.iter_mut().filter(|lens| lens.moves) {
            busy = true;
            let gone = now.saturating_sub(lens.begin);
            lens.moves = gone < lens.time;
            let t = if lens.moves { curve(lens.ease, gone as f64 / lens.time as f64) } else { 1.0 };
            lens.front = lens.from + lens.delta * t;
            lens.back = lens.front;
        }
        for (n, own) in &mut self.sprites {
            for axis in 0..2 {
                if let Some(quake) = &mut own.quakes[axis] {
                    busy = true;
                    let at = quake.advance(now);
                    own.shift[axis] = at.unwrap_or(0.0);
                    if at.is_none() {
                        own.quakes[axis] = None;
                    }
                }
            }
            for channel in 0..11 {
                if !own.tracks[channel].steps.is_empty() {
                    busy = true;
                    own.advance(channel, now);
                }
            }
            busy |= !own.tracks[IMAGE].steps.is_empty();
            if let Err(error) = own.advance_image(files, now) {
                match error {
                    Halt::Wait => {}
                    Halt::Fail(error) => return Err(error.context(format!("sprite {n}"))),
                }
            }
        }
        Ok(busy)
    }

    // The picture.

    /// Sprites of a canvas, the nearest last.
    fn ordered(&self, parent: i32) -> Vec<(i32, i32, &Sprite)> {
        let own = self.sprites.iter().filter(|(_, own)| own.parent == parent && own.front.is_some());
        let mut all: Vec<_> = own.map(|(n, own)| ((own.order << 10) + n, *n, own)).collect();
        all.sort_by_key(|(key, ..)| -key);
        all
    }
    /// All that shows as engine layers, with the text of the message window.
    pub fn scene(&self, text: Vec<Json>) -> Vec<Json> {
        let mut out = vec![];
        let all = self.ordered(0);
        let text = if self.visible & 2 != 0 { text } else { vec![] };
        let near = all.partition_point(|(key, ..)| *key >= 0);
        all[..near].iter().for_each(|(_, n, own)| self.paint(*n, own, &mut out));
        out.extend(text);
        all[near..].iter().for_each(|(_, n, own)| self.paint(*n, own, &mut out));
        out
    }
    /// Where a sprite is moved and how much larger it is.
    fn place(&self, props: &Props, own: &Sprite) -> ([f64; 2], [f64; 2]) {
        let window = props.layer & WINDOW != 0;
        let mut at = [props.v[X], props.v[Y]];
        let mut by = [props.v[W], props.v[H]];
        let calm = self.calm & if window { 2 } else { 1 } != 0;
        for i in 0..2 {
            if !calm {
                at[i] += own.shift[i];
            }
        }
        if own.parent != 0 {
            return (at, by);
        }
        let quakes = if window {
            self.quaking & 2 != 0 && props.layer & 2 == 0
        } else {
            self.quaking & 1 != 0 && props.layer & STILL == 0
        };
        for i in 0..2 {
            if !calm && quakes {
                at[i] += self.shift[i];
            }
            if !window && props.layer & FIXED == 0 {
                let zoom = self.lenses[i + 2].front / 100.0;
                at[i] += (props.v[i] - f64::from(self.size[i]) / 2.0) * (zoom - 1.0) + self.lenses[i].front;
                by[i] *= zoom;
            }
        }
        (at, by)
    }
    fn paint(&self, n: i32, own: &Sprite, out: &mut Vec<Json>) {
        let Some(props) = &own.front else { return };
        if props.v[A] < 1.0 || props.layer & WINDOW_ONLY != 0 && self.visible & 1 == 0 {
            return;
        }
        if self.place(props, own).1.iter().any(|by| by.abs() < 1e-4) {
            return;
        }
        if let Some((under, k)) = &own.fade {
            let new = asset(&props.body);
            match (under, under.as_ref().and_then(asset), new) {
                (Some(under), Some(_), Some(new)) if under.pixels(self.scale) == props.body.pixels(self.scale) => {
                    let mut layer = self.layer(n, own, props, under);
                    layer["filter"] = blended(&new, k / 256.0, props);
                    out.push(layer);
                }
                (under, ..) => {
                    let faded = |body: &Body, k: f64, out: &mut Vec<Json>| {
                        let mut layer = self.layer(n, own, props, body);
                        let opacity = layer["opacity"].as_f64().unwrap_or(255.0);
                        layer["opacity"] = json!((opacity * k) as u8);
                        out.push(layer);
                    };
                    if let Some(under) = under {
                        faded(under, 1.0 - k / 256.0, out);
                    }
                    faded(&props.body, k / 256.0, out);
                }
            }
            return;
        }
        if matches!(props.body, Body::Empty(_)) || matches!(&props.body, Body::Film { shown: false, .. }) {
            return;
        }
        out.push(self.layer(n, own, props, &props.body));
    }
    fn layer(&self, n: i32, own: &Sprite, props: &Props, body: &Body) -> Json {
        let (at, by) = self.place(props, own);
        let (pixels, unit) = body.pixels(self.scale);
        let (columns, rows) = ((props.cells >> 4) + 1, (props.cells & 15) + 1);
        let cell = [(pixels[0] / f64::from(columns)).floor(), (pixels[1] / f64::from(rows)).floor()];
        let size = [cell[0] * unit, cell[1] * unit];
        let anchor = at.map(|n| n * self.scale);
        let pivot = [0, 1].map(|i| size[i] * f64::from(props.centre[i]) / 2.0);
        let turned = props.v[RX] != 0.0 || props.v[RY] != 0.0 || props.v[RZ] != 0.0;
        let mut layer = json!({});
        // Very large rectangles are only possible as a small one enlarged.
        let huge = [0, 1].iter().any(|i| size[*i] * by[*i] > 16_000.0);
        if turned || huge || by[0] < 0.0 || by[1] < 0.0 {
            let [(sx, cx), (sy, cy), (s, c)] = [RX, RY, RZ].map(|i| props.v[i].to_radians().sin_cos());
            let (w, h) = (by[0], by[1]);
            // Turned in space and seen from very far.
            let m = [
                w * (c * cy + s * sx * sy), w * (-s * cx), 0.0, 0.0,
                h * (s * cy - c * sx * sy), h * (c * cx), 0.0, 0.0,
            ];
            // `s` turns to the right on a screen that grows downward.
            let m = [m[0], -m[1], 0.0, 0.0, -m[4], m[5], 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
            layer["rect"] = json!([anchor[0] - pivot[0], anchor[1] - pivot[1], size[0], size[1]]);
            layer["transform"] = json!({"pivot_x": pivot[0], "pivot_y": pivot[1], "local_matrix": m});
        } else {
            let corner = [0, 1].map(|i| anchor[i] - pivot[i] * by[i]);
            let corner = if by == [1.0; 2] { corner.map(|n| (n + 0.5).floor()) } else { corner };
            layer["rect"] = json!([corner[0], corner[1], size[0] * by[0], size[1] * by[1]]);
        }
        layer["paint"] = match body {
            Body::Sheet(sheet) => json!({"kind": "image", "asset": sheet.asset().unwrap_or_default()}),
            Body::Film { asset, .. } => json!({"kind": "image", "asset": asset}),
            Body::Drawn { pixels, layers } => canvas(*pixels, layers.to_vec()),
            Body::Past { pixels, scene } => {
                let whole = self.size.map(|n| (f64::from(n) * self.scale) as i32);
                let own = Sprite::default();
                let inside = scene.iter().map(|(kept, sheet)| self.layer(-1, &own, &kept.props, &Body::Sheet(sheet.clone())));
                canvas(*pixels, vec![json!({"rect": [0, 0, pixels[0], pixels[1]], "paint": canvas(whole, inside.collect())})])
            }
            Body::Lettered { pixels, under, layers } => {
                let ground = json!({
                    "rect": [0, 0, pixels[0], pixels[1]],
                    "paint": {"kind": "image", "asset": under.asset().unwrap_or_default()},
                });
                canvas(*pixels, [ground].into_iter().chain(layers.iter().cloned()).collect())
            }
            Body::Group(size) => {
                let mut inside = vec![];
                self.ordered(n).iter().for_each(|(_, n, own)| self.paint(*n, own, &mut inside));
                canvas(size.map(|n| (f64::from(n) * self.scale) as i32), inside)
            }
            Body::Empty(_) => json!({"kind": "group"}),
        };
        if props.cells != 0 {
            let (x, y) = (f64::from(props.cell / rows) * cell[0], f64::from(props.cell % rows) * cell[1]);
            let uv = [x, y, x + cell[0], y + cell[1]];
            layer["uv"] = json!([0, 1, 2, 3].map(|i| uv[i] / pixels[i % 2]));
        }
        if props.v[A] < 255.0 {
            layer["opacity"] = json!(props.v[A] as u8);
        }
        let opaque = props.blend == 0;
        layer["blend"] = match props.blend {
            2 => json!("add"),
            3 => json!("subtract"),
            4 => json!("multiply"),
            5 => json!("screen"),
            6 => json!({"stored_byte": {"mode": "lighten"}}),
            7 => json!({"stored_byte": {"mode": "darken"}}),
            8 => json!({"stored_byte": {"mode": "exclusion"}}),
            _ => json!("normal"),
        };
        let mut filter = json!({});
        let color = [16, 8, 0].map(|shift| f64::from(props.color >> shift & 255) / 255.0);
        match props.op {
            0 => {}
            2 => (filter["color"], filter["color_rate"]) = (json!(color), json!(1.0)),
            4 => filter["multiply"] = json!(color),
            5 | 6 => filter["multiply"] = json!(color.map(|c| c * if props.op == 5 { 2.0 } else { 4.0 })),
            7 => filter["add"] = json!(color),
            8 => filter["add"] = json!(color.map(|c| c - 0.5)),
            10 => filter["add"] = json!(color.map(|c| -c)),
            _ => {}
        }
        if let Some(mask) = props.mask.as_ref().and_then(|mask| mask.asset()) {
            let soft = f64::from(props.mask_soft.max(1));
            let slope = 255.0 / soft;
            let reach = f64::from(props.mask_level) * f64::from(props.mask_soft + 255) / 130_560.0 * slope;
            let (scale, offset) = if props.mask_side != 0 { (-slope, reach) } else { (slope, 1.0 - reach) };
            filter["mask"] = json!({
                "asset": mask, "channel": "red", "scale": scale, "offset": offset * 255.0,
                "preserve_source_alpha": !opaque,
            });
        }
        if filter.as_object().is_some_and(|filter| !filter.is_empty()) {
            layer["filter"] = filter;
        }
        layer
    }
    /// What shows of the story, the nearest last, without its pixels.
    pub fn kept(&self) -> Vec<Kept> {
        let story = |own: &&(i32, i32, &Sprite)| {
            let front = own.2.front.as_ref();
            front.is_some_and(|front| front.layer & (WINDOW | 8) == 0 && front.v[A] >= 1.0) && !own.2.name.is_empty()
        };
        let all = self.ordered(0);
        let all = all.iter().filter(story).filter_map(|(order, n, own)| {
            let mut props = own.front.clone()?;
            // The camera moves on, so it counts here.
            let (at, by) = self.place(&props, own);
            (props.v[X], props.v[Y], props.v[W], props.v[H]) = (at[0], at[1], by[0], by[1]);
            props.layer |= STILL | FIXED;
            (props.body, props.mask) = (Body::Empty([1; 2]), None);
            let want = Want { stand: own.stand, cut: own.cut, ..self.want(*n, &own.name) };
            Some(Kept { want, order: *order, props })
        });
        let mut all: Vec<Kept> = all.collect();
        all.sort_by_key(|own| -own.order);
        let more = all.len().saturating_sub(16);
        all.split_off(more)
    }
    pub fn film_shows(&mut self, n: i32) {
        let Some(own) = self.sprites.get_mut(&n) else { return };
        for props in own.front.iter_mut().chain(&mut own.back) {
            if let Body::Film { shown, .. } = &mut props.body {
                *shown = true;
            }
        }
    }

    // What queries and buttons ask.

    /// The size of what shows of a picture, one of its cells.
    pub fn cell_size(&self, props: &Props) -> [f64; 2] {
        let (pixels, unit) = props.body.pixels(self.scale);
        let cells = [(props.cells >> 4) + 1, (props.cells & 15) + 1];
        [0, 1].map(|i| ((pixels[i] / f64::from(cells[i])).floor() * unit / self.scale + 0.5).floor())
    }
    /// Whether a sprite is there for the player.
    pub fn shows(&self, n: i32) -> bool {
        let Some(own) = self.sprites.get(&n).filter(|own| !own.doomed && !own.ending) else { return false };
        own.front.as_ref().is_some_and(|front| front.layer & WINDOW_ONLY == 0 || self.visible & 1 != 0)
    }
    /// Smaller for what lies nearer.
    pub fn depth(&self, n: i32) -> i32 {
        self.sprites.get(&n).map_or(i32::MAX, |own| (own.order << 10) + n)
    }
    /// Alpha of the pixel of a picture under a point of the screen.
    pub fn alpha(&self, n: i32, at: [f64; 2]) -> i32 {
        let Some(front) = self.sprites.get(&n).and_then(|own| own.front.as_ref()) else { return 0 };
        let Body::Sheet(sheet) = &front.body else { return 255 };
        let Some([left, top, right, bottom]) = self.rect(n) else { return 0 };
        let (columns, rows) = ((front.cells >> 4) + 1, (front.cells & 15) + 1);
        let cell = [sheet.pixels[0] / columns, sheet.pixels[1] / rows];
        let part = [(at[0] - left) / (right - left).max(1.0), (at[1] - top) / (bottom - top).max(1.0)];
        let inside = [0, 1].map(|i| ((part[i] * f64::from(cell[i])) as i32).clamp(0, cell[i] - 1));
        let corner = [front.cell / rows * cell[0], front.cell % rows * cell[1]];
        i32::from(sheet.alpha(corner[0] + inside[0], corner[1] + inside[1]))
    }

}

fn asset(body: &Body) -> Option<String> {
    match body {
        Body::Sheet(sheet) => sheet.asset(),
        _ => None,
    }
}

/// A picture drawn from others.
pub(crate) fn canvas(size: [i32; 2], scene: Vec<Json>) -> Json {
    let size = size.map(|n| n.max(1));
    let ground = json!({"rect": [0, 0, size[0], size[1]], "paint": {"kind": "solid", "color": [0, 0, 0, 0]}});
    let mut layers = numbered([ground].into_iter().chain(scene).collect());
    layers.iter_mut().skip(1).for_each(|layer| layer["parent"] = json!(1));
    json!({"kind": "snapshot", "size": size, "layers": layers})
}
pub(crate) fn numbered(scene: Vec<Json>) -> Vec<Json> {
    let number = |(i, mut layer): (usize, Json)| {
        layer["id"] = json!(i as u32 + 1);
        layer["order"] = json!([0, i]);
        layer
    };
    scene.into_iter().enumerate().map(number).collect()
}

/// One picture going over into another without letting the ground through
/// where both cover it.
const BLENDED: &str = "varying vec2 vTextureCoord; uniform sampler2D uSampler; uniform sampler2D uNext; uniform vec4 uA; uniform vec4 uB;
void main() {
    vec4 old = texture2D(uSampler, vTextureCoord);
    vec4 next = texture2D(uNext, vTextureCoord);
    vec4 sum = old * (1.0 - uA.x) + next * uA.x;
    vec3 rgb = sum.rgb;
    if (uA.y > 3.5 && uA.y < 4.5) { rgb = rgb * uB.rgb; }
    if (uA.y > 6.5) { rgb = min(rgb + uB.rgb * sum.a, vec3(sum.a)); }
    gl_FragColor = vec4(rgb, sum.a);
}";
fn blended(next: &str, k: f64, props: &Props) -> Json {
    let color = [16, 8, 0].map(|shift| (props.color >> shift & 255) as f32 / 255.0);
    let params = [k as f32, props.op as f32, 0.0, 0.0, color[0], color[1], color[2], 1.0];
    json!({"program": {"glsl": BLENDED, "params": params.map(f32::to_bits), "images": [next]}})
}

impl Props {
    fn put(&mut self, channel: usize, value: f64) {
        match channel {
            CELL => self.cell = value as i32,
            COLOR => self.color = value as i32 as u32,
            MASK => self.mask_level = value as i32,
            IMAGE => {}
            _ => self.v[channel] = value,
        }
    }
    fn get(&self, channel: usize) -> f64 {
        match channel {
            CELL => self.cell.into(),
            COLOR => self.color.into(),
            MASK => self.mask_level.into(),
            IMAGE => 0.0,
            _ => self.v[channel],
        }
    }
}

impl Track {
    fn clear(&mut self) {
        self.steps.clear();
        self.at = 0;
    }
}

impl Sprite {
    pub fn seen(&self) -> Option<&Props> {
        if self.fresh { self.back.as_ref() } else { self.front.as_ref().or(self.back.as_ref()) }
    }
    fn put(&mut self, channel: usize, value: f64) {
        self.front.iter_mut().chain(&mut self.back).for_each(|props| props.put(channel, value));
    }
    fn side(&mut self, channel: usize, side: i32) {
        if channel == MASK {
            self.front.iter_mut().chain(&mut self.back).for_each(|props| props.mask_side = side);
        }
    }
    fn advance(&mut self, channel: usize, now: u64) {
        // Several short movements can end in one frame.
        for _ in 0..64 {
            let track = &mut self.tracks[channel];
            let Some(step) = track.steps.get(track.at).cloned() else { return };
            let gone = now.saturating_sub(step.begin);
            if gone < step.time {
                let t = curve(step.ease, gone as f64 / step.time as f64);
                let value = if channel == COLOR {
                    let (from, to) = (step.from as i64, step.to as i64);
                    let mix = |shift: i32| {
                        let (a, b) = (from >> shift & 255, to >> shift & 255);
                        ((a as f64 + (b - a) as f64 * t) as i64).clamp(0, 255) << shift
                    };
                    (mix(16) | mix(8) | mix(0)) as f64
                } else {
                    step.from + (step.to - step.from) * t
                };
                let value = if channel == A { value.clamp(0.0, 255.0).trunc() } else { value };
                self.side(channel, step.side);
                self.put(channel, value);
                return;
            }
            if self.finish(channel, now) {
                return;
            }
        }
    }
    /// Goes on to the next movement. True when there is none.
    fn finish(&mut self, channel: usize, now: u64) -> bool {
        let track = &mut self.tracks[channel];
        let (at, last) = (track.at, track.at + 1 >= track.steps.len());
        let Some(step) = track.steps.get(at).cloned() else { return true };
        let count = if last { step.count.wrapping_sub(1) } else { step.count };
        let over = last && count == 0;
        if over {
            track.clear();
            self.doomed |= step.ends;
        } else {
            track.at = if last { 0 } else { at + 1 };
            if step.once && track.at != at {
                track.steps.remove(at);
                track.at -= usize::from(!last);
            }
            let next = track.at;
            if let Some(next) = track.steps.get_mut(next) {
                next.count = count;
                if next.begin < now {
                    // What a slow frame was late with is not made up for.
                    next.begin = now;
                }
            }
        }
        if channel != IMAGE {
            self.side(channel, step.side);
            self.put(channel, step.to);
        }
        over
    }
    fn begin_fade(&mut self, under: Option<Body>, now: u64, time: i32) {
        self.front = self.back.take();
        self.fresh = false;
        self.fade = Some((under, 1.0));
        self.tracks[IMAGE].clear();
        self.tracks[IMAGE].steps.push_back(Step {
            begin: now,
            once: true,
            ends: false,
            count: 1,
            from: 0.0,
            to: 256.0,
            time: time as u64,
            ease: 0,
            side: 0,
            next: None,
        });
    }
    fn end_fade(&mut self) {
        self.fade = None;
    }
    fn advance_image(&mut self, files: &mut Files, now: u64) -> Answer {
        let track = &self.tracks[IMAGE];
        let Some(step) = track.steps.get(track.at) else { return Ok(()) };
        if now < step.begin || self.doomed {
            return Ok(());
        }
        if let Some((want, layer)) = step.next.clone() {
            let name = want.name.clone();
            let stand = want.stand;
            let sheet = files.sheet(want)?;
            self.end_fade();
            let track = &mut self.tracks[IMAGE];
            let at = track.at;
            let step = &mut track.steps[at];
            (step.next, step.begin) = (None, now);
            let Some(sheet) = sheet else { return Ok(()) };
            let under = self.front.as_ref().map(|front| front.body.clone());
            for props in self.front.iter_mut().chain(&mut self.back) {
                props.body = Body::Sheet(sheet.clone());
                (props.layer, props.cells, props.mask) = (layer, 0, None);
            }
            (self.name, self.stand) = (name, stand);
            self.fade = Some((under, 1.0));
            return Ok(());
        }
        let gone = now - step.begin;
        if gone >= step.time {
            self.end_fade();
            self.finish(IMAGE, now);
        } else if let Some((_, k)) = &mut self.fade {
            *k = ((gone << 8) / step.time | 1) as f64;
        }
        Ok(())
    }
}
