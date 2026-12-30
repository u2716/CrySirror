// SPDX-License-Identifier: MPL-2.0
//! The retained graphic layers: pictures, sprites, set text, motion and tone.
//!
//! Everything here is plain state in canvas pixels and milliseconds. Drawing
//! belongs to `compose`, which turns it into shared engine layers.
use crate::{assets::Picture, settings::Font};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

/// A picture by the name scripts give it. The resolved resource is not saved.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Image {
    pub name: String,
    #[serde(skip)]
    pub picture: Arc<Picture>,
}
impl Image {
    pub fn new(name: &str, picture: Arc<Picture>) -> Self {
        Self {
            name: name.to_owned(),
            picture,
        }
    }
    /// The source rectangle of a sequence's frame. A sheet without a table is
    /// one whole picture.
    pub fn frame(&self, sequence: usize, frame: usize) -> Option<[u32; 4]> {
        let [w, h] = self.picture.size;
        if self.picture.sequences.is_empty() {
            return (sequence == 0 && w > 0 && h > 0).then_some([0, 0, w, h]);
        }
        let [x, y, fw, fh] = self.picture.sequences.get(sequence)?.get(frame)?.rect;
        (x < w && y < h && fw > 0 && fh > 0).then(|| [x, y, fw.min(w - x), fh.min(h - y)])
    }
    pub fn frame_size(&self, sequence: usize) -> [i32; 2] {
        self.frame(sequence, 0)
            .map_or([0; 2], |[_, _, w, h]| [w as i32, h as i32])
    }
}

/// A sprite cut from another layer's sheet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Sprite {
    pub image: Image,
    pub at: [i32; 2],
    pub visible: bool,
    pub sequence: usize,
    pub frame: usize,
    /// Playback mode for frames that name none.
    pub mode: u32,
    /// When the current frame began.
    pub since: u64,
    /// The first frame is an empty wait of this many milliseconds.
    pub blank_ms: u32,
}
impl Sprite {
    pub fn new(image: Image, sequence: i32, at: [i32; 2], mode: u32, now: u64) -> Self {
        Self {
            image,
            at,
            visible: true,
            sequence: usize::try_from(sequence).unwrap_or(usize::MAX),
            frame: 0,
            mode,
            since: now,
            blank_ms: 0,
        }
    }
    pub fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }
    fn current(&self) -> Option<(usize, crysirror_formats_arc::images_c::YkgFrame)> {
        let frames = self.image.picture.sequences.get(self.sequence)?;
        Some((frames.len(), *frames.get(self.frame)?))
    }
    pub fn restart(&mut self, now: u64) {
        self.frame = match self.current() {
            Some((count, first)) if matches!(first.mode % 100, 3 | 5) => count - 1,
            _ => 0,
        };
        self.since = now;
    }
    /// Plays the sequence up to `now`; returns whether the picture changed.
    pub fn advance(&mut self, now: u64) -> bool {
        if self.blank_ms > 0 {
            let end = self.since + u64::from(self.blank_ms);
            if now < end {
                return false;
            }
            self.blank_ms = 0;
            self.since = end;
            return true;
        }
        let mut changed = false;
        // Bounded: a zero-delay catch-up sequence would never end.
        for _ in 0..256 {
            let Some((count, frame)) = self.current() else {
                break;
            };
            match frame.kind {
                1 => {
                    self.frame = frame.rect[0] as usize;
                    changed = true;
                    continue;
                }
                2 => {
                    self.sequence = frame.rect[0] as usize;
                    self.frame = 0;
                    changed = true;
                    continue;
                }
                _ => {}
            }
            let mode = if frame.mode == 0 { self.mode } else { frame.mode };
            let next = match mode % 100 {
                2 | 6 => (self.frame + 1) % count,
                3 | 7 => (self.frame + count - 1) % count,
                4 if self.frame + 1 < count => self.frame + 1,
                5 if self.frame > 0 => self.frame - 1,
                _ => break,
            };
            let end = self.since + u64::from(frame.delay_ms);
            if count < 2 || now < end {
                break;
            }
            self.since = if mode >= 100 { end } else { now };
            changed |= next != self.frame;
            self.frame = next;
            if mode < 100 {
                break;
            }
        }
        changed
    }
    /// Whether a sequence that plays once has more frames to show.
    pub fn running(&self) -> bool {
        self.visible
            && self.current().is_some_and(|(count, frame)| {
                let mode = if frame.mode == 0 { self.mode } else { frame.mode };
                match mode % 100 {
                    4 => self.frame + 1 < count,
                    5 => self.frame > 0,
                    _ => false,
                }
            })
    }
}

/// The look shared by the glyphs of a run.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Style {
    pub font: Font,
    /// Windows colour values, red in the low byte.
    pub colour: i32,
    /// 1 plain, 2 smooth, 3 shadowed, 4 and 5 bordered.
    pub effect: i32,
    pub shadow: i32,
    pub border: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Glyph {
    pub character: char,
    /// Top left of the glyph's cell.
    pub at: [i32; 2],
}

/// Something drawn over a layer's picture, in order.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Content {
    /// Scripts know this sprite by number.
    Named(i32, Sprite),
    /// A sprite an operation owns while it waits.
    Owned(Sprite),
    Text(Style, Vec<Glyph>),
    /// Reading aid above a text; recorded with it.
    Ruby(Style, Vec<Glyph>),
    /// A glyph from the picture font, part of the text.
    Picture(Sprite),
    /// A tinted glyph from the original font sheet, part of the text.
    Tinted(Sprite, i32),
    /// A label outside the text flow.
    Label(Style, Vec<Glyph>),
    /// Pixels copied from another layer's picture into this one.
    Copy {
        image: Image,
        source: [i32; 4],
        at: [i32; 2],
    },
}
impl Content {
    pub fn is_text(&self) -> bool {
        matches!(
            self,
            Self::Text(..) | Self::Ruby(..) | Self::Picture(_) | Self::Tinted(..)
        )
    }
    fn sprite(&mut self) -> Option<&mut Sprite> {
        match self {
            Self::Named(_, sprite)
            | Self::Owned(sprite)
            | Self::Picture(sprite)
            | Self::Tinted(sprite, _) => Some(sprite),
            _ => None,
        }
    }
    fn image(&mut self) -> Option<&mut Image> {
        match self {
            Self::Copy { image, .. } => Some(image),
            other => other.sprite().map(|sprite| &mut sprite.image),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Item {
    /// Unique on the stage, so that an owner can find its item again.
    pub serial: u64,
    /// This text is already in the history.
    #[serde(default)]
    pub recorded: bool,
    #[serde(default)]
    pub hidden: bool,
    pub content: Content,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum Blend {
    #[default]
    Normal,
    /// A mask name was given and is empty: alpha is not used.
    Opaque,
    Add,
    Subtract,
    /// The layer filters what lies beneath: 1 sepia, 2 monochrome, 3 negative.
    Filter(i32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tone {
    pub add: Option<i32>,
    pub subtract: Option<i32>,
    pub sepia: bool,
    pub monochrome: bool,
    pub negative: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Scroll {
    /// Pixels per millisecond.
    pub velocity: [f64; 2],
    /// Left, top, right and bottom limits of the position.
    pub bounds: [f64; 4],
    pub looping: bool,
}

/// A value moving to a target at a fixed rate per millisecond.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Glide {
    pub value: f64,
    pub target: f64,
    pub speed: f64,
}
impl Glide {
    pub fn still(value: f64) -> Self {
        Self {
            value,
            target: value,
            speed: 0.0,
        }
    }
    pub fn to(&mut self, target: f64, ms: i32) {
        self.target = target;
        if ms <= 0 {
            *self = Self::still(target);
        } else {
            self.speed = (target - self.value) / f64::from(ms);
        }
    }
    fn advance(&mut self, ms: f64) -> bool {
        if self.speed == 0.0 {
            return false;
        }
        self.value += self.speed * ms;
        if (self.speed > 0.0) == (self.value >= self.target) || self.value == self.target {
            *self = Self::still(self.target);
        }
        true
    }
    pub fn moving(&self) -> bool {
        self.speed != 0.0
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Raster {
    pub amplitude: Glide,
    pub waves: f64,
    pub period: f64,
    pub phase: f64,
}

/// Where a layer's text goes and where its pen is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pen {
    pub rect: [i32; 4],
    pub at: [i32; 2],
    /// Pen position before the last glyph; a line that cannot break goes here.
    pub last: [i32; 2],
    pub indent: i32,
    /// The text has reached the bottom and waits for the reader.
    pub full: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Layer {
    pub image: Option<Image>,
    pub mask: Option<Image>,
    pub blend: Blend,
    pub visible: bool,
    pub at: [f64; 2],
    /// Constant placement of centred pictures.
    pub base: [f64; 2],
    pub items: Vec<Item>,
    pub transmittance: Glide,
    pub scroll: Option<Scroll>,
    pub scale: [Glide; 2],
    pub scale_centre: [i32; 2],
    /// Thousandths of a half turn.
    pub angle: Glide,
    pub spin: f64,
    pub turn_centre: [i32; 2],
    pub raster: Option<Raster>,
    pub tone: Tone,
    pub font: i32,
    pub colour: i32,
    pub effect: i32,
    pub shadow: i32,
    pub border: i32,
    pub pen: Pen,
    pub instant_text: bool,
    pub icon_place: i32,
    pub icon_offset: [i32; 2],
}
impl Default for Layer {
    fn default() -> Self {
        Self {
            image: None,
            mask: None,
            blend: Blend::Normal,
            visible: false,
            at: [0.0; 2],
            base: [0.0; 2],
            items: vec![],
            transmittance: Glide::default(),
            scroll: None,
            scale: [Glide::still(1.0); 2],
            scale_centre: [0; 2],
            angle: Glide::default(),
            spin: 0.0,
            turn_centre: [0; 2],
            raster: None,
            tone: Tone::default(),
            font: 0,
            colour: 0xffffff,
            effect: -1,
            shadow: -1,
            border: -1,
            pen: Pen::default(),
            instant_text: false,
            icon_place: 0,
            icon_offset: [0; 2],
        }
    }
}
impl Layer {
    /// The top left corner on the canvas, truncated like the native blits.
    pub fn origin(&self) -> [i32; 2] {
        [0, 1].map(|i| (self.at[i] + self.base[i]) as i32)
    }
    pub fn size(&self) -> [i32; 2] {
        self.image
            .as_ref()
            .map_or([0; 2], |image| image.picture.size.map(|n| n as i32))
    }
    pub fn scrolling(&self) -> bool {
        self.scroll.is_some_and(|scroll| !scroll.looping)
    }
    pub fn stop_motion(&mut self) {
        self.scroll = None;
    }
    pub fn clear_text(&mut self) {
        self.items.retain(|item| !item.content.is_text());
        let [left, top, ..] = self.pen.rect;
        self.pen.at = [left, top];
        self.pen.last = [left, top];
        self.pen.indent = 0;
        self.pen.full = false;
    }
    /// The characters set on the layer.
    pub fn text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match &item.content {
                Content::Text(_, glyphs) => Some(glyphs),
                _ => None,
            })
            .flatten()
            .map(|glyph| glyph.character)
            .collect()
    }
    pub fn has_text(&self) -> bool {
        self.items.iter().any(|item| item.content.is_text())
    }
    pub fn named(&mut self, id: i32) -> Option<&mut Sprite> {
        self.items.iter_mut().find_map(|item| match &mut item.content {
            Content::Named(name, sprite) if *name == id => Some(sprite),
            _ => None,
        })
    }
    /// Starts a scroll toward a point.
    pub fn scroll_to(&mut self, target: [i32; 2], ms: f64) {
        let from = self.at;
        let to = target.map(f64::from);
        if ms <= 0.0 {
            self.at = to;
            self.scroll = None;
            return;
        }
        self.scroll = Some(Scroll {
            velocity: [0, 1].map(|i| (to[i] - from[i]) / ms),
            bounds: [
                from[0].min(to[0]),
                from[1].min(to[1]),
                from[0].max(to[0]),
                from[1].max(to[1]),
            ],
            looping: false,
        });
    }
    fn advance(&mut self, now: u64, ms: f64) -> bool {
        let mut changed = self.transmittance.advance(ms);
        if let Some(scroll) = &mut self.scroll {
            changed = true;
            for axis in 0..2 {
                let speed = scroll.velocity[axis];
                let (low, high) = (scroll.bounds[axis], scroll.bounds[axis + 2]);
                let mut at = self.at[axis] + speed * ms;
                let past = speed > 0.0 && at >= high || speed < 0.0 && at <= low;
                if past && scroll.looping && high > low {
                    at = low + (at - low).rem_euclid(high - low);
                } else if past {
                    at = if speed > 0.0 { high } else { low };
                    scroll.velocity[axis] = 0.0;
                }
                self.at[axis] = at;
            }
            if scroll.velocity == [0.0; 2] {
                self.scroll = None;
            }
        }
        for axis in &mut self.scale {
            changed |= axis.advance(ms);
        }
        changed |= self.angle.advance(ms);
        if self.spin != 0.0 {
            self.angle = Glide::still((self.angle.value + self.spin * ms).rem_euclid(2000.0));
            changed = true;
        }
        if let Some(raster) = &mut self.raster {
            raster.amplitude.advance(ms);
            if raster.period != 0.0 {
                raster.phase += ms / raster.period;
            }
            changed = true;
        }
        for item in &mut self.items {
            if let Some(sprite) = item.content.sprite() {
                changed |= sprite.advance(now) && sprite.visible;
            }
        }
        changed && self.visible
    }
}

/// One falling snowflake or petal: the layer that shows it and its motion.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Flake {
    pub layer: i32,
    pub velocity: [f64; 2],
    pub live: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Snow {
    pub image: Image,
    pub petals: bool,
    pub interval: i32,
    pub area: [i32; 4],
    pub flakes: Vec<Flake>,
    pub next: u64,
    pub wind: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Stage {
    pub canvas: [u32; 2],
    /// Drawn in ascending number.
    pub layers: BTreeMap<i32, Layer>,
    pub snow: Vec<Snow>,
    serial: u64,
    #[serde(skip)]
    clock: u64,
    #[serde(skip)]
    pub dirty: bool,
}
impl Stage {
    pub fn new(canvas: [u32; 2]) -> Self {
        Self {
            canvas,
            ..Self::default()
        }
    }
    pub fn layer(&self, id: i32) -> Option<&Layer> {
        self.layers.get(&id)
    }
    /// Every change goes through here, so the next frame is drawn again.
    pub fn edit(&mut self, id: i32) -> Option<&mut Layer> {
        self.dirty = true;
        self.layers.get_mut(&id)
    }
    /// The layer, created hidden if it does not exist.
    pub fn make(&mut self, id: i32) -> &mut Layer {
        self.dirty = true;
        self.layers.entry(id).or_default()
    }
    pub fn delete(&mut self, id: i32) {
        self.dirty |= self.layers.remove(&id).is_some();
    }
    pub fn swap(&mut self, a: i32, b: i32) {
        let (first, second) = (self.layers.remove(&a), self.layers.remove(&b));
        self.dirty = true;
        if let Some(layer) = first {
            self.layers.insert(b, layer);
        }
        if let Some(layer) = second {
            self.layers.insert(a, layer);
        }
    }
    pub fn add(&mut self, id: i32, content: Content) -> Option<u64> {
        self.serial += 1;
        let serial = self.serial;
        self.edit(id)?.items.push(Item {
            serial,
            recorded: false,
            hidden: false,
            content,
        });
        Some(serial)
    }
    /// Puts pixels right over the picture, below every other item.
    pub fn copy(&mut self, id: i32, content: Content) {
        self.serial += 1;
        let serial = self.serial;
        if let Some(layer) = self.edit(id) {
            let at = layer
                .items
                .iter()
                .take_while(|item| matches!(item.content, Content::Copy { .. }))
                .count();
            layer.items.insert(
                at,
                Item {
                    serial,
                    recorded: false,
                    hidden: false,
                    content,
                },
            );
        }
    }
    pub fn owned(&mut self, id: i32, serial: u64) -> Option<&mut Sprite> {
        self.layers
            .get_mut(&id)?
            .items
            .iter_mut()
            .find(|item| item.serial == serial)?
            .content
            .sprite()
    }
    pub fn drop_item(&mut self, id: i32, serial: u64) {
        if let Some(layer) = self.edit(id) {
            layer.items.retain(|item| item.serial != serial);
        }
    }
    /// Shows or hides an item; showing starts its sequence again.
    pub fn show_item(&mut self, id: i32, serial: u64, visible: bool, now: u64) {
        let Some(layer) = self.layers.get_mut(&id) else {
            return;
        };
        let Some(item) = layer.items.iter_mut().find(|item| item.serial == serial) else {
            return;
        };
        if let Some(sprite) = item.content.sprite() {
            self.dirty |= sprite.visible != visible;
            if visible && !sprite.visible {
                sprite.restart(now);
            }
            sprite.visible = visible;
        } else {
            self.dirty |= item.hidden == visible;
            item.hidden = !visible;
        }
    }
    /// Moves everything on by the time since the last call.
    pub fn advance(&mut self, now: u64, rate: f64, random: &mut impl FnMut() -> u32) {
        let ms = now.saturating_sub(std::mem::replace(&mut self.clock, now));
        // The first frame, or one after a long stall, must not jump.
        let ms = ms.min(1000) as f64 * rate;
        let mut dirty = false;
        for layer in self.layers.values_mut() {
            dirty |= layer.advance(now, ms);
        }
        self.dirty |= dirty;
        self.advance_snow(now, ms, random);
    }
    fn advance_snow(&mut self, now: u64, ms: f64, random: &mut impl FnMut() -> u32) {
        let mut snow = std::mem::take(&mut self.snow);
        for effect in &mut snow {
            let [left, top, right, bottom] = effect.area;
            let [w, h] = effect.image.picture.size.map(|n| n as i32);
            if effect.petals {
                let gust = f64::from(random() % 21) - 10.0;
                effect.wind = (effect.wind + gust * ms * 1e-6).clamp(-0.1, 0.1);
            }
            let spawn = now >= effect.next;
            if spawn {
                effect.next = now + effect.interval.max(1) as u64;
            }
            let mut spawned = !spawn;
            for (i, flake) in effect.flakes.iter_mut().enumerate() {
                let Some(layer) = self.layers.get_mut(&flake.layer) else {
                    flake.live = false;
                    continue;
                };
                if flake.live {
                    layer.at[0] += (flake.velocity[0] + effect.wind) * ms;
                    layer.at[1] += flake.velocity[1] * ms;
                    if layer.at[1] >= f64::from(bottom) {
                        flake.live = false;
                        layer.visible = false;
                    }
                    self.dirty = true;
                } else if !spawned {
                    spawned = true;
                    let width = (right - left).max(1) as u32;
                    let x = left + (random() % width) as i32;
                    let depth = i as f64;
                    if effect.petals {
                        layer.at = [
                            f64::from(x) * 2.0 - f64::from(right),
                            f64::from(-h - (random() % bottom.max(1) as u32) as i32),
                        ];
                        let drift = f64::from(random() % 11) - 5.0;
                        flake.velocity = [drift * 0.01, 0.8 / (depth + 3.0)];
                    } else {
                        layer.at = [f64::from(x), f64::from(top - h)];
                        let fall = 0.05 / (depth + 1.0);
                        let slant = f64::from(random() % 10) - 5.0;
                        let sway = if slant == 0.0 { 0.0 } else { fall * 0.5 / slant };
                        flake.velocity = [sway, fall];
                    }
                    layer.visible = w > 0;
                    flake.live = true;
                    self.dirty = true;
                }
            }
        }
        self.snow = snow;
    }
    /// Every picture name the saved state refers to.
    pub fn images(&mut self) -> impl Iterator<Item = &mut Image> {
        self.layers
            .values_mut()
            .flat_map(|layer| {
                layer
                    .image
                    .iter_mut()
                    .chain(&mut layer.mask)
                    .chain(layer.items.iter_mut().filter_map(|i| i.content.image()))
            })
            .chain(self.snow.iter_mut().map(|snow| &mut snow.image))
    }
    /// Continues from a saved clock: running sequences start their frame now.
    pub fn resume(&mut self, now: u64) {
        self.clock = now;
        self.dirty = true;
        for layer in self.layers.values_mut() {
            for item in &mut layer.items {
                if let Some(sprite) = item.content.sprite() {
                    sprite.since = now;
                }
            }
        }
        for snow in &mut self.snow {
            snow.next = now;
        }
    }
}
