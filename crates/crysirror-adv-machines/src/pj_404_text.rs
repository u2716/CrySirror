// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 413376 / 4134A1: text baked into a graphic object. Unlike
//! message windows, these writes survive later scene and font changes.
use super::*;
use crysirror_core::{
    image_processing::{
        GlyphImageOrigin, GlyphImageSpec, GlyphRasterOptions, GlyphSizeBasis, ImageJob,
        StyledGlyphImageSpec,
    },
    service::{Glyph, HostServices},
};

// CP932 cannot encode this supplementary range. Keep external symbols
// distinct from ordinary characters when the same run mixes both kinds.
const EXTERNAL: u32 = 0xf0000;
type Mask = (Arc<[u8]>, u32, [u32; 2]);

#[derive(Debug)]
struct Cell {
    ch: char,
    at: [i32; 2],
    half: bool,
}

impl Cell {
    fn external(&self) -> Option<u16> {
        let code = (self.ch as u32).checked_sub(EXTERNAL)?;
        (code < 256).then_some(0xff00 | code as u16)
    }
}

pub(crate) struct Run {
    masks: BTreeMap<u16, Mask>,
    id: i32,
    cells: Vec<Cell>,
    size: u16,
    style: u32,
    ink: [u8; 3],
}

// 402400 returns the first matching marker, even a non-dialogue marker.
// 413444 uses only the raw TF reference at +12, without speaker or name
// expansion. The visible message may have advanced since this checkpoint.
fn dialogue(p: &Script, s: &State) -> Result<String> {
    let Some(checkpoint) = &s.pj_checkpoint else {
        return Ok(String::new());
    };
    let Ok(at) = p.resume_marker(checkpoint.label) else {
        return Ok(String::new());
    };
    let at = at as usize;
    if word(&p.code, at)? != 0x80000307 {
        return Ok(String::new());
    }
    p.text(word(&p.code, at + 12)?)
}

pub(super) fn dispatch(p: &Script, s: &mut State, op: u32, args: &[u8]) -> Result<Output> {
    // Two 11-operand variants insert a text source between the destination
    // object ID and the nine ordinary layout/style operands.
    let extra = usize::from(matches!(op, 0x0404130c | 0x0404150c));
    let mut params = [0; 10];
    params[0] = value(s, word(args, 0)?)?;
    for (i, v) in params.iter_mut().enumerate().skip(1) {
        *v = value(s, word(args, (i + extra) * 4)?)?;
    }
    let text = match op {
        0x04040d0b => dialogue(p, s)?,
        // 4085AD stores 01000D02's chapter in the buffer at 6C5F70.
        0x0404110b => s.chapter.clone(),
        // 413806 preserves the raw TF pointer in EDI for 4023D0. There
        // is no expansion of numeric or protagonist name substitutions.
        0x0404130c => p.text(word(args, 4)?)?,
        // 4137EA uses 6C5F44, the editable name (40E714), not the default.
        0x0404140b => s.pj.current_name.clone(),
        // 4139B1 -> 46C660 looks up the current text handle. 455030
        // copies the contiguous, NUL-terminated buffer at +44 before
        // queueing the job. A locate gap ends it, as in 03010302.
        0x0404150c => {
            let handle = value(s, word(args, 4)?)?;
            if !s.pj.ui.boxes.contains_key(&handle) {
                return Ok(Output::Continue);
            }
            s.pj.ui
                .formats
                .get(&handle)
                .map(|f| f.name_text())
                .unwrap_or_default()
        }
        _ => bail!("invalid graphic text opcode {op:#x}"),
    };
    if text.is_empty() {
        return Ok(Output::Continue);
    }
    ensure!(
        s.pj.graphic.contains(params[0]),
        "unknown PJ graphic text object {}",
        params[0]
    );
    let mut run = Run::layout(&text, params)?;
    if run.cells.is_empty() {
        return Ok(Output::Continue);
    }
    for code in run.cells.iter().filter_map(Cell::external) {
        if let Some(mask) = p.fonts.graphic_cell(u32::from(run.size), code) {
            run.masks.insert(code, mask);
        }
    }
    if run.cells.iter().all(|c| c.external().is_some()) {
        run.composite(&mut s.pj.graphic, None)?;
        return Ok(Output::Continue);
    }
    Ok(Output::GraphicText(run))
}

impl Run {
    // 455150 checks a full square at the start of each iteration, including
    // before escapes and half-width glyphs. The vertical limit is tested on
    // wrap, not on every glyph. Ruby contributes the base, never the reading.
    fn layout(
        text: &str,
        [id, x, y, width, height, dx, dy, size, style, color]: [i32; 10],
    ) -> Result<Self> {
        ensure!(
            (1..=512).contains(&size),
            "invalid PJ graphic font size {size}"
        );
        let style = style as u32;
        ensure!(
            matches!(style & 65535, 1..=6) && style & !0x3ffff == 0,
            "unsupported PJ graphic font {style:#x}"
        );
        ensure!(text.len() <= 65536, "oversized graphic text");
        let mut cells = Vec::new();
        let mut chars = text.chars().peekable();
        let (mut px, mut py) = (x, y);
        let mut ruby = false;
        while let Some(ch) = chars.next() {
            if i64::from(px) + i64::from(size) > i64::from(x) + i64::from(width) {
                py = py.checked_add(dy).context("PJ graphic line overflow")?;
                px = x;
                if i64::from(py) + i64::from(size) > i64::from(y) + i64::from(height) {
                    break;
                }
            }
            if ruby && ch == '|' {
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                }
                ruby = false;
                continue;
            }
            if ch == '\\'
                && let Some(&esc) = chars.peek()
            {
                match esc.to_ascii_lowercase() {
                    'n' | 'r' | 'c' | '\\' => {
                        chars.next();
                        continue;
                    }
                    'f' => {
                        chars.next();
                        // 4552B7 consumes at most one digit, not the whole number.
                        chars.next_if(char::is_ascii_digit);
                        continue;
                    }
                    '{' => {
                        chars.next();
                        ruby = true;
                        continue;
                    }
                    's' | 'g' => {
                        chars.next();
                        let mut number = 0u16;
                        while let Some(c) = chars.next_if(char::is_ascii_digit) {
                            number = number.wrapping_mul(10).wrapping_add(c as u16 - '0' as u16);
                        }
                        ensure!(number < 256, "unsupported graphic glyph index {number}");
                        // 455234: external 11 has a single-cell alternate at the
                        // right edge, otherwise it emits two consecutive masks.
                        let codes = if number == 11 {
                            if i64::from(px) + i64::from(dx) + i64::from(size)
                                > i64::from(x) + i64::from(width)
                            {
                                &[101u16][..]
                            } else {
                                &[100u16, 102][..]
                            }
                        } else {
                            std::slice::from_ref(&number)
                        };
                        ensure!(
                            cells.len() + codes.len() <= 4096,
                            "PJ graphic glyph count exceeded"
                        );
                        for &code in codes {
                            cells.push(Cell {
                                ch: char::from_u32(EXTERNAL + u32::from(code)).unwrap(),
                                at: [px, py],
                                half: false,
                            });
                            px = px.checked_add(dx).context("PJ graphic pen overflow")?;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            ensure!(!ch.is_control(), "unsupported PJ graphic control character");
            ensure!(cells.len() < 4096, "PJ graphic glyph count exceeded");
            let half = ch.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&ch);
            cells.push(Cell {
                ch,
                at: [px, py],
                half,
            });
            px = px
                .checked_add(if half { dx / 2 } else { dx })
                .context("PJ graphic pen overflow")?;
        }
        let [_, r, g, b] = (color as u32).to_be_bytes();
        Ok(Self {
            masks: BTreeMap::new(),
            id,
            cells,
            size: size as u16,
            style,
            ink: [r, g, b],
        })
    }

    // Independent tiles let the writer replay the native coverage operation
    // in order, even for repeated or overlapping script positions.
    fn tile(&self, i: usize) -> [u32; 2] {
        let cols = self.cells.len().min(32);
        let size = u32::from(self.size);
        [i % cols, i / cols].map(|v| v as u32 * size * 2 + size / 2)
    }
    fn canvas(&self) -> [u32; 2] {
        let cols = self.cells.len().min(32);
        [cols, self.cells.len().div_ceil(cols)].map(|n| n as u32 * u32::from(self.size) * 2)
    }

    pub(crate) fn begin(&self, h: &mut dyn HostServices, client: ClientId) -> Result<ImageJob> {
        let fonts = h.font_library(client)?;
        // 46C2B0 uses negative lfHeight. Both localized family selectors 5
        // and 6 explicitly request weight 700. Only use authorized faces.
        let candidates = match self.style & 65535 {
            1 => ["ＭＳ ゴシック", "MS Gothic"],
            2 => ["ＭＳ Ｐゴシック", "MS PGothic"],
            3 => ["ＭＳ 明朝", "MS Mincho"],
            4 => ["ＭＳ Ｐ明朝", "MS PMincho"],
            _ => ["黑体", "SimHei"],
        };
        let mut font = "default".to_owned();
        for name in candidates {
            if let Some(alias) = fonts.resolve_alias(name)? {
                font = alias;
                break;
            }
        }
        let bold = self.style & 0x10000 != 0 || self.style & 65535 >= 5;
        let face = fonts.face_style(&font)?;
        ensure!(
            self.style & 0x20000 == 0 || face.is_some_and(|s| s.italic),
            "PJ graphic italic face unavailable"
        );
        let mut glyphs = Vec::with_capacity(self.cells.len());
        for (i, c) in self.cells.iter().enumerate() {
            if c.external().is_some() {
                continue;
            }
            let [x, y] = self.tile(i);
            glyphs.push(Glyph {
                glyph_id: fonts.glyph_id(&font, c.ch)?,
                x_26_6: (x * 64) as i32,
                y_26_6: (y * 64) as i32,
                advance_26_6: 0,
            });
        }
        let spec = StyledGlyphImageSpec {
            glyphs: GlyphImageSpec {
                font,
                size: self.size,
                canvas: self.canvas(),
                glyphs,
            },
            raster: GlyphRasterOptions {
                size_basis: GlyphSizeBasis::Em,
                origin: GlyphImageOrigin::Top,
                embolden_radius: u8::from(bold && !face.is_some_and(|s| s.weight >= 700)),
                ..Default::default()
            },
        };
        Ok(h.image_metadata(client)?.begin_styled_glyph_image(spec)?)
    }

    // 46C620 converts GGO_GRAY8's 65 levels to 0,4,...,252,255. 453E10
    // builds T[a,c]=(a*c)>>8. 454EE0 sums two independently truncated
    // products, overwrites alpha with coverage, and skips zero coverage.
    pub(crate) fn paint(&self, objects: &mut Objects, atlas: &Bitmap) -> Result<()> {
        ensure!(
            atlas.valid() && atlas.size == self.canvas(),
            "invalid PJ graphic glyph atlas"
        );
        self.composite(objects, Some(atlas))
    }

    fn composite(&self, objects: &mut Objects, atlas: Option<&Bitmap>) -> Result<()> {
        let dst = &mut objects
            .0
            .get_mut(&self.id)
            .context("lost graphic text destination")?
            .pixels;
        ensure!(dst.valid(), "invalid graphic text destination");
        let pixels = Arc::make_mut(&mut dst.rgba);
        let size = u32::from(self.size);
        for (i, c) in self.cells.iter().enumerate() {
            // 46DB10 looks up external codes by size. Missing glyphs return
            // null to 454DC0 and consume their cell without touching pixels.
            let (rgba, stride, [u, v], external) = if let Some(code) = c.external() {
                let Some((rgba, stride, uv)) = self.masks.get(&code) else {
                    continue;
                };
                (rgba, *stride, *uv, true)
            } else {
                let atlas = atlas.context("missing PJ graphic outline atlas")?;
                (&atlas.rgba, atlas.size[0], self.tile(i), false)
            };
            let width = if c.half { size.div_ceil(2) } else { size };
            for row in 0..size {
                let y = i64::from(c.at[1]) + i64::from(row);
                if !(0..i64::from(dst.size[1])).contains(&y) {
                    continue;
                }
                for col in 0..width {
                    let x = i64::from(c.at[0]) + i64::from(col);
                    if !(0..i64::from(dst.size[0])).contains(&x) {
                        continue;
                    }
                    let p = ((v + row) * stride + u + col) as usize * 4;
                    let mask = u16::from(rgba[p + 3]);
                    let a = if external {
                        mask
                    } else {
                        let coverage = (mask * 64 + 127) / 255;
                        (coverage * 4).min(255)
                    };
                    if a == 0 {
                        continue;
                    }
                    let j = (y as usize * dst.size[0] as usize + x as usize) * 4;
                    for channel in 0..3 {
                        let foreground = (u16::from(self.ink[channel]) * a) >> 8;
                        let background = (u16::from(pixels[j + channel]) * (255 - a)) >> 8;
                        pixels[j + channel] = (foreground + background) as u8;
                    }
                    pixels[j + 3] = a as u8;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(ops: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|op| op.to_le_bytes()));
        let text = b"PJADV_TF0001\0\0\0\0Arc\0Bob\0Line\0".to_vec();
        Ok((
            Script::new(code, text, vec![])?,
            State {
                pc: 32,
                ..Default::default()
            },
        ))
    }

    #[test]
    fn chapter_and_checkpoint_choose_different_sources() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040004, 1, 332, 188, 0x01000d02, 16, 0x0404110b, 1, 27, 113, 272, 16, 16, 16, 16,
            5, 0x811111, 0x04040d0b, 1, 26, 138, 275, 25, 25, 25, 25, 5, 0, 0x80000307, 0, 20, 24,
            56, 0, 0,
        ])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        s.pj_checkpoint = Some(Box::new(Checkpoint::capture(&s, 56, true)));
        s.scene.message = "other text".into();
        let Output::GraphicText(chapter) = p.step(&mut s)? else {
            panic!("chapter expected")
        };
        let Output::GraphicText(body) = p.step(&mut s)? else {
            panic!("dialogue expected")
        };
        assert_eq!(
            chapter.cells.iter().map(|c| c.ch).collect::<String>(),
            "Arc"
        );
        assert_eq!(chapter.cells[0].at, [27, 113]);
        assert_eq!(chapter.ink, [129, 17, 17]);
        assert_eq!(body.cells.iter().map(|c| c.ch).collect::<String>(), "Line");
        assert_eq!(body.cells[1].at, [38, 138]);
        assert_eq!(body.ink, [0; 3]);
        assert_eq!(s.scene.message, "other text");
        assert_eq!(s.ints[&0x40000000], 1);
        Ok(())
    }

    #[test]
    fn first_marker_wins_and_non_dialogue_does_not_replace_pixels() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040004, 2, 8, 8, 0x01030d02, 7, 0x04040d0b, 2, 0, 0, 8, 8, 8, 8, 8, 5, 0,
            0x80000307, 0, 20, 24, 7, 0, 0,
        ])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        let before = s.pj.graphic.0[&2].pixels.rgba.clone();
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert!(Arc::ptr_eq(&before, &s.pj.graphic.0[&2].pixels.rgba));
        Ok(())
    }

    #[test]
    fn full_square_wrap_check_and_inline_controls() -> Result<()> {
        let params = [1, 2, 3, 20, 22, 10, 12, 10, 5, 0];
        let run = Run::layout(r"A\nB\{森|もり}CDX", params)?;
        let cells: Vec<_> = run.cells.iter().map(|c| (c.ch, c.at)).collect();
        assert_eq!(
            cells,
            [
                ('A', [2, 3]),
                ('B', [7, 3]),
                ('森', [12, 3]),
                ('C', [2, 15]),
                ('D', [7, 15]),
                ('X', [12, 15])
            ]
        );
        let run = Run::layout(r"\f12\cA\\B", params)?;
        assert_eq!(run.cells.iter().map(|c| c.ch).collect::<String>(), "2AB");
        assert!(Run::layout(r"\g256", params).is_err());
        let run = Run::layout("ABCX", [1, 0, 0, 20, 10, 10, 10, 10, 5, 0])?;
        assert_eq!(run.cells.len(), 3);
        Ok(())
    }

    #[test]
    fn compose_in_script_order_and_preserve_zero_coverage() -> Result<()> {
        let mut objects = Objects::default();
        let surface = Bitmap {
            size: [2, 2],
            rgba: [32u8, 64, 128, 23].repeat(4).into(),
        };
        objects.insert(3, surface, [0, 0], true)?;
        let run = Run::layout("AB", [3, 0, 0, 2, 2, 0, 2, 2, 5, 0x8040ff])?;
        let [w, h] = run.canvas();
        let mut atlas = blank([w as i32, h as i32])?;
        let pixels = Arc::make_mut(&mut atlas.rgba);
        for i in 0..2 {
            let [x, y] = run.tile(i);
            pixels[((y * w + x) * 4 + 3) as usize] = 128;
            // This texel is outside an ASCII cell.
            pixels[((y * w + x + 1) * 4 + 3) as usize] = 255;
            if i == 0 {
                pixels[(((y + 1) * w + x) * 4 + 3) as usize] = 255;
            }
        }
        run.paint(&mut objects, &atlas)?;
        assert_eq!(
            &*objects.0[&3].pixels.rgba,
            &[
                103, 63, 221, 128, 32, 64, 128, 23, 127, 63, 254, 255, 32, 64, 128, 23
            ]
        );
        assert!(run.paint(&mut objects, &blank([1, 1])?).is_err());
        Ok(())
    }

    #[test]
    fn external_glyph_pair_and_edge_alternate_preserve_exact_coverage() -> Result<()> {
        let mut run = Run::layout(r"\g11", [4, 0, 0, 4, 2, 2, 2, 2, 5, 0xffffff])?;
        assert_eq!(
            run.cells
                .iter()
                .filter_map(Cell::external)
                .collect::<Vec<_>>(),
            [0xff64, 0xff66]
        );
        let edge = Run::layout(r"\S11", [4, 0, 0, 2, 2, 2, 2, 2, 5, 0xffffff])?;
        assert_eq!(edge.cells[0].external(), Some(0xff65));
        let mut objects = Objects::default();
        objects.insert(4, blank([4, 2])?, [0, 0], true)?;
        let mut data = vec![0; 4 * 2 * 4];
        data[7] = 113;
        run.masks.insert(0xff64, (data.into(), 4, [1, 0]));
        run.composite(&mut objects, None)?;
        let out = &objects.0[&4].pixels.rgba;
        assert_eq!(&out[..4], &[112, 112, 112, 113]);
        assert!(out[4..].iter().all(|v| *v == 0));
        Ok(())
    }

    #[test]
    fn immediate_name_and_handle_use_their_own_sources_and_layout() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040004, 1, 64, 64, 0x03010002, 20, 0x0404130c, 1, 24, 2, 3, 48, 16, 9, 11, 8, 5,
            0x5080fe, 0x0404140b, 1, 1, 4, 48, 16, 10, 11, 9, 5, 0x310201, 0x0404150c, 1,
            0x2000001b, 6, 7, 48, 20, 11, 13, 10, 5, 0x102030, 0x0404150c, 1, 140, 6, 7, 48, 20,
            11, 13, 10, 5, 0x102030,
        ])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.pj.default_name.as_deref(), Some("Bob"));
        s.pj.current_name = "Lee".into();
        s.put(0x2000001b, 120)?;
        let layout = [0, 0, 96, 16, 8, 8, 8, 0, 5];
        s.pj.ui.boxes.insert(120, layout);
        let fmt = s.pj.ui.formats.entry(120).or_default();
        fmt.write(&layout, "Hi");
        fmt.locate(&layout, 7, 0);
        fmt.write(&layout, "Hidden");
        let mut runs = vec![];
        for _ in 0..3 {
            let Output::GraphicText(run) = p.step(&mut s)? else {
                panic!("missing text job")
            };
            runs.push(run);
        }
        for (run, (text, at, size, ink)) in runs.iter().zip([
            ("Line", [2, 3], 8, [80, 128, 254]),
            ("Lee", [1, 4], 9, [49, 2, 1]),
            ("Hi", [6, 7], 10, [16, 32, 48]),
        ]) {
            assert_eq!(run.cells.iter().map(|c| c.ch).collect::<String>(), text);
            assert_eq!(run.cells[0].at, at);
            assert_eq!(run.size, size);
            assert_eq!(run.ink, ink);
        }
        s.pj.ui.formats.get_mut(&120).unwrap().clear();
        assert_eq!(runs[2].cells[1].ch, 'i');
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert_eq!(s.ints[&0x40000000], 1);
        Ok(())
    }
    #[test]
    fn graphic_tf_reference_does_not_dereference_a_variable() -> Result<()> {
        let (p, mut s) = script(&[
            0x04040004, 1, 10, 10, 0x0404130c, 1, 0, 0, 0, 10, 10, 10, 10, 10, 5, 0, 0x0404130c, 1,
            0x2000001b, 0, 0, 10, 10, 10, 10, 10, 5, 0,
        ])?;
        s.put(0x2000001b, 24)?;
        p.step(&mut s)?;
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert!(p.step(&mut s).is_err());
        Ok(())
    }
}
