// SPDX-License-Identifier: MPL-2.0
//! The original TextEditor asks for rectangles in its local coordinates.
//! GUIStyle.GetHyperlinkRects removes padding and IMGUITextHandle uses the
//! two caret descenders. Neither GUI.matrix nor the repaint scissor applies.
use super::{Cursor, Runtime, STYLE, Shared, Value, Vec2, on, padding, ptr, rich_text};

fn append(rects: &mut Vec<[f32; 4]>, a: Vec2, b: Vec2, x: f32, width: f32, height: f32) {
    if a.y == b.y {
        rects.push([a.x, a.y - height, b.x - a.x, height]);
        return;
    }
    // Keep the managed calculation, including the zero-height middle
    // rectangle for adjacent lines and the test against the absolute end x.
    rects.push([a.x, a.y - height, width - a.x, height]);
    rects.push([x, a.y, width, b.y - a.y - height]);
    if b.x != 0. {
        rects.push([x, b.y - height, b.x, height]);
    }
}

impl Cursor {
    fn link_edge(&self, index: usize) -> Vec2 {
        let row = self.row(self.text.scalar(index));
        self.point(index) + Vec2::Y * self.text.rows[row].height
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        STYLE,
        &["Internal_GetHyperlinksRect_Injected"],
        2,
        false,
        |e, vm, a| {
            let style = ptr(vm, &a[0])?;
            let rect = e.layouts.rect(vm, &a[1])?;
            let mut rects = Vec::new();
            if rich_text(e, style)?
                && let Some(c) = Cursor::read(e, vm, style, rect, &a[2], None)?
            {
                let [left, right, _, _] = padding(e, style)?;
                for link in &c.text.links {
                    append(
                        &mut rects,
                        c.link_edge(link.start),
                        c.link_edge(link.end),
                        rect[0] + left,
                        rect[2] - left - right,
                        c.text.rows[0].height,
                    );
                }
            }
            let ty = e.managed_type(vm, "UnityEngine.Rect")?;
            let values = rects
                .into_iter()
                .map(|r| e.layouts.new_rect(vm, r))
                .collect::<super::R<Vec<_>>>()?;
            Ok(Some(Value::Object(vm.new_array(ty, values)?)))
        },
    );
}

#[test]
fn link_geometry_retains_the_managed_line_grouping() {
    let mut rects = Vec::new();
    append(
        &mut rects,
        Vec2::new(8., 14.),
        Vec2::new(15., 14.),
        4.,
        30.,
        12.,
    );
    assert_eq!(rects, [[8., 2., 7., 12.]]);
    rects.clear();
    append(
        &mut rects,
        Vec2::new(8., 14.),
        Vec2::new(11., 26.),
        4.,
        30.,
        12.,
    );
    assert_eq!(
        rects,
        [[8., 2., 22., 12.], [4., 14., 30., 0.], [4., 14., 11., 12.]]
    );
    rects.clear();
    append(
        &mut rects,
        Vec2::new(8., 14.),
        Vec2::new(0., 50.),
        0.,
        30.,
        12.,
    );
    assert_eq!(rects, [[8., 2., 22., 12.], [0., 14., 30., 24.]]);
}
