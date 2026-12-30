// SPDX-License-Identifier: MPL-2.0
//! Backgrounds, characters and full-screen effects as the shared words describe them.

pub mod background;
pub mod character;
mod motion;

use crate::{
    bend::Bend,
    draw::{Canvas, Draw, SCREEN, with_opacity},
    geometry::rect,
    vars::{Vars, *},
};
use background::{Shard, Surface, Waves};
use character::{Character, Mouths};
use std::sync::Arc;

pub const BACKGROUNDS: usize = 8;
pub const CHARACTERS: usize = 16;
/// Words that describe one background or one character, and those of its offsets.
pub const STRIDE: usize = 20;
pub const OFFSET_STRIDE: usize = 10;
const LAYERS: i32 = 100;
/// Words for the strength of a blur of everything and for its layer.
const BLURS: [[usize; 2]; 2] = [
    [SW_FEATHERING, SW_FEATHERING_PRI],
    [SW_FEATHERING2, SW_FEATHERING2_PRI],
];

#[derive(Default)]
pub struct Scene {
    pub backgrounds: [Surface; BACKGROUNDS],
    pub characters: [Option<Character>; CHARACTERS],
    pub mouths: Mouths,
    pub(crate) motion: motion::Motion,
    pub waves: Waves,
    /// SC3 has a separate parameter bank for character distortion. The
    /// reference leaves CHAWave::CalcPos empty, so no mesh is inferred.
    pub character_waves: Waves,
    /// Waves on everything.
    pub screen_waves: Waves,
    pub shards: Vec<Shard>,
    /// Pictures of the screen that stand in for a background.
    captures: [Option<Arc<Vec<Draw>>>; 2],
    /// One whose black parts hide a background.
    silhouette: Option<Arc<Vec<Draw>>>,
}

/// The number of a buffer from its bit, as most instructions name it.
pub fn slot(bits: i32) -> usize {
    (bits.max(1) as u32).ilog2() as usize
}

impl Scene {
    pub(crate) fn draw_wave_backgrounds(&mut self, canvas: &mut Canvas, vars: &Vars) {
        // Translate just the visual work words. The script may use the old
        // locations for other purposes so they must never be overwritten.
        let mut mapped = Vars::default();
        let mut slots = Vec::new();
        for id in 0..BACKGROUNDS {
            if !vars.flag(SF_BG1DISP + id) {
                continue;
            }
            let from = 4500 + 40 * id;
            let to = SW_BG1POSX + STRIDE * id;
            mapped.work[to..to + STRIDE].copy_from_slice(&vars.work[from..from + STRIDE]);
            mapped[SW_BG1SURF + id] = vars[3400 + id];
            mapped.set_flag(SF_BG1DISP + id, true);
            slots.push((vars[from + 8], id));
        }
        slots.sort_unstable();
        for (priority, id) in slots {
            let start = canvas.draws.len();
            self.draw_background(canvas, &mut mapped, id, priority);
            for draw in &mut canvas.draws[start..] {
                if !matches!(draw.paint, crate::draw::Paint::Fill)
                    && mapped[SW_BG1DISPMODE + STRIDE * id] != 3
                {
                    draw.transform =
                        crate::geometry::Affine::scale(2. / 3., 2. / 3.).after(draw.transform);
                }
            }
        }
    }
    pub fn draw(&mut self, canvas: &mut Canvas, vars: &mut Vars) {
        for layer in 0..=LAYERS {
            for id in 0..BACKGROUNDS {
                self.draw_background(canvas, vars, id, layer);
            }
            for id in 0..CHARACTERS {
                let surface = vars[SW_CHA1SURF + id] as usize;
                if let Some(Some(character)) = self.characters.get(surface) {
                    character.draw(canvas, vars, id, layer, &self.mouths);
                }
            }
            for id in 0..2 {
                draw_mask(canvas, vars, id, layer);
            }
            for [strength, priority] in BLURS {
                if vars[priority] == layer {
                    Bend::blur(vars[strength]).for_each(|blur| canvas.bend(blur));
                }
            }
            if vars.flag(SF_BGEFF1DISP)
                && vars[SW_EFF_WAVE_PRI] == layer
                && let Some(waves) = self.screen_waves.bend()
            {
                canvas.bend(waves);
            }
            if vars[SW_MOSAIC_PRI] == layer
                && let Some(mosaic) = Bend::mosaic(vars[SW_MOSAIC])
            {
                canvas.bend(mosaic);
            }
            for (id, capture) in self.captures.iter_mut().enumerate() {
                let [priority, buffer] = [SW_EFF_CAP_PRI, SW_EFF_CAP_BUF];
                if vars[buffer + 2 * id] != 0
                    && vars[priority + 2 * id] == layer
                    && let Some(new) = canvas.capture()
                {
                    *capture = Some(new);
                }
            }
            if vars.flag(SF_MASK_CAPTURE) && vars[SW_MASK_CAPTURE_PRI] == layer {
                self.silhouette = canvas.capture();
            }
        }
    }
}

/// One of the two color fills with a place among the layers.
fn draw_mask(canvas: &mut Canvas, vars: &Vars, id: usize, layer: i32) {
    let word = |index: usize| vars[index + 7 * id];
    let opacity = vars[SW_MASK1ALPHA_OFS + id] + word(SW_MASK1ALPHA);
    if word(SW_MASK1PRI) != layer || opacity <= 0 {
        return;
    }
    let [x, y, w, h] =
        [SW_MASK1POSX, SW_MASK1POSY, SW_MASK1SIZEX, SW_MASK1SIZEY].map(|index| word(index) as f32);
    let target = if w == 0.0 || h == 0.0 {
        SCREEN
    } else {
        rect(x, y, w, h)
    };
    let color = vars.color(SW_MASK1COLOR + 7 * id);
    canvas.fill(
        target,
        with_opacity(color, (opacity as f32 / 256.0).min(1.0)),
    );
}
