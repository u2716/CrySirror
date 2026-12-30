// SPDX-License-Identifier: MPL-2.0
//! The cursor, hit test and selection use the same visual lines and icon area.
use super::super::{draw, state::gui};
use super::{
    Engine, R, Runtime, STYLE, Shared, Value, content_text, measure::Icon, metrics, on, padding,
    property, ptr, rich_text, text, text_rect::Layout, word_wrap,
};
use glam::Vec2;

struct Cursor {
    layout: Layout,
    text: text::gui_units::Text,
}

impl Cursor {
    fn read(
        e: &Engine,
        vm: &mut Runtime,
        style: isize,
        rect: [f32; 4],
        content: &Value,
        image: Option<&Value>,
    ) -> R<Option<Self>> {
        let icon = Icon::read(e, vm, style, content, image)?;
        Self::with_icon(e, vm, style, rect, content, icon)
    }

    fn with_icon(
        e: &Engine,
        vm: &mut Runtime,
        style: isize,
        rect: [f32; 4],
        content: &Value,
        icon: Icon,
    ) -> R<Option<Self>> {
        if icon.position == 2 {
            return Ok(None);
        }
        let (font, size, flags) = metrics(e, vm, style)?;
        let units = content_text(vm, content)?;
        if font.is_null() {
            return Ok(None);
        }
        let pad = padding(e, style)?;
        let width = word_wrap(e, style).then(|| icon.text_width(rect[2] - pad[0] - pad[1]));
        let text = text::gui_units::Text::read(
            e,
            vm,
            &font,
            size,
            flags,
            &units,
            rich_text(e, style)?,
            width,
        )?;
        let layout = Layout::read(e, vm, style, rect, pad, icon, text.size)?;
        Ok(Some(Self { layout, text }))
    }

    fn origin(&self, row: usize) -> Vec2 {
        let line = &self.text.rows[row];
        self.layout.line_origin(line.width) + Vec2::Y * line.top
    }

    fn row(&self, scalar: usize) -> usize {
        // A hard wrap shares its boundary with the next line. An explicit
        // newline or discarded space instead ends the preceding line.
        self.text.rows.partition_point(|l| l.start <= scalar) - 1
    }

    fn point(&self, index: usize) -> Vec2 {
        let scalar = self.text.scalar(index);
        let row = self.row(scalar);
        let line = &self.text.rows[row];
        self.origin(row) + Vec2::X * self.text.width(line.start, scalar.min(line.end))
    }

    fn index(&self, at: Vec2) -> usize {
        let y = at.y - self.origin(0).y;
        let row = self
            .text
            .rows
            .partition_point(|line| line.top <= y)
            .saturating_sub(1);
        self.text
            .hit(&self.text.rows[row], at.x - self.origin(row).x)
    }

    fn selection_rects(
        &self,
        active: usize,
        anchor: usize,
    ) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
        let lo = self.text.scalar(active.min(anchor));
        let hi = self.text.scalar(active.max(anchor));
        self.text
            .rows
            .iter()
            .enumerate()
            .filter_map(move |(row, line)| {
                let left = lo.max(line.start);
                let right = hi.min(line.end);
                if left >= right {
                    return None;
                }
                let x = self.text.width(line.start, left);
                let width = self.text.width(left, right);
                (width > 0.).then(|| {
                    (
                        self.origin(row) + Vec2::X * x,
                        Vec2::new(width, line.height),
                    )
                })
            })
    }
    fn paint_caret(
        &self, e: &Engine, index: usize, color: [f32;4], clip: Option<[f32;4]>,
    ) -> R<()> {
        if color[3] != 0. {
            let height = self.text.rows[self.row(self.text.scalar(index))].height;
            draw::text_rect(e, self.point(index), Vec2::new(1., height), color, clip)?;
        }
        Ok(())
    }
}

fn clip(e: &Engine, vm: &mut Runtime, style: isize, layout: Layout) -> R<Option<[f32; 4]>> {
    let mode = property(&*e.bags()?, style, "clipping");
    if mode.is_null() || mode.as_i32()? != 1 {
        return Ok(None);
    }
    Ok(Some(layout.clip_rect(super::clip_offset(e, vm, style)?)))
}

pub(in super::super) fn draw_selection(
    e: &Engine,
    vm: &mut Runtime,
    style: isize,
    rect: [f32; 4],
    content: &Value,
    image: Option<i32>,
    sel: draw::Selection,
) -> R<()> {
    let highlight = !sel.composition && sel.active != sel.anchor && sel.highlight[3] != 0.;
    if !highlight && sel.cursor_color[3] == 0. {
        return Ok(());
    }
    // The split signature supplies a string and a texture, so the image
    // cannot be recovered from the text. Resolve it once for both paints.
    let icon = Icon::resolved(e, style, image)?;
    let Some(c) = Cursor::with_icon(e, vm, style, rect, content, icon)? else {
        return Ok(());
    };
    let clip = clip(e, vm, style, c.layout)?;
    if highlight {
        for (origin, size) in c.selection_rects(sel.active, sel.anchor) {
            draw::text_rect(e, origin, size, sel.highlight, clip)?;
        }
    }
    c.paint_caret(e, sel.active, sel.cursor_color, clip)
}

pub(super) fn draw_cursor(
    e: &Engine,
    vm: &mut Runtime,
    style: isize,
    rect: [f32; 4],
    content: &Value,
    index: usize,
    color: [f32; 4],
) -> R<()> {
    paint(e, vm, style, rect, content, None, index, color)
}

fn paint(
    e: &Engine,
    vm: &mut Runtime,
    style: isize,
    rect: [f32; 4],
    content: &Value,
    image: Option<&Value>,
    index: usize,
    color: [f32; 4],
) -> R<()> {
    if color[3] == 0. || !gui(e)?.repaint {
        return Ok(());
    }
    if let Some(c) = Cursor::read(e, vm, style, rect, content, image)? {
        c.paint_caret(e, index, color, clip(e, vm, style, c.layout)?)?;
    }
    Ok(())
}

fn bind_queries(vm: &mut Runtime, e: &Shared, split: bool, is_static: bool) {
    let pos = 3 + usize::from(split);
    for point in [true, false] {
        let name = match (point, is_static) {
            (true, true) => "INTERNAL_CALL_Internal_GetCursorPixelPosition",
            (false, true) => "INTERNAL_CALL_Internal_GetCursorStringIndex",
            (true, false) => "Internal_GetCursorPixelPosition_Injected",
            (false, false) => "Internal_GetCursorStringIndex_Injected",
        };
        let arity = pos + usize::from(is_static) + usize::from(point);
        on(vm, e, STYLE, &[name], arity, is_static, move |e, vm, a| {
            let style = if is_static {
                a[0].as_native_int()?
            } else {
                ptr(vm, &a[0])?
            };
            let rect = e.layouts.rect(vm, &a[1])?;
            let image = split.then(|| &a[3]);
            let cursor = Cursor::read(e, vm, style, rect, &a[2], image)?;
            // ImageOnly has no text rectangle or selectable UTF-16 units.
            if point {
                let index = a[pos].as_i32()?.max(0) as usize;
                let p = cursor.map_or(Vec2::ZERO, |c| c.point(index));
                e.layouts.put_vec2(vm, &a[pos + 1], p)?;
                Ok(None)
            } else {
                let at = e.layouts.vec2(vm, &a[pos])?;
                Ok(Some(Value::I32(cursor.map_or(0, |c| c.index(at) as i32))))
            }
        });
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    links::install(vm, e);
    bind_queries(vm, e, false, true);
    bind_queries(vm, e, false, false);
}

pub(super) fn install_split_content(vm: &mut Runtime, e: &Shared) {
    bind_queries(vm, e, true, true);
    on(
        vm,
        e,
        STYLE,
        &["Internal_DrawCursor", "INTERNAL_CALL_Internal_DrawCursor"],
        6,
        true,
        |e, vm, a| {
            let color = e.layouts.color(vm, &a[5])?;
            let rect = e.layouts.rect(vm, &a[1])?;
            paint(
                e,
                vm,
                a[0].as_native_int()?,
                rect,
                &a[2],
                Some(&a[3]),
                a[4].as_i32()?.max(0) as usize,
                color,
            )?;
            Ok(None)
        },
    );
}

#[test]
fn cursor_round_trips_at_a_hard_wrap_with_padding_and_an_icon() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("", [100, 80]);
    let mut vm = Runtime::with_game_config(Default::default());
    for (position, origin) in [(0, Vec2::new(18., 23.)), (1, Vec2::new(11., 30.))] {
        let icon = Icon {
            position,
            image: Vec2::splat(6.),
            spacing: 1.,
        };
        let layout = Layout::read(
            &e,
            &mut vm,
            1,
            [10., 20., 28., 36.],
            [1., 2., 3., 4.],
            icon,
            Vec2::new(12., 20.),
        )?;
        let c = Cursor {
            layout,
            text: text::gui_units::Text {
                size: Vec2::new(12., 20.),
                min_width: 24.,
                advances: vec![6.; 4],
                offsets: vec![0, 1, 3, 4, 5],
                links: Vec::new(),
                rows: (0..2)
                    .map(|i| text::gui_units::Row {
                        start: 2 * i,
                        end: 2 * i + 2,
                        width: 12.,
                        height: 10.,
                        top: 10. * i as f32,
                    })
                    .collect(),
            },
        };
        assert_eq!(c.point(0), origin);
        assert_eq!(c.point(2), origin + Vec2::new(0., 10.));
        assert_eq!(c.point(2), c.point(3));
        assert_eq!(c.point(100), c.point(5));
        let rects: Vec<_> = c.selection_rects(4, 1).collect();
        assert_eq!(
            rects,
            vec![
                (origin + Vec2::X * 6., Vec2::new(6., 10.)),
                (origin + Vec2::Y * 10., Vec2::new(6., 10.))
            ]
        );
        assert_eq!(c.selection_rects(2, 3).count(), 0);
        for index in [0, 1, 3, 4, 5] {
            assert_eq!(c.index(c.point(index)), index);
        }
        assert_eq!(c.index(origin + Vec2::new(2., 0.)), 0);
        assert_eq!(c.index(origin + Vec2::new(4., 0.)), 1);
    }
    Ok(())
}

mod links;
#[cfg(test)]
mod original;
