// SPDX-License-Identifier: MPL-2.0
//! GUI.DragWindow's managed implementation captures the pointer displacement
//! in absolute space, then converts the new origin through the window's
//! inverse matrix. Its size is the size at capture, even outside the handle.
use super::super::event;
use super::{Engine, R, Runtime, Shared, controls, gui, host, on};
use glam::Vec2;

pub(super) struct Drag {
    pub(super) key: super::window_order::Key,
    pub(super) control: i32,
    offset: Vec2,
    size: [f32; 2],
}

fn drag(e: &Engine, [x, y, w, h]: [f32; 4]) -> R<()> {
    let Some((id, basis)) = gui(e)?.current_window else {
        e.warn("DragWindow can only be called within a window callback");
        return Ok(());
    };
    let control = controls::allocate(e, 0, false)?;
    let Some(local) = event::current_pointer(e)? else {
        return Ok(());
    };
    let mut g = gui(e)?;
    let key = g.window_key(id);
    let abs = g
        .point_matrix(true)
        .transform_point3(local.extend(0.))
        .truncate();
    let captured = g
        .drag
        .as_ref()
        .filter(|d| d.key == key && d.control == control && g.hot == control);
    match event::current_type(e)? {
        0 if g.hot == 0
            && g.enabled
            && g.accepts_event(0)
            && local.x >= x
            && local.x < x + w
            && local.y >= y
            && local.y < y + h =>
        {
            let &[left, top, width, height] = g
                .windows
                .get(&key)
                .ok_or_else(|| host("DragWindow missing client rectangle"))?;
            let start = basis
                .transform_point3(Vec2::new(left, top).extend(0.))
                .truncate();
            g.hot = control;
            g.drag = Some(Drag {
                key,
                control,
                offset: abs - start,
                size: [width, height],
            });
        }
        3 if captured.is_some() => {
            let drag = captured.unwrap();
            let pos = basis
                .inverse()
                .transform_point3((abs - drag.offset).extend(0.));
            let rect = [pos.x, pos.y, drag.size[0], drag.size[1]];
            g.windows.insert(key, rect);
            g.moved_windows.insert(key, rect);
        }
        1 if captured.is_some() => {
            g.hot = 0;
            g.drag = None;
        }
        _ => return Ok(()),
    }
    drop(g);
    event::use_current(e)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        "UnityEngine.GUI",
        &["DragWindow_Injected", "INTERNAL_CALL_DragWindow"],
        1,
        true,
        |e, vm, a| {
            drag(e, e.layouts.rect(vm, &a[0])?)?;
            Ok(None)
        },
    );
}

#[test]
fn dragging_preserves_the_grab_point_across_scaled_passes() -> anyhow::Result<()> {
    use glam::{Mat4, Vec3};
    let e = crate::native::session::empty_engine("", [320, 180]);
    let basis = Mat4::from_scale(Vec3::new(2., 3., 1.));
    {
        let mut bags = e.bags()?;
        bags.events.insert(1, Default::default());
        bags.current_event = 1;
    }
    let simulate = |kind, mouse: Vec2| -> R<i32> {
        {
            let mut g = gui(&e)?;
            g.begin_pass();
            g.begin_script(7);
            g.current_window = Some((5, basis));
            g.matrix = basis;
            g.windows.insert((7, 5), [10., 20., 80., 30.]);
            g.clips.push([10., 20., 80., 30.]);
        }
        event::prime(
            &e,
            event::Delivery {
                raw_type: kind,
                ..Default::default()
            },
            mouse,
        )?;
        drag(&e, [0., 0., 20., 10.])?;
        gui(&e)?.pop_clip();
        event::current_type(&e)
    };
    assert_eq!(simulate(0, Vec2::new(20., 1.))?, 0);
    assert_eq!(gui(&e)?.hot, 0);
    assert_eq!(simulate(0, Vec2::new(3., 2.))?, 12);
    let control = gui(&e)?.hot;
    assert_ne!(control, 0);
    assert_eq!(simulate(3, Vec2::new(33., 14.))?, 12);
    assert_eq!(gui(&e)?.windows[&(7, 5)], [40., 32., 80., 30.]);
    assert_eq!(gui(&e)?.hot, control);
    assert_eq!(simulate(1, Vec2::new(33., 14.))?, 12);
    assert_eq!(gui(&e)?.hot, 0);
    assert!(gui(&e)?.drag.is_none());
    assert_eq!(simulate(0, Vec2::new(3., 2.))?, 12);
    gui(&e)?.order_windows();
    assert!(gui(&e)?.drag.is_none());
    assert_eq!(gui(&e)?.hot, 0);
    Ok(())
}
