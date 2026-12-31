// SPDX-License-Identifier: MPL-2.0
//! AGE 4.82J DirectWrite slots. A layout takes its own copy of the format,
//! but drawing records resolve layout and brush indices on each presentation.
use super::*;
use crysirror_core::service::{FontLibrary, FontMetrics, HostServices};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Text {
    formats: BTreeMap<i32, Format>,
    layouts: BTreeMap<i32, Paragraph>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Format {
    family: String,
    em: f32,
    weight: i32,
    stretch: i32,
    style: i32,
    uniform: Option<[f32; 2]>,
    horizontal: i32,
    vertical: i32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Paragraph {
    format: Format,
    bounds: [f32; 2],
    text: String,
    feature: u32,
    // Font registrations belong to this player, never to the script.
    #[serde(skip)]
    face: Option<(String, f32)>,
    // Moving a retained drawing or reusing the layout with a new brush
    // must not repeat host metric lookups or recalculate its line breaks.
    #[serde(skip)]
    positioned: std::sync::OnceLock<Vec<(char, [f32; 2])>>,
}

pub(super) fn step(script: &Script, s: &mut State, op: u32, a: [Arg; 11]) -> Result<()> {
    let (formats, layouts) = script.d2d_limits();
    let int = |i: usize| script.num(s, a[i]);
    let real = |i: usize| -> Result<f32> { Ok(script.float(s, a[i])? as f32) };
    let slot = int(0)?;
    match op {
        // 441DA0 -> 4BDA70. The 32 WCHAR family buffer includes its NUL.
        0x387 => {
            ensure!((0..formats).contains(&slot), "AGE format index {slot}");
            let name = script.text(s, a[1])?;
            let family = name
                .chars()
                .take_while(|&c| c != '\0')
                .take(31)
                .collect::<String>();
            let em = real(2)?;
            let (weight, stretch, style) = (int(3)?, int(4)?, int(5)?);
            let (spacing, extra) = (int(6)?, int(7)?);
            s.age.d2d.text.formats.remove(&slot);
            if !em.is_finite()
                || em <= 0.
                || !(1..=999).contains(&weight)
                || !(0..=9).contains(&stretch)
                || !(0..=2).contains(&style)
            {
                eprintln!("AGE CreateTextFormat failed FormatNo={slot}");
                return Ok(());
            }
            let height = em + extra as f32;
            let percent = if script.d2d_baseline == 0 {
                80
            } else {
                script.d2d_baseline
            };
            let uniform =
                (spacing > 0 && height > 0.).then_some([height, height * percent as f32 / 100.]);
            s.age.d2d.text.formats.insert(
                slot,
                Format {
                    family,
                    em,
                    weight,
                    stretch,
                    style,
                    uniform,
                    horizontal: 0,
                    vertical: 0,
                },
            );
        }
        // 456A90 -> 4DB310. Two independent setters; a negative
        // operand leaves that axis alone. Existing layouts never change.
        0x388 => {
            ensure!((0..formats).contains(&slot), "AGE format index {slot}");
            let (x, y) = (int(1)?, int(2)?);
            let Some(format) = s.age.d2d.text.formats.get_mut(&slot) else {
                eprintln!(
                    "AGE SetTextAlign: テキストフォーマットが作成されていません． FormatNo={slot}"
                );
                return Ok(());
            };
            if (0..=3).contains(&x) {
                format.horizontal = x;
            }
            if (0..=2).contains(&y) {
                format.vertical = y;
            }
        }
        // 441E40 -> 4BDC70. Release happens before either error path.
        0x389 => {
            ensure!((0..layouts).contains(&slot), "AGE layout index {slot}");
            let index = int(1)?;
            ensure!((0..formats).contains(&index), "AGE format index {index}");
            let bounds = [real(2)?, real(3)?];
            let input = script.text(s, a[4])?;
            let feature = int(5)? as u32;
            let db = &mut s.age.d2d.text;
            db.layouts.remove(&slot);
            s.scene.dirty = true;
            let input = input.split('\0').next().unwrap_or("");
            if input.is_empty() {
                eprintln!("AGE CTextLayout: 空文字が指定されました． FormatNo={index}");
                return Ok(());
            }
            let Some(format) = db.formats.get(&index).cloned() else {
                eprintln!(
                    "AGE CTextLayout: テキストフォーマットが作成されていません． FormatNo={index}"
                );
                return Ok(());
            };
            if !bounds.iter().all(|n| n.is_finite() && *n >= 0.) {
                eprintln!("AGE CreateTextLayout failed LayoutNo={slot}");
                return Ok(());
            }
            ensure!(input.len() <= 262144, "AGE text layout string budget");
            // Decode CP932 before finding escapes: 0x5c can be a trail byte.
            let text = input
                .replace(r"\n", "\n")
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            db.layouts.insert(
                slot,
                Paragraph {
                    format,
                    bounds,
                    text,
                    feature,
                    face: None,
                    positioned: Default::default(),
                },
            );
        }
        // 4444F0 -> 4D8600. Neither slot must be populated at attachment.
        0x38f => {
            let (brush, layout) = (int(1)?, int(2)?);
            ensure!(
                (0..formats).contains(&brush) && (0..layouts).contains(&layout),
                "AGE text attachment slot"
            );
            let origin = [real(3)?, real(4)?];
            let options = int(5)? as u32;
            ensure!(origin.iter().all(|n| n.is_finite()), "AGE text origin");
            s.age.d2d.record(slot)?.kind = Some(Kind::Text {
                brush,
                layout,
                origin,
                options,
            });
            s.scene.dirty = true;
        }
        _ => anyhow::bail!("unexpected AGE DirectWrite opcode {op:#x}"),
    }
    Ok(())
}

impl Drawings {
    pub(crate) fn needs_fonts(&self) -> bool {
        self.text.layouts.values().any(|l| l.face.is_none())
    }

    pub(crate) fn resolve_fonts(&mut self, lib: &dyn FontLibrary) -> Result<()> {
        for layout in self.text.layouts.values_mut().filter(|p| p.face.is_none()) {
            let f = &layout.format;
            let alias = if f.family.is_empty() {
                "default".to_owned()
            } else {
                lib.resolve_alias(&f.family)?.unwrap_or_else(|| {
                    eprintln!(
                        "AGE DirectWrite: family {:?} unavailable, using project default",
                        f.family
                    );
                    "default".into()
                })
            };
            let px = lib.line_height_for_em(&alias, f.em)?;
            layout.face = Some((alias, px));
        }
        Ok(())
    }
}

impl Text {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layer(
        &self,
        h: &dyn HostServices,
        layout: i32,
        origin: [f32; 2],
        options: u32,
        color: [u8; 4],
        transform: [f32; 6],
        id: u32,
        handle: i32,
    ) -> Result<Option<Value>> {
        let Some(p) = self.layouts.get(&layout) else {
            eprintln!(
                "AGE DrawD2DText: テキストレイアウトが作成されていません． LayoutNo={layout}"
            );
            return Ok(None);
        };
        ensure!(
            options & !2 == 0,
            "unsupported AGE DirectWrite draw options {options:#x}"
        );
        // Every 4.82J typography call uses dflt, not a registered feature.
        ensure!(
            matches!(p.feature, 0 | 0x746c6664),
            "unsupported AGE OpenType feature {:#x}",
            p.feature
        );
        let f = &p.format;
        ensure!(
            matches!(f.weight, 400 | 700) && f.stretch == 5,
            "unsupported AGE face weight/stretch {}/{}",
            f.weight,
            f.stretch
        );
        let [w, height] = p.bounds;
        let [a, b, c, d, tx, ty] = transform;
        if a * d - b * c == 0. || (options & 2 != 0 && (w == 0. || height == 0.)) {
            return Ok(None);
        }
        let (face, size) = p.face.as_ref().context("AGE text font not prepared")?;
        ensure!(
            (1.0..=512.0).contains(size),
            "AGE glyph size outside renderer range"
        );
        if p.positioned.get().is_none() {
            let positions = p.glyphs(|ch| Ok(h.font_metrics(face, *size, ch)?))?;
            let _ = p.positioned.set(positions);
        }
        let positions = p.positioned.get().context("unresolved AGE glyphs")?;
        if positions.is_empty() {
            return Ok(None);
        }
        let glyphs: Vec<_> = positions
            .iter()
            .map(|(ch, baseline)| {
                let mut g = json!({"character":ch,"baseline":baseline});
                if f.style != 0 {
                    g["style"] = json!({"italic":true,"bold":f.weight==700});
                }
                g
            })
            .collect();
        // Direct2D first applies the layout origin, then the drawing
        // transform. SpriteTransform's translation comes after its basis.
        let [x, y] = origin;
        let rect = [
            x * a + y * c + tx,
            x * b + y * d + ty,
            w.max(1.),
            height.max(1.),
        ];
        let mut result = json!({"id":id,"rect":rect,"order":[handle,-2],
            "paint":{"kind":"glyph_run","glyphs":glyphs,"font":face,
                     "size":size,"color":color,"bold":f.weight==700},
            "transform":{"local_matrix":[a,b,0,0,c,d,0,0,0,0,1,0,0,0,0,1]}});
        if options & 2 != 0 {
            result["source_crop"] = json!([0, 0, w, height]);
        }
        Ok(Some(result))
    }
}

// A retained GlyphRun holds individual Unicode scalar positions. Keep
// western words together where possible and allow inter-character breaks
// in Japanese, except immediately after opening or before closing marks.
// This is the CP932 horizontal path, not a general shaping or bidi engine.
fn break_after(left: char, right: char) -> bool {
    if left.is_whitespace() || left == '-' {
        return true;
    }
    if right.is_whitespace() || (left.is_ascii() && right.is_ascii()) {
        return false;
    }
    !"（「『【〔〈《［｛([{".contains(left)
        && !"、。！？：；）」』】〕〉》］｝，．,.!?)]}".contains(right)
}

#[derive(Default)]
struct Line {
    // Character, pen position, possible expansion after the character.
    cells: Vec<(char, f32, bool)>,
    width: f32,
    wrapped: bool,
}

impl Paragraph {
    fn glyphs(
        &self,
        mut measure: impl FnMut(char) -> Result<FontMetrics>,
    ) -> Result<Vec<(char, [f32; 2])>> {
        let f = &self.format;
        let [width, height] = self.bounds;
        ensure!(
            self.text.chars().count() <= 65536,
            "AGE glyph run exceeds 65536 scalars"
        );
        let mut metrics = BTreeMap::new();
        let mut natural = [0f32; 2]; // ascent, depth below baseline
        for ch in self.text.chars() {
            if ch == '\n' || ch == '\t' {
                continue;
            }
            ensure!(!ch.is_control(), "unsupported AGE control character {ch:?}");
            if let std::collections::btree_map::Entry::Vacant(e) = metrics.entry(ch) {
                let m = measure(ch)?;
                ensure!(
                    m.ascent.is_finite()
                        && m.descent.is_finite()
                        && m.advance.is_finite()
                        && m.advance >= 0.,
                    "invalid host font metric"
                );
                natural[0] = natural[0].max(m.ascent);
                natural[1] = natural[1].max(m.descent.abs());
                e.insert(m.advance);
            }
        }
        if metrics.is_empty() {
            return Ok(Vec::new());
        }
        let [pitch, base] = f.uniform.unwrap_or([natural[0] + natural[1], natural[0]]);
        ensure!(
            pitch.is_finite() && pitch > 0. && base.is_finite(),
            "invalid AGE line metrics"
        );
        let mut lines = Vec::new();
        for para in self.text.split('\n') {
            let chars: Vec<_> = para.chars().collect();
            let mut start = 0;
            loop {
                let mut line = Line::default();
                let mut pen = 0.;
                let mut end = start;
                let mut previous = None;
                while end < chars.len() {
                    let ch = chars[end];
                    let next = if ch == '\t' {
                        let tab = 4. * f.em;
                        ((pen / tab).floor() + 1.) * tab
                    } else {
                        pen + metrics[&ch]
                    };
                    if end > start && next > width && !ch.is_whitespace() {
                        if let Some((count, ink)) = previous {
                            line.cells.truncate(count);
                            end = start + count;
                            line.width = ink;
                        }
                        line.wrapped = true;
                        break;
                    }
                    let opportunity = chars
                        .get(end + 1)
                        .is_some_and(|&right| break_after(ch, right));
                    line.cells.push((ch, pen, opportunity));
                    pen = next;
                    end += 1;
                    // Trailing white space does not move the aligned ink.
                    if !ch.is_whitespace() {
                        line.width = pen;
                    }
                    if opportunity {
                        previous = Some((end - start, line.width));
                    }
                }
                lines.push(line);
                if end == chars.len() {
                    break;
                }
                start = end;
            }
        }
        let spare = height - pitch * lines.len() as f32;
        let top = match f.vertical {
            1 => spare,
            2 => spare * 0.5,
            _ => 0.,
        };
        let mut glyphs = Vec::with_capacity(self.text.len().min(65536));
        for (row, line) in lines.into_iter().enumerate() {
            let dx = width - line.width;
            let mut x = match f.horizontal {
                1 => dx,
                2 => dx * 0.5,
                _ => 0.,
            };
            let y = top + row as f32 * pitch + base;
            let last = line
                .cells
                .iter()
                .rposition(|(c, _, _)| !c.is_whitespace())
                .unwrap_or(0);
            let gaps = line.cells[..last].iter().filter(|c| c.2).count();
            let expand = if f.horizontal == 3 && line.wrapped && gaps > 0 {
                dx.max(0.) / gaps as f32
            } else {
                0.
            };
            for (ch, pen, opportunity) in line.cells {
                if !ch.is_whitespace() {
                    let baseline = [x + pen, y];
                    ensure!(
                        baseline
                            .iter()
                            .all(|p| p.is_finite() && p.abs() <= 1_000_000.),
                        "AGE glyph coordinates"
                    );
                    glyphs.push((ch, baseline));
                }
                if opportunity {
                    x += expand;
                }
            }
        }
        Ok(glyphs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::age::LOCAL;
    use crysirror_core::{
        Result as CoreResult,
        path::VfsPath,
        service::{FileSystem, FontHandle, FontInfo, FontJob, FontLoadSpec, FontLoadState},
        state::{ClientId, Command},
    };

    // Deliberately unequal advances and an em size different from the
    // renderer scale. This catches all fullwidth/halfwidth shortcuts.
    struct Metrics;
    impl FileSystem for Metrics {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
            panic!("unexpected file read")
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
            panic!("unexpected file write")
        }
    }
    impl HostServices for Metrics {
        fn now_ms(&self) -> u64 {
            0
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
            panic!("unexpected command")
        }
        fn font_metrics(&self, font: &str, size: f32, c: char) -> CoreResult<FontMetrics> {
            assert_eq!(font, "fixture-face");
            assert_eq!(size, 20.);
            Ok(FontMetrics {
                ascent: 15.,
                descent: -5.,
                advance: match c {
                    'W' => 11.,
                    'i' => 3.,
                    ' ' => 4.,
                    _ => 16.,
                },
            })
        }
    }
    impl FontLibrary for Metrics {
        fn resolve_alias(&self, name: &str) -> CoreResult<Option<String>> {
            assert_eq!(name, "書体");
            Ok(Some("fixture-face".into()))
        }
        fn line_height_for_em(&self, font: &str, em: f32) -> CoreResult<f32> {
            assert_eq!((font, em), ("fixture-face", 16.));
            Ok(20.)
        }
        fn begin(&self, _: FontLoadSpec) -> CoreResult<FontJob> {
            unreachable!()
        }
        fn status(&self, _: FontJob) -> CoreResult<FontLoadState> {
            unreachable!()
        }
        fn resolve(&self, _: &str) -> CoreResult<Option<FontInfo>> {
            unreachable!()
        }
        fn is_loaded(&self, _: &str) -> CoreResult<bool> {
            unreachable!()
        }
        fn release_job(&self, _: FontJob) -> CoreResult<()> {
            unreachable!()
        }
        fn release_font(&self, _: FontHandle) -> CoreResult<()> {
            unreachable!()
        }
    }
    fn run(s: &mut State, rev: &[u8; 8], baseline: i32, words: &[u32]) -> Result<()> {
        let n = words.len() as u32;
        let mut b = rev.to_vec();
        for v in [8, 8, 4, 0, 0, 1, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(words.iter().copied())
        {
            b.extend(v.to_le_bytes());
        }
        let mut p = Script::new(b)?;
        p.d2d_baseline = baseline;
        s.pc = 0;
        p.step(s)?;
        assert_eq!(s.pc, n);
        Ok(())
    }
    fn create(slot: u32, spacing: u32) -> [u32; 17] {
        [
            0x387, 0, slot, 5, 1, 0, 16, 0, 400, 0, 5, 0, 0, 0, spacing, 0, 4,
        ]
    }
    fn layout(slot: u32, format: u32) -> [u32; 13] {
        [
            0x389, 0, slot, 0, format, 0, 40, 0, 60, 11, 1, 0, 0x746c6664,
        ]
    }
    fn draw(s: &mut State) -> Result<Option<Value>> {
        let db = &mut s.age.d2d;
        if db.needs_fonts() {
            db.resolve_fonts(&Metrics)?;
        }
        let Some(Kind::Text {
            brush,
            layout,
            origin,
            options,
        }) = &db.record(23)?.kind
        else {
            panic!("attachment lost")
        };
        let (brush, layout, origin, options) = (*brush, *layout, *origin, *options);
        assert_eq!(brush, 9);
        db.text.layer(
            &Metrics,
            layout,
            origin,
            options,
            [1, 2, 3, 128],
            [2., 0., 0., 3., -1., 2.],
            44,
            23,
        )
    }
    #[test]
    fn retained_path_clock_rebases_and_detached_draws_ignore_completion() -> Result<()> {
        let mut s = State::default();
        let rev = b"SYS4485 ";
        let x = |s: &mut State, t| -> Result<f32> {
            let layers = s.age.d2d.layers(&Metrics, t, |_| 7)?;
            let [
                (
                    _,
                    71,
                    Layer::Path {
                        node: VectorNode::Path { transform, .. },
                        ..
                    },
                ),
            ] = layers.as_slice()
            else {
                panic!("missing ellipse")
            };
            Ok(transform[4])
        };
        for words in [
            &[0x384, 0, 2, 0, 255, 0, 0xff00][..],
            &[0x390, 0, 71, 0, 2, 0, 0, 0, 0, 0, 30, 0, 40, 0, 0],
            &[0x39b, 0, 71, 0, 0, 0, 100, 0, 100, 0, 0],
        ] {
            run(&mut s, rev, 0, words)?;
        }
        assert_eq!(x(&mut s, 500)?, 0.);
        assert_eq!(x(&mut s, 520)?, 20.);
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert_eq!(x(&mut s, 100_000)?, 20.);
        run(&mut s, rev, 0, &[0x242, 0, 71, 0, 1])?;
        run(&mut s, rev, 0, &[0x243])?;
        assert_eq!(x(&mut s, 100_030)?, 50.);
        assert!(!s.age.d2d.running());
        assert!(s.age.d2d.animated());
        run(&mut s, rev, 0, &[0x24e, 0, 4])?;
        run(&mut s, rev, 0, &[0x243])?;
        assert_eq!(x(&mut s, 100_031)?, 100.);
        assert!(!s.age.d2d.animated());
        run(&mut s, rev, 0, &[0x1f6])?;
        assert!(s.age.d2d.empty());
        Ok(())
    }
    #[test]
    fn directwrite_live_layout_frozen_format_and_controlled_baselines() -> Result<()> {
        let mut s = State::default();
        let rev = b"SYS4482 ";
        s.strings.insert(1, "書体".into());
        s.strings.insert(LOCAL + 1, r"Wi\n漢".into());
        s.ints.insert(LOCAL, 99);
        run(
            &mut s,
            rev,
            0,
            &[0x38f, 0, 23, 0, 9, 9, 0, 1, 3.5_f32.to_bits(), 0, 5, 0, 2],
        )?;
        assert!(draw(&mut s)?.is_none());
        run(&mut s, rev, 0, &create(9, 1))?;
        run(&mut s, rev, 0, &[0x388, 0, 9, 0, 2, 0, 1])?;
        run(&mut s, rev, 0, &layout(99, 9))?;
        assert!(s.age.d2d.needs_fonts());
        run(&mut s, rev, 0, &[0x388, 0, 9, 0, 1, 0, u32::MAX])?;
        let first = draw(&mut s)?.unwrap();
        assert!(!s.age.d2d.needs_fonts());
        assert_eq!(first["rect"], json!([6., 17., 40., 60.]));
        assert_eq!(first["transform"]["local_matrix"][5], 3.);
        assert_eq!(first["order"], json!([23, -2]));
        assert_eq!(first["paint"]["font"], "fixture-face");
        assert_eq!(first["paint"]["color"], json!([1, 2, 3, 128]));
        assert_eq!(first["source_crop"], json!([0, 0, 40., 60.]));
        let g = &first["paint"]["glyphs"];
        assert_eq!(g[0]["baseline"], json!([13., 36.]));
        assert_eq!(g[1]["baseline"], json!([24., 36.]));
        assert_eq!(g[2]["baseline"], json!([12., 56.]));
        run(&mut s, rev, 0, &layout(99, 9))?;
        let second = draw(&mut s)?.unwrap();
        assert_eq!(second["paint"]["glyphs"][0]["baseline"], json!([26., 36.]));
        run(&mut s, rev, 70, &create(9, 1))?;
        assert_eq!(draw(&mut s)?.unwrap(), second);
        run(&mut s, rev, 0, &layout(99, 9))?;
        assert_eq!(
            draw(&mut s)?.unwrap()["paint"]["glyphs"][0]["baseline"],
            json!([0., 14.])
        );
        // Releasing before either failure must remove the previous ink.
        run(&mut s, rev, 0, &layout(99, 1))?;
        assert!(draw(&mut s)?.is_none());
        run(&mut s, rev, 0, &layout(99, 9))?;
        s.strings.clear();
        run(&mut s, rev, 0, &layout(99, 9))?;
        assert!(draw(&mut s)?.is_none());
        Ok(())
    }

    #[test]
    fn directwrite_slot_limits_wrap_and_natural_pitch() -> Result<()> {
        let mut s = State::default();
        let rev = b"SYS4485 ";
        s.strings.insert(1, "書体".into());
        s.strings.insert(LOCAL + 1, "漢字語\r\nWi".into());
        assert!(run(&mut s, b"SYS4482 ", 0, &create(10, 1)).is_err());
        assert!(run(&mut s, b"SYS4482 ", 0, &layout(100, 1)).is_err());
        assert!(run(&mut s, rev, 0, &create(100, 1)).is_err());
        assert!(run(&mut s, rev, 0, &layout(1000, 1)).is_err());
        run(&mut s, rev, 0, &[0x388, 0, 99, 0, 1, 0, 1])?;
        run(&mut s, rev, 0, &create(99, 0))?;
        run(&mut s, rev, 0, &layout(999, 99))?;
        run(
            &mut s,
            rev,
            0,
            &[0x38f, 0, 23, 0, 9, 0, 999, 0, 0, 0, 0, 0, 0],
        )?;
        let layer = draw(&mut s)?.unwrap();
        assert!(layer.get("source_crop").is_none());
        let g = &layer["paint"]["glyphs"];
        assert_eq!(g[1]["baseline"], json!([16., 15.]));
        assert_eq!(g[2]["baseline"], json!([0., 35.]));
        assert_eq!(g[4]["baseline"], json!([11., 55.]));
        let mut unknown = layout(999, 99);
        unknown[12] = 0x6167696c;
        run(&mut s, rev, 0, &unknown)?;
        assert!(draw(&mut s).is_err());
        Ok(())
    }

    #[test]
    fn directwrite_indirect_string_ink_follows_brush_not_source_variable() -> Result<()> {
        let mut s = State::default();
        let rev = b"SYS4482 ";
        s.strings.insert(1, "書".repeat(40));
        run(&mut s, rev, 0, &create(7, 1))?;
        assert_eq!(s.age.d2d.text.formats[&7].family, "書".repeat(31));
        s.strings.insert(1, "書体".into());
        run(&mut s, rev, 0, &create(7, 1))?;
        // ソ ends in 5C in Windows-31J. Only the following ASCII
        // backslash + n pair is a paragraph boundary.
        s.strings.insert(
            LOCAL + 1,
            crate::sjis(&[0x83, 0x5c, b'n', 0x5c, b'n', b'W'])?,
        );
        run(&mut s, rev, 0, &[0x63, 14, 0, 11, 1])?;
        run(
            &mut s,
            rev,
            0,
            &[0x389, 0, 5, 0, 7, 0, 40, 0, 60, 14, 0, 0, 0],
        )?;
        s.strings.remove(&(LOCAL + 1));
        run(
            &mut s,
            rev,
            0,
            &[0x38f, 0, 23, 0, 9, 0, 5, 0, 4, 0, 6, 0, 0],
        )?;
        s.age.d2d.resolve_fonts(&Metrics)?;
        assert!(s.age.d2d.layers(&Metrics, 0, |_| 41)?.is_empty());
        for (rgb, tint) in [(0x123456, [18, 52, 86, 127]), (0xff1000, [255, 16, 0, 127])] {
            run(&mut s, rev, 0, &[0x384, 0, 9, 0, 127, 0, rgb])?;
            let layers = s.age.d2d.layers(&Metrics, 0, |_| 41)?;
            let [(41, 23, Layer::Text(layer))] = layers.as_slice() else {
                panic!("missing AGE text drawing")
            };
            assert_eq!(layer["paint"]["color"], json!(tint));
            let g = &layer["paint"]["glyphs"];
            assert_eq!(g[0]["character"], "ソ");
            assert_eq!(g[1]["character"], "n");
            assert_eq!(g[1]["baseline"], json!([16., 16.]));
            assert_eq!(g[2]["baseline"], json!([0., 36.]));
        }
        run(&mut s, rev, 0, &[0x392, 0, 9])?;
        assert!(s.age.d2d.layers(&Metrics, 0, |_| 41)?.is_empty());
        Ok(())
    }

    #[test]
    fn directwrite_wrapped_justification_and_blank_lines_are_separate() -> Result<()> {
        let mut s = State::default();
        let rev = b"SYS4482 ";
        s.strings.insert(1, "書体".into());
        s.strings.insert(LOCAL + 1, "漢字語".into());
        run(&mut s, rev, 0, &create(0, 1))?;
        run(&mut s, rev, 0, &[0x388, 0, 0, 0, 3, 0, 2])?;
        run(&mut s, rev, 0, &layout(0, 0))?;
        run(
            &mut s,
            rev,
            0,
            &[0x38f, 0, 23, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0],
        )?;
        let layer = draw(&mut s)?.unwrap();
        let glyphs = &layer["paint"]["glyphs"];
        assert_eq!(glyphs[1]["baseline"], json!([24., 26.]));
        assert_eq!(glyphs[2]["baseline"], json!([0., 46.]));
        s.strings.insert(
            LOCAL + 1,
            "W

i"
            .into(),
        );
        run(&mut s, rev, 0, &layout(0, 0))?;
        let layer = draw(&mut s)?.unwrap();
        assert_eq!(layer["paint"]["glyphs"][1]["baseline"], json!([0., 56.]));
        run(
            &mut s,
            rev,
            0,
            &[0x38f, 0, 23, 0, 9, 0, 0, 0, 0, 0, 0, 0, 4],
        )?;
        assert!(draw(&mut s).is_err());
        Ok(())
    }
}
