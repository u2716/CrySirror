// SPDX-License-Identifier: MPL-2.0
//! GUIClip keeps the content origin separate from the physical scissor.
//! The old managed Push/Apply bodies expose the intersection, scroll and
//! reset rules. ParentClipScope supplies distinct render and input bases.
use super::super::event;
use super::{
    ClipTransform, Engine, Gui, R, Runtime, Shared, Value, bool_arg, boolean, gui, host, on,
};
use crate::native::bind::core::screen_size;
use glam::{Mat4, Vec2};

const CLIP: &str = "UnityEngine.GUIClip";
type Rect = [f32; 4];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Group,
    Parent,
    Transform,
}

fn origin(r: Rect) -> Vec2 {
    Vec2::new(r[0], r[1])
}

fn translate(p: Vec2) -> Mat4 {
    Mat4::from_translation(p.extend(0.))
}

fn inverse(m: Mat4) -> R<Mat4> {
    let d = m.determinant();
    if d == 0. || !d.is_finite() {
        return Err(host("GUIClip singular matrix"));
    }
    let inv = m.inverse();
    if !inv.is_finite() {
        return Err(host("GUIClip invalid inverse"));
    }
    Ok(inv)
}

fn viewport(e: &Engine) -> Rect {
    let size = screen_size(e);
    [0., 0., size.x, size.y]
}

impl Gui {
    fn clip_origin(&self) -> Vec2 {
        self.clips.last().copied().map_or(Vec2::ZERO, origin)
    }

    fn physical(&self, screen: Rect) -> Rect {
        match self.transforms.last() {
            Some(t) if t.depth == self.clips.len() => t.physical,
            _ => self.clips.last().copied().unwrap_or(screen),
        }
    }

    fn visible(&self, screen: Rect) -> Rect {
        let [x, y, w, h] = self.physical(screen);
        let offset = self.clip_origin();
        [x - offset.x, y - offset.y, w, h]
    }

    // GUIUtility.GUIToScreenPoint first calls UnclipToWindow. Unlike
    // Unclip it also has to leave the parent input coordinate system.
    pub(in super::super) fn point_matrix(&self, window: bool) -> Mat4 {
        let (offset, parent) = self
            .transforms
            .last()
            .map_or((Vec2::ZERO, Mat4::IDENTITY), |t| (t.offset, t.input));
        let local = self.matrix * translate(self.clip_origin() - offset);
        if window { parent * local } else { local }
    }

    fn push_group(&mut self, screen: Rect, rect: Rect, scroll: Vec2, render: Vec2, reset: bool) {
        let parent = self.physical(screen);
        let start = self.clip_origin() + origin(rect);
        let pos = start + scroll;
        let low = origin(parent).max(start);
        let high = (origin(parent) + Vec2::new(parent[2], parent[3]))
            .min(start + Vec2::new(rect[2], rect[3]));
        let size = (high - low).max(Vec2::ZERO);
        let physical = [low.x, low.y, size.x, size.y];
        let (object, input, offset, base) = self.transforms.last().map_or(
            (Mat4::IDENTITY, Mat4::IDENTITY, Vec2::ZERO, Vec2::ZERO),
            |t| (t.object, t.input, t.offset, t.render_offset),
        );
        let render_offset = if reset { pos - offset + render } else { base };
        self.clips.push([pos.x, pos.y, size.x, size.y]);
        self.transforms.push(ClipTransform {
            depth: self.clips.len(),
            object,
            input,
            offset,
            render_offset,
            physical,
            clip: object * self.matrix * translate(-offset - render_offset),
            rect: physical,
            kind: Kind::Group,
        });
    }

    fn push_parent(&mut self, render: Mat4, input: Mat4, rect: Rect, input_clip: bool) -> R<()> {
        inverse(input)?;
        inverse(render)?;
        // The rectangle masks a transformed object. It does not translate it.
        self.clips.push([0., 0., rect[2], rect[3]]);
        self.transforms.push(ClipTransform {
            depth: self.clips.len(),
            object: render,
            input,
            offset: Vec2::ZERO,
            clip: if input_clip { input } else { render },
            rect,
            physical: rect,
            render_offset: Vec2::ZERO,
            kind: Kind::Parent,
        });
        Ok(())
    }

    fn set_transform(&mut self, clip: Mat4, object: Mat4, rect: Rect) -> R<()> {
        // SetTransform addresses the current stack entry. Before any Push
        // there is no entry to modify (also exercised by original_five_dual_clip).
        if self.clips.is_empty() {
            return Ok(());
        }
        inverse(clip)?;
        inverse(object)?;
        let depth = self.clips.len();
        let offset = self.clip_origin();
        self.transforms.retain(|t| t.depth < depth);
        let physical = [rect[0] + offset.x, rect[1] + offset.y, rect[2], rect[3]];
        self.transforms.push(ClipTransform {
            depth,
            clip,
            object,
            rect,
            offset,
            input: object,
            render_offset: Vec2::ZERO,
            physical,
            kind: Kind::Transform,
        });
        Ok(())
    }

    fn pop_group(&mut self, parent: bool) -> R<()> {
        let Some(t) = self.transforms.last() else {
            return Err(host("GUIClip pop without push"));
        };
        if t.depth != self.clips.len() || (t.kind == Kind::Parent) != parent {
            return Err(host("GUIClip mismatched pop"));
        }
        self.pop_clip();
        Ok(())
    }

    fn reapply(&mut self) {
        for t in &mut self.transforms {
            if t.kind == Kind::Group {
                t.clip = t.object * self.matrix * translate(-t.offset - t.render_offset);
            }
        }
    }
}

fn update(e: &Engine, change: impl FnOnce(&mut Gui) -> R<()>) -> R<()> {
    let mut g = gui(e)?;
    let before = g.point_matrix(true);
    change(&mut g)?;
    let after = g.point_matrix(true);
    let live = g.in_gui;
    drop(g);
    if live && before != after {
        event::remap_pointer(e, inverse(after)? * before)?;
    }
    Ok(())
}

pub(in super::super) fn begin_window(e: &Engine, rect: Rect) -> R<usize> {
    let screen = viewport(e);
    let depth = gui(e)?.clips.len();
    update(e, |g| {
        let local = origin(rect) - g.clip_origin();
        g.push_group(
            screen,
            [local.x, local.y, rect[2], rect[3]],
            Vec2::ZERO,
            Vec2::ZERO,
            false,
        );
        Ok(())
    })?;
    Ok(depth)
}

pub(in super::super) fn end_window(e: &Engine, depth: usize) -> R<()> {
    update(e, |g| {
        while g.clips.len() > depth {
            g.pop_clip();
        }
        Ok(())
    })
}

pub(super) fn enabled(e: &Engine) -> R<bool> {
    let screen = viewport(e);
    let current = event::current_pointer(e)?;
    let g = gui(e)?;
    let p = match current {
        Some(local) if g.in_gui => g
            .point_matrix(true)
            .transform_point3(local.extend(0.))
            .truncate(),
        _ => {
            let mouse = e.input()?.mouse;
            Vec2::new(mouse.x, screen[3] - mouse.y)
        }
    };
    let inside = |p: Vec2, [x, y, w, h]: Rect| p.x >= x && p.y >= y && p.x < x + w && p.y < y + h;
    if !inside(p, screen) {
        return Ok(false);
    }
    for t in &g.transforms {
        let (matrix, rect) = match t.kind {
            Kind::Group => (t.input * g.matrix * translate(-t.offset), t.physical),
            _ => (t.clip, t.rect),
        };
        if !inside(
            inverse(matrix)?.transform_point3(p.extend(0.)).truncate(),
            rect,
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn coordinates(vm: &mut Runtime, e: &Shared) {
    // The old wrappers overwrite a ref argument. Injected methods take
    // separate input and output slots. A Rect keeps its size, matching
    // GUIUtility.GUIToScreenRect and ScreenToGUIRect.
    for (base, rect, to_window, unclip) in [
        ("Unclip_Vector2", false, false, true),
        ("Unclip_Rect", true, false, true),
        ("Clip_Vector2", false, false, false),
        ("Internal_Clip_Rect", true, false, false),
        ("UnclipToWindow_Vector2", false, true, true),
        ("UnclipToWindow_Rect", true, true, true),
        ("ClipToWindow_Vector2", false, true, false),
        ("ClipToWindow_Rect", true, true, false),
    ] {
        for (name, count) in [
            (format!("INTERNAL_CALL_{base}"), 1),
            (format!("{base}_Injected"), 2),
        ] {
            on(vm, e, CLIP, &[&name], count, true, move |e, vm, a| {
                let m = gui(e)?.point_matrix(to_window);
                let m = if unclip { m } else { inverse(m)? };
                let point = |p: Vec2| m.transform_point3(p.extend(0.)).truncate();
                let out = &a[count - 1];
                if rect {
                    let r = e.layouts.rect(vm, &a[0])?;
                    let p = point(origin(r));
                    e.layouts.put_rect(vm, out, [p.x, p.y, r[2], r[3]])?;
                } else {
                    let p = point(e.layouts.vec2(vm, &a[0])?);
                    e.layouts.put_vec2(vm, out, p)?;
                }
                Ok(None)
            });
        }
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    coordinates(vm, e);
    on(
        vm,
        e,
        CLIP,
        &[
            "Internal_Push_Injected",
            "INTERNAL_CALL_Internal_Push",
            "INTERNAL_CALL_Push",
        ],
        4,
        true,
        |e, vm, a| {
            let rect = e.layouts.rect(vm, &a[0])?;
            let scroll = e.layouts.vec2(vm, &a[1])?;
            let render = e.layouts.vec2(vm, &a[2])?;
            let reset = bool_arg(&a[3])?;
            let screen = viewport(e);
            update(e, |g| {
                g.push_group(screen, rect, scroll, render, reset);
                Ok(())
            })?;
            Ok(None)
        },
    );
    for (names, parent) in [
        (&["Internal_Pop", "Pop"][..], false),
        (&["Internal_PopParentClip"][..], true),
    ] {
        on(vm, e, CLIP, names, 0, true, move |e, _, _| {
            update(e, |g| g.pop_group(parent))?;
            Ok(None)
        });
    }
    on(vm, e, CLIP, &["Internal_GetCount"], 0, true, |e, _, _| {
        Ok(Some(Value::I32(gui(e)?.clips.len() as i32)))
    });
    on(vm, e, CLIP, &["get_enabled"], 0, true, |e, _, _| {
        Ok(boolean(enabled(e)?))
    });
    on(vm, e, CLIP, &["Reapply"], 0, true, |e, _, _| {
        gui(e)?.reapply();
        Ok(None)
    });
    for (names, local) in [
        (
            &["get_visibleRect_Injected", "INTERNAL_get_visibleRect"][..],
            true,
        ),
        (
            &[
                "GetTopRect_Injected",
                "INTERNAL_CALL_GetTopRect",
                "get_topmostRect_Injected",
                "INTERNAL_get_topmostRect",
            ][..],
            false,
        ),
    ] {
        on(vm, e, CLIP, names, 1, true, move |e, vm, a| {
            let screen = viewport(e);
            let r = if local {
                gui(e)?.visible(screen)
            } else {
                gui(e)?.physical(screen)
            };
            e.layouts.put_rect(vm, &a[0], r)?;
            Ok(None)
        });
    }
    on(
        vm,
        e,
        CLIP,
        &["GetMatrix_Injected", "INTERNAL_CALL_GetMatrix"],
        1,
        true,
        |e, vm, a| {
            let matrix = gui(e)?.matrix;
            e.layouts.put_mat4(vm, &a[0], matrix)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        CLIP,
        &["SetMatrix_Injected", "INTERNAL_CALL_SetMatrix"],
        1,
        true,
        |e, vm, a| {
            let m = e.layouts.mat4(vm, &a[0])?;
            if inverse(m).is_err() {
                e.warn("Ignoring invalid matrix assigned to GUI.matrix: it must be invertible");
                return Ok(None);
            }
            update(e, |g| {
                g.matrix = m;
                g.reapply();
                Ok(())
            })?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        CLIP,
        &["GetParentMatrix_Injected", "INTERNAL_CALL_GetTransform"],
        1,
        true,
        |e, vm, a| {
            let parent = gui(e)?
                .transforms
                .last()
                .map_or(Mat4::IDENTITY, |t| t.object);
            e.layouts.put_mat4(vm, &a[0], parent)?;
            Ok(None)
        },
    );
    // SetTransform(clipTransform, objectTransform, clipRect) and the
    // later SetTransform(objectTransform, clipRect) share one entry.
    for count in [2, 3] {
        on(
            vm,
            e,
            CLIP,
            &["INTERNAL_CALL_SetTransform"],
            count,
            true,
            move |e, vm, a| {
                let clip = e.layouts.mat4(vm, &a[0])?;
                let object = e.layouts.mat4(vm, &a[count - 2])?;
                let rect = e.layouts.rect(vm, &a[count - 1])?;
                update(e, |g| g.set_transform(clip, object, rect))?;
                Ok(None)
            },
        );
    }
    // The managed two-argument overload forwards the same matrix twice.
    for count in [2, 3, 4] {
        on(
            vm,
            e,
            CLIP,
            &["Internal_PushParentClip_Injected"],
            count,
            true,
            move |e, vm, a| {
                let render = e.layouts.mat4(vm, &a[0])?;
                let input = if count == 2 {
                    render
                } else {
                    e.layouts.mat4(vm, &a[1])?
                };
                let rect = e.layouts.rect(vm, &a[if count == 2 { 1 } else { 2 }])?;
                let input_clip = count == 4 && bool_arg(&a[3])?;
                update(e, |g| g.push_parent(render, input, rect, input_clip))?;
                Ok(None)
            },
        );
    }
}

#[cfg(test)]
mod tests;
