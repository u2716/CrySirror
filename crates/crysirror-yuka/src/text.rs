// SPDX-License-Identifier: MPL-2.0
//! Native text setting: fixed cells, line-head rules, indents and `@` codes.
use crate::{
    settings::{Font, Profile, Settings},
    stage::{Content, Glyph, Image, Item, Layer, Sprite, Stage, Style},
};
use std::sync::Arc;

/// Whether the native player stores the character in one CP932 byte.
pub(crate) fn narrow(c: char) -> bool {
    c < '\u{80}' || ('\u{ff61}'..='\u{ff9f}').contains(&c)
}

impl Font {
    /// Pen step of one character; a font without a step uses its own cells.
    pub fn step(&self, c: char) -> i32 {
        let full = if self.advance[0] > 0 {
            self.advance[0]
        } else {
            self.cell()
        };
        if narrow(c) { full / 2 } else { full }
    }
    pub fn line(&self) -> i32 {
        self.advance[1]
    }
    /// Width of a drawn full-width character.
    pub fn cell(&self) -> i32 {
        if self.width > 0 {
            self.width
        } else {
            self.height
        }
    }
}

/// Splits `@x(…)` off the front: the arguments and the length with brackets.
fn code<'a>(text: &'a [char], name: &str) -> Option<(&'a [char], usize)> {
    let rest = text.strip_prefix(&['@'])?;
    let mut length = 1;
    for c in name.chars() {
        (rest.get(length - 1) == Some(&c)).then_some(())?;
        length += 1;
    }
    (text.get(length) == Some(&'(')).then_some(())?;
    let body = &text[length + 1..];
    let end = body
        .iter()
        .position(|c| matches!(c, ')' | '\r' | '\n'))
        .unwrap_or(body.len());
    let closed = usize::from(body.get(end) == Some(&')'));
    Some((&body[..end], length + 1 + end + closed))
}

/// The leading integer of an argument, zero without one.
pub(crate) fn number(text: &[char]) -> i32 {
    let text: String = text.iter().collect();
    let text = text.trim_start();
    let end = text
        .char_indices()
        .find(|(i, c)| !(c.is_ascii_digit() || *i == 0 && matches!(c, '-' | '+')))
        .map_or(text.len(), |(i, _)| i);
    text[..end].parse().unwrap_or(0)
}

/// Pixel width of text with its codes left out.
pub(crate) fn width(font: &Font, text: &[char]) -> i32 {
    let mut total = 0;
    let mut at = 0;
    while at < text.len() {
        if let Some((_, length)) = code(&text[at..], "m").or_else(|| code(&text[at..], "r")) {
            at += length;
            continue;
        }
        total += font.step(text[at]);
        at += 1;
    }
    total
}

/// Everything besides the layer that setting a character looks at.
pub(crate) struct Setter<'a> {
    pub settings: &'a Settings,
    pub profile: &'a Profile,
    /// Looks up colours that name a global flag.
    pub flag: &'a dyn Fn(i32) -> i32,
    pub now: u64,
}

/// Colours above 24 bits name the global flag that holds the colour.
pub(crate) fn colour(value: i32, flag: &dyn Fn(i32) -> i32) -> i32 {
    if value as u32 > 0xff_ffff {
        flag(value & 0xff_ffff)
    } else {
        value
    }
}

pub(crate) enum Put {
    /// Characters used up.
    Used(usize),
    /// The page is full; the reader turns it before this character is set.
    Full,
}

impl Setter<'_> {
    fn style(&self, layer: &Layer, font: i32) -> Style {
        let choose = |own: i32, default: i32| if own == -1 { default } else { own };
        Style {
            font: self.settings.font(font),
            colour: colour(layer.colour, self.flag),
            effect: if layer.effect <= 0 {
                self.settings.effect
            } else {
                layer.effect
            },
            shadow: choose(layer.shadow, self.settings.shadow),
            border: choose(layer.border, self.settings.border),
        }
    }

    pub fn break_line(&self, layer: &mut Layer) {
        let line = self.settings.font(layer.font).line();
        let pen = &mut layer.pen;
        // A line that just wrapped by itself takes its break with it.
        if pen.at[0] == pen.last[0] {
            pen.at = [pen.rect[0], pen.at[1] + line];
            pen.full |= pen.at[1] + line >= pen.rect[3];
        }
        pen.last = pen.at;
    }

    /// Moves the pen past a glyph and wraps when the next one cannot fit.
    fn step(&self, layer: &mut Layer, step: i32, next: i32, line: i32) {
        let pen = &mut layer.pen;
        pen.at[0] += step;
        pen.last = pen.at;
        let [left, top, right, bottom] = pen.rect;
        if [left, top, right, bottom] == [0; 4] || next + pen.at[0] < right {
            return;
        }
        pen.at = [left, pen.at[1] + line];
        pen.full |= pen.at[1] + line >= bottom;
    }

    fn glyph(&self, stage: &mut Stage, id: i32, c: char) {
        let Some(layer) = stage.edit(id) else { return };
        let style = self.style(layer, layer.font);
        let glyph = Glyph {
            character: c,
            at: layer.pen.at,
        };
        let step = style.font.step(c);
        let next = style.font.advance[0].max(0);
        self.step(layer, step, next, style.font.line());
        if let Some(Item {
            content: Content::Text(last, glyphs),
            recorded: false,
            ..
        }) = layer.items.last_mut()
            && *last == style
        {
            glyphs.push(glyph);
        } else {
            stage.add(id, Content::Text(style, vec![glyph]));
        }
    }

    /// Sets a picture from a font sheet as one glyph of the text.
    pub fn picture(
        &self,
        stage: &mut Stage,
        id: i32,
        sheet: Option<&Arc<crate::assets::Picture>>,
        number: i32,
        tinted: bool,
    ) {
        let (Some(sheet), Some(layer)) = (sheet, stage.edit(id)) else {
            return;
        };
        let image = Image::new(&sheet.asset, sheet.clone());
        let [w, h] = image.frame_size(number.max(0) as usize);
        let font = self.settings.font(layer.font);
        let sprite = Sprite::new(image, number, layer.pen.at, 2, self.now);
        let colour = colour(layer.colour, self.flag);
        let step = font.advance[0].max(w);
        self.step(layer, step, step, font.line().max(h));
        stage.add(
            id,
            if tinted {
                Content::Tinted(sprite, colour)
            } else {
                Content::Picture(sprite)
            },
        );
    }

    fn ruby(&self, stage: &mut Stage, id: i32, count: i32, text: &[char]) {
        let Some(layer) = stage.edit(id) else { return };
        let style = self.style(layer, self.settings.ruby_font);
        let base = self.settings.font(layer.font);
        let step = if base.advance[0] == 0 {
            base.advance[1]
        } else {
            base.advance[0]
        };
        // The base text was set just before, so the pen is at its end even
        // when the line has wrapped since.
        let [x, y] = layer.pen.last;
        let mut x = x - count * step / 2 - width(&style.font, text) / 2;
        let y = y - style.font.line();
        let glyphs = text
            .iter()
            .map(|c| {
                let at = [x, y];
                x += style.font.step(*c);
                Glyph { character: *c, at }
            })
            .collect();
        stage.add(id, Content::Ruby(style, glyphs));
    }

    /// Sets the next character or code of `text` on a layer. `turned` says
    /// that the reader has just turned a full page for this very character.
    pub fn put(&self, stage: &mut Stage, id: i32, text: &[char], turned: bool) -> Put {
        let Some(layer) = stage.edit(id) else {
            return Put::Used(text.len());
        };
        let Some(&c) = text.first() else {
            return Put::Used(0);
        };
        let tied = |i: usize| {
            text.get(i)
                .is_some_and(|c| !narrow(*c) && self.profile.kinsoku.contains(c))
        };
        let font = self.settings.font(layer.font);
        let mut hung = false;
        if !turned {
            if layer.pen.last[0] != layer.pen.at[0] && tied(0) && !tied(1) {
                layer.pen.at = layer.pen.last;
                layer.pen.full = false;
                hung = true;
            }
            if self.profile.push_out
                && layer.pen.at[0] != layer.pen.rect[0]
                && !tied(0)
                && tied(1)
                && tied(2)
            {
                let run = (1..text.len()).take_while(|i| tied(*i)).count();
                if layer.pen.at[0] + width(&font, &text[..=run]) >= layer.pen.rect[2] {
                    self.break_line(layer);
                }
            }
            if !hung && layer.pen.at[0] == layer.pen.rect[0] {
                let opening = self
                    .profile
                    .indents
                    .iter()
                    .find(|mark| mark.chars().eq(text.iter().copied().take(mark.chars().count())));
                if layer.pen.at[1] == layer.pen.rect[1] {
                    if let Some(mark) = opening {
                        layer.pen.indent = mark.chars().map(|c| font.step(c)).sum();
                    }
                } else if opening.is_none() && font.advance[0] > 0 && !layer.pen.full {
                    layer.pen.at[0] += layer.pen.indent / font.advance[0] * font.advance[0];
                    layer.pen.last = layer.pen.at;
                }
            }
            if layer.pen.full {
                return Put::Full;
            }
        }
        if let Some((body, length)) = code(text, "r") {
            let (count, ruby) = match body.iter().position(|c| *c == ',') {
                Some(comma) => (&body[..comma], &body[comma + 1..]),
                None => (body, &[][..]),
            };
            self.ruby(stage, id, number(count), ruby);
            return Put::Used(length);
        }
        if let Some((body, length)) = code(text, "m") {
            let count = (number(body).max(0) as usize).min(text.len() - length);
            let word = width(&font, &text[length..length + count]);
            if word + layer.pen.at[0] >= layer.pen.rect[2] {
                self.break_line(layer);
            }
            return Put::Used(length);
        }
        if let Some((body, length)) = code(text, "gf") {
            let sheet = self.settings.graphic_font.as_ref();
            self.picture(stage, id, sheet, number(body), false);
            return Put::Used(length);
        }
        if let Some((body, length)) = code(text, "of") {
            let sheet = self.settings.original_font.as_ref();
            self.picture(stage, id, sheet, number(body), true);
            return Put::Used(length);
        }
        self.glyph(stage, id, c);
        // Spaces after a hanging mark would open the next line.
        let spaces = if hung {
            text[1..].iter().take_while(|c| **c == '\u{3000}').count()
        } else {
            0
        };
        Put::Used(1 + spaces)
    }

    /// One line of text outside the flow, at a fixed place of its layer.
    pub fn label(&self, text: &str, font: i32, colour: i32, effect: i32, at: [i32; 2]) -> Content {
        let font = self.settings.font(font);
        let mut x = at[0];
        let glyphs = text
            .chars()
            .map(|character| {
                let at = [x, at[1]];
                x += if narrow(character) {
                    font.cell() / 2
                } else {
                    font.cell()
                };
                Glyph { character, at }
            })
            .collect();
        let style = Style {
            font,
            colour: self::colour(colour, self.flag),
            effect: if effect <= 0 {
                self.settings.effect
            } else {
                effect
            },
            shadow: self.settings.shadow,
            border: self.settings.border,
        };
        Content::Label(style, glyphs)
    }
}

pub(crate) fn label_width(font: &Font, text: &str) -> i32 {
    text.chars()
        .map(|c| if narrow(c) { font.cell() / 2 } else { font.cell() })
        .sum()
}
