// SPDX-License-Identifier: MPL-2.0
//! The generator lays out Unicode scalar values. IMGUI exposes UTF-16
//! offsets, including the source units of invisible rich-text tags.
use super::{Engine, R, Run, Runtime, Value, Vec2, font_id, gui_settings, host, items, layout};

pub(super) mod links;

pub(in super::super) struct Row {
    pub start: usize,
    pub end: usize,
    pub width: f32,
    pub top: f32,
    pub height: f32,
}

pub(in super::super) struct Text {
    pub rows: Vec<Row>,
    pub size: Vec2,
    pub min_width: f32,
    pub advances: Vec<f32>,
    pub offsets: Vec<usize>,
    pub links: Vec<std::ops::Range<usize>>,
}

impl Text {
    pub(in super::super) fn read(
        e: &Engine,
        vm: &mut Runtime,
        font: &Value,
        size: i32,
        style: u8,
        units: &[u16],
        rich: bool,
        width: Option<f32>,
    ) -> R<Self> {
        let id = font_id(e, vm, font)?;
        let px = if size > 0 {
            size
        } else {
            e.fonts()?
                .fonts
                .get(&id)
                .ok_or_else(|| host("font state"))?
                .size as i32
        };
        Self::layout(e, id, px, style, units, rich, width)
    }

    fn layout(
        e: &Engine,
        id: i32,
        px: i32,
        style: u8,
        units: &[u16],
        rich: bool,
        width: Option<f32>,
    ) -> R<Self> {
        let settings = gui_settings(
            px,
            style,
            rich,
            width.is_some(),
            0,
            Vec2::new(width.unwrap_or(0.), 0.),
        );
        let base = Run {
            size: settings.size.max(1.) as u16,
            style,
            color: settings.color,
        };
        let source = String::from_utf16_lossy(units);
        let markup = links::parse(&source, rich);
        let runs = items(&markup.text, rich, base);
        let laid = layout(e, id, &runs, &settings, 1., None)?;
        let offsets: Vec<_> = markup.offsets().collect();
        debug_assert_eq!(offsets.last().copied(), Some(units.len()));
        let mut advances = Vec::with_capacity(runs.len());
        let mut word = 0f32;
        let mut min_width = 0f32;
        for (item, &(_, _, glyph)) in runs.iter().zip(&laid.placed) {
            let advance = glyph.map_or(0., |g| g.advance);
            advances.push(advance);
            if item.visible && matches!(item.ch, ' ' | '\n' | '\t' | '\u{3000}') {
                min_width = min_width.max(word);
                word = 0.;
            } else {
                word += advance;
            }
        }
        let mut rows = Vec::with_capacity(laid.lines.len());
        let mut size = Vec2::ZERO;
        for line in &laid.lines {
            let mut end = line.end;
            // The generator includes the break character in the preceding
            // row. The caret at its right edge is before that character.
            if end > line.start
                && runs[end - 1].visible
                && (runs[end - 1].ch == '\n'
                    || (end < runs.len() && matches!(runs[end - 1].ch, ' ' | '\t' | '\u{3000}')))
            {
                end -= 1;
            }
            rows.push(Row {
                start: line.start,
                end,
                width: line.width,
                top: size.y,
                height: line.height,
            });
            size.x = size.x.max(line.width);
            size.y += line.height;
        }
        Ok(Self {
            rows,
            size,
            min_width: min_width.max(word),
            advances,
            offsets,
            links: markup.links,
        })
    }

    // TextEditor.EnsureValidCodePointIndex advances an index that points
    // at a low surrogate. It must never become a selectable half-glyph.
    pub(in super::super) fn scalar(&self, unit: usize) -> usize {
        self.offsets
            .partition_point(|&start| start < unit)
            .min(self.advances.len())
    }

    pub(in super::super) fn width(&self, start: usize, end: usize) -> f32 {
        self.advances[start..end].iter().sum()
    }

    pub(in super::super) fn hit(&self, row: &Row, mut x: f32) -> usize {
        for i in row.start..row.end {
            let width = self.advances[i];
            if width > 0. && x < width * 0.5 {
                return self.offsets[i];
            }
            x -= width;
        }
        self.offsets[row.end]
    }
}

// Copy must parse the entire string: a selection can start inside a run
// opened before the selection, and source indices include the hidden tags.
pub(in super::super) fn selected_units(units: &[u16], a: usize, b: usize, rich: bool) -> Vec<u16> {
    let boundary = |index: usize| {
        let i = index.min(units.len());
        if i > 0
            && i < units.len()
            && (0xd800..=0xdbff).contains(&units[i - 1])
            && (0xdc00..=0xdfff).contains(&units[i])
        {
            i + 1
        } else {
            i
        }
    };
    let (lo, hi) = (boundary(a.min(b)), boundary(a.max(b)));
    if !rich || !units.contains(&u16::from(b'<')) {
        return units[lo..hi].to_vec();
    }
    let source = String::from_utf16_lossy(units);
    let markup = links::parse(&source, rich);
    let mut text = Vec::new();
    // Only visibility is relevant to copying, independent of font or tint.
    for (item, offset) in items(
        &markup.text,
        rich,
        Run {
            size: 1,
            style: 0,
            color: [255; 4],
        },
    )
    .into_iter()
    .zip(markup.offsets())
    {
        if offset >= hi {
            break;
        }
        if item.visible && offset >= lo {
            text.extend_from_slice(&units[offset..offset + item.ch.len_utf16()]);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::{FontState, Glyph, GlyphKey};
    use super::*;

    fn selected(units: &[u16], a: usize, b: usize, rich: bool) -> String {
        String::from_utf16(&selected_units(units, a, b, rich)).unwrap()
    }

    #[test]
    fn copying_preserves_unpaired_units_and_never_splits_a_pair() {
        let raw = [0xd801, 0xdc00, 0xd801, 0, 0xdc00];
        assert_eq!(selected_units(&raw, 1, 0, false), raw[..2]);
        assert_eq!(selected_units(&raw, usize::MAX, 1, false), raw[2..]);
        let rich = [60, 98, 62, 0xd801, 60, 47, 98, 62];
        assert_eq!(selected_units(&rich, 0, rich.len(), true), [0xd801]);
    }

    fn bitmap() -> anyhow::Result<crate::native::Shared> {
        let e = crate::native::session::empty_engine("", [120, 80]);
        let glyphs = [('i', 2.), (' ', 1.), ('界', 7.), ('𐐀', 8.)]
            .into_iter()
            .map(|(ch, advance)| {
                (
                    GlyphKey {
                        ch,
                        size: 0,
                        style: 0,
                    },
                    Glyph {
                        advance,
                        ..Default::default()
                    },
                )
            })
            .collect();
        e.fonts()?.fonts.insert(
            42,
            FontState {
                faces: Vec::new(),
                dynamic: false,
                size: 10.,
                ascent: 8.,
                line_spacing: 12.,
                glyphs,
                atlas: None,
                material: None,
            },
        );
        Ok(e)
    }

    #[test]
    fn whole_scalar_wraps_once_and_hits_return_utf16_boundaries() -> anyhow::Result<()> {
        let e = bitmap()?;
        let units: Vec<_> = "ii𐐀\n界\n".encode_utf16().collect();
        let t = Text::layout(&e, 42, 10, 0, &units, false, Some(8.))?;
        assert_eq!(t.size, Vec2::new(8., 48.));
        assert_eq!(t.rows.len(), 4);
        assert_eq!(t.scalar(2), 2);
        assert_eq!(t.scalar(3), 3);
        assert_eq!(t.scalar(4), 3);
        assert_eq!(t.hit(&t.rows[1], 3.), 2);
        assert_eq!(t.hit(&t.rows[1], 4.), 4);
        assert_eq!(t.hit(&t.rows[2], 0.), 5);
        assert_eq!(t.hit(&t.rows[3], 0.), 7);
        assert_eq!(t.width(2, 3), 8.);
        Ok(())
    }

    #[test]
    fn rich_runs_share_drawn_width_height_and_source_indices() -> anyhow::Result<()> {
        let e = bitmap()?;
        let units: Vec<_> = "i<size=20>𐐀</size>\n界".encode_utf16().collect();
        let t = Text::layout(&e, 42, 10, 0, &units, true, None)?;
        assert_eq!(t.size, Vec2::new(18., 36.));
        assert_eq!(t.rows[1].top, 24.);
        assert_eq!(t.hit(&t.rows[0], 3.), 10);
        assert_eq!(t.min_width, 18.);
        assert_eq!(selected(&units, units.len(), 1, true), "𐐀\n界");
        assert_eq!(selected(&units, 10, 11, true), "𐐀");
        assert_eq!(selected(&units, 11, 12, true), "");
        assert_eq!(selected(&units, 1, 10, false), "<size=20>");
        Ok(())
    }

    #[test]
    fn hyperlink_source_indices_survive_wrapping_and_rich_text_switches() -> anyhow::Result<()> {
        let e = bitmap()?;
        let prefix = "i<a href=\"𐐀\" line=\"2\">";
        let source = format!("{prefix}𐐀</a><link=\"id\">界</link>i");
        let units = source.encode_utf16().collect::<Vec<_>>();
        let first = prefix.encode_utf16().count();
        let second = first + 2 + "</a><link=\"id\">".len();
        let t = Text::layout(&e, 42, 10, 0, &units, true, Some(8.))?;
        assert_eq!(t.links, [first..first + 2, second..second + 1]);
        assert_eq!(t.size, Vec2::new(8., 48.));
        assert_eq!(t.hit(&t.rows[1], 2.), first);
        assert_eq!(t.hit(&t.rows[2], 2.), second);
        assert_eq!(t.scalar(first + 1), t.scalar(first + 2));
        assert_eq!(selected(&units, 0, units.len(), true), "i𐐀界i");
        assert_eq!(selected(&units, second + 1, first + 2, true), "界");
        assert_eq!(selected(&units, 0, units.len(), false), source);
        assert!(
            Text::layout(&e, 42, 10, 0, &units, false, None)?
                .links
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn overflowing_space_is_discarded_once_and_words_are_remeasured() -> anyhow::Result<()> {
        let e = bitmap()?;
        let units: Vec<_> = "ii iii".encode_utf16().collect();
        let rows = |width| -> R<Vec<_>> {
            Ok(Text::layout(&e, 42, 10, 0, &units, false, Some(width))?
                .rows
                .into_iter()
                .map(|row| (row.start, row.end, row.width))
                .collect())
        };
        assert_eq!(rows(4.)?, vec![(0, 2, 4.), (3, 5, 4.), (5, 6, 2.)]);
        assert_eq!(rows(8.)?, vec![(0, 2, 4.), (3, 6, 6.)]);
        Ok(())
    }
}
