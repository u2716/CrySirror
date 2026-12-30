// SPDX-License-Identifier: MPL-2.0
//! Layers, sprites, snow, transitions and shakes.
use super::{Answer, Args, colour};
use crate::{
    effect,
    stage::{Blend, Content, Flake, Glide, Raster, Scroll, Snow, Sprite},
    vm::{Flow, Player},
    wait::Wait,
};
use crysirror_core::service::HostServices;

const NONE: Answer = Ok(Some(Flow::NONE));

impl Player {
    pub(super) fn graphics(&mut self, h: &mut dyn HostServices, op: &str, a: Args) -> Answer {
        let now = h.now_ms();
        let id = a.n(0);
        let count = a.len();
        match op {
            "GraphicLoad" | "GraphicLoadHide" => return self.load(a, Blend::Normal, op),
            "GraphicLoadADD" | "GraphicLoadHideADD" => return self.load(a, Blend::Add, op),
            "GraphicLoadSUB" | "GraphicLoadHideSUB" => return self.load(a, Blend::Subtract, op),
            // Pictures are decoded and kept by the engine's own cache.
            "GraphicCache" | "GraphicCacheDelete" => return NONE,
            "GraphicRefresh" => self.stage.dirty = true,
            "GraphicMove" if count >= 3 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.stop_motion();
                    layer.at = [f64::from(a.n(1)), f64::from(a.n(2))];
                }
            }
            "GraphicFilter" if count == 2 => {
                self.stage.delete(id);
                let layer = self.stage.make(id);
                layer.visible = true;
                layer.blend = Blend::Filter(a.n(1));
            }
            "GraphicTransmittance" if count >= 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.transmittance = Glide::still(f64::from(a.n(1)));
                }
            }
            "GraphicTransmittanceScroll" if count >= 3 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.transmittance.to(f64::from(a.n(1)), a.n(2));
                }
            }
            "GraphicTransmittanceScrollWait" => return wait(Wait::Fade(a.list(0))),
            "GraphicScrollWait" => return wait(Wait::Scroll(a.list(0))),
            "GraphicScroll" | "GraphicScrollLoop" => self.scroll(a, op == "GraphicScrollLoop"),
            "GraphicDelete" => {
                for id in a.list(0) {
                    self.stage.delete(id);
                }
            }
            "GraphicShow" | "GraphicHide" => {
                for id in a.list(0) {
                    if let Some(layer) = self.stage.edit(id) {
                        layer.visible = op == "GraphicShow";
                    }
                }
            }
            "GraphicSwap" if count >= 2 => self.stage.swap(id, a.n(1)),
            "GraphicVisible" if count >= 1 => {
                let Some(layer) = self.stage.edit(id) else {
                    return Ok(Some(Flow::number(-1)));
                };
                if count >= 2 {
                    layer.visible = a.n(1) != 0;
                }
                let visible = layer.visible;
                return Ok(Some(Flow::number(visible)));
            }
            "GraphicTextRect" | "TextWindowSet" | "NameWindowSet" => {
                if op == "TextWindowSet" && count >= 1 {
                    self.text_window = id;
                } else if op == "NameWindowSet" && count >= 1 {
                    self.name_window = id;
                }
                if count >= 5
                    && let Some(layer) = self.stage.edit(id)
                {
                    let [left, top, right, bottom] = a.rect(1);
                    layer.pen = Default::default();
                    layer.pen.rect = [left, top, right, bottom];
                    layer.pen.at = [left, top];
                    layer.pen.last = [left, top];
                }
            }
            "GraphicTextNoWait" => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.instant_text = count < 2 || a.n(1) != 0;
                }
            }
            "GraphicPositionX" | "GraphicPositionY" => {
                let axis = usize::from(op == "GraphicPositionY");
                let at = self.stage.layer(id).map(|layer| layer.at[axis] as i32);
                return Ok(Some(at.map_or(Flow::NONE, Flow::number)));
            }
            "GraphicAddColor" | "GraphicSubColor" if count == 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    let value = Some(a.n(1)).filter(|value| *value > 0);
                    if op == "GraphicAddColor" {
                        layer.tone.add = value;
                    } else {
                        layer.tone.subtract = value;
                    }
                }
            }
            "GraphicSepia" | "GraphicMonochrome" | "GraphicNegaposi" if count == 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    let on = a.n(1) != 0;
                    match op {
                        "GraphicSepia" => layer.tone.sepia = on,
                        "GraphicMonochrome" => layer.tone.monochrome = on,
                        _ => layer.tone.negative = on,
                    }
                }
            }
            "GraphicScale" if count >= 3 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.scale = [1, 2].map(|i| Glide::still(f64::from(a.n(i)) / 1000.0));
                }
            }
            "GraphicScaleScroll" if count >= 4 => {
                if let Some(layer) = self.stage.edit(id) {
                    for (i, axis) in layer.scale.iter_mut().enumerate() {
                        axis.to(f64::from(a.n(i + 1)) / 1000.0, a.n(3));
                    }
                }
            }
            "GraphicScaleCenter" | "GraphicRotateCenter" if count >= 3 => {
                if let Some(layer) = self.stage.edit(id) {
                    let centre = [a.n(1), a.n(2)];
                    if op == "GraphicScaleCenter" {
                        layer.scale_centre = centre;
                    } else {
                        layer.turn_centre = centre;
                    }
                }
            }
            "GraphicRotate" if count >= 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.angle = Glide::still(f64::from(a.n(1)));
                    layer.spin = 0.0;
                }
            }
            "GraphicRotateScroll" if count >= 3 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.spin = 0.0;
                    layer.angle.to(f64::from(a.n(1)), a.n(2));
                }
            }
            "GraphicRotateScrollLoop" => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.angle = Glide::still(layer.angle.value);
                    layer.spin = if count >= 3 && a.n(2) > 0 {
                        f64::from(a.n(1)) / f64::from(a.n(2))
                    } else {
                        0.0
                    };
                }
            }
            "GraphicRasterScroll" => {
                if let Some(layer) = self.stage.edit(id) {
                    if count < 4 {
                        layer.raster = None;
                    } else {
                        let raster = layer.raster.get_or_insert_with(Raster::default);
                        raster.amplitude.to(f64::from(a.n(1)), a.n(4));
                        raster.waves = f64::from(a.n(2));
                        raster.period = f64::from(a.n(3));
                    }
                }
            }
            "GraphicCopy" | "GraphicCopy2" if count >= 8 => {
                let [left, top, right, bottom] = a.rect(4);
                let source = if op == "GraphicCopy" {
                    [left, top, right - left, bottom - top]
                } else {
                    [left, top, right, bottom]
                };
                let image = self.stage.layer(a.n(3)).and_then(|layer| layer.image.clone());
                if let Some(image) = image {
                    let at = [a.n(1), a.n(2)];
                    self.stage.copy(id, Content::Copy { image, source, at });
                }
            }
            "KeyWaitGraphicShow" => self.key_show = a.list(0),
            "KeyWaitGraphicHide" => self.key_hide = a.list(0),
            "KeyWaitIconPositionSet" => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.icon_place = a.n(1);
                    layer.icon_offset = [a.n(2), a.n(3)];
                }
            }
            "FontSet" if count >= 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    layer.font = a.n(1);
                }
            }
            "TextColor" | "TextShadowColor" | "TextBorderColor" | "TextColorFromGlobalFlag"
                if count >= 1 =>
            {
                let (id, value) = if count == 1 {
                    (self.text_window, id)
                } else {
                    (id, a.n(1))
                };
                if let Some(layer) = self.stage.edit(id) {
                    match op {
                        "TextColor" => layer.colour = colour(value),
                        "TextShadowColor" => layer.shadow = colour(value),
                        "TextBorderColor" => layer.border = colour(value),
                        _ if count == 1 => layer.colour = value,
                        _ => layer.colour = (0xff00_0000 | value as u32) as i32,
                    }
                }
            }
            "SpriteCreate" | "SpriteCreateHide" if count >= 6 => {
                let (name, at, source) = (a.n(1), [a.n(2), a.n(3)], a.n(4));
                let image = self.stage.layer(source).and_then(|layer| layer.image.clone());
                if let Some(layer) = self.stage.edit(id) {
                    layer
                        .items
                        .retain(|item| !matches!(item.content, Content::Named(n, _) if n == name));
                }
                if let Some(image) = image {
                    let shown = op == "SpriteCreate";
                    let mode = if shown { 2 } else { 0 };
                    let mut sprite = Sprite::new(image, a.n(5), at, mode, now);
                    sprite.visible = shown;
                    self.stage.add(id, Content::Named(name, sprite));
                }
            }
            "SpriteShow" | "SpriteHide" | "SpriteMove" if count >= 2 => {
                if let Some(layer) = self.stage.edit(id)
                    && let Some(sprite) = layer.named(a.n(1))
                {
                    match op {
                        "SpriteMove" => sprite.at = [a.n(2), a.n(3)],
                        "SpriteHide" => sprite.visible = false,
                        _ => {
                            sprite.visible = true;
                            sprite.mode = 2;
                            sprite.restart(now);
                        }
                    }
                }
            }
            "SpriteDelete" if count >= 2 => {
                if let Some(layer) = self.stage.edit(id) {
                    let name = a.n(1);
                    layer
                        .items
                        .retain(|item| !matches!(item.content, Content::Named(n, _) if n == name));
                }
            }
            "SpriteIs" => {
                let layer = self.stage.layers.get_mut(&id);
                let is = layer.is_some_and(|layer| layer.named(a.n(1)).is_some());
                return Ok(Some(Flow::number(is)));
            }
            "SpriteMotionWait" => return wait(Wait::Motion(id, a.n(1))),
            "Snow" | "SnowEffect" | "SakuraEffect" => return self.snow(a, op, now),
            // The next transition starts from what is drawn now, so what
            // changed since the last frame must still reach the screen.
            "DrawStop" => {
                let shown = self.drawing_stopped || self.skipping() || !self.stage.dirty;
                self.drawing_stopped = true;
                if !shown {
                    self.publish(h, vec![])?;
                    return wait(Wait::Until(now + 1));
                }
            }
            "DrawStart" => {
                self.drawing_stopped = false;
                self.stage.dirty = true;
            }
            "Transition" => return self.transition(h, a),
            "UserTransition" => {
                let name = a.s(1);
                if let Some(flow) = self.need([name.as_str()])? {
                    return Ok(Some(flow));
                }
                let stopped = std::mem::take(&mut self.drawing_stopped);
                let ms = a.some(2).filter(|ms| *ms >= 0).unwrap_or(1000);
                let Some(image) = self.picture(&name).filter(|_| !self.skipping()) else {
                    self.stage.dirty = true;
                    return NONE;
                };
                if !stopped {
                    self.publish(h, vec![])?;
                    return wait(Wait::Until(now + ms.max(1) as u64));
                }
                let soft = a.n(0) == 2;
                return wait(Wait::rule(self, h, &image.picture.asset, soft, ms)?);
            }
            "Effect" => {
                let (steps, ms) = effect::shake(a.n(0), a.some(2).unwrap_or(5));
                let count = steps.len() as i32;
                if count == 0 || self.skipping() {
                    return NONE;
                }
                let ms = match a.some(1).filter(|ms| *ms >= 0) {
                    Some(ms) if self.profile.transition_wait == 1 => ms / count,
                    Some(ms) => ms,
                    None => ms,
                };
                return wait(Wait::Shake {
                    steps,
                    ms: ms.max(1) as u64,
                    began: now,
                });
            }
            // An unusual number of arguments does nothing in the original.
            "GraphicMove"
            | "GraphicFilter"
            | "GraphicTransmittance"
            | "GraphicTransmittanceScroll"
            | "GraphicSwap"
            | "GraphicVisible"
            | "GraphicAddColor"
            | "GraphicSubColor"
            | "GraphicSepia"
            | "GraphicMonochrome"
            | "GraphicNegaposi"
            | "GraphicScale"
            | "GraphicScaleScroll"
            | "GraphicScaleCenter"
            | "GraphicRotateCenter"
            | "GraphicRotate"
            | "GraphicRotateScroll"
            | "GraphicCopy"
            | "GraphicCopy2"
            | "FontSet"
            | "TextColor"
            | "TextShadowColor"
            | "TextBorderColor"
            | "TextColorFromGlobalFlag"
            | "SpriteCreate"
            | "SpriteCreateHide"
            | "SpriteShow"
            | "SpriteHide"
            | "SpriteMove"
            | "SpriteDelete" => {}
            _ => return Ok(None),
        }
        NONE
    }

    /// `(layer, file)`, `(…, mask)`, `(…, x, y)` or `(…, mask, x, y)`.
    fn load(&mut self, a: Args, blend: Blend, op: &str) -> Answer {
        let (id, name) = (a.n(0), a.s(1));
        let mask = matches!(a.len(), 3 | 5).then(|| a.s(2));
        let at = match a.len() {
            4 => Some([a.n(2), a.n(3)]),
            5 => Some([a.n(3), a.n(4)]),
            _ => None,
        };
        let names = [Some(name.as_str()), mask.as_deref()];
        if let Some(flow) = self.need(names.into_iter().flatten())? {
            return Ok(Some(flow));
        }
        let image = self.picture(&name);
        let mask_image = mask.as_ref().and_then(|name| self.picture(name));
        let canvas = self.stage.canvas;
        let mut base = [0.0; 2];
        if let Some(image) = &image
            && self.profile.is_centred(&name)
        {
            for axis in 0..2 {
                if !self.profile.centre_omits[axis] {
                    let half = |n: u32| (n / 2) as i32;
                    base[axis] = f64::from(half(canvas[axis]) - half(image.picture.size[axis]));
                }
            }
        }
        let layer = self.stage.make(id);
        layer.image = image;
        layer.mask = mask_image;
        layer.blend = match (blend, mask) {
            (Blend::Normal, Some(mask)) if mask.is_empty() => Blend::Opaque,
            (blend, _) => blend,
        };
        layer.base = base;
        layer.tone = Default::default();
        layer.items.retain(|item| !matches!(item.content, Content::Copy { .. }));
        if let Some(at) = at {
            layer.stop_motion();
            layer.at = at.map(f64::from);
        }
        layer.visible = !op.contains("Hide");
        NONE
    }

    fn scroll(&mut self, a: Args, looping: bool) {
        let Some(layer) = self.stage.edit(a.n(0)) else {
            return;
        };
        let speed = |i: usize, ms: f64| f64::from(a.n(i)) / ms;
        let (velocity, bounds) = match a.len() {
            1 => {
                if let Some(scroll) = &mut layer.scroll {
                    scroll.looping = false;
                }
                return;
            }
            4 => {
                layer.scroll_to([a.n(2), a.n(3)], f64::from(a.n(1)));
                return;
            }
            5 => {
                // A distance and the time it takes give the speed.
                let to = [a.n(3), a.n(4)];
                let way = [0, 1].map(|i| f64::from(to[i]) - layer.at[i]);
                let length = way[0].hypot(way[1]);
                let ms = length * f64::from(a.n(1)) / f64::from(a.n(2).max(1));
                layer.scroll_to(to, ms);
                return;
            }
            7 => ([speed(1, 1000.0), speed(2, 1000.0)], a.rect(3)),
            8.. => {
                let ms = f64::from(a.n(1).max(1));
                ([speed(2, ms), speed(3, ms)], a.rect(4))
            }
            _ => return,
        };
        layer.scroll = Some(Scroll {
            velocity,
            bounds: bounds.map(f64::from),
            looping,
        });
    }

    fn snow(&mut self, a: Args, op: &str, now: u64) -> Answer {
        let petals = op == "SakuraEffect";
        let bounded = op == "Snow";
        if a.len() == 0 {
            let (gone, kept) = std::mem::take(&mut self.stage.snow)
                .into_iter()
                .partition(|snow: &Snow| snow.petals == petals);
            self.stage.snow = kept;
            let gone: Vec<Snow> = gone;
            for flake in gone.iter().flat_map(|snow| &snow.flakes) {
                if let Some(layer) = self.stage.edit(flake.layer) {
                    layer.visible = false;
                }
                if petals {
                    self.stage.delete(flake.layer);
                }
            }
            return NONE;
        }
        let first = if bounded { 6 } else { 2 };
        if a.len() <= first {
            return NONE;
        }
        let name = a.s(0);
        if let Some(flow) = self.need([name.as_str()])? {
            return Ok(Some(flow));
        }
        let Some(image) = self.picture(&name) else {
            return NONE;
        };
        let canvas = self.stage.canvas.map(|n| n as i32);
        let mut flakes = vec![];
        for id in a.list(first).into_iter().take(10) {
            let layer = self.stage.make(id);
            layer.image = Some(image.clone());
            layer.visible = false;
            flakes.push(Flake {
                layer: id,
                velocity: [0.0; 2],
                live: false,
            });
        }
        self.stage.snow.retain(|snow| snow.petals != petals);
        self.stage.snow.push(Snow {
            image,
            petals,
            interval: a.n(1),
            area: if bounded {
                a.rect(2)
            } else {
                [0, 0, canvas[0], canvas[1]]
            },
            flakes,
            next: now,
            wind: 0.0,
        });
        NONE
    }

    fn transition(&mut self, h: &mut dyn HostServices, a: Args) -> Answer {
        let stopped = std::mem::take(&mut self.drawing_stopped);
        if std::mem::take(&mut self.loaded) {
            return wait(Wait::transition(self, h, 1, None, None)?);
        }
        if self.skipping() {
            self.stage.dirty = true;
            return NONE;
        }
        let ms = a.some(1).filter(|ms| *ms >= 0);
        if !stopped {
            // Everything is on the screen already: the native fade runs its
            // time between two equal pictures.
            self.publish(h, vec![])?;
            let ms = crate::wait::step_time(self, a.n(0), ms.unwrap_or(1000));
            return wait(Wait::Until(h.now_ms() + ms.max(1) as u64));
        }
        let area = (a.len() >= 6).then(|| a.rect(2));
        wait(Wait::transition(self, h, a.n(0), ms, area)?)
    }
}

fn wait(wait: Wait) -> Answer {
    Ok(Some(Flow::Wait(wait)))
}
