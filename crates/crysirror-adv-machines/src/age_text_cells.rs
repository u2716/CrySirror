// SPDX-License-Identifier: MPL-2.0
//! SYS3309 text version 3. Restore the background at *screen* coordinates,
//! stamp into layout + 20, then copy the published cells to the selected
//! surface. The two bitmap writes are one worker job and one VM yield.
use super::*;
use crate::agf::{Bitmap, Copy};
use crysirror_core::service::FontLibrary;
use objects::{Coverage, SurfaceText};

#[derive(Serialize, Deserialize)]
pub(super) struct Target {
    background: u32,
    destination: u32,
    configured: bool,
    version: u8,
    anti: bool,
    pending: bool,
    redraw_only: bool,
    #[serde(default)]
    whole_records: bool,
    published: Vec<usize>,
}
impl Default for Target {
    fn default() -> Self {
        Self {
            background: 2,
            destination: 0,
            configured: false,
            version: 0,
            anti: true,
            pending: false,
            redraw_only: false,
            whole_records: false,
            published: vec![],
        }
    }
}
impl Target {
    pub(super) fn clear(&mut self) {
        self.published.clear();
        self.redraw_only = false;
        self.whole_records = false;
        self.pending = false;
    }
}
impl Script {
    pub(in crate::age) fn text_surface_op(
        &self,
        s: &mut State,
        op: u32,
        a: [Arg; 11],
    ) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS3"),
            "surface text requires SYS3"
        );
        let slot = self.num(s, a[0])? as u32;
        let surface = self.num(s, a[1])? as u32;
        ensure!(slot < 10 && surface < 4096, "invalid SYS3 text surface");
        // Slot zero here never aliases the active message window.
        if s.scene.layouts.contains_key(&slot) {
            let target = &mut s.age.messages.publication.targets[slot as usize];
            match op {
                0x1c2 => target.background = surface,
                0x1c3 => target.destination = surface,
                _ => bail!("invalid SYS3 text route {op:#x}"),
            }
            target.configured = true;
        }
        Ok(Output::Continue)
    }
    pub(in crate::age) fn routes_text_to_surface(
        &self,
        m: &mut message::Messages,
        slot: u32,
    ) -> bool {
        let Some(target) = m.publication.targets.get_mut(slot as usize) else {
            return false;
        };
        if !self.bytes.starts_with(b"SYS3") || (!target.configured && self.anti_font_version != 3) {
            return false;
        }
        target.version = self.anti_font_version;
        target.anti = self.anti_font;
        target.pending = true;
        true
    }
}
impl message::Messages {
    pub(in crate::age) fn begin_surface_redraw(
        &mut self,
        slot: u32,
        unbound: bool,
        whole_records: bool,
    ) {
        let t = &mut self.publication.targets[slot as usize];
        t.published.clear();
        t.redraw_only = unbound;
        t.whole_records = whole_records;
    }
}
struct Cell {
    glyph: SurfaceText,
    local: [i32; 4],
    absolute: [i32; 4],
}
pub(crate) struct CellJob {
    layout: u32,
    dest: u32,
    image: Option<Bitmap>,
    size: [u32; 2],
    source: u32,
    background: Option<Bitmap>,
    target: Option<Bitmap>,
    cells: Vec<Cell>,
    clips: BTreeMap<u32, [i32; 4]>,
    key: u32,
}
impl Display {
    pub(crate) fn take_text_cells(
        s: &mut State,
        images: &BTreeMap<u32, Bitmap>,
    ) -> Result<Option<CellJob>> {
        let targets = &mut s.age.messages.publication.targets;
        for (slot, t) in targets.iter_mut().enumerate() {
            if !t.pending {
                continue;
            }
            let slot = slot as u32;
            let layout = s
                .scene
                .layouts
                .get(&slot)
                .context("missing SYS3 text window")?;
            let [x, y, w, h] = layout.rect;
            let working = 20 + slot;
            let mut cells = Vec::new();
            let mut area = 0u64;
            for (i, run) in layout.published().enumerate() {
                if !run.style.surface {
                    continue;
                }
                if t.published.len() <= i {
                    t.published.resize(i + 1, 0);
                }
                let before = t.published[i];
                let end = if t.redraw_only {
                    run.ticks()
                } else {
                    run.visible
                };
                if end <= before {
                    continue;
                }
                let mut stamp =
                    |text: String, width: i32, at: [i32; 2], size: i32, ruby: bool| -> Result<()> {
                        area += width as u64 * size as u64;
                        ensure!(
                            area <= 64 << 20 && cells.len() < 65536,
                            "SYS3 text draw capacity"
                        );
                        let [r, g, b, _] = run.color;
                        let [er, eg, eb, _] = run.style.color;
                        let glyph = SurfaceText {
                            text,
                            at,
                            font: if ruby {
                                run.ruby.as_ref().and_then(|r| r.font.clone())
                            } else {
                                run.font.clone()
                            },
                            extended: s.scene.extended_face.clone(),
                            bold: !ruby && run.bold,
                            size,
                            rgb: [r, g, b],
                            shadow: [er, eg, eb],
                            mode: if ruby { 0 } else { run.style.mode },
                            offset: run.style.offset,
                            aspect: false,
                            vertical: false,
                            anti_font: t.anti,
                            coverage: Coverage::Opaque,
                        };
                        cells.push(Cell {
                            glyph,
                            local: [at[0], at[1], width, size],
                            absolute: [
                                x.saturating_add(at[0]),
                                y.saturating_add(at[1]),
                                width,
                                size,
                            ],
                        });
                        Ok(())
                    };
                let mut pen = run.at[0];
                let mut n = 0;
                let whole = t.whole_records
                    && before == 0
                    && end == run.ticks()
                    && layout
                        .redraw
                        .as_ref()
                        .is_some_and(|(_, runs)| i < runs.len());
                for c in run.text.chars() {
                    let width = cell_width(c, run.size);
                    if !whole && (before..end).contains(&n) {
                        stamp(c.to_string(), width, [pen, run.at[1]], run.size, false)?;
                    }
                    pen = pen.saturating_add(width);
                    n += 1;
                }
                if whole && n != 0 {
                    stamp(
                        run.text.clone(),
                        pen.saturating_sub(run.at[0]),
                        run.at,
                        run.size,
                        false,
                    )?;
                }
                if let Some(ruby) = &run.ruby
                    && end > n
                {
                    let spare = pen.saturating_sub(run.at[0]).saturating_sub(
                        ruby.text
                            .chars()
                            .map(|c| cell_width(c, ruby.size))
                            .sum::<i32>(),
                    );
                    let gap =
                        spare.max(0) / (ruby.text.chars().map(units).sum::<usize>() as i32 / 2 + 1);
                    let mut rx = run.at[0].saturating_add(spare.min(0) / 2 + gap);
                    let ry = run.at[1].saturating_add(ruby.shift - ruby.size);
                    for (k, c) in ruby.text.chars().enumerate() {
                        if (before..end).contains(&(n + k.min(1))) {
                            stamp(
                                c.to_string(),
                                cell_width(c, ruby.size),
                                [rx, ry],
                                ruby.size,
                                true,
                            )?;
                        }
                        rx = rx.saturating_add(cell_width(c, ruby.size) + gap);
                    }
                }
                t.published[i] = end;
            }
            t.pending = s.scene.revealing.is_some_and(|(n, _)| n == slot);
            t.whole_records = false;
            let unbound = std::mem::take(&mut t.redraw_only);
            if cells.is_empty() {
                continue;
            }
            ensure!(
                w > 0 && h > 0 && w as u64 * h as u64 <= 16 << 20,
                "invalid SYS3 text dimensions"
            );
            let background = if t.version == 3 {
                Some(
                    images
                        .get(&t.background)
                        .with_context(|| format!("missing SYS3 text background {}", t.background))?
                        .clone(),
                )
            } else {
                None
            };
            let target = if unbound || t.destination == working {
                None
            } else {
                Some(
                    images
                        .get(&t.destination)
                        .with_context(|| {
                            format!("missing SYS3 text destination {}", t.destination)
                        })?
                        .clone(),
                )
            };
            let image = images.get(&working).cloned();
            return Ok(Some(CellJob {
                layout: working,
                size: [w as u32, h as u32],
                source: t.background,
                dest: t.destination,
                image,
                background,
                target,
                cells,
                clips: s.age.clips.clone(),
                key: s.age.keys.get(&working).copied().unwrap_or(0xff00),
            }));
        }
        Ok(None)
    }
}
impl CellJob {
    pub(crate) fn render(self, fonts: &dyn FontLibrary) -> Result<Vec<filter::Write>> {
        self.render_with(|glyph, slot, image| Ok(glyph.render(fonts, slot, image)?.image))
    }
    fn render_with(
        self,
        mut draw: impl FnMut(SurfaceText, u32, Bitmap) -> Result<Bitmap>,
    ) -> Result<Vec<filter::Write>> {
        let mut image = self.image.unwrap_or_else(|| Bitmap {
            size: self.size,
            rgba: [0, 255, 0, 255]
                .repeat(self.size[0] as usize * self.size[1] as usize)
                .into(),
        });
        let mut target = self.target;
        ensure!(
            image.valid()
                && target.as_ref().is_none_or(Bitmap::valid)
                && self.background.as_ref().is_none_or(Bitmap::valid),
            "invalid SYS3 text surface"
        );
        let mut params = Display::default();
        params.clips = self.clips;
        params.keys.insert(self.layout, self.key);
        for cell in self.cells {
            if let Some(ground) = &self.background {
                image.blit(
                    ground,
                    None,
                    Copy {
                        source: self.source,
                        destination: self.layout,
                        src: cell.absolute,
                        dst: cell.local,
                        opaque: true,
                        ..Default::default()
                    },
                    &params,
                );
            }
            image = draw(cell.glyph, self.layout, image)?;
            if let Some(dst) = &mut target {
                dst.blit(
                    &image,
                    None,
                    Copy {
                        source: self.layout,
                        destination: self.dest,
                        src: cell.local,
                        dst: cell.absolute,
                        ..Default::default()
                    },
                    &params,
                );
            }
        }
        let mut writes = vec![filter::Write {
            slot: self.layout,
            image,
            release_scratch: false,
        }];
        if let Some(image) = target {
            writes.push(filter::Write {
                slot: self.dest,
                image,
                release_scratch: false,
            });
        }
        Ok(writes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(s: &mut State, code: &[u32]) -> Result<Output> {
        page_on(s, b"SYS3309 ", code)
    }
    fn page_on(s: &mut State, rev: &[u8; 8], code: &[u32]) -> Result<Output> {
        let mut bytes = rev.to_vec();
        let n = code.len() as u32;
        for w in [4, 0, 2, 2, 0, 0, 28, 0, n, 0, n, 0, n].iter().chain(code) {
            bytes.extend(w.to_le_bytes());
        }
        let mut script = Script::new(bytes)?;
        script.anti_font_version = 3;
        s.pc = 0;
        let out = script.step(s)?;
        assert_eq!(s.pc, n);
        Ok(out)
    }
    fn plane(red: u8) -> Bitmap {
        Bitmap {
            size: [64, 32],
            rgba: [red, 0, 0, 255].repeat(64 * 32).into(),
        }
    }
    fn at(image: &Bitmap, x: usize, y: usize) -> u8 {
        image.rgba[4 * (y * image.size[0] as usize + x)]
    }
    #[test]
    fn sys3309_reveal_restores_each_cell_at_screen_coordinates_only_when_published() {
        let mut s = State::default();
        s.size = 8;
        s.scene.glyph_ms = 10;
        page(&mut s, &[0x70, 0, 1, 0, 32, 0, 16, 0, 13, 0, 5]).unwrap();
        page(&mut s, &[0x1c2, 0, 1, 0, 3]).unwrap();
        page(&mut s, &[0x1c3, 0, 1, 0, 14]).unwrap();
        // Slot 0 is undefined. It must not redirect the active slot.
        page(&mut s, &[0x1c3, 0, 0, 0, 42]).unwrap();
        s.strings.insert(0, "A山".into());
        page(&mut s, &[0x6e, 0, 1, 5, 0]).unwrap();
        let mut ground = plane(41);
        Arc::make_mut(&mut ground.rgba)[4 * (5 * 64 + 13)] = 52;
        let mut images = BTreeMap::from([(3, ground), (14, plane(67)), (0, plane(82))]);
        assert!(Display::take_text_cells(&mut s, &images).unwrap().is_none());
        for i in 0..2 {
            s.scene
                .resume(10, &Default::default(), 0, [64, 32], &mut s.pc)
                .unwrap();
            let job = Display::take_text_cells(&mut s, &images).unwrap().unwrap();
            assert_eq!(job.cells.len(), 1);
            assert_eq!(
                job.cells[0].local,
                if i == 0 { [0, 0, 4, 8] } else { [4, 0, 8, 8] }
            );
            let writes = job
                .render_with(|glyph, id, mut image| {
                    assert_eq!(id, 21);
                    assert_eq!(glyph.text, if i == 0 { "A" } else { "山" });
                    assert_eq!(
                        at(&image, glyph.at[0] as usize, 0),
                        if i == 0 { 52 } else { 41 }
                    );
                    Arc::make_mut(&mut image.rgba)[4 * glyph.at[0] as usize] = 99;
                    Ok(image)
                })
                .unwrap();
            assert_eq!(writes.len(), 2);
            for w in writes {
                images.insert(w.slot, w.image);
            }
            assert_eq!(at(&images[&0], 13, 5), 82);
            assert_eq!(at(&images[&14], 13, 5), 99);
            assert_eq!(at(&images[&14], 14, 5), 41);
            assert_eq!(at(&images[&14], 17, 5), if i == 0 { 67 } else { 99 });
            assert_eq!(at(&images[&14], 25, 5), 67);
            assert_eq!(at(&images[&21], 0, 0), 99);
        }
        assert!(s.scene.layers([64, 32]).is_empty());
        assert!(Display::take_text_cells(&mut s, &images).unwrap().is_none());
        page(&mut s, &[0x1c3, 0, 1, 0, 0]).unwrap();
        page(&mut s, &[0x82, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0]).unwrap();
        let job = Display::take_text_cells(&mut s, &images).unwrap().unwrap();
        assert!(job.target.is_none());
        page(&mut s, &[0x82, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        let job = Display::take_text_cells(&mut s, &images).unwrap().unwrap();
        assert_eq!(job.dest, 0);
        assert_eq!(job.cells.len(), 2);
        assert!(job.target.is_some());
    }
    #[test]
    fn sys3309_routes_fail_explicitly_for_missing_bitmaps_and_invalid_slots() {
        let mut s = State::default();
        page(&mut s, &[0x70, 0, 1, 0, 32, 0, 16, 0, 13, 0, 5]).unwrap();
        assert!(page(&mut s, &[0x1c2, 0, 10, 0, 2]).is_err());
        assert!(page(&mut s, &[0x1c3, 0, 1, 0, u32::MAX]).is_err());
        s.strings.insert(0, "A".into());
        page(&mut s, &[0x6e, 0, 1, 5, 0]).unwrap();
        let result = Display::take_text_cells(&mut s, &BTreeMap::new());
        assert!(matches!(result, Err(e) if e.to_string().contains("background 2")));
    }
    #[test]
    fn sys3335_history_restores_a_whole_record_then_copies_the_ink() -> Result<()> {
        for flags in [0, 4] {
            let mut s = State::default();
            s.size = 8;
            let execute = |s: &mut State, code: &[u32]| page_on(s, b"SYS3335 ", code);
            execute(&mut s, &[0x70, 0, 1, 0, 32, 0, 16, 0, 13, 0, 5])?;
            s.strings.insert(0, "AB".into());
            execute(&mut s, &[0x6e, 0, 1, 5, 0])?;
            execute(&mut s, &[0x70, 0, 2, 0, 32, 0, 16, 0, 13, 0, 5])?;
            execute(&mut s, &[0x1c3, 0, 2, 0, 14])?;
            execute(&mut s, &[0x1d1, 0, 2, 0, 0, 0, flags, 0, 0, 0, 0])?;
            let images = BTreeMap::from([(2, plane(41)), (14, plane(57)), (0, plane(77))]);
            // The live page still publishes character by character.
            let page = Display::take_text_cells(&mut s, &images)?.unwrap();
            assert_eq!(page.cells.len(), 2);
            let job = Display::take_text_cells(&mut s, &images)?.unwrap();
            assert_eq!(job.cells.len(), 1);
            assert_eq!(job.cells[0].local, [0, 0, 8, 8]);
            assert_eq!(job.target.is_none(), flags == 4);
            let writes = job.render_with(|text, surface, mut image| {
                assert_eq!(surface, 22);
                assert_eq!(text.text, "AB");
                assert_eq!(at(&image, 7, 0), 41);
                Arc::make_mut(&mut image.rgba)[16] = 99;
                Ok(image)
            })?;
            assert_eq!(at(&writes[0].image, 4, 0), 99);
            if flags == 0 {
                assert_eq!(at(&writes[1].image, 17, 5), 99);
                assert_eq!(at(&writes[1].image, 21, 5), 57);
            } else {
                assert_eq!(writes.len(), 1);
            }
            assert_eq!(s.scene.layouts[&2].cursor, [0, 0]);
            assert!(s.scene.layers([64, 32]).is_empty());
        }
        Ok(())
    }

    #[test]
    fn pg2_rounds_tens_and_does_not_break_before_a_single_byte() {
        let mut s = State::default();
        page(&mut s, &[0x70, 0, 1, 0, 21, 0, 60, 0, 0, 0, 0]).unwrap();
        page(&mut s, &[0x75, 0, 20]).unwrap();
        page(&mut s, &[0x197, 0, 10]).unwrap();
        assert_eq!((s.size, s.age.ruby_size), (21, 11));
        s.strings.insert(0, "山A川".into());
        page(&mut s, &[0x6e, 0, 1, 5, 0]).unwrap();
        let runs = &s.scene.layouts[&1].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, "山A");
        assert_eq!(runs[1].at, [0, 21]);
    }
}
