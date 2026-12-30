// SPDX-License-Identifier: MPL-2.0
//! Turns the stage into shared engine layers and sends what changed.
use crate::{
    settings::Profile,
    stage::{Blend, Content, Glyph, Image, Layer, Raster, Stage, Style, Tone},
};
use anyhow::Result;
use crysirror_core::service::TextMeasurement;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

/// Baseline of the native Gothic face within its cell.
const ASCENT: f32 = 0.859;

fn rgba(colour: i32) -> [u8; 4] {
    let [r, g, b, _] = colour.to_le_bytes();
    [r, g, b, 255]
}

fn tone(tone: &Tone) -> Option<Json> {
    if *tone == Tone::default() {
        return None;
    }
    let mut add = [0.0f32; 3];
    let mut shift = |colour: Option<i32>, sign: f32| {
        if let Some(colour) = colour {
            for (sum, level) in add.iter_mut().zip(rgba(colour)) {
                *sum += sign * f32::from(level) / 255.0;
            }
        }
    };
    shift(tone.add, 1.0);
    shift(tone.subtract, -1.0);
    let mut filter = json!({});
    if tone.sepia {
        filter["mono"] = json!(1.0);
        filter["luma_weights"] = json!([0.299, 0.587, 0.114]);
        for (sum, level) in add.iter_mut().zip([0.078512, -0.00868, -0.161252]) {
            *sum += level;
        }
    } else if tone.monochrome {
        filter["mono"] = json!(1.0);
        filter["luma_weights"] = json!([0.3, 0.6, 0.1]);
    }
    if tone.negative {
        filter["invert"] = json!(1.0);
    }
    if add != [0.0; 3] {
        filter["add"] = json!(add.map(|n| n.clamp(-1.0, 1.0)));
    }
    Some(filter)
}

fn wave(raster: &Raster, size: [i32; 2]) -> Json {
    let height = f64::from(size[1].max(1));
    json!({
        "kind": "wave",
        "amplitude": raster.amplitude.value / f64::from(size[0].max(1)),
        "cycles": raster.waves / 2.0,
        "phase": (raster.waves / 2.0 * raster.phase / height).rem_euclid(1.0),
    })
}

fn uv(image: &Image, [x, y, w, h]: [i32; 4]) -> [f32; 4] {
    let [iw, ih] = image.picture.size.map(|n| n as f32);
    [
        x as f32 / iw,
        y as f32 / ih,
        (x + w) as f32 / iw,
        (y + h) as f32 / ih,
    ]
}

fn glyphs(style: &Style, glyphs: &[Glyph], look: &Look) -> Json {
    let font = style.font;
    let size = font.height.clamp(1, 512) as f32;
    let border = if style.effect >= 4 { look.profile.border } else { 0 };
    // A bordered cell grows by the border, and its face sits in the middle.
    let inset = border as f32 / 2.0;
    let mut decoration = json!({"bold": font.weight >= 600});
    if style.effect == 3 {
        let offset = look.profile.shadow as f32;
        decoration["shadow"] = json!({"offset": [offset, offset], "color": rgba(style.shadow)});
    } else if border > 0 {
        decoration["outline"] = json!({
            "radius": ((border + 1) / 2).min(16),
            "color": rgba(style.border),
            "kernel": "square",
        });
    }
    let stretch = font.cell() as f32 / size;
    let half = font.cell() / 2;
    let list: Vec<Json> = glyphs
        .iter()
        .filter(|glyph| !glyph.character.is_whitespace())
        .map(|glyph| {
            let mut one = json!({
                "character": glyph.character,
                "baseline": [
                    glyph.at[0] as f32 + inset,
                    glyph.at[1] as f32 + inset + (size * ASCENT).round(),
                ],
            });
            let mut stretch = stretch;
            if let Some(em) = look.narrow.get(&glyph.character) {
                // The games' own faces draw these in exactly half a cell.
                stretch = stretch.min(half.max(1) as f32 / (em * size));
                one["cell_width"] = json!(half.max(1));
            }
            if (stretch - 1.0).abs() > 0.01 {
                one["horizontal_scale"] = json!(stretch);
            }
            one["style"] = decoration.clone();
            one
        })
        .collect();
    json!({
        "kind": "glyph_run",
        "font": look.face,
        "size": size,
        "color": rgba(style.colour),
        "glyphs": list,
    })
}

/// Advances of the characters the native player keeps in one byte.
pub(crate) fn narrow_advances(text: &dyn TextMeasurement, face: &str) -> BTreeMap<char, f32> {
    const SIZE: f32 = 64.0;
    ('!'..='~')
        .chain('\u{ff61}'..='\u{ff9f}')
        .filter_map(|c| {
            let extent = text.measure_simple(face, SIZE, c.encode_utf8(&mut [0; 4])).ok()?;
            (extent.advance > 0.0).then_some((c, extent.advance / SIZE))
        })
        .collect()
}

/// What a stage layer draws first; the rest are its items by serial.
const PICTURE: u64 = 0;

/// What besides the stage decides how it looks.
pub(crate) struct Look<'a> {
    /// Advance of the face's half-width characters, in ems.
    pub narrow: &'a BTreeMap<char, f32>,
    pub profile: &'a Profile,
    /// Engine font of the texts.
    pub face: &'a str,
    /// The whole screen moved by a shake.
    pub offset: [i32; 2],
}

#[derive(Default)]
pub(crate) struct Composer {
    ids: BTreeMap<(i32, u64), u32>,
    next: u32,
    /// What the engine shows now, by engine layer.
    shown: BTreeMap<u32, Json>,
}

impl Composer {
    fn id(&mut self, layer: i32, item: u64) -> u32 {
        *self.ids.entry((layer, item)).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }

    fn layer(&mut self, id: i32, layer: &Layer, look: &Look, canvas: [u32; 2]) -> Vec<Json> {
        let mut out = vec![];
        let [x, y] = [0, 1].map(|i| layer.origin()[i] + look.offset[i]);
        let size = layer.size();
        let level = layer.transmittance.value.clamp(0.0, 1000.0);
        let opacity = 255 - (level * 0.255) as i32;
        let blend = match layer.blend {
            Blend::Normal | Blend::Filter(_) => "normal",
            Blend::Opaque => "opaque",
            Blend::Add => "add",
            Blend::Subtract => "subtract",
        };
        let mut push = |this: &mut Self, item: u64, mut json: Json| {
            json["id"] = json!(this.id(id, item));
            // Drawn after everything of the same number that came before it.
            json["order"] = json!([id, out.len()]);
            out.push(json);
        };
        if let Blend::Filter(kind) = layer.blend {
            let filter = tone(&Tone {
                sepia: kind == 1,
                monochrome: kind == 2,
                negative: kind == 3,
                ..Tone::default()
            });
            if let Some(filter) = filter {
                push(
                    self,
                    PICTURE,
                    json!({
                        "rect": [0, 0, canvas[0], canvas[1]],
                        "paint": {"kind": "backdrop"},
                        "filter": filter,
                    }),
                );
            }
            return out;
        }
        let mut filter = tone(&layer.tone);
        if let Some(raster) = &layer.raster
            && raster.amplitude.value != 0.0
        {
            filter.get_or_insert_with(|| json!({}))["distortion"] = wave(raster, size);
        }
        let turn = layer.angle.value / 1000.0 * std::f64::consts::PI;
        let scale = [layer.scale[0].value, layer.scale[1].value];
        // The turn's centre is scaled with the picture, the scale's is fixed.
        let transform = |origin: [i32; 2]| {
            if scale == [1.0; 2] && turn == 0.0 {
                return None;
            }
            let centre = if turn == 0.0 {
                layer.scale_centre
            } else {
                layer.turn_centre
            };
            Some(json!({
                "scale_x": scale[0],
                "scale_y": scale[1],
                "rotate": turn,
                "pivot_x": centre[0] - origin[0],
                "pivot_y": centre[1] - origin[1],
            }))
        };
        // With two different centres, scaling moves the picture under the turn.
        let slide = |axis: usize| {
            if turn == 0.0 {
                0.0
            } else {
                f64::from(layer.turn_centre[axis] - layer.scale_centre[axis]) * (scale[axis] - 1.0)
            }
        };
        let [dx, dy] = [slide(0), slide(1)];
        let mut drawn = |this: &mut Self, item: u64, image: &Image, source: [i32; 4], at: [i32; 2]| {
            let [_, _, w, h] = source;
            if w <= 0 || h <= 0 || image.picture.asset.is_empty() || opacity <= 0 {
                return;
            }
            let mut json = json!({
                "rect": [f64::from(x + at[0]) + dx, f64::from(y + at[1]) + dy, w, h],
                "paint": {"kind": "image", "asset": image.picture.asset},
                "opacity": opacity,
                "blend": blend,
            });
            if source != [0, 0, size[0], size[1]] || item != PICTURE {
                json["uv"] = json!(uv(image, source));
            }
            if let Some(transform) = transform(at) {
                json["transform"] = transform;
            }
            let mut filter = filter.clone();
            if let Some(mask) = &layer.mask
                && item == PICTURE
            {
                // Black is opaque, as in a picture's own mask.
                filter.get_or_insert_with(|| json!({}))["mask"] = json!({
                    "asset": mask.picture.asset,
                    "channel": "red",
                    "scale": -1.0,
                    "offset": 255.0,
                });
            }
            if let Some(filter) = filter {
                json["filter"] = filter;
            }
            push(this, item, json);
        };
        if let Some(image) = &layer.image {
            drawn(self, PICTURE, image, [0, 0, size[0], size[1]], [0, 0]);
        }
        for item in &layer.items {
            if let Content::Copy { image, source, at } = &item.content {
                drawn(self, item.serial, image, *source, *at);
            }
        }
        let plain = look.profile.plain_sprites.contains(&id);
        let opacity = if plain { 255 } else { opacity };
        if opacity <= 0 {
            return out;
        }
        for item in layer.items.iter().filter(|item| !item.hidden) {
            let (sprite, tint) = match &item.content {
                Content::Copy { .. } => continue,
                Content::Text(style, run)
                | Content::Ruby(style, run)
                | Content::Label(style, run) => {
                    let paint = glyphs(style, run, look);
                    if paint["glyphs"].as_array().is_some_and(|list| !list.is_empty()) {
                        let (w, h) = (canvas[0], canvas[1]);
                        push(
                            self,
                            item.serial,
                            json!({"rect": [x, y, w, h], "paint": paint, "opacity": opacity}),
                        );
                    }
                    continue;
                }
                Content::Tinted(sprite, colour) => (sprite, Some(rgba(*colour))),
                Content::Named(_, sprite) | Content::Owned(sprite) | Content::Picture(sprite) => {
                    (sprite, None)
                }
            };
            if !sprite.visible || sprite.blank_ms > 0 {
                continue;
            }
            let Some(source) = sprite.image.frame(sprite.sequence, sprite.frame) else {
                continue;
            };
            let source = source.map(|n| n as i32);
            let mut json = json!({
                "rect": [x + sprite.at[0], y + sprite.at[1], source[2], source[3]],
                "paint": {"kind": "image", "asset": sprite.image.picture.asset},
                "uv": uv(&sprite.image, source),
                "opacity": opacity,
            });
            if let Some(tint) = tint {
                json["paint"]["tint"] = json!(tint);
            }
            push(self, item.serial, json);
        }
        out
    }

    /// The stage as engine layers, bottom to top.
    pub fn scene(&mut self, stage: &Stage, look: &Look) -> Vec<Json> {
        let mut out = vec![];
        for (id, layer) in &stage.layers {
            if layer.visible {
                out.extend(self.layer(*id, layer, look, stage.canvas));
            }
        }
        out
    }

    /// The operations that turn what is shown into `scene`.
    pub fn change(&mut self, scene: Vec<Json>) -> Vec<Json> {
        let mut next = BTreeMap::new();
        let mut ops = vec![];
        for layer in scene {
            let id = layer["id"].as_u64().unwrap_or(0) as u32;
            if self.shown.get(&id) != Some(&layer) {
                ops.push(json!({"op": "put", "layer": layer}));
            }
            next.insert(id, layer);
        }
        for id in self.shown.keys().filter(|id| !next.contains_key(id)) {
            ops.push(json!({"op": "remove", "id": id}));
        }
        self.shown = next;
        // Numbers of items that are gone are not used again.
        let shown = &self.shown;
        self.ids.retain(|_, id| shown.contains_key(id));
        ops
    }

    /// What is on the screen, bottom to top.
    pub fn shown(&self) -> Vec<Json> {
        let mut list: Vec<Json> = self.shown.values().cloned().collect();
        list.sort_by_key(|layer| {
            [&layer["order"][0], &layer["order"][1]].map(|n| n.as_i64().unwrap_or(0))
        });
        list
    }
}

pub(crate) fn submit(
    host: &mut dyn crysirror_core::service::HostServices,
    client: crysirror_core::state::ClientId,
    operations: &[Json],
) -> Result<()> {
    if operations.is_empty() {
        return Ok(());
    }
    let batch = serde_json::to_vec(&json!({"layers": operations}))?;
    Ok(host.submit_engine(client, 1, &batch)?)
}
