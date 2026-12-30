// SPDX-License-Identifier: MPL-2.0
//! Buttons, sliders and tips whose pictures the player draws itself.
use crate::{
    font::Font,
    layers::Layer,
    player::{Answer, Args, Player, given},
    surface::{Rect, Surface, rgba},
    widgets::{Args2, Look, Sort},
};
use anyhow::{Context, Result};
use crysirror_core::service::FontLibrary;

/// Colours of the player's own widgets: 0xRRGGBB, and tints with their
/// strength in the high byte.
const FACE: i32 = 0xD4_D0C8;
const RAIL: i32 = 0xE2_DFDA;
const HOVER: i32 = 0x4000_80FF;
const PRESSED: i32 = 0x4000_FF80;
const OPAQUE: i32 = 0xFF00_0000_u32 as i32;

fn each(colour: i32, change: impl Fn(u32) -> u32) -> i32 {
    (0..3).fold(0, |out, n| out | ((change(colour as u32 >> (n * 8) & 255) & 255) << (n * 8)) as i32)
}
/// A third of the way from white, or three times as bright.
fn light(colour: i32) -> i32 {
    each(colour, |c| if c <= 85 { 3 * c } else { 2 * (255 - c) / 3 + c })
}
fn dark(colour: i32, by: u32) -> i32 {
    each(colour, |c| c >> by)
}

fn paint(to: &mut Surface, colour: i32, part: Rect) {
    to.fill(colour & 0xFF_FFFF | OPAQUE, Some(part));
}
fn tint(to: &mut Surface, colour: i32, part: Rect) {
    let [r, g, b, a] = rgba(colour);
    to.blend_colour([r, g, b], a, Some(part));
}
/// The raised edge of a cell.
fn edge(to: &mut Surface, face: i32, cell: Rect, sunk: bool) {
    let Rect { left: l, top: t, right: r, bottom: b } = cell;
    let (upper, lower) = if sunk { (0, 0) } else { (light(face), dark(face, 2)) };
    paint(to, upper, Rect::new(l, t, r - 1, t + 1));
    paint(to, upper, Rect::new(l, t + 1, l + 1, b - 1));
    paint(to, lower, Rect::new(l, b - 1, r, b));
    paint(to, lower, Rect::new(r - 1, t, r, b - 1));
    paint(to, dark(face, 1), Rect::new(l + 1, b - 2, r - 1, b - 1));
    paint(to, dark(face, 1), Rect::new(r - 2, t + 1, r - 1, b - 2));
}

/// An arrow: 0 up, 1 down, 2 left, 3 right.
fn arrow(to: &mut Surface, area: Rect, way: u8, colour: i32) {
    let (long, across) = if way < 2 { (area.height(), area.width()) } else { (area.width(), area.height()) };
    let count = long / 3 + i32::from(long % 3 != 0);
    let middle = (across - i32::from(across & 1 == 0)) >> 1;
    for n in 0..count {
        let row = long / 3 + if way & 1 == 0 { n } else { count - 1 - n };
        let (from, size) = (middle - n, 1 + 2 * n);
        paint(to, colour, if way < 2 {
            Rect::new(area.left + from, area.top + row, area.left + from + size, area.top + row + 1)
        } else {
            Rect::new(area.left + row, area.top + from, area.left + row + 1, area.top + from + size)
        });
    }
}

enum Face<'a> {
    Text(&'a str, &'a Font, &'a dyn FontLibrary),
    Arrow(u8, i32),
    Plain,
}

impl Player {
    /// The cells of a button: plain, pointed at, pressed and disabled.
    fn made_cells(&mut self, size: [i32; 2], colour: i32, disabled: bool, face: &Face<'_>) -> Result<Surface> {
        let [w, h] = size;
        let count = 3 + i32::from(disabled);
        let mut out = Surface::new(w * count, h, 32).context("button size")?;
        out.fill(OPAQUE, None);
        for n in 0..count {
            let cell = Rect::new(n * w, 0, (n + 1) * w, h);
            let by = i32::from(n == 2);
            let inner = Rect::new(cell.left + 1 + by, 1 + by, cell.right - 1, h - 1);
            paint(&mut out, colour, inner);
            match face {
                Face::Plain => {}
                Face::Arrow(way, ink) => {
                    let area = Rect::new(cell.left + 1 + by, 1 + by, cell.right - 2 + by, h - 2 + by);
                    if n == 3 {
                        arrow(&mut out, area.moved(1, 1), *way, 0xFF_FFFF);
                        arrow(&mut out, area, *way, 0x80_8080);
                    } else {
                        arrow(&mut out, area, *way, *ink);
                    }
                }
                Face::Text(text, font, library) => {
                    let mut font = (*font).clone();
                    let extent = font.measure(*library, text)?;
                    let at = [
                        cell.left + ((w - extent.size[0]) >> 1) - extent.at[0] + by,
                        ((h - extent.size[1]) >> 1) - extent.at[1] + by,
                    ];
                    if n == 3 {
                        (font.colour, font.shade_colour) = ([0x80; 3], [0xFF; 3]);
                        (font.shade, font.ramp) = (crate::font::Shade::Shadow([1, 1]), None);
                    }
                    font.draw(*library, &mut self.fonts.glyphs, &mut out, at, text, false)?;
                }
            }
            if n == 1 {
                tint(&mut out, HOVER, Rect::new(cell.left + 2, 2, cell.right - 3, h - 3));
            } else if n == 2 {
                paint(&mut out, dark(colour, 1), Rect::new(cell.left + 1, 1, cell.right - 1, 2));
                paint(&mut out, dark(colour, 1), Rect::new(cell.left + 1, 2, cell.left + 2, h - 1));
                tint(&mut out, HOVER, Rect::new(cell.left + 3, 3, cell.right - 3, h - 3));
            }
            edge(&mut out, colour, cell, n == 2);
        }
        Ok(out)
    }
    /// Takes a bitmap no script knows, which goes with its widget.
    pub fn keep(&mut self, surface: Surface) -> i32 {
        let id = self.add_surface(surface);
        self.stage.tags.remove(&id);
        id
    }

    /// `[x, y, width, height, disabled, text, font, priority]`
    pub fn add_made_button(&mut self, a: &Args) -> Answer {
        let more = given(a[4]).is_some();
        let (disabled, text, font, priority) = if more { (a[4] != 0, a[5], a[6], a[7]) } else { (false, 0, 0, 0) };
        let library = self.library.clone().context("no font library")?;
        let text = self.optional(text)?;
        let font = self.fonts.list.get(&font).cloned();
        let mut size = [a[2], a[3]];
        let face = match &font {
            Some(font) => {
                let extent = font.measure(library.as_ref(), &text)?;
                for n in 0..2 {
                    if size[n] == 0 {
                        size[n] = extent.size[n] + 8;
                    }
                }
                Face::Text(&text, font, library.as_ref())
            }
            None if size[0] < 8 || size[1] < 8 => return Ok(0),
            None => Face::Plain,
        };
        let cells = self.made_cells(size, FACE, disabled, &face)?;
        let surface = self.keep(cells);
        let look = Look::new(0, [-1; 2], priority);
        Ok(self.add_cells(surface, [a[0], a[1]], Sort::Button { disabled, pressed: true }, &look, true))
    }

    /// `[x, y, down, breadth, face, rail, tint, pressed tint, arrow, priority]`
    pub fn add_made_slider(&mut self, a: &Args) -> Answer {
        let down = a[2] != 0;
        let (w, face, rail, tints, ink, priority) = match given(a[3]) {
            Some(w) => (w, a[4], a[5], [a[6], a[7]], a[8], a[9]),
            None => (16, FACE, RAIL, [HOVER, PRESSED], 0, 0),
        };
        if w < 8 {
            return Ok(0);
        }
        let turn = |x: i32, y: i32| if down { [x, y] } else { [y, x] };
        let [width, height] = turn(3 * w, 4);
        let mut grip = Surface::new(width, height, 32).context("slider size")?;
        grip.fill(OPAQUE, None);
        for n in 0..3 {
            let ([l, t], [r, b]) = (turn(n * w, 0), turn((n + 1) * w, 4));
            let cell = Rect::new(l, t, r, b);
            let inner = Rect::new(l + 1, t + 1, r - 2, b - 2);
            paint(&mut grip, face, inner);
            if n > 0 {
                tint(&mut grip, tints[n as usize - 1], inner);
            }
            edge(&mut grip, face, cell, false);
        }
        let [width, height] = turn(w, 3);
        let mut back = Surface::new(width, height, 32).context("slider size")?;
        back.fill(rail & 0xFF_FFFF | OPAQUE, None);
        let first = if down { 0 } else { 2 };
        let arrows = [first, first + 1].map(|way| self.made_cells([w, w], face, true, &Face::Arrow(way, ink)));
        let [one, two] = arrows;
        let (grip, back, one, two) = (self.keep(grip), self.keep(back), self.keep(one?), self.keep(two?));
        let args = Args2 {
            at: [a[0], a[1]],
            caps: [1, 2],
            rail_caps: [1, 1],
            down,
            disabled: false,
            look: Look::new(0, [-1; 2], priority),
            ..Args2::default()
        };
        Ok(self.build_slider(&args, grip, back, [one, two], true))
    }

    /// Shows the tip of the widget under a resting mouse.
    pub fn tick_tip(&mut self) -> Result<()> {
        let rest = self.now.saturating_sub(self.widgets.since);
        let wanted = self.widgets.tips.and_then(|[delay, stay]| {
            let (delay, stay) = (delay.max(0) as u64, stay.max(0) as u64);
            let widget = self.widgets.list.get(&self.widgets.over)?;
            let due = rest >= delay && (stay == 0 || rest <= delay + stay);
            (due && widget.state != 2 && !widget.tip.is_empty())
                .then(|| (self.widgets.over, widget.tip.clone()))
        });
        let shown = self.widgets.shown;
        if wanted.as_ref().map(|(id, ..)| *id) == shown.map(|(id, _)| id) {
            return Ok(());
        }
        if let Some((_, layer)) = self.widgets.shown.take() {
            if let Some(Layer { body: crate::layers::Body::Picture(picture), .. }) = self.stage.layers.remove(&layer) {
                self.stage.surfaces.remove(&picture.source);
            }
        }
        let Some((id, text)) = wanted else { return Ok(()) };
        let Some(font) = self.fonts.list.get(&self.widgets.font).cloned() else { return Ok(()) };
        let library = self.library.clone().context("no font library")?;
        let extent = font.measure(library.as_ref(), &text)?;
        let [w, h] = extent.size.map(|n| n + 10);
        let mut box_ = Surface::new(w, h, 32).context("tip size")?;
        box_.alpha = true;
        box_.fill(0x8000_0000_u32 as i32, Some(Rect::new(4, 4, w, h)));
        paint(&mut box_, 0x44_5F97, Rect::new(0, 0, w - 4, h - 4));
        paint(&mut box_, 0xFF_FFE1, Rect::new(1, 1, w - 5, h - 5));
        let at = [3 - extent.at[0], 3 - extent.at[1]];
        font.draw(library.as_ref(), &mut self.fonts.glyphs, &mut box_, at, &text, false)?;
        // Below the pointer, or above it where there is no room.
        let (mouse, canvas) = (self.input.at, self.config.canvas.map(|n| n as i32));
        let x = mouse[0].min(canvas[0] - w);
        let y = if mouse[1] + 20 + h > canvas[1] { mouse[1] - h } else { mouse[1] + 20 };
        let source = self.keep(box_);
        let layer = self.stage.surfaces.get(&source).and_then(|s| Layer::picture(source, s, None, [x, y], i32::MIN));
        let Some(layer) = layer else { return Ok(()) };
        let handle = self.handle();
        self.stage.layers.insert(handle, Layer { visible: true, ..layer });
        self.widgets.shown = Some((id, handle));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shades_keep_to_their_channel() {
        assert_eq!(light(0xD4_1000), 0xF0_3000);
        assert_eq!(dark(0xD4_D0C8, 1), 0x6A_6864);
    }

    #[test]
    fn arrows_point_their_way() {
        let mut to = Surface::new(9, 9, 32).unwrap();
        arrow(&mut to, Rect::new(0, 0, 9, 9), 0, 0xFF_FFFF);
        let lit = |to: &Surface, y| (0..9).filter(|x| to.sample(*x, y).colour[0] == 255).count();
        assert_eq!([lit(&to, 2), lit(&to, 3), lit(&to, 4), lit(&to, 5), lit(&to, 6)], [0, 1, 3, 5, 0]);
    }
}
