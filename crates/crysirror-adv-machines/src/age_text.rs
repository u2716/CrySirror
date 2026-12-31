// SPDX-License-Identifier: MPL-2.0
//! ADV rows and columns. A wrapped base and all of its furigana share
//! the one publication clock. History addresses each reading separately.
use super::*;
#[path = "age_text_cells.rs"]
mod cells;
use crate::scene::{Ruby, RunStyle, cell_width};

impl Catalog {
    // sys4ini_import_settings_trailer@480CC0 appends repeated key/value
    // pairs. Most consumers want the first value, JUSTIFYCHAR wants all.
    pub(super) fn settings(&self) -> Result<impl Iterator<Item = (&[u8], &[u8])>> {
        let data = &self.bytes[self.records + self.count as usize * 80..];
        let (values, count) = if let Ok(skip) = word(data, 0)
            && let Some(table) = data.get(4usize.saturating_add(skip as usize)..)
            && table.len() >= 8
        {
            let n = word(table, 0)? as usize;
            (
                table[8..].get(..n).context("short settings")?,
                word(table, 4)?.min(8192),
            )
        } else {
            (&[][..], 0)
        };
        let mut strings = values.split(|c| *c == 0);
        Ok(
            std::iter::from_fn(move || Some((strings.next()?, strings.next()?)))
                .take(count as usize),
        )
    }
}

impl Script {
    pub(super) fn load_justify(&mut self, catalog: &Catalog) -> Result<()> {
        self.justify.clear();
        if !self.uses_justify_list() {
            return Ok(());
        }
        for (key, bytes) in catalog.settings()? {
            if key.eq_ignore_ascii_case(b"JUSTIFYCHAR") && bytes.len() <= 2 {
                let v = sjis(bytes)?;
                // One comparison per complete setting. "AB" is not two
                // single-byte exceptions, and an empty value matches none.
                if let Some(c) = v.chars().next().filter(|_| v.chars().count() == 1) {
                    self.justify.push(c);
                }
            }
        }
        Ok(())
    }
    fn uses_justify_list(&self) -> bool {
        self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4438".as_slice()
    }
    fn can_overhang(&self, c: char) -> bool {
        // SYS4433 45B710 compares three hardcoded pairs. SYS4438
        // 466000 -> 457950 has no exceptions without a catalog list.
        if self.uses_justify_list() {
            self.justify.contains(c)
        } else {
            matches!(c, '、' | '。' | '」')
        }
    }

    // vm_operand_read_string_buffer@418860 / 419020. The CRT prints
    // ASCII first; AGE's conversion maps even the decimal point to ？.
    // The diagnostic and integer conversion opcodes use separate accessors.
    pub(super) fn numeric_text(&self, s: &State, a: Arg) -> Result<String> {
        let raw = if matches!(a.0, 1 | 4 | 10) {
            let v = self.float(s, a)?;
            ensure!(v.is_finite(), "unverified AGE nonfinite numeric display");
            format!("{v:.6}")
        } else {
            self.num(s, a)?.to_string()
        };
        Ok(raw
            .chars()
            .map(|c| match c {
                '-' => '－',
                '0'..='9' => char::from_u32(0xff10 + (c as u32 - '0' as u32)).unwrap(),
                _ => '？',
            })
            .collect())
    }
}

fn units(c: char) -> usize {
    if c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c) {
        1
    } else {
        2
    }
}
fn split_reading(r: &str, budget: usize) -> usize {
    let mut count = 0;
    for (i, c) in r.char_indices() {
        count += units(c);
        if count > budget {
            return i;
        }
    }
    r.len()
}
impl Script {
    // 3.09H 43E1B0 and 43CCD0, 3.21F 440840, 3.30D 43AF40,
    // 3.32I 43B260: breaks affect the pen, not the record vector.
    pub(super) fn sys3_implicit_breaks(&self) -> bool {
        matches!(&self.bytes[..7], b"SYS3309" | b"SYS3321" | b"SYS3324")
    }
    pub(super) fn sys3_record_changes(&self) -> bool {
        matches!(&self.bytes[..7], b"SYS3309" | b"SYS3321")
    }
    pub(super) fn font_height(&self, size: i32) -> Result<i32> {
        ensure!((1..=512).contains(&size), "invalid AGE text height");
        // 3.09H, both primary and ruby LOGFONT heights.
        if self.sys3_record_changes() && size % 10 == 0 {
            return Ok(size + 1);
        }
        Ok(
            if matches!(&self.bytes[..7], b"SYS4415" | b"SYS4424" | b"SYS4422") {
                match size {
                    32 | 33 => 31,
                    n if n > 1 => n & !1,
                    n => n,
                }
            } else {
                size
            },
        )
    }

    // SYS4433 @4590D0 / 456490: only live ink gets the one-pixel
    // drop. SYS4443 @4630C1 / 46406C / 464F9C use the current top
    // padding for shift mode 2, including redraw and History. The
    // glyph layer already compensates for the padded rectangle origin.
    pub(super) fn ruby_baseline(&self, age: &Display, mode: i32, history: bool) -> Result<i32> {
        let revision = &self.bytes[..7];
        let legacy = revision < b"SYS4433".as_slice();
        if self.ruby_shift == 2 && revision >= b"SYS4443".as_slice() {
            let top = age.messages.padding()[2];
            ensure!(
                top.abs_diff(0) <= 1024,
                "AGE ruby padding outside baseline range"
            );
            return Ok(-top);
        }
        let mut shift =
            i32::from(legacy || (!history && self.ruby_shift == 0 && self.draw_mode != 1));
        if mode == 3
            && (legacy || self.ruby_shift == 0)
            && revision != b"SYS4415"
            && !self.sys3_implicit_breaks()
        {
            shift -= age.offset[1].clamp(-512, 512);
        }
        Ok(shift)
    }

    pub(super) fn publish_text(
        &self,
        s: &mut State,
        slot: u32,
        text: &str,
        reading: &str,
    ) -> Result<()> {
        let shift = if !reading.is_empty() && !text.is_empty() {
            self.ruby_baseline(&s.age, s.age.mode, false)?
        } else {
            0
        };
        let surface = self.routes_text_to_surface(&mut s.age.messages, slot);
        let layout = s
            .scene
            .layouts
            .get_mut(&slot)
            .context("undefined ADV layout")?;
        ensure!(
            layout.runs.iter().map(Run::bytes).sum::<usize>() + text.len() + reading.len() <= 65536,
            "ADV layout text capacity"
        );
        let size = if s.size > 0 { s.size } else { 24 };
        let legacy = &self.bytes[..7] < b"SYS4433".as_slice();
        let batch = s.age.messages.batching();
        let reveal =
            !batch && s.scene.glyph_ms != 0 && !text.is_empty() && !s.age.messages.skipping();
        let vertical = s.age.messages.vertical(slot);
        let axis = usize::from(vertical);
        let mut xy = layout.cursor;
        let mut row_start = 0;
        let mut width = 0i32;
        let mut rows = Vec::new();
        let mut wrap_before = false;
        for (i, c) in text.char_indices() {
            let advance = cell_width(c, size);
            if xy[axis].saturating_add(width).saturating_add(advance) > layout.rect[2 + axis]
                && (width > 0 || xy[axis] != layout.reset[axis])
                && !self.can_overhang(c)
                && !(self.sys3_implicit_breaks() && units(c) == 1)
            {
                if row_start < i {
                    ensure!(layout.runs.len() + rows.len() < 255, "ADV row capacity");
                    rows.push((xy, &text[row_start..i], wrap_before));
                }
                wrap_before = true;
                row_start = i;
                xy = layout.next_line(xy, size.saturating_add(s.spacing), vertical);
                width = 0;
            }
            width += advance;
        }
        rows.push((xy, &text[row_start..], wrap_before));
        ensure!(layout.runs.len() + rows.len() <= 256, "ADV layout capacity");
        xy[axis] = xy[axis].saturating_add(width);
        layout.cursor = xy;
        let mut base_left = text.chars().map(units).sum::<usize>();
        let mut ruby_left = reading.chars().map(units).sum::<usize>();
        let mut rest = reading;
        let mut ticks = 0usize;
        if batch && !text.is_empty() {
            let batch = s.age.messages.publication.batch.as_mut().unwrap();
            if batch.slot != Some(slot) {
                batch.slot = Some(slot);
                batch.start = layout.runs.len();
            }
            ticks = layout.runs[batch.start.min(layout.runs.len())..]
                .iter()
                .map(Run::ticks)
                .sum();
        }
        for (at, base, wrap) in rows {
            if wrap && !self.sys3_implicit_breaks() {
                s.age.history.push(history::Record::Break)?;
            }
            let row_units = base.chars().map(units).sum::<usize>();
            let cut = if base_left == row_units {
                rest.len()
            } else {
                split_reading(
                    rest,
                    ((ruby_left as u64 * row_units as u64 / base_left as u64) as usize) & !1,
                )
            };
            let (part, tail) = rest.split_at(cut);
            base_left -= row_units;
            ruby_left -= part.chars().map(units).sum::<usize>();
            rest = tail;
            let ruby = if !part.is_empty() && !base.is_empty() {
                Some(Ruby {
                    text: part.into(),
                    size: if s.age.ruby_size == 0 {
                        8
                    } else {
                        s.age.ruby_size
                    },
                    font: s.age.ruby_font.clone(),
                    shift,
                    legacy,
                })
            } else {
                None
            };
            let mut run = Run {
                font: s.age.font.clone(),
                bold: s.age.bold,
                style: RunStyle {
                    vertical,
                    surface,
                    padding: s.age.messages.padding(),
                    fade_ms: (u64::from(s.scene.glyph_ms) * s.age.read.message_fade.max(0) as u64
                        / 100)
                        .min(u64::from(u32::MAX)) as u32,
                    ..RunStyle::new(
                        if self.sys3_record_changes() && s.age.mode == 3 {
                            1
                        } else {
                            s.age.mode
                        },
                        s.age.offset,
                        s.age.effect,
                    )
                },
                text: base.into(),
                ruby,
                at,
                size,
                color: s.color.unwrap_or([255; 4]),
                ticks_before: ticks,
                visible: 0,
            };
            ticks += run.ticks();
            if !reveal && !batch {
                run.visible = run.ticks();
            }
            s.age.history.push(history::Record::Row(run.clone()))?;
            for c in part.chars() {
                s.age.history.push(history::Record::Reading(c))?;
            }
            layout.runs.push(run);
        }
        if !batch {
            s.age.messages.align(slot, layout);
        }
        if reveal {
            s.scene.revealing = Some((slot, 0));
        }
        if !reveal && !batch {
            Display::sync_lines(s, slot, false)?;
        }
        s.lines = s.lines.saturating_add(1);
        s.scene.dirty = true;
        Ok(())
    }
}

// SYS4448 @419d60/@41ab70. A batch defers publication, not layout or
// history writes. The same reveal clock spans every operand in the batch.
#[derive(Default, Serialize, Deserialize)]
struct Batch {
    slot: Option<u32>,
    start: usize,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Publication {
    #[serde(default)]
    targets: [cells::Target; 10],
    #[serde(default)]
    lines: [LineImages; 10],
    #[serde(default)]
    padding: [i32; 4],
    #[serde(default)]
    flags: i32,
    pairs: [[i32; 2]; 10],
    alignment: [[i32; 2]; 10],
    #[serde(default)]
    original_width: [Option<i32>; 10],
    #[serde(default)]
    original_height: [Option<i32>; 10],
    #[serde(default)]
    writing_modes: [i32; 10],
    offsets: [BTreeMap<i32, i32>; 10],
    batch: Option<Batch>,
}
impl message::Messages {
    pub(super) fn scene_reset(&mut self) -> Self {
        let mut reset = Self::default();
        reset.publication.padding = self.publication.padding;
        reset.publication.flags = self.publication.flags;
        reset.choices.pending = std::mem::take(&mut self.choices.pending);
        reset
    }
    pub(super) fn batching(&self) -> bool {
        self.publication.batch.is_some()
    }
    // The layout table exists before window definition. Clearing a
    // page leaves its writing mode intact. Scene reset recreates it.
    pub(super) fn set_writing_mode(&mut self, slot: u32, mode: i32) -> Result<()> {
        let p = &mut self.publication;
        let m = p
            .writing_modes
            .get_mut(slot as usize)
            .context("invalid ADV writing layout")?;
        if (*m == 1) != (mode == 1) {
            p.offsets[slot as usize].clear();
        }
        *m = mode;
        Ok(())
    }
    pub(super) fn vertical(&self, slot: u32) -> bool {
        self.publication.writing_modes.get(slot as usize) == Some(&1)
    }
    pub(super) fn reset_layout(&mut self, slot: u32) {
        self.clear_page(slot);
        self.publication.targets[slot as usize] = Default::default();
        self.publication.alignment[slot as usize] = [0; 2];
        self.publication.original_width[slot as usize] = None;
        self.publication.original_height[slot as usize] = None;
    }
    pub(super) fn clear_page(&mut self, slot: u32) {
        self.publication.offsets[slot as usize].clear();
        self.publication.targets[slot as usize].clear();
        if let Some(b) = &mut self.publication.batch
            && b.slot == Some(slot)
        {
            *b = Batch::default();
        }
    }
    pub(super) fn row_offset(&self, slot: u32, y: i32) -> i32 {
        self.publication
            .offsets
            .get(slot as usize)
            .and_then(|m| m.get(&y))
            .copied()
            .unwrap_or(0)
    }
    // 1C1 replaces the overflow coordinates (+24/+28), never the
    // original window width (+14). The scene uses rect for clipping.
    pub(super) fn remember_bounds(&mut self, slot: u32, [_, _, width, height]: [i32; 4]) {
        if let Some(cell) = self.publication.original_width.get_mut(slot as usize) {
            cell.get_or_insert(width);
            self.publication.original_height[slot as usize].get_or_insert(height);
        }
    }
    pub(super) fn align(&mut self, slot: u32, layout: &mut Layout) {
        let i = slot as usize;
        let settings = self.publication.alignment[i];
        let vertical = self.vertical(slot);
        let axis = usize::from(vertical);
        let extent = layout.rect[2 + axis];
        // 455F30 scans live records, even if 82/1D1 replaced their
        // published prefix. The following wait marker uses this map.
        let live = &mut self.publication.offsets[i];
        align_rows(
            &mut layout.runs,
            settings,
            vertical,
            (extent, layout.reset[axis]),
            live,
        );
        if let Some((_, runs)) = &mut layout.redraw {
            // 456350 starts History bounds at the original width and
            // zero. A later live append must not recenter these rows.
            let original = if vertical {
                self.publication.original_height[i]
            } else {
                self.publication.original_width[i]
            };
            align_rows(
                runs,
                settings,
                vertical,
                (original.unwrap_or(extent), 0),
                &mut BTreeMap::new(),
            );
        }
    }
}

fn align_rows(
    runs: &mut [Run],
    [mode, anchor]: [i32; 2],
    vertical: bool,
    initial: (i32, i32),
    offsets: &mut BTreeMap<i32, i32>,
) {
    let axis = usize::from(vertical);
    offsets.clear();
    if matches!(mode, 1 | 2) {
        let mut bounds = BTreeMap::new();
        for run in runs
            .iter()
            .filter(|run| run.style.vertical == vertical && !run.text.is_empty())
        {
            let (x, y) = (run.at[axis], run.at[1 - axis]);
            let right = run
                .text
                .chars()
                .fold(x, |x, c| x.saturating_add(cell_width(c, run.size)));
            let (l, r) = bounds.entry(y).or_insert(initial);
            *l = (*l).min(x);
            *r = (*r).max(right);
        }
        for (y, (left, right)) in bounds {
            let width = right.saturating_sub(left);
            let dx = anchor.saturating_sub(if mode == 1 { width / 2 } else { width });
            offsets.insert(y, dx);
        }
    }
    for run in runs {
        if run.style.vertical == vertical {
            run.style.advance_offset = offsets.get(&run.at[1 - axis]).copied().unwrap_or(0);
        }
    }
}
impl Script {
    pub(super) fn publication_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        match op {
            0x260 => {
                let padding = [n(0)?, n(1)?, n(2)?, n(3)?];
                ensure!(
                    padding.iter().all(|v| v.abs_diff(0) <= 16384),
                    "invalid ADV glyph padding"
                );
                s.age.messages.publication.padding = padding;
            }
            0x261 => s.age.messages.publication.flags = n(0)?,
            0x25c..=0x25f => {
                let slot = if op == 0x25d {
                    n(0)? as u32
                } else {
                    s.age.layout(n(0)?)
                };
                ensure!(slot < 10, "invalid ADV line-image layout");
                let mut values = [0; 7];
                for (i, v) in values
                    .iter_mut()
                    .take(message::argc(op).unwrap() as usize - 1)
                    .enumerate()
                {
                    *v = n(i + 1)?;
                }
                // 424F80 directly reads the window pointer, then returns
                // without storing a range if this window does not exist.
                if op == 0x25d && !s.scene.layouts.contains_key(&slot) {
                    return Ok(Output::Continue);
                }
                let line = &mut s.age.messages.publication.lines[slot as usize];
                match op {
                    0x25c => {
                        let [x, y, surface, l, t, w, h] = values;
                        ensure!(
                            (0..1000).contains(&surface)
                                && [x, y, l, t, w, h].iter().all(|v| v.abs_diff(0) <= 16384),
                            "invalid ADV line image"
                        );
                        line.image =
                            (w > 0 && h > 0).then_some(([x, y], surface as u32, [l, t, w, h]));
                        line.color = [0, 255, 0xffffff];
                        line.fade = [0; 4];
                    }
                    0x25d => {
                        let [first, count, ..] = values;
                        ensure!(
                            (0..=65536).contains(&count) && first.checked_add(count).is_some(),
                            "invalid ADV line range"
                        );
                        line.range = [first, count];
                    }
                    // 424FE0 / 425080 cap only the upper bound, then
                    // pack ARGB. A negative alpha is a byte here, not
                    // the object helper's sentinel for unchanged alpha.
                    0x25e => {
                        line.fade = [
                            values[0],
                            values[1],
                            values[2].min(255) & 255,
                            values[3] & 0xffffff,
                        ]
                    }
                    _ => line.color = [values[0], values[1].min(255) & 255, values[2] & 0xffffff],
                }
            }
            0x300 => {
                let slot = n(0)? as usize;
                ensure!(slot < 10, "invalid layout pair");
                let old = s.age.messages.publication.pairs[slot][0];
                s.age.messages.publication.pairs[slot] = [(old & 0x10000) | n(1)?, n(2)?];
            }
            0x301 => {
                let slot = s.age.layout(n(0)?);
                ensure!(slot < 10, "invalid ADV layout to rewind");
                // 426210 -> 404FB0: an unallocated window has no
                // publication cursor or object ranges to rewind.
                if !s.scene.layouts.contains_key(&slot) {
                    return Ok(Output::Continue);
                }
                Display::erase_line_range(s, slot);
                let layout = s.scene.layouts.get_mut(&slot).unwrap();
                layout.redraw = None;
                let mut total = 0;
                for r in &mut layout.runs {
                    r.visible = 0;
                    r.style.fade_clock = None;
                    r.ticks_before = total;
                    total += r.ticks();
                }
                if s.scene.revealing.is_some_and(|(i, _)| i == slot) {
                    s.scene.revealing = (total > 0).then_some((slot, 0));
                }
                s.scene.dirty = true;
            }
            0x303 => {
                let slot = s.age.layout(n(0)?);
                let values = [n(1)?, n(2)?];
                ensure!(
                    slot < 10 && values[1].abs_diff(0) <= 100_000_000,
                    "invalid row alignment"
                );
                s.age.messages.publication.alignment[slot as usize] = values;
                if let Some(layout) = s.scene.layouts.get_mut(&slot) {
                    s.age.messages.align(slot, layout);
                    s.scene.dirty = true;
                }
            }
            0x304 => s.age.messages.publication.batch = Some(Batch::default()),
            0x305 => {
                if let Some(Batch {
                    slot: Some(slot),
                    start,
                }) = s.age.messages.publication.batch.take()
                {
                    let layout = s
                        .scene
                        .layouts
                        .get_mut(&slot)
                        .context("missing text batch layout")?;
                    let known = s.age.callbacks.boundary.is_some_and(|index| {
                        s.age
                            .read
                            .seen
                            .get(&s.module)
                            .is_some_and(|v| v.contains(&index))
                    });
                    s.age
                        .messages
                        .refresh_read(s.age.read.enabled, known, false);
                    s.age.messages.align(slot, layout);
                    let batch = layout
                        .runs
                        .get_mut(start..)
                        .context("invalid text batch start")?;
                    if s.scene.glyph_ms == 0 || s.age.messages.skipping() {
                        for run in batch {
                            run.visible = run.ticks();
                        }
                    } else if batch.iter().any(|r| r.ticks() != 0) {
                        s.scene.revealing = Some((slot, 0));
                    }
                    s.scene.dirty = true;
                }
            }
            _ => bail!("unsupported ADV layout operation {op:#x}"),
        }
        if matches!(op, 0x301 | 0x305) {
            Display::publish_lines(s, false)?;
        }
        Ok(Output::Continue)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct LineImages {
    image: Option<([i32; 2], u32, [i32; 4])>,
    range: [i32; 2],
    color: [i32; 3],
    fade: [i32; 4],
}
impl message::Messages {
    pub(super) fn padding(&self) -> [i32; 4] {
        if self.publication.flags & 1 == 0 {
            [0; 4]
        } else {
            self.publication.padding
        }
    }
}
impl Display {
    pub(super) fn erase_line_range(s: &mut State, slot: u32) {
        let Some(line) = s.age.messages.publication.lines.get(slot as usize) else {
            return;
        };
        let [first, count] = line.range;
        for i in 0..count.clamp(0, 65536) {
            if let Some(handle) = first.checked_add(i) {
                s.age.clear_text_line(handle);
            }
        }
    }
    pub(super) fn publish_layout(s: &mut State, slot: u32) -> Result<()> {
        // 422CE0 -> 450C80 uses the selected layout for 0; only the
        // range writer (25D) addresses window object 0 literally.
        let slot = s.age.layout(slot as i32);
        ensure!(slot < 10, "invalid ADV layout to publish");
        if s.scene.layouts.contains_key(&slot) {
            Self::erase_line_range(s, slot);
        }
        if let Some(layout) = s.scene.layouts.get_mut(&slot) {
            layout.redraw = None;
            for run in &mut layout.runs {
                run.style.fade_clock = None;
                run.visible = run.ticks();
            }
            s.age.messages.align(slot, layout);
            Self::sync_lines(s, slot, true)?;
        }
        Ok(())
    }
    pub(crate) fn publish_lines(s: &mut State, instant: bool) -> Result<()> {
        for slot in 0..10 {
            Self::sync_lines(s, slot, instant)?;
        }
        Ok(())
    }
    fn sync_lines(s: &mut State, slot: u32, instant: bool) -> Result<()> {
        let line = &s.age.messages.publication.lines[slot as usize];
        let Some((offset, surface, source)) = line.image else {
            return Ok(());
        };
        let Some(layout) = s.scene.layouts.get(&slot) else {
            return Ok(());
        };
        let [first, count] = line.range;
        let [delay, duration, alpha, rgb] = line.fade;
        let [mode, a, tint] = line.color;
        let animate = duration > 0 && !instant;
        let color = if duration > 0 && instant {
            [mode, alpha, rgb]
        } else {
            [mode, a, tint]
        };
        let fade = if animate {
            [delay, duration, alpha, rgb]
        } else {
            [0; 4]
        };
        let mut rows = Vec::new();
        for run in &layout.runs {
            if run.visible == 0 || run.text.is_empty() {
                continue;
            }
            if rows.last() != Some(&run.at[1]) {
                rows.push(run.at[1]);
            }
        }
        let n = rows.len().min(count.max(0) as usize);
        // 459440 -> 4575D0 checks the live object map. A remembered
        // handle can have been erased, and an existing object is not
        // overwritten by timed publication. 4583E0 already erased the
        // range for a full publish. Pitch is independent of cursor Y.
        let pitch = if s.size > 0 { s.size } else { 24i32 };
        let pitch = pitch.saturating_add(s.spacing);
        for i in 0..n {
            let handle = first
                .checked_add(i as i32)
                .context("ADV line handle overflow")?;
            if s.age.effect_rect(handle).is_some() {
                continue;
            }
            let position = [
                layout.rect[0].saturating_add(offset[0]),
                layout.rect[1]
                    .saturating_add(offset[1])
                    .saturating_add(pitch.saturating_mul(i as i32)),
            ];
            s.age
                .bind_text_line(handle, surface, source, position, color, fade)?;
            s.scene.dirty = true;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "age_text_tests.rs"]
mod tests;
