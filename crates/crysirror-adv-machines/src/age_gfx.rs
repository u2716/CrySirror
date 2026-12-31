// SPDX-License-Identifier: MPL-2.0
//! Immediate AGE writes. Keep the keyed load and the later raster separate:
//! restoring or redrawing a surface must never key the glyphs painted onto it.
use super::*;
use crate::{agf::Bitmap, scene::cell_width};
use crysirror_core::service::{FontLibrary, FontMetrics, GlyphCell};

// The script revision is not the engine's version resource. In
// particular, AGE 3.37C reads SYS3288, while 3.35E reads SYS3335.
fn picture_mmx(header: &[u8]) -> bool {
    matches!(
        header.get(4..7),
        Some(b"288" | b"290" | b"309" | b"321" | b"324" | b"335")
    )
}
impl Catalog {
    pub(crate) fn separate_picture_alpha(&self) -> bool {
        self.save_header.starts_with(b"S3IC") && picture_mmx(&self.save_header)
    }
}

impl Script {
    pub(in crate::age) fn picture_copy(&self, op: u32) -> crate::agf::Copy {
        let mmx = self.bytes.starts_with(b"SYS3") && picture_mmx(&self.bytes);
        // 3.09H 430300, 3.30D 433610 and 3.32I 433960 reject the
        // entire tint if either rectangle crosses a physical edge.
        let uncut = matches!(&self.bytes[..7], b"SYS3309" | b"SYS3321" | b"SYS3324");
        crate::agf::Copy {
            mmx,
            physical_only: mmx && (op == 0xe || uncut && matches!(op, 0xb | 0x1e)),
            ..Default::default()
        }
    }

    pub(in crate::age) fn fill_rect(&self, s: &State, slot: u32, mut rect: [i32; 5]) -> Output {
        // 3.09H @429a90 and 3.21F ignore the logical clip. Physical
        // clipping is performed by the target (including staged fills).
        if !matches!(&self.bytes[..7], b"SYS3309" | b"SYS3321")
            && let Some(&clip) = s.age.clips.get(&slot)
        {
            let r = crate::agf::intersect([rect[0], rect[1], rect[2], rect[3]], clip);
            rect[..4].copy_from_slice(&r);
        }
        Output::Fill(slot, rect)
    }
}

impl Display {
    pub(crate) fn install_plane(&mut self, slot: u32, plane: crate::agf::Plane) {
        self.graphics.planes.insert(slot, plane);
    }
    pub(crate) fn drop_plane(&mut self, slot: u32) {
        self.graphics.planes.remove(&slot);
    }
    pub(crate) fn copy_plane(&mut self, other: &Self, slot: u32) {
        if let Some(plane) = other.graphics.planes.get(&slot) {
            self.install_plane(slot, plane.clone());
        } else {
            self.drop_plane(slot);
        }
    }
    pub(crate) fn picture_alpha(&self, slot: u32, size: [u32; 2]) -> Option<&[u8]> {
        self.graphics.planes.get(&slot)?.pixels(size)
    }

    pub(crate) fn forget_resident(&mut self, slot: u32) {
        self.graphics.resident.remove(&slot);
    }
    pub(crate) fn both_resident(&self, first: u32, second: u32) -> Option<bool> {
        let video = |slot| slot == 1 || self.graphics.resident.contains(&slot);
        Some(video(first) && video(second))
    }
    pub(crate) fn is_raw_surface(&self, slot: u32) -> bool {
        // Mode 1 also has a blank, created form (0x1f8 kind 3).
        self.tiles.contains_key(&slot) && !self.blank.contains_key(&slot)
    }
    pub(crate) fn set_load_color_key(&mut self, slot: u32, rgb: i32) {
        let old = self.load_color_key(slot);
        if rgb < 0 {
            self.drop_load_color_key(slot);
        } else {
            let [_, r, g, b] = rgb.to_be_bytes();
            self.graphics.load_keys.insert(slot, [r, g, b]);
        }
        self.graphics.changed_key = (old != self.load_color_key(slot)).then_some(slot);
    }
    pub(crate) fn load_color_key(&self, slot: u32) -> Option<[u8; 3]> {
        self.graphics.load_keys.get(&slot).copied()
    }
    pub(crate) fn drop_load_color_key(&mut self, slot: u32) {
        self.forget_resident(slot);
        if self.graphics.load_keys.remove(&slot).is_some() {
            self.graphics.changed_key = Some(slot);
        }
    }
    pub(crate) fn load_key_changed(&mut self, slot: u32) -> bool {
        self.graphics.changed_key.take() == Some(slot)
    }
    // Verita 4.24N 0x42b160: kinds 1/2, unused, all other textures.
    // Count the actual RGBA surfaces, not duplicate restore records or handles.
    pub(crate) fn texture_memory(&self, images: &BTreeMap<u32, Bitmap>) -> [i32; 3] {
        let mut out = [0i32; 3];
        for (slot, image) in images.range(..1000) {
            let i = if self.render_targets.contains(slot) {
                0
            } else {
                2
            };
            out[i] = out[i].wrapping_add(image.rgba.len() as i32);
        }
        out
    }
}
impl Bitmap {
    pub(crate) fn with_load_color_key(mut self, rgb: Option<[u8; 3]>) -> Self {
        if let Some(rgb) = rgb {
            for p in Arc::make_mut(&mut self.rgba).chunks_exact_mut(4) {
                if p[..3] == rgb {
                    p[3] = 0;
                }
            }
        }
        self
    }
}

pub(crate) struct SurfaceText {
    pub(in crate::age) text: String,
    pub(in crate::age) at: [i32; 2],
    pub(in crate::age) font: Option<String>,
    pub(in crate::age) extended: Option<String>,
    pub(in crate::age) bold: bool,
    pub(in crate::age) size: i32,
    pub(in crate::age) rgb: [u8; 3],
    pub(in crate::age) shadow: [u8; 3],
    pub(in crate::age) mode: i32,
    pub(in crate::age) offset: [i32; 2],
    pub(in crate::age) aspect: bool,
    pub(in crate::age) vertical: bool,
    pub(in crate::age) anti_font: bool,
    pub(in crate::age) coverage: Coverage,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::age) enum Coverage {
    Gray4,
    Gray4Div17,
    // SYS3288 0x43ec10 blends into the pre-existing opaque picture.
    Opaque,
}

impl Script {
    pub(in crate::age) fn legacy_surface(
        &self,
        s: &mut State,
        op: u32,
        a: &[Arg],
    ) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS3"),
            "legacy AGE surface command outside SYS3"
        );
        let n = |i: usize| self.num(s, a[i]);
        if op == 0x12 {
            // SYS3087 0x413c50: re-publish a byte-identical copy into a
            // host texture. The back surface is already in video memory.
            let slot = n(0)? as u32;
            ensure!(slot < 4096, "invalid video surface {slot}");
            s.age.graphics.resident.insert(slot);
            return Ok(Output::AgeResident(slot));
        }
        ensure!(op == 0x2d, "invalid SYS3 mask operation");
        let (file, first, second, dst) = (n(0)? as u32, n(1)? as u32, n(2)? as u32, n(3)? as u32);
        ensure!(
            first < 4096 && second < 4096 && dst < 4096,
            "invalid SYS3 mask surfaces"
        );
        Ok(Output::AgeMask(
            file,
            crate::agf::Copy {
                source: first,
                destination: dst,
                src: [n(4)?, n(5)?, n(6)?, n(7)?],
                dst: [n(8)?, n(9)?, n(10)?, n(11)?],
                blend: Some(crate::agf::Blend::Pair(second, 0, false)),
                opaque: true,
                ..Default::default()
            },
        ))
    }
    pub(super) fn surface_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        if op == 0x24a {
            return Ok(Output::AgeTextureMemory([
                self.key(a[0], false)?,
                self.key(a[1], false)?,
                self.key(a[2], false)?,
            ]));
        }
        if op == 0x249 {
            // SYS4422 0x424b20. Keep the packed id for worker reload only.
            // The device reload record queried by 0x216 instead reads -1.
            let (file, slot, key) = (n(0)? as u32, n(1)? as u32, n(2)?);
            ensure!(slot < 1000 && file != u32::MAX, "invalid raw AGE texture");
            s.age.set_load_color_key(slot, key);
            s.age.blank.remove(&slot);
            s.age.render_targets.remove(&slot);
            s.age.tiles.insert(slot, s.age.tile_edge.unwrap_or(16384));
            return Ok(Output::Surface(slot, file));
        }

        let slot = n(0)? as u32;
        let mut at = [n(1)?, n(2)?];
        let size = if s.size > 0 { s.size } else { 24 };
        ensure!(size <= 512, "invalid AGE surface font size");
        let text = match op {
            0x89 | 0x204 | 0x221 => self.text(s, a[3])?,
            0x8a | 0x205 => {
                // 3.09H @414d20 and 3.21F omit the negative sign.
                // Preserve the sign when evaluating the explicit plus flag.
                let signed = op != 0x8a || !self.sys3_record_changes();
                let (field, dx) = integer(n(3)?, n(4)?, n(5)?, size, op == 0x8a, signed)?;
                at[0] = at[0].saturating_add(dx);
                field
            }
            _ => bail!("unexpected AGE surface instruction {op:#x}"),
        };
        let adv = matches!(op, 0x89 | 0x8a);
        if text.is_empty() || (adv && slot >= 1000) {
            return Ok(Output::Continue);
        }
        ensure!(slot < 1000, "invalid AGE string surface {slot}");
        let mode = s.age.mode;
        ensure!((0..=3).contains(&mode), "AGE glyph effect mode {mode}");
        // 4.24N 0x450840 uses the ADV route with AntiFont off. The
        // immediate string worker does not add this initial displacement.
        if adv && !self.anti_font && mode != 0 && !self.bytes.starts_with(b"SYS3") {
            for (p, delta) in at.iter_mut().zip(s.age.offset) {
                *p = p.saturating_add(delta);
            }
        }
        let [r, g, b, _] = s.color.unwrap_or([255; 4]);
        let [_, er, eg, eb] = s.age.effect.to_be_bytes();
        let coverage = if self.bytes.starts_with(b"SYS3") {
            Coverage::Opaque
        } else if self.bytes.starts_with(b"SYS4433") {
            Coverage::Gray4Div17
        } else {
            Coverage::Gray4
        };
        Ok(Output::AgeText(
            slot,
            SurfaceText {
                text,
                at,
                font: s.age.font.clone(),
                extended: s.scene.extended_face.clone(),
                bold: s.age.bold,
                size,
                rgb: [r, g, b],
                shadow: [er, eg, eb],
                mode,
                offset: s.age.offset,
                aspect: matches!(s.age.aspect, 1 | 2),
                vertical: op == 0x221,
                anti_font: self.anti_font,
                coverage,
            },
        ))
    }
}

// SYS4422 0x407190. Omitted cells move the pen, they do not paint blanks.
fn integer(
    value: i32,
    width: i32,
    flags: i32,
    size: i32,
    adv: bool,
    signed: bool,
) -> Result<(String, i32)> {
    ensure!(
        (0..=65536).contains(&width),
        "invalid AGE integer field width"
    );
    let sign = match value {
        n if n < 0 && signed => "-",
        0 if flags & 0x20 != 0 => "-",
        0 if flags & 0x10 != 0 => "+",
        n if n > 0 && flags & 8 != 0 => "+",
        _ => "",
    };
    let digits = value.unsigned_abs().to_string();
    let missing = (width as usize).saturating_sub(sign.len() + digits.len());
    let zeroes = if flags & 1 != 0 { missing } else { 0 };
    let mut out = format!("{sign}{}{digits}", "0".repeat(zeroes));
    let half = flags & 0x10000 != 0;
    if !half {
        out = out
            .chars()
            .map(|c| match c {
                '+' if adv => '？',
                '+' => '＋',
                '-' => '－',
                _ => char::from_u32('０' as u32 + (c as u32 - '0' as u32)).unwrap(),
            })
            .collect();
    }
    let skip = (missing - zeroes) as i32 * if half { size / 2 } else { size };
    Ok((
        out,
        if flags & 2 != 0 {
            skip / 2
        } else if flags & 4 != 0 {
            0
        } else {
            skip
        },
    ))
}

// 0x459860 samples the ellipse with the *inverse* angle conversion. Duplicate
// offsets matter: each visit blends with the result of the preceding one.
fn effect_offsets(mode: i32, [x, y]: [i32; 2], opaque: bool) -> Vec<[i32; 2]> {
    match mode {
        1 => vec![[x, y]],
        2 if opaque => vec![[x, y]],
        3 if opaque => vec![[x, y], [-x, -y], [x, -y], [-x, y]],
        3 => {
            let mut angle = 0f32;
            let step = 360. / (((x + y).max(0) as f32).sqrt() * 8.);
            let mut ring = Vec::new();
            while angle < 360. {
                let (sin, cos) = (f64::from(angle) * 180. / std::f64::consts::PI).sin_cos();
                ring.push([
                    (cos * f64::from(x)).round() as i32,
                    (sin * f64::from(y)).round() as i32,
                ]);
                angle += step;
            }
            ring
        }
        _ => Vec::new(),
    }
}

impl Coverage {
    fn apply(self, dst: &mut [u8], color: [u8; 3], level: u8, anti: bool) {
        if level == 0 {
            return;
        }
        let c = u32::from(level);
        if self == Self::Opaque {
            for (d, src) in dst[..3].iter_mut().zip(color) {
                *d = if c == 16 {
                    src
                } else {
                    ((u32::from(*d) * (255 - 16 * c) + u32::from(src) * (1 + 16 * c)) >> 8) as u8
                };
            }
            dst[3] = 255;
            return;
        }
        // 4.33G 0x45cff0 uses 17, 4.22 0x458c80 uses 16. These are
        // non-premultiplied colours with max-alpha, not source over.
        let alpha = c * 255
            / if anti && self == Self::Gray4Div17 {
                17
            } else {
                16
            };
        if dst[3] == 0 || alpha == 255 {
            dst[..3].copy_from_slice(&color);
        } else {
            for (d, src) in dst[..3].iter_mut().zip(color) {
                *d = ((u32::from(*d) * (255 - alpha) + u32::from(src) * alpha) / 255) as u8;
            }
        }
        dst[3] = dst[3].max(alpha as u8);
    }
}

impl SurfaceText {
    pub(crate) fn render(
        self,
        fonts: &dyn FontLibrary,
        slot: u32,
        image: Bitmap,
    ) -> Result<filter::Write> {
        self.render_with(slot, image, |face, size, ch| {
            let glyph_id = fonts.glyph_id(face, ch)?;
            Ok((
                fonts.metrics(face, size, ch)?,
                fonts.glyph_cell(face, size, glyph_id)?,
            ))
        })
    }

    fn render_with(
        &self,
        slot: u32,
        mut image: Bitmap,
        mut load: impl FnMut(&str, f32, char) -> Result<(FontMetrics, GlyphCell)>,
    ) -> Result<filter::Write> {
        ensure!(image.valid(), "invalid AGE surface");
        ensure!(
            self.offset.iter().all(|v| v.unsigned_abs() <= 1024),
            "AGE glyph effect offset"
        );
        let opaque = self.coverage == Coverage::Opaque;
        let offsets = effect_offsets(self.mode, self.offset, opaque);
        let mut pen = self.at;
        let size = self.size as f32;
        let primary = self.font.as_deref().unwrap_or("default");
        let mut work = 0u64;
        for ch in self.text.chars() {
            let cell = cell_width(ch, self.size);
            let axis = usize::from(self.vertical);
            if ch.is_ascii_control() || matches!(ch, ' ' | '　') {
                pen[axis] = pen[axis].saturating_add(cell);
                continue;
            }
            let face = if ('\u{e000}'..='\u{e757}').contains(&ch) {
                self.extended.as_deref().unwrap_or(primary)
            } else {
                primary
            };
            let (metrics, glyph) = load(face, size, ch)?;
            ensure!(
                glyph.width as u64 * glyph.height as u64 == glyph.coverage.len() as u64,
                "invalid host glyph coverage"
            );
            work = work.saturating_add(
                (glyph.coverage.len() as u64).saturating_mul(offsets.len() as u64 + 2),
            );
            ensure!(work <= 128 << 20, "AGE surface text budget");
            self.draw_cell(
                &mut image,
                ch,
                pen,
                metrics.ascent.round() as i32,
                &glyph,
                &offsets,
            );
            let advance = if self.vertical && self.mode == 0 {
                // 4.48I plain vertical draw advances by gmCellIncX, zero
                // for a vertical face. The effect worker advances down.
                0
            } else if self.vertical || (self.aspect && self.mode != 0) {
                cell
            } else {
                metrics.advance.round() as i32
            };
            pen[axis] = pen[axis].saturating_add(advance);
        }
        Ok(filter::Write {
            slot,
            image,
            release_scratch: false,
        })
    }

    fn draw_cell(
        &self,
        image: &mut Bitmap,
        ch: char,
        pen: [i32; 2],
        ascent: i32,
        glyph: &GlyphCell,
        offsets: &[[i32; 2]],
    ) {
        let [mut left, mut top] = pen.map(i64::from);
        let [ox, oy] = glyph.origin.map(i64::from);
        let (mut w, mut h) = (i64::from(glyph.width), i64::from(glyph.height));
        let turned = self.vertical && (ch.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&ch));
        let size = i64::from(self.size);
        if turned {
            // 4.48I 0x46b330. The host supplies horizontal outlines. Rotate
            // the single-byte cell clockwise about its baseline.
            left += size - i64::from(ascent) - oy - h;
            top += ox;
            std::mem::swap(&mut w, &mut h);
        } else if self.vertical {
            left += if "、。，．".contains(ch) {
                size / 2
            } else if "ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ".contains(ch)
            {
                size - w
            } else {
                (size - w) / 2
            };
            top += if "、。，．".contains(ch) {
                0
            } else {
                i64::from(ascent) + oy
            };
        } else {
            left += ox;
            top += i64::from(ascent) + oy;
        }
        let [width, height] = image.size.map(i64::from);
        let pixels = Arc::make_mut(&mut image.rgba);
        // Match the portable host's one-pixel bold expansion. It does not
        // reproduce Windows weight synthesis or GDI hinting.
        let weight = i64::from(self.bold);
        let at = |x: i64, y: i64| {
            if x < 0 || y < 0 || x >= w || y >= h {
                return 0.;
            }
            let i = if turned {
                (w - 1 - x) * h + y
            } else {
                y * w + x
            };
            glyph.coverage[i as usize]
        };
        let mut stamp = |[dx, dy]: [i32; 2], rgb: [u8; 3], light: bool| {
            let (x0, y0) = (left + i64::from(dx), top + i64::from(dy));
            let (gw, gh) = (
                w + if turned { 0 } else { weight },
                h + if turned { weight } else { 0 },
            );
            if self.coverage == Coverage::Opaque
                && (x0 < 0 || y0 < 0 || x0 + gw > width || y0 + gh > height)
            {
                return;
            }
            for y in (-y0).max(0)..gh.min(height - y0) {
                for x in (-x0).max(0)..gw.min(width - x0) {
                    // 0x45b600 halves the cached mask twice. For a
                    // monochrome glyph this is a signed shift per packed
                    // byte: repeat that byte's MSB, never carry across it.
                    let sample_x = if light && !self.anti_font {
                        (x - 2).max(x & !7)
                    } else {
                        x
                    };
                    let mut v = at(sample_x, y);
                    if self.bold {
                        v = v.max(if turned {
                            at(sample_x, y - 1)
                        } else {
                            at(sample_x - 1, y)
                        });
                    }
                    let mut c = if self.anti_font {
                        (v.clamp(0., 1.) * 16.).round() as u8
                    } else {
                        u8::from(v >= 0.5) * 16
                    };
                    if light && self.anti_font {
                        c >>= 2;
                    }
                    let i = (((y0 + y) * width + x0 + x) * 4) as usize;
                    self.coverage
                        .apply(&mut pixels[i..i + 4], rgb, c, self.anti_font);
                }
            }
        };
        for &delta in offsets {
            stamp(delta, self.shadow, false);
        }
        stamp([0; 2], self.rgb, false);
        if self.mode == 2 && (self.anti_font || self.coverage != Coverage::Opaque) {
            stamp([0; 2], self.rgb, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(header: &[u8; 8], code: &[u32]) -> Script {
        let n = code.len() as u32;
        let mut bytes = header.to_vec();
        for v in [8, 0, 2, 2, 0, 0, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(code.iter().copied())
        {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Script::new(bytes).unwrap()
    }
    fn blank(w: u32, h: u32) -> Bitmap {
        Bitmap {
            size: [w, h],
            rgba: vec![0; (w * h * 4) as usize].into(),
        }
    }
    fn glyph(_: &str, _: f32, _: char) -> Result<(FontMetrics, GlyphCell)> {
        Ok((
            FontMetrics {
                ascent: 3.,
                descent: -1.,
                advance: 2.,
            },
            GlyphCell {
                origin: [0, -3],
                width: 2,
                height: 1,
                coverage: vec![1., 0.5],
            },
        ))
    }
    fn rgba(img: &Bitmap, x: u32, y: u32) -> &[u8] {
        &img.rgba[((y * img.size[0] + x) * 4) as usize..][..4]
    }
    fn next(program: &Script, s: &mut State) -> SurfaceText {
        let Output::AgeText(13, request) = program.step(s).unwrap() else {
            panic!("expected a surface draw")
        };
        request
    }

    #[test]
    fn age_draw_string_is_a_pixel_write_with_its_own_baseline_and_max_alpha() {
        let code = [
            0x204,
            0,
            13,
            0,
            1,
            0,
            1,
            2,
            9,
            !u32::from_le_bytes(*b"AB\0\0"),
        ];
        let mut s = State::default();
        s.color = Some([255, 0, 0, 255]);
        let request = next(&script(b"SYS4422 ", &code), &mut s);
        assert_eq!(s.pc, 9);
        s.color = None;
        let mut dst = blank(4, 3);
        dst.fill([2, 1, 1, 1, 0xc80000ffu32 as i32], None);
        let write = request.render_with(13, dst.clone(), glyph).unwrap();
        assert_eq!(write.slot, 13);
        assert_eq!(rgba(&write.image, 1, 1), [255, 0, 0, 255]);
        assert_eq!(rgba(&write.image, 2, 1), [127, 0, 128, 200]);
        assert_eq!(rgba(&write.image, 3, 1), [255, 0, 0, 255]);
        assert_eq!(rgba(&write.image, 0, 2), [0; 4]);
        assert_eq!(rgba(&dst, 2, 1), [0, 0, 255, 200]);
        assert!(s.scene.layouts.is_empty());

        s.pc = 0;
        let second = next(&script(b"SYS4433 ", &code), &mut s);
        let write = second.render_with(13, blank(4, 3), glyph).unwrap();
        assert_eq!(rgba(&write.image, 1, 1), [255, 255, 255, 240]);
        assert_eq!(rgba(&write.image, 2, 1), [255, 255, 255, 120]);
    }

    #[test]
    fn age_integer_alignment_and_sign_reach_the_same_surface_worker() {
        let mut s = State::default();
        s.size = 14;
        let p = script(
            b"SYS4422 ",
            &[0x205, 0, 13, 0, 2, 0, 0, 0, 80, 0, 4, 0, 0x10000],
        );
        let request = next(&p, &mut s);
        assert_eq!(s.pc, 13);
        assert_eq!(request.text, "80");
        let img = request.render_with(13, blank(20, 1), glyph).unwrap().image;
        assert_eq!(rgba(&img, 15, 0), [0; 4]);
        assert_eq!(rgba(&img, 16, 0), [255; 4]);
        assert_eq!(rgba(&img, 18, 0), [255; 4]);
        assert_eq!(
            integer(-2, 4, 1, 14, false, true).unwrap(),
            ("－００２".into(), 0)
        );
        assert_eq!(
            integer(3, 5, 2 | 8, 14, false, true).unwrap(),
            ("＋３".into(), 21)
        );
        assert_eq!(
            integer(0, 4, 4 | 0x20, 14, false, true).unwrap(),
            ("－０".into(), 0)
        );
        assert_eq!(
            integer(i32::MIN, 0, 0x10000, 14, false, true).unwrap(),
            ("-2147483648".into(), 0)
        );
        assert!(integer(1, i32::MAX, 0, 24, false, true).is_err());
        s.pc = 0;
        let p = script(b"SYS3288 ", &[0x8a, 0, 13, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0x10]);
        let adv = next(&p, &mut s);
        assert_eq!(adv.text, "？０");
        let img = adv.render_with(13, blank(4, 1), glyph).unwrap().image;
        assert_eq!(rgba(&img, 1, 0), [128, 128, 128, 255]);
    }

    #[test]
    fn age_adv_unsigned_legacy_field_keeps_magnitude_and_padding() {
        for (rev, expected) in [
            (b"SYS3309 ", "００４２"),
            (b"SYS3321 ", "００４２"),
            (b"SYS3324 ", "－０４２"),
            (b"SYS3288 ", "－０４２"),
        ] {
            let p = script(
                rev,
                &[0x8a, 0, 13, 0, 0, 0, 0, 0, (-42i32) as u32, 0, 4, 0, 9],
            );
            assert_eq!(next(&p, &mut State::default()).text, expected);
        }
        assert_eq!(
            integer(i32::MIN, 0, 0x10000, 14, true, false).unwrap().0,
            "2147483648"
        );
    }

    #[test]
    fn age_adv_without_antifont_offsets_the_pen_but_immediate_draw_does_not() {
        let mut s = State::default();
        s.age.offset = [1, 1];
        s.age.mode = 1;
        s.strings.insert(1, "A".into());
        let mut p = script(
            b"SYS4424 ",
            &[
                0x89, 0, 13, 0, 0, 0, 0, 5, 1, 0x204, 0, 13, 0, 0, 0, 0, 5, 1,
            ],
        );
        p.anti_font = false;
        let adv = next(&p, &mut s)
            .render_with(13, blank(6, 4), glyph)
            .unwrap()
            .image;
        let direct = next(&p, &mut s)
            .render_with(13, blank(6, 4), glyph)
            .unwrap()
            .image;
        assert_eq!(rgba(&adv, 0, 0), [0; 4]);
        assert_eq!(rgba(&adv, 1, 1), [255; 4]);
        assert_eq!(rgba(&adv, 2, 2), [0, 0, 0, 255]);
        assert_eq!(rgba(&direct, 0, 0), [255; 4]);
        assert_eq!(rgba(&direct, 1, 1), [0, 0, 0, 255]);
    }

    #[test]
    fn age_vertical_effect_rotates_single_byte_and_advances_but_plain_overprints() {
        let mut s = State::default();
        s.size = 4;
        s.age.mode = 1;
        s.age.offset = [1, 0];
        s.strings.insert(1, "AB".into());
        let p = script(b"SYS4448 ", &[0x221, 0, 13, 0, 0, 0, 0, 5, 1]);
        let img = next(&p, &mut s)
            .render_with(13, blank(6, 4), glyph)
            .unwrap()
            .image;
        assert_eq!(rgba(&img, 3, 0), [255; 4]);
        assert_eq!(rgba(&img, 3, 1), [255, 255, 255, 127]);
        assert_eq!(rgba(&img, 3, 2), [255; 4]);
        assert_eq!(rgba(&img, 4, 2), [0, 0, 0, 255]);
        s.pc = 0;
        s.age.mode = 0;
        let plain = next(&p, &mut s)
            .render_with(13, blank(6, 4), glyph)
            .unwrap()
            .image;
        assert_eq!(rgba(&plain, 3, 2), [0; 4]);
        let ring = effect_offsets(3, [1, 1], false);
        assert_eq!(
            ring,
            [[1, 0], [1, 1], [0, 1], [-1, 0], [-1, -1], [0, -1]].repeat(2)
        );
    }

    #[test]
    fn age_tiled_load_keeps_pixels_but_hides_resource_and_reloads_on_key_change() {
        let mut s = State::default();
        let p = script(
            b"SYS4422 ",
            &[
                0x248,
                0,
                128,
                0x249,
                0,
                0x010032da,
                0,
                62,
                0,
                0x123456,
                0x216,
                3,
                4,
                0,
                62,
                0x1f9,
                0,
                0x010032da,
                0,
                62,
                0,
                u32::MAX,
                0x216,
                3,
                4,
                0,
                62,
            ],
        );
        p.step(&mut s).unwrap();
        let Output::Surface(slot, file) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert_eq!((slot, file), (62, 0x010032da));
        s.age.sources.insert(slot, file);
        assert_eq!(s.age.tiles[&slot], 128);
        assert!(s.age.load_key_changed(slot));
        let mut src = blank(2, 1);
        src.fill([0, 0, 1, 1, 0xff123456u32 as i32], None);
        src.fill([1, 0, 1, 1, 0x40123457], None);
        let keyed = src.clone().with_load_color_key(s.age.load_color_key(slot));
        assert_eq!(rgba(&keyed, 0, 0), [0x12, 0x34, 0x56, 0]);
        assert_eq!(rgba(&keyed, 1, 0), [0x12, 0x34, 0x57, 0x40]);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&4], -1);
        let saved = serde_json::to_vec(&s.age).unwrap();
        s.age = serde_json::from_slice(&saved).unwrap();
        assert!(s.age.is_raw_surface(slot));
        assert_eq!(s.age.load_color_key(slot), Some([0x12, 0x34, 0x56]));
        assert!(matches!(
            p.step(&mut s).unwrap(),
            Output::Surface(62, 0x010032da)
        ));
        assert!(s.age.load_key_changed(slot));
        assert!(s.age.load_color_key(slot).is_none());
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&4], file as i32);
        assert_eq!(rgba(&src, 0, 0), [0x12, 0x34, 0x56, 255]);
    }

    #[test]
    fn age_light_pass_uses_signed_packed_bytes_only_for_monochrome() {
        let mut s = State::default();
        s.age.mode = 2;
        s.strings.insert(1, "A".into());
        let mut p = script(b"SYS4422 ", &[0x204, 0, 13, 0, 0, 0, 0, 5, 1]);
        p.anti_font = false;
        let request = next(&p, &mut s);
        let write = request
            .render_with(13, blank(12, 1), |face, size, ch| {
                let (metrics, mut cell) = glyph(face, size, ch)?;
                cell.width = 12;
                cell.coverage = vec![1., 0., 0., 0., 0., 0., 0., 1., 0., 1., 0., 0.];
                Ok((metrics, cell))
            })
            .unwrap();
        let alpha: Vec<_> = write.image.rgba.chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alpha, [255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 255]);

        p.anti_font = true;
        s.pc = 0;
        let mut background = blank(2, 1);
        background.fill([0, 0, 2, 1, 0xff000000u32 as i32], None);
        let image = next(&p, &mut s)
            .render_with(13, background, glyph)
            .unwrap()
            .image;
        // 8/16 -> 127, then 2/16 -> 31, with integer truncation each pass.
        assert_eq!(rgba(&image, 1, 0), [142, 142, 142, 255]);
    }

    #[test]
    fn age_texture_memory_distinguishes_targets_and_does_not_count_snapshots() {
        let mut s = State::default();
        let p = script(b"SYS4424 ", &[0x24a, 3, 3, 9, 2, 3, 9]);
        let Output::AgeTextureMemory(dest) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert_eq!(dest, [3, LOCAL | 2, 9]);
        let mut images = BTreeMap::from([(1, blank(10, 10)), (2, blank(2, 2)), (3, blank(1, 1))]);
        s.age.render_targets.extend([1, 3]);
        s.age.rasters.insert(2, images[&2].clone());
        assert_eq!(s.age.texture_memory(&images), [404, 0, 16]);
        images.remove(&1);
        assert_eq!(s.age.texture_memory(&images), [4, 0, 16]);
    }

    #[test]
    fn age_sys3087_video_residency_changes_shrinking_without_mutating_source() {
        let mut state = State::default();
        let mut code = vec![0xb];
        for v in [4, 1, 0, 0, 5, 1, 0, 0, 3, 1, 1] {
            code.extend([0, v]);
        }
        let mut both = code.clone();
        both.extend([0x12, 0, 4]);
        both.extend(code);
        let program = script(b"SYS3087 ", &both);
        let mut src = blank(5, 1);
        for x in 0..5 {
            src.fill([x, 0, 1, 1, 0xff000000u32 as i32 | x], None);
        }
        let Output::Blit(sys) = program.step(&mut state).unwrap() else {
            panic!()
        };
        assert!(matches!(
            program.step(&mut state).unwrap(),
            Output::AgeResident(4)
        ));
        let Output::Blit(video) = program.step(&mut state).unwrap() else {
            panic!()
        };
        let mut dest = blank(3, 1);
        dest.blit(&src, None, sys, &state.age);
        assert_eq!(rgba(&dest, 2, 0), [0, 0, 3, 255]);
        dest.blit(&src, None, video, &state.age);
        assert_eq!(rgba(&dest, 2, 0), [0, 0, 4, 255]);
        assert_eq!(rgba(&src, 3, 0), [0, 0, 3, 255]);
        state.age.forget_resident(4);
        assert_eq!(state.age.both_resident(4, 1), Some(false));
        assert!(
            script(b"SYS4422 ", &[0x12, 0, 4])
                .step(&mut State::default())
                .is_err()
        );
    }
    #[test]
    fn age_sys3288_aci_cuts_top_down_and_replaces_first_alpha() {
        let mut state = State::default();
        let mut code = vec![0x2d];
        for v in [0x5f0, 54, 3, 3, 0, 1, 3, 1, 1, 0, 3, 1] {
            code.extend([0, v]);
        }
        let Output::AgeMask(0x5f0, b) = script(b"SYS3288 ", &code).step(&mut state).unwrap() else {
            panic!()
        };
        assert_eq!(state.pc, 25);
        let mut mask = b"ACIF".to_vec();
        for n in [2u32, 0, 0, 3, 2, 6, 6, 6] {
            mask.extend(n.to_le_bytes());
        }
        mask.extend([255, 255, 0, 0, 128, 255]);
        let mut first = blank(3, 2);
        first.fill([0, 0, 3, 2, 0x0000ff00], None);
        let mut second = blank(4, 1);
        second.fill([0, 0, 4, 1, 0xffff0000u32 as i32], None);
        let run = |bytes: &[u8], clips| {
            crate::agf::masked_blend(bytes, &first, &second, second.clone(), b, clips)
        };
        let result = run(&mask, BTreeMap::new()).unwrap().unwrap();
        assert_eq!(result.slot, 3);
        assert_eq!(rgba(&result.image, 1, 0), [255, 0, 0, 255]);
        assert_eq!(rgba(&result.image, 2, 0), [127, 127, 0, 255]);
        assert_eq!(rgba(&result.image, 3, 0), [0, 255, 0, 255]);
        let limited = run(&mask, BTreeMap::from([(54, [0, 1, 2, 1])]))
            .unwrap()
            .unwrap();
        assert_eq!(rgba(&limited.image, 3, 0), [255, 0, 0, 255]);
        let mut own = first.clone();
        for (p, &alpha) in Arc::make_mut(&mut own.rgba)
            .chunks_exact_mut(4)
            .zip(&mask[36..])
        {
            p[3] = alpha;
        }
        let mut pair = second.clone();
        pair.blit(&own, Some(&second), b, &state.age);
        assert_eq!(pair.rgba, result.image.rgba);
        assert!(run(&mask[..38], BTreeMap::new()).is_err());
        mask[16] = 2;
        assert!(run(&mask, BTreeMap::new()).unwrap().is_none());
        mask[4] = 1;
        assert!(run(&mask, BTreeMap::new()).is_err());
    }
}
