// SPDX-License-Identifier: MPL-2.0
//! PJADV tsadv 4107DB → 429BB0. Project the two screen buffers onto
//! the scene's existing picture layers, excluding buttons and text windows.
use crate::scene::Layers;
use serde_json::{Value, json};

pub(crate) fn supports(kind: i32) -> bool {
    matches!(kind, 2 | 3 | 6 | 7 | 20..=23) || crate::pajamas::screen::supports(kind)
}

fn picture(id: u32) -> bool {
    (100001..=165537).contains(&id) && !(133000..=160001).contains(&id)
}

fn zoom(layer: &mut Value, canvas: [u32; 2], amount: u32) {
    let scale = 1. + amount as f64 / 100.;
    for (i, center) in [canvas[0] as f64 / 2., canvas[1] as f64 / 2., 0., 0.]
        .into_iter()
        .enumerate()
    {
        let n = layer["rect"][i].as_f64().unwrap_or(0.);
        layer["rect"][i] = json!((n - center) * scale + center);
    }
    let opacity = layer["opacity"].as_u64().unwrap_or(255).min(255);
    layer["opacity"] = json!((opacity * (255 - amount) as u64 + 127) / 255);
}

fn slide(layer: &mut Value, axis: usize, shift: i32, canvas: [u32; 2]) {
    let n = layer["rect"][axis].as_f64().unwrap_or(0.);
    layer["rect"][axis] = json!(n + shift as f64);
    // Some images extend beyond the original window. Move just the
    // visible part of that buffer across the seam.
    let mut clip = [0, 0, canvas[0] as i32, canvas[1] as i32];
    clip[axis] = shift.max(0);
    clip[axis + 2] -= shift.abs();
    if clip[axis + 2] == 0 {
        layer["visible"] = json!(false)
    } else {
        layer["clip"] = json!(clip)
    }
}

// 439947 / 439A0C, hardware path. Advance a front of sixteen
// progressively wider strips, coalescing fully exposed strips.
fn bands(length: u32, step: u32) -> Vec<[u32; 2]> {
    let mut result = Vec::new();
    let complete = step.saturating_sub(14) * 16;
    if complete > 0 {
        result.push([0, complete.min(length)]);
    }
    for index in 0..=step.min(14) {
        let start = (step - index) * 16;
        if start < length {
            result.push([start, (1 + index).min(length - start)]);
        }
    }
    result
}

pub(crate) fn draw(
    kind: i32,
    old: &Layers,
    out: &mut Layers,
    canvas: [u32; 2],
    duration: u32,
    remaining: u32,
) -> bool {
    if crate::pajamas::screen::draw(kind, old, out, canvas, duration, remaining) {
        return true;
    }
    if !supports(kind) {
        return false;
    }
    let progress = |count: u32| {
        let d = duration.max(1) as u64;
        ((duration.saturating_sub(remaining) as u64 * count as u64 + d / 2) / d) as u32
    };
    let amount = progress(255);
    let axis = usize::from(matches!(kind, 2 | 20 | 21));
    let length = canvas[axis];
    let shift = progress(length) as i32;
    let direction = if kind % 2 == 0 { 1 } else { -1 };
    for (&id, src) in old.iter().filter(|(id, _)| picture(**id)) {
        let mut layer = src.clone();
        let key = 300000 + id;
        layer["id"] = json!(key);
        let z = layer["order"][0].as_i64().unwrap_or(0);
        // 43AE7C/43E663: redraw the new screen underneath the growing,
        // fading old screen. 43B00F/43E79B swap the two operands.
        layer["order"][0] = json!(z.saturating_add(if kind == 6 { 1024 } else { -100000 }));
        if kind == 6 {
            zoom(&mut layer, canvas, amount)
        }
        if kind >= 20 {
            slide(&mut layer, axis, direction * shift, canvas)
        }
        out.insert(key, layer);
    }
    match kind {
        2 | 3 => {
            let strips = bands(
                length,
                progress(length.div_ceil(16) + if kind == 2 { 15 } else { 16 }),
            );
            let ids = out
                .keys()
                .copied()
                .filter(|&id| picture(id))
                .collect::<Vec<_>>();
            for id in ids {
                let Some(src) = out.remove(&id) else { continue };
                for (index, &[start, width]) in strips.iter().enumerate() {
                    let key = if index == 0 {
                        id
                    } else {
                        2_000_000 + index as u32 * 100_000 + id
                    };
                    let mut layer = src.clone();
                    layer["id"] = json!(key);
                    let mut clip = [0, 0, canvas[0], canvas[1]];
                    clip[axis] = start;
                    clip[axis + 2] = width;
                    layer["clip"] = json!(clip);
                    out.insert(key, layer);
                }
            }
        }
        7 | 20..=23 => {
            for (&id, layer) in out.iter_mut() {
                if picture(id) {
                    if kind == 7 {
                        zoom(layer, canvas, 255 - amount)
                    } else {
                        slide(layer, axis, direction * (shift - length as i32), canvas)
                    }
                }
            }
        }
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PJ_HEADER,
        pajamas::Script,
        player::{Output, State},
        scene::Scene,
    };
    use anyhow::Result;

    fn script(kind: u32, flags: u32) -> Result<Script> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(
            [0x80010004, kind, 300, flags]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        Script::new(code, vec![], vec![])
    }
    fn setup(kind: i32) -> Scene {
        let mut scene = Scene::default();
        scene.pictures.insert(-1, "old.epa".into());
        scene.pictures.insert(41000, "window.epa".into());
        let old = scene.layers([800, 600]);
        scene.pictures.insert(-1, "next.epa".into());
        scene.transition(kind, 300, &old);
        scene
    }

    #[test]
    fn sf_d5dc_zoom_uses_the_old_screen_and_keeps_windows_still() -> Result<()> {
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        assert!(matches!(
            script(6, 0)?.step(&mut s)?,
            Output::Transition(6, 300)
        ));
        assert_eq!(s.pc, 48);
        let mut scene = setup(6);
        scene.animate(150);
        let layers = scene.layers([800, 600]);
        let old = &layers[&400001];
        assert_eq!(old["paint"]["asset"], "old.epa");
        assert_eq!(old["opacity"], 127);
        assert!((old["rect"][0].as_f64().unwrap() + 512.).abs() < 0.001);
        assert!(old["order"][0].as_i64() > layers[&100001]["order"][0].as_i64());
        assert_eq!(layers[&141002]["rect"], json!([0, 0, 800, 600]));
        assert!(!layers.contains_key(&441002));
        scene.animate(150);
        assert!(!scene.layers([800, 600]).contains_key(&400001));
        Ok(())
    }

    #[test]
    fn reverse_zoom_skip_policy_and_effect_switch() -> Result<()> {
        let mut scene = setup(7);
        scene.animate(150);
        let layers = scene.layers([800, 600]);
        assert_eq!(layers[&100001]["opacity"], 128);
        assert_eq!(layers[&400001]["rect"], json!([0, 0, 800, 600]));
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.pj.skip = 1;
        assert!(matches!(script(7, 0)?.step(&mut s)?, Output::Continue));
        s.pc = 32;
        assert!(matches!(
            script(7, 2)?.step(&mut s)?,
            Output::Transition(7, 300)
        ));
        s.pc = 32;
        s.pj.weather.enabled = false;
        assert!(matches!(script(7, 2)?.step(&mut s)?, Output::Continue));
        Ok(())
    }

    #[test]
    fn opposing_slides_clip_the_two_buffers_and_strips_expose_progressively() {
        for kind in 20..=23 {
            let mut scene = setup(kind);
            scene.animate(150);
            let layers = scene.layers([800, 600]);
            let axis = usize::from(kind < 22);
            let edge = if axis == 0 { 400 } else { 300 };
            assert_eq!(layers[&400001]["clip"][axis + 2], edge);
            assert_eq!(layers[&100001]["clip"][axis + 2], edge);
            assert_eq!(
                layers[&400001]["clip"][axis],
                if kind % 2 == 0 { edge } else { 0 }
            );
            assert_eq!(
                layers[&100001]["clip"][axis],
                if kind % 2 == 1 { edge } else { 0 }
            );
        }
        assert_eq!(bands(800, 2), vec![[32, 1], [16, 2], [0, 3]]);
        for kind in 2..=3 {
            let mut scene = setup(kind);
            scene.animate(150);
            let layers = scene.layers([800, 600]);
            assert_eq!(
                layers
                    .values()
                    .filter(|l| l["paint"]["asset"] == "next.epa")
                    .count(),
                16
            );
        }
    }
}
