// SPDX-License-Identifier: MPL-2.0 AND MIT
//! CreateFontA, GetTextExtentPoint32A and GetGlyphOutlineA over the shared
//! font library. A face that is not installed is replaced and then measured
//! as MS Gothic is, or MingLiU in the traditional Chinese releases, because
//! the games lay out their text for it: its cell is its em, a full-width
//! character is one em wide and any other one half.

use std::collections::HashMap;
use std::sync::Arc;

use crysirror_core::service::FontLibrary;

use crate::vm::{FontRequest, Glyph, Page};

/// Ascent of MS Gothic and SimSun over their em, and the one of MingLiU.
const STAND_IN_ASCENT: f32 = 0.859;
const MING_ASCENT: f32 = 0.801;
const GOTHIC: &str = "ＭＳ ゴシック";
const MINCHO: &str = "ＭＳ 明朝";
const BOLD: i32 = 600;

#[derive(Clone)]
struct Face {
    alias: String,
    em: f32,
    /// Size for the rasterizer of the library.
    size: f32,
    ascent: i32,
    cell: i32,
    stand_in: bool,
    /// Average width that was asked for, over the one of the face.
    stretch: f32,
    bold: bool,
    slant: bool,
    underline: bool,
    strike_out: bool,
}

pub struct Fonts {
    library: Arc<dyn FontLibrary>,
    page: Page,
    /// Aliases for a gothic and for a mincho that is not installed.
    aliases: [String; 2],
    faces: HashMap<FontRequest, Option<Face>>,
    pub notes: Vec<String>,
}

fn is_ms(face: &str) -> bool {
    let name: String = face
        .chars()
        .map(|c| match c {
            'Ｍ' => 'M',
            'Ｓ' => 'S',
            'Ｐ' => 'P',
            '\u{3000}' => ' ',
            c => c,
        })
        .collect();
    name.trim().starts_with("MS ")
}
fn is_mincho(face: &str) -> bool {
    face.contains("明朝") || face.to_lowercase().contains("mincho")
}

/// The font that a new device context has.
fn system_font() -> FontRequest {
    FontRequest {
        height: 16,
        width: 0,
        weight: 700,
        italic: false,
        underline: false,
        strike_out: false,
        quality: 0,
        face: String::new(),
    }
}

impl Fonts {
    pub fn new(library: Arc<dyn FontLibrary>, page: Page, aliases: [String; 2]) -> Self {
        Self { library, page, aliases, faces: HashMap::new(), notes: Vec::new() }
    }

    fn installed(&self, name: &str) -> Option<String> {
        self.library.resolve_alias(name).ok().flatten()
    }

    fn make(&self, r: &FontRequest) -> Option<Face> {
        let face = r.face.trim_start_matches('@');
        let own = (!face.is_empty() && !is_ms(face)).then(|| self.installed(face)).flatten();
        let stand_in = own.is_none();
        let alias = own.unwrap_or_else(|| {
            let mincho = is_mincho(face);
            let ms: &[&str] = if mincho { &[MINCHO, "MS Mincho"] } else { &[GOTHIC, "MS Gothic"] };
            let other = &self.aliases[usize::from(mincho)];
            ms.iter()
                .find_map(|n| self.installed(n))
                .or_else(|| self.installed(other))
                .unwrap_or_else(|| other.clone())
        });
        let wanted = r.height.unsigned_abs().min(4096) as f32;
        let (em, ascent, cell) = if stand_in {
            let em = if r.height == 0 { 16. } else { wanted };
            let ming = self.page == Page::Traditional;
            let ascent = if ming { MING_ASCENT } else { STAND_IN_ASCENT };
            (em, (em * ascent).round() as i32, em.round() as i32)
        } else {
            let unit = self.library.outline_em_metrics(&alias, 100.).ok();
            let (up, down) = unit.map_or((86., 14.), |m| (m.cell_ascent, m.cell_descent.abs()));
            let em = match r.height {
                0 => 16.,
                1.. => wanted * 100. / (up + down).max(1.),
                _ => wanted,
            };
            let (ascent, descent) = ((up * em / 100.).round(), (down * em / 100.).round());
            (em, ascent as i32, (ascent + descent) as i32)
        };
        let em = em.max(1.);
        let style = self.library.face_style(&alias).ok().flatten();
        Some(Face {
            size: self.library.line_height_for_em(&alias, em).ok()?,
            alias,
            em,
            ascent,
            cell,
            stand_in,
            stretch: if r.width > 0 { r.width as f32 / (em * 0.5) } else { 1. },
            bold: r.weight >= BOLD && style.is_none_or(|s| i32::from(s.weight) < BOLD),
            slant: r.italic && style.is_none_or(|s| !s.italic),
            underline: r.underline,
            strike_out: r.strike_out,
        })
    }
    fn face(&mut self, font: Option<&FontRequest>) -> Option<Face> {
        let request = font.cloned().unwrap_or_else(system_font);
        if let Some(face) = self.faces.get(&request) {
            return face.clone();
        }
        let face = self.make(&request);
        if face.is_none() {
            self.notes.push(format!("no font for \"{}\"", request.face));
        }
        self.faces.insert(request, face.clone());
        face
    }

    pub fn ascent(&mut self, font: Option<&FontRequest>) -> i32 {
        self.face(font).map_or(0, |f| f.ascent)
    }

    /// The glyph of a character, or of one that looks the same.
    fn id(&self, face: &Face, c: char) -> crysirror_core::Result<u32> {
        let id = self.library.glyph_id(&face.alias, c)?;
        let other = match c {
            '\u{2027}' => '\u{30fb}',
            '\u{ff5e}' => '\u{301c}',
            '\u{2225}' => '\u{2016}',
            '\u{ff0d}' => '\u{2212}',
            _ => return Ok(id),
        };
        if id == 0 { self.library.glyph_id(&face.alias, other) } else { Ok(id) }
    }

    /// Advance of a character, what was added before its ink, and how much
    /// narrower it is made to fit into the cell of the usual face.
    fn advance(&self, face: &Face, c: char, wide: bool) -> (i32, f32, f32) {
        let id = self.id(face, c).unwrap_or(0);
        let own = self.library.glyph_advances(&face.alias, face.size, id).map_or(0., |a| a[0]);
        let want = if face.stand_in { face.em * if wide { 1. } else { 0.5 } } else { own };
        let fit = if own > want && own > 0. { want / own } else { 1. };
        ((want * face.stretch).round() as i32, ((want - own) / 2.).max(0.), fit)
    }

    pub fn extent(&mut self, font: Option<&FontRequest>, text: &[u8]) -> (i32, i32) {
        let Some(face) = self.face(font) else { return (0, 0) };
        let page = self.page;
        let width = page
            .decode(text)
            .chars()
            .map(|c| self.advance(&face, c, page.encode(&c.to_string()).len() > 1).0)
            .sum();
        (width, face.cell)
    }

    pub fn glyph(&mut self, font: Option<&FontRequest>, code: i32) -> Glyph {
        let blank = |advance| Glyph {
            width: 1,
            height: 1,
            origin_x: 0,
            origin_y: Some(0),
            advance,
            pitch: 4,
            bits: vec![0; 4],
        };
        let Some(face) = self.face(font) else { return blank(0) };
        let wide = code > 0xff;
        let bytes = [(code >> 8) as u8, code as u8];
        let c = self.page.decode(&bytes[usize::from(!wide)..]).chars().next().unwrap_or(' ');
        let (advance, before, fit) = self.advance(&face, c, wide);
        let face = Face { stretch: face.stretch * fit, ..face };
        let cell = self
            .id(&face, c)
            .and_then(|id| {
                let (under, strike) = (face.underline, face.strike_out);
                self.library.decorated_glyph_cell(&face.alias, face.size, id, under, strike)
            });
        let cell = match cell {
            Ok(cell) if cell.width > 0 && cell.height > 0 => cell,
            Ok(_) => return blank(advance),
            Err(e) => {
                self.notes.push(format!("character {code:04X}: {e}"));
                return blank(advance);
            }
        };
        shape(&cell.coverage, [cell.width as usize, cell.height as usize], cell.origin, &face, before)
            .map_or_else(|| blank(advance), |g| Glyph { advance, ..g })
    }

    /// Fixed pitch faces for the code page, and the usual two before them.
    pub fn names(&self) -> Vec<Vec<u8>> {
        let usual: &[&str] = match self.page {
            Page::Japanese => &[GOTHIC, MINCHO],
            Page::Simplified => &["宋体", "黑体"],
            Page::Korean => &["굴림체", "바탕체"],
            Page::Traditional => &["細明體", "標楷體"],
        };
        let mut names: Vec<String> = usual.iter().map(|n| n.to_string()).collect();
        for face in self.library.catalog().unwrap_or_default() {
            let has = face.code_pages.is_some_and(|p| p[0] & self.page.font_bit() != 0);
            if face.fixed_pitch
                && has
                && let Some(name) = face.names.first()
                && !names.contains(name)
            {
                names.push(name.clone());
            }
        }
        names.iter().map(|n| self.page.encode(n)).collect()
    }
}

/// Stretch, embolden and slant coverage, and cut it to its ink.
fn shape(from: &[f32], [w, h]: [usize; 2], origin: [i32; 2], face: &Face, before: f32) -> Option<Glyph> {
    let left = (origin[0] as f32 + before) * face.stretch;
    let start = left.floor();
    let lean = |row: usize| {
        // A row one em above the base line moves a third of an em.
        if face.slant { (-(origin[1] as f32 + row as f32) / 3.).round() as i32 } else { 0 }
    };
    let least = (0..h).map(lean).min().unwrap_or(0);
    let most = (0..h).map(lean).max().unwrap_or(0);
    let wide = ((left - start) + w as f32 * face.stretch).ceil() as usize + usize::from(face.bold);
    let full = wide + (most - least) as usize;
    let mut out = vec![0f32; full * h];
    for y in 0..h {
        let shift = (lean(y) - least) as usize;
        let row = &mut out[y * full + shift..][..wide];
        for (x, v) in from[y * w..(y + 1) * w].iter().enumerate() {
            // Spread the column over the columns that it covers now.
            let a = left - start + x as f32 * face.stretch;
            let b = a + face.stretch;
            let mut at = a.floor() as usize;
            while (at as f32) < b && at < wide {
                row[at] += v * (b.min(at as f32 + 1.) - a.max(at as f32)).max(0.);
                at += 1;
            }
        }
        if face.bold {
            for x in (1..wide).rev() {
                row[x] = row[x].max(row[x - 1]);
            }
        }
    }
    let level = |x: usize, y: usize| (out[y * full + x].clamp(0., 1.) * 64.).round() as u8;
    let rows: Vec<usize> = (0..h).filter(|y| (0..full).any(|x| level(x, *y) != 0)).collect();
    let columns: Vec<usize> = (0..full).filter(|x| (0..h).any(|y| level(*x, y) != 0)).collect();
    let (y0, y1) = (*rows.first()?, *rows.last()?);
    let (x0, x1) = (*columns.first()?, *columns.last()?);
    let (width, height) = (x1 - x0 + 1, y1 - y0 + 1);
    let pitch = (width + 3) & !3;
    let mut bits = vec![0; pitch * height];
    for y in 0..height {
        for x in 0..width {
            bits[y * pitch + x] = level(x0 + x, y0 + y);
        }
    }
    Some(Glyph {
        width: width as i32,
        height: height as i32,
        origin_x: start as i32 + least + x0 as i32,
        origin_y: Some(-(origin[1] + y0 as i32)),
        advance: 0,
        pitch: pitch as i32,
        bits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Face {
        Face {
            alias: String::new(),
            em: 16.,
            size: 16.,
            ascent: 14,
            cell: 16,
            stand_in: true,
            stretch: 1.,
            bold: false,
            slant: false,
            underline: false,
            strike_out: false,
        }
    }

    #[test]
    fn glyphs_are_cut_to_their_ink() {
        // Three columns and rows with ink in the middle, 5 above the line.
        let mut from = [0.; 9];
        from[4] = 1.;
        let g = shape(&from, [3, 3], [2, -5], &face(), 0.).unwrap();
        assert_eq!((g.width, g.height, g.pitch), (1, 1, 4));
        assert_eq!((g.origin_x, g.origin_y), (3, Some(4)));
        assert_eq!(g.bits, [64, 0, 0, 0]);
        assert!(shape(&[0.; 9], [3, 3], [0, 0], &face(), 0.).is_none());
    }

    #[test]
    fn widths_and_weights_change_coverage() {
        let double = Face { stretch: 2., ..face() };
        let g = shape(&[1., 0.5], [2, 1], [0, -1], &double, 0.).unwrap();
        assert_eq!(g.bits, [64, 64, 32, 32]);
        let bold = Face { bold: true, ..face() };
        assert_eq!(shape(&[1.], [1, 1], [0, -1], &bold, 0.).unwrap().width, 2);
    }

    #[test]
    fn names_of_the_usual_faces() {
        assert!(is_ms("ＭＳ ゴシック") && is_ms("MS PGothic") && !is_ms("メイリオ"));
        assert!(is_mincho("ＭＳ Ｐ明朝") && !is_mincho(GOTHIC));
    }
}
