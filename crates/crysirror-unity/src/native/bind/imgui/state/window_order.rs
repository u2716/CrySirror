// SPDX-License-Identifier: MPL-2.0
//! The managed window list raises a window by making its depth smaller
//! than its siblings'. Draw order is back to front. Keep window IDs scoped
//! to the script that supplied them, including when restoring layout bounds.
use super::{Gui, Runtime, Shared, gui, on};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

pub(in super::super) type Key = (i32, i32);

struct Span {
    key: Key,
    parent: Option<i32>,
    depth: usize,
    group: Option<usize>,
    range: Range<usize>,
}

#[derive(Default)]
pub(super) struct Layers {
    focus: Option<Key>,
    order: Vec<Key>,
    spans: Vec<Span>,
    seen: HashSet<Key>,
    inverse: HashMap<Key, glam::Mat4>,
    groups: Vec<usize>,
    next_group: usize,
}

impl Layers {
    pub(super) fn begin_script(&mut self) {
        // ExitGUI may have interrupted an open BeginWindows scope.
        self.groups.clear();
        self.next_group = 0;
    }
}

impl Gui {
    pub(in super::super) fn window_key(&self, id: i32) -> Key {
        (self.script_id, id)
    }

    pub(in super::super) fn window_has_focus(&self) -> bool {
        self.current_window.map(|w| self.window_key(w.0)) == self.layers.focus
    }

    pub(in super::super) fn register_window(&mut self, key: Key, modal: bool) {
        if self.repaint {
            self.layers.seen.insert(key);
        }
        if !self.layers.order.contains(&key) {
            self.layers.order.push(key);
        }
        if modal {
            self.modal_window = Some(key);
            self.layers.focus = Some(key);
            self.move_window(key, true);
        }
    }

    fn pointer_window(&self) -> Option<Key> {
        let p = self.absolute_pointer.extend(0.);
        self.layers.order.iter().rev().copied().find(|key| {
            let Some(&[x, y, w, h]) = self.windows.get(key) else {
                return false;
            };
            let Some(inverse) = self.layers.inverse.get(key) else {
                return false;
            };
            let local = inverse.transform_point3(p);
            local.x >= x && local.x < x + w && local.y >= y && local.y < y + h
        })
    }

    pub(in super::super) fn window_basis(&mut self, key: Key, basis: glam::Mat4, down: bool) {
        self.layers.inverse.insert(key, basis.inverse());
        if down && self.hot == 0 && self.modal_window.is_none() {
            // Layout has supplied all client rectangles before input. A
            // click outside every window gives focus back to the script.
            let hit = self.pointer_window();
            if hit == Some(key) {
                self.move_window(key, true);
                self.layers.focus = hit;
            } else if hit.is_none() {
                self.layers.focus = None;
            }
        }
    }

    pub(in super::super) fn accepts_event(&self, ty: i32) -> bool {
        if !self.in_gui {
            return true;
        }
        let current = self.current_window.map(|w| self.window_key(w.0));
        match ty {
            4 | 5 => self.window_has_focus(),
            0..=3 | 6 if self.hot == 0 => {
                let target = self.modal_window.or_else(|| self.pointer_window());
                target == current
            }
            _ => true,
        }
    }

    fn move_window(&mut self, key: Key, front: bool) {
        let order = &mut self.layers.order;
        let Some(at) = order.iter().position(|&k| k == key) else {
            return;
        };
        if front {
            order[at..].rotate_left(1);
        } else {
            order[..=at].rotate_right(1);
        }
    }

    pub(in super::super) fn record_window(&mut self, key: Key, depth: usize, start: usize) {
        let end = self.draws.len();
        if self.repaint && start < end {
            self.layers.spans.push(Span {
                key,
                parent: self.current_window.map(|w| w.0),
                depth,
                group: self.layers.groups.last().copied(),
                range: start..end,
            });
        }
    }

    pub(super) fn retain_windows(&mut self, keep: impl Fn(Key) -> bool) {
        if self.layers.focus.is_some_and(|key| !keep(key)) {
            self.layers.focus = None;
        }
        if self.modal_window.is_some_and(|key| !keep(key)) {
            self.modal_window = None;
        }
        if let Some(drag) = &self.drag
            && !keep(drag.key)
        {
            if self.hot == drag.control {
                self.hot = 0;
            }
            self.drag = None;
        }
        self.layers.order.retain(|key| keep(*key));
        self.layers.inverse.retain(|key, _| keep(*key));
        self.windows.retain(|key, _| keep(*key));
        self.moved_windows.retain(|key, _| keep(*key));
    }

    pub(in super::super) fn order_windows(&mut self) {
        // A closed window must no longer capture a later pass's keyboard,
        // input or old bounds. Even a transparent window is still present.
        let seen = std::mem::take(&mut self.layers.seen);
        self.retain_script_controls(|_| true, |key| seen.contains(&key));
        self.retain_windows(|key| seen.contains(&key));
        let spans = std::mem::take(&mut self.layers.spans);
        if spans.len() < 2 {
            return;
        }
        // Resolve nested scopes before their parents. Each group rewrites
        // only its own slots, so ordinary draws and other scripts stay put.
        let mut groups = std::collections::BTreeMap::new();
        for span in spans {
            groups
                .entry((
                    std::cmp::Reverse(span.depth),
                    span.key.0,
                    span.parent,
                    span.group,
                ))
                .or_insert_with(Vec::new)
                .push(span);
        }
        let rank: HashMap<_, _> = self
            .layers
            .order
            .iter()
            .enumerate()
            .map(|(i, &key)| (key, i))
            .collect();
        let mut indices: Vec<_> = (0..self.draws.len()).collect();
        for spans in groups.values() {
            if spans.len() < 2 {
                continue;
            }
            let mut ordered: Vec<_> = spans.iter().collect();
            ordered.sort_by_key(|s| (Some(s.key) == self.modal_window, rank[&s.key]));
            let mut slots = ordered
                .iter()
                .flat_map(|s| indices[s.range.clone()].iter().copied())
                .collect::<Vec<_>>()
                .into_iter();
            for span in spans {
                for index in &mut indices[span.range.clone()] {
                    *index = slots.next().unwrap();
                }
            }
        }
        // Rotate each permutation cycle without cloning any geometry.
        for start in 0..indices.len() {
            let mut i = start;
            while indices[i] != start {
                let next = indices[i];
                self.draws.swap(i, next);
                indices[i] = i;
                i = next;
            }
            indices[i] = i;
        }
    }
}

#[test]
fn picking_uses_transformed_front_window_and_releases_closed_focus() {
    use glam::{Mat4, Vec2, Vec3};
    let mut g = Gui::default();
    g.in_gui = true;
    g.repaint = true;
    g.absolute_pointer = Vec2::new(65., 18.);
    let scale = Mat4::from_scale(Vec3::new(2., 1., 1.));
    for key in [(1, 5), (2, 5)] {
        g.windows.insert(key, [20., 10., 20., 15.]);
        g.register_window(key, false);
        g.window_basis(key, scale, false);
    }
    g.order_windows();
    assert_eq!(g.pointer_window(), Some((2, 5)));
    g.begin_script(1);
    g.current_window = Some((5, scale));
    assert!(!g.accepts_event(0));
    g.move_window((1, 5), true);
    g.window_basis((1, 5), scale, true);
    assert!(g.accepts_event(0));
    assert!(g.accepts_event(4));
    g.begin_script(2);
    assert!(!g.accepts_event(4));
    g.register_window((2, 5), false);
    g.order_windows();
    assert_eq!(g.pointer_window(), Some((2, 5)));
    assert_eq!(g.layers.focus, None);
    assert!(!g.windows.contains_key(&(1, 5)));
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    const GUI: &str = "UnityEngine.GUI";
    // Managed BeginWindows/EndWindows preserve the current layout cache.
    // Each explicit bracket defines a separate set of reorderable windows.
    on(
        vm,
        e,
        GUI,
        &["Internal_BeginWindows"],
        0,
        true,
        |e, _, _| {
            let mut g = gui(e)?;
            let group = g.layers.next_group;
            g.layers.next_group = group
                .checked_add(1)
                .ok_or_else(|| super::host("IMGUI window group exhausted"))?;
            g.layers.groups.push(group);
            Ok(None)
        },
    );
    on(vm, e, GUI, &["Internal_EndWindows"], 0, true, |e, _, _| {
        gui(e)?
            .layers
            .groups
            .pop()
            .ok_or_else(|| super::host("EndWindows without BeginWindows"))?;
        Ok(None)
    });
    for (method, front) in [("BringWindowToBack", false), ("BringWindowToFront", true)] {
        on(vm, e, GUI, &[method], 1, true, move |e, _, a| {
            let mut g = gui(e)?;
            let key = g.window_key(a[0].as_i32()?);
            g.move_window(key, front);
            Ok(None)
        });
    }
    on(vm, e, GUI, &["FocusWindow"], 1, true, |e, _, a| {
        let mut g = gui(e)?;
        let key = g.window_key(a[0].as_i32()?);
        g.layers.focus = Some(key);
        Ok(None)
    });
    on(vm, e, GUI, &["UnfocusWindow"], 0, true, |e, _, _| {
        gui(e)?.layers.focus = None;
        Ok(None)
    });
}

#[test]
fn nested_windows_reorder_without_moving_ordinary_draws_or_other_owners() {
    use super::super::draw::Draw;
    let mut g = Gui::default();
    g.repaint = true;
    let paint = |g: &mut Gui, n| {
        g.draws.push(Draw {
            texture: Some(n),
            polys: Vec::new(),
        })
    };
    for owner in [1, 2] {
        g.begin_script(owner);
        let base = owner * 10;
        let start = g.draws.len();
        for id in [1, 2, 3, 4] {
            g.register_window((owner, id), false);
        }
        paint(&mut g, base);
        g.current_window = Some((1, glam::Mat4::IDENTITY));
        paint(&mut g, base + 1);
        g.record_window((owner, 3), 1, start + 1);
        paint(&mut g, base + 2);
        g.record_window((owner, 4), 1, start + 2);
        g.current_window = None;
        g.record_window((owner, 1), 0, start);
        paint(&mut g, base + 3);
        paint(&mut g, base + 4);
        g.record_window((owner, 2), 0, start + 4);
    }
    g.move_window((1, 3), true);
    g.move_window((1, 2), false);
    g.order_windows();
    let actual: Vec<_> = g.draws.iter().map(|d| d.texture.unwrap()).collect();
    assert_eq!(actual, [14, 10, 12, 13, 11, 20, 21, 22, 23, 24]);
    assert!(g.layers.spans.is_empty());
}

#[test]
fn focus_is_distinct_from_depth_and_isolated_by_owner() -> anyhow::Result<()> {
    use super::Value;
    let e = crate::native::session::empty_engine("", [120, 80]);
    let mut vm = Runtime::with_game_config(Default::default());
    install(&mut vm, &e);
    gui(&e)?.begin_script(8);
    let focus = vm
        .named_callback("UnityEngine.GUI", "FocusWindow", 1, true)
        .unwrap();
    focus(&mut vm, &[Value::I32(7)])?;
    {
        let mut g = gui(&e)?;
        g.current_window = Some((7, glam::Mat4::IDENTITY));
        g.register_window((8, 7), false);
        g.register_window((8, 3), false);
        g.move_window((8, 3), true);
        assert!(g.window_has_focus());
        g.begin_script(9);
        assert!(!g.window_has_focus());
        g.begin_script(8);
    }
    let clear = vm
        .named_callback("UnityEngine.GUI", "UnfocusWindow", 0, true)
        .unwrap();
    clear(&mut vm, &[])?;
    assert!(!gui(&e)?.window_has_focus());
    Ok(())
}

#[test]
fn explicit_window_groups_preserve_their_paint_slots() -> anyhow::Result<()> {
    use super::super::draw::Draw;
    let e = crate::native::session::empty_engine("", [120, 80]);
    let mut vm = Runtime::with_game_config(Default::default());
    install(&mut vm, &e);
    let begin = vm
        .named_callback("UnityEngine.GUI", "Internal_BeginWindows", 0, true)
        .unwrap();
    let end = vm
        .named_callback("UnityEngine.GUI", "Internal_EndWindows", 0, true)
        .unwrap();
    assert!(end(&mut vm, &[]).is_err());
    gui(&e)?.repaint = true;
    for pair in [[1, 2], [3, 4]] {
        begin(&mut vm, &[])?;
        for id in pair {
            let mut g = gui(&e)?;
            let start = g.draws.len();
            g.register_window((0, id), false);
            g.draws.push(Draw {
                texture: Some(id),
                polys: Vec::new(),
            });
            g.record_window((0, id), 0, start);
        }
        end(&mut vm, &[])?;
    }
    let mut g = gui(&e)?;
    g.move_window((0, 1), true);
    g.move_window((0, 4), false);
    g.order_windows();
    let ids: Vec<_> = g.draws.iter().map(|draw| draw.texture.unwrap()).collect();
    assert_eq!(ids, [2, 1, 4, 3]);
    Ok(())
}
