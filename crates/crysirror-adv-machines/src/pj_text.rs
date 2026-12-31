// SPDX-License-Identifier: MPL-2.0
//! PJADV text handles. Native cursor units are CP932 byte cells, not Unicode indices.
use super::*;
use crate::scene::Layers;
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[path = "pj_text_fonts.rs"]
mod fonts;
#[path = "pj_text_inline.rs"]
mod inline;
pub(crate) use fonts::Fonts;
use inline::{Item, Tokens};
pub(crate) use inline::{expand_numbers, prefix, units};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Format {
    pub face: Option<[u32; 4]>,
    pub edge: Option<[u32; 4]>,
    pub shadow: Option<([f32; 2], u32)>,
    pub ruby: Option<[i32; 2]>,
    pub flags: u32,
    pub hidden: bool,
    cursor: u32,
    cells: BTreeMap<u32, Cell>,
    // 450480 marks a record for deletion. It still occupies a pool
    // slot (and may be on the outgoing screen) until 451720.
    #[serde(default)]
    retired: usize,
    // 452810 drops the base pointer at +94 only. +98 is a separate
    // array of ruby records, cleared by 453390, not by backspace.
    #[serde(default)]
    retained_ruby: Vec<Value>,
    // Scratch space set by Ui immediately before a text opcode.
    #[serde(skip)]
    free: Option<usize>,
    #[serde(default)]
    animation: Option<HandleClock>,
}
#[derive(Clone, Serialize, Deserialize)]
struct HandleClock {
    elapsed: u32,
    duration: u32,
    spacing: u32,
    step: u32,
    fade: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Cell {
    #[serde(default)]
    complete: bool,
    width: u32,
    glyph: Value,
    annotations: Vec<Value>,
}
fn rgb(v: u32) -> [u8; 3] {
    let [_, r, g, b] = v.to_be_bytes();
    [r, g, b]
}
fn rgba(v: u32) -> [u8; 4] {
    let [r, g, b] = rgb(v);
    [r, g, b, 255]
}

// 450F30: a nonzero high half selects a signed numerator over an unsigned denominator.
pub(crate) fn offset(v: i32) -> Result<f32> {
    let a = v.unsigned_abs();
    if a <= 65535 {
        return Ok(v as f32);
    }
    ensure!(a & 65535 != 0, "zero PJADV text offset denominator");
    Ok(v.signum() as f32 * (a >> 16) as f32 / (a & 65535) as f32)
}
pub(crate) fn valid(b: &[i32; 9]) -> bool {
    b[..2].iter().all(|v| v.unsigned_abs() <= 16384)
        && b[2..4].iter().all(|v| (1..=16384).contains(v))
        && (1..=512).contains(&b[4])
        && b[5..7].iter().all(|v| (1..=16384).contains(v))
}
fn dimensions(b: &[i32; 9]) -> (u32, u32) {
    let cols = (1 + (b[2] - b[4]).max(0) / b[5].max(1)) as u32 * 2;
    let rows = (1 + (b[3] - b[4]).max(0) / b[6].max(1)) as u32;
    (cols, cols * rows)
}
fn width(ch: char) -> u32 {
    if ch.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&ch) {
        1
    } else {
        2
    }
}
impl Format {
    pub fn valid(&self) -> bool {
        self.cells.len() <= 65536
            && self.retained_ruby.len() <= 65536
            && self.cursor <= 537_000_000
            && self
                .cells
                .values()
                .all(|c| matches!(c.width, 1 | 2) && c.annotations.len() <= 4096)
            && self.ruby.is_none_or(|[size, offset]| {
                (1..=512).contains(&size) && offset.unsigned_abs() <= 16384
            })
    }
    pub(crate) fn glyph_count(&self) -> usize {
        self.cells.values().fold(
            self.retired.saturating_add(self.retained_ruby.len()),
            |n, c| n.saturating_add(1 + c.annotations.len()),
        )
    }
    pub(crate) fn prepare_glyphs(&mut self, available: usize) {
        self.free = Some(available);
    }
    pub(crate) fn sweep_glyphs(&mut self) {
        self.retired = 0;
        self.free = None;
    }
    fn retire(&mut self, position: u32) -> bool {
        if let Some(cell) = self.cells.remove(&position) {
            self.retired = self.retired.saturating_add(1);
            self.retained_ruby.extend(cell.annotations);
            true
        } else {
            false
        }
    }
    pub fn clear(&mut self) {
        self.retired = self.glyph_count();
        self.retained_ruby.clear();
        self.animation = None;
        self.cells.clear();
        self.cursor = 0;
    }
    pub fn locate(&mut self, b: &[i32; 9], x: i32, y: i32) {
        let (cols, limit) = dimensions(b);
        self.cursor = (x as u16 as u32).min(cols) + cols * (y as u16 as u32).min(limit / cols);
    }
    pub fn erase(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        if !self.retire(self.cursor)
            && self.cursor > 0
            && self
                .cells
                .get(&(self.cursor - 1))
                .is_some_and(|c| c.width == 2)
        {
            self.cursor -= 1;
            self.retire(self.cursor);
        }
    }
    fn glyph(&self, b: &[i32; 9], ch: char, x: f32, y: f32, size: i32) -> Value {
        let face = self.face.unwrap_or([b[7] as u32; 4]);
        let mut style = json!({"bold":b[8]&0x10000!=0,"italic":b[8]&0x20000!=0});
        if let Some(edge) = self.edge {
            style["outline"] = json!({"radius":1,"kernel":"square","color":rgba(edge[0])});
        }
        if let Some((offset, color)) = self.shadow {
            style["shadow"] = json!({"offset":offset,"color":rgba(color)});
        }
        if face[0] != face[3] {
            style["gradient"] = json!({"axis":if face[0]==face[1]{"vertical"}else if face[0]==face[2]{"horizontal"}else{"diagonal"},"colors":[rgb(face[0]),rgb(face[3])],"cell_size":size});
        }
        let mut glyph = json!({"character":ch,"baseline":[x,y+size as f32],"color":rgba(face[0]),"size":size,"style":style});
        // 46E1FE: single-byte glyph positions use the half-pitch, not
        // proportional advances. Constrain the host outline to that cell.
        if width(ch) == 1 {
            glyph["cell_width"] = json!(if size == b[4] {
                (b[5] / 2).clamp(1, 4096)
            } else {
                (size / 2).max(1)
            });
        }
        glyph
    }
    fn write_char(&mut self, b: &[i32; 9], ch: char) -> bool {
        let (cols, limit) = dimensions(b);
        if ch == '\n' {
            self.cursor = (self.cursor / cols + 1) * cols;
            return self.cursor < limit;
        }
        let n = width(ch);
        if self.cursor + n > limit || self.cells.len() >= 65536 {
            return false;
        }
        let i = self.cursor;
        if i > 0 && self.cells.get(&(i - 1)).is_some_and(|c| c.width == 2) {
            self.retire(i - 1);
        }
        for k in i..i + n {
            self.retire(k);
        }
        if self.flags & 8 == 0 {
            // 452541 / 452705: an unsuccessful allocation leaves the
            // replaced glyph retired and does not advance the cursor.
            if let Some(free) = &mut self.free {
                if *free == 0 {
                    return false;
                }
                *free -= 1;
            }
            let x = ((i % cols) as i32 * b[5]) / 2;
            let y = (i / cols) as i32 * b[6];
            let glyph = self.glyph(b, ch, x as f32, y as f32, b[4]);
            self.cells.insert(
                i,
                Cell {
                    complete: false,
                    width: n,
                    glyph,
                    annotations: vec![],
                },
            );
        }
        self.cursor += n;
        true
    }
    fn annotate(&mut self, b: &[i32; 9], base: &str, reading: &str) {
        let start = self.cursor;
        for token in Tokens(base) {
            if let Item::Scalar(c) = token
                && !self.write_char(b, c)
            {
                return;
            }
        }
        let Some([size, offset]) = self.ruby else {
            return;
        };
        let reading = Tokens(reading).filter_map(|t| {
            if let Item::Scalar(c) = t {
                Some(c)
            } else {
                None
            }
        });
        let count = reading.clone().count() as i32;
        if count == 0 || count > 4096 || !self.cells.contains_key(&start) {
            return;
        }
        let (cols, _) = dimensions(b);
        let span = ((self.cursor - start) as i32 * b[5]) / 2;
        let step = size.min(span / count);
        let x = (start % cols) as i32 * b[5] / 2 + (span - count * step + step - size) / 2;
        let y = (start / cols) as i32 * b[6] - offset;
        let allocated = (count as usize).min(self.free.unwrap_or(usize::MAX));
        if let Some(free) = &mut self.free {
            *free -= allocated;
        }
        let glyphs = reading
            .take(allocated)
            .enumerate()
            .map(|(i, ch)| self.glyph(b, ch, (x + i as i32 * step) as f32, y as f32, size))
            .collect();
        self.cells.get_mut(&start).unwrap().annotations = glyphs;
    }
    pub fn write(&mut self, b: &[i32; 9], text: &str) {
        let original = self.face;
        let mut tokens = Tokens(text);
        while !tokens.0.is_empty() {
            let raw = tokens.0;
            let Some(token) = tokens.next() else { break };
            match token {
                Item::Scalar(ch) => {
                    if !self.write_char(b, ch) {
                        break;
                    }
                }
                Item::Colour(rgb) => self.face = Some([rgb; 4]),
                Item::Ruby(base, reading) => self.annotate(b, base, reading),
                // Scenario operands are expanded at execution time. Other
                // callers (e.g. a user-supplied name) have no bank context.
                Item::Number(..) => {
                    if !raw[..raw.len() - tokens.0.len()]
                        .chars()
                        .all(|c| self.write_char(b, c))
                    {
                        break;
                    }
                }
            }
        }
        self.face = original;
        self.free = None;
    }
    // 40e714 copies the NUL-terminated text buffer, not the glyphs
    // following a locate gap or interline ruby annotations.
    pub(crate) fn name_text(&self) -> String {
        let mut text = String::new();
        let mut offset = 0;
        for (&i, c) in &self.cells {
            if i != offset {
                break;
            }
            if let Some(ch) = c.glyph["character"].as_str() {
                text.push_str(ch);
            }
            offset += c.width;
        }
        text
    }

    // 46ce90 queues glyphs with a running start offset. 46cfc0 hides
    // only pending entries. 46f100 arms each entry at its start tick,
    // then 46cd20 computes opacity on subsequent ticks.
    pub(crate) fn start_handle(&mut self, spacing: u32, step: u32, fade: u32) -> u32 {
        let n = self.cells.values().filter(|c| !c.complete).count() as u32;
        if n == 0 {
            return 0;
        }
        let last = (n - 1).saturating_mul(spacing).div_ceil(step.max(1));
        let ticks = last.saturating_add(1 + fade.max(1));
        let duration = (u64::from(ticks) * 1000)
            .div_ceil(60)
            .min(u64::from(u32::MAX)) as u32;
        self.animation = Some(HandleClock {
            elapsed: 0,
            duration,
            spacing,
            step,
            fade,
        });
        duration
    }
    pub(crate) fn advance_handle(&mut self, dt: u32) -> bool {
        let Some(clock) = &mut self.animation else {
            return false;
        };
        clock.elapsed = clock.elapsed.saturating_add(dt);
        if clock.elapsed >= clock.duration {
            for cell in self.cells.values_mut() {
                cell.complete = true;
            }
            self.animation = None;
        }
        true
    }
    fn paint(&self, b: &[i32; 9]) -> Value {
        if let Some(clock) = &self.animation {
            let tick = u64::from(clock.elapsed) * 60 / 1000;
            let mut start = 0u64;
            let mut glyphs = Vec::new();
            for c in self.cells.values() {
                let alpha = if c.complete {
                    255
                } else {
                    let first = start.div_ceil(u64::from(clock.step.max(1))) + 1;
                    start += u64::from(clock.spacing);
                    let age = tick.saturating_sub(first);
                    let fade = u64::from(clock.fade.max(1));
                    ((age * 255 + fade / 2) / fade).min(255)
                };
                if alpha == 0 {
                    continue;
                }
                for g in std::iter::once(&c.glyph).chain(c.annotations.iter()) {
                    let mut glyph = g.clone();
                    if let Some(a) = glyph.get_mut("color").and_then(|v| v.get_mut(3)) {
                        *a = json!(alpha);
                    }
                    glyphs.push(glyph);
                }
            }
            glyphs.extend(self.retained_ruby.iter().cloned());
            return json!({"kind":"glyph_run","font":"default","size":b[4],"color":rgba(b[7] as u32),"glyphs":glyphs});
        }
        let glyphs: Vec<_> = self
            .cells
            .values()
            .flat_map(|c| std::iter::once(&c.glyph).chain(&c.annotations))
            .chain(&self.retained_ruby)
            .collect();
        json!({"kind":"glyph_run","font":"default","size":b[4],"color":rgba(b[7] as u32),"glyphs":glyphs})
    }
    pub fn draw(&self, b: &[i32; 9], id: i32, layers: &mut Layers) {
        if self.hidden || (self.cells.is_empty() && self.retained_ruby.is_empty()) {
            return;
        }
        let key = 150000 + id as u32;
        layers.insert(
            key,
            json!({"id":key,"rect":&b[..4],"order":[50000,id],"paint":self.paint(b)}),
        );
    }
    pub fn message(&self, b: &[i32; 9], layer: &mut Value) {
        if let Some(s) = layer["paint"]["text"].as_str() {
            let mut temp = Self {
                face: self.face,
                edge: self.edge,
                shadow: self.shadow,
                ruby: self.ruby,
                flags: self.flags,
                ..Default::default()
            };
            temp.write(b, s);
            layer["paint"] = temp.paint(b);
        }
    }
}
