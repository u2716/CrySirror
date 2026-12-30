//! Presentation of staged static layers and joined native effects.
use super::*;
use crysirror_vfx::{
    screen::ScreenSpriteOptions,
    sprite_reveal::{self, RevealSprite},
};
const FULL: [u32; 4] = [0, 0, 1280, 720];
fn sprite(position: [f32; 2], scale: f32, radians: f32) -> RevealSprite {
    RevealSprite {
        position,
        scale: [scale; 2],
        radians,
        start_tick: 0,
        fade_ticks: 0,
    }
}
fn batch(
    v: &mut View,
    id: u32,
    path: &str,
    size: [u32; 2],
    sprites: &[RevealSprite],
) -> Result<()> {
    let opts = ScreenSpriteOptions {
        canvas: [1280, 720],
        anchor: [0.5; 2],
    };
    let frame = sprite_reveal::pack(path, size, &opts, sprites, 128)?;
    v.layer(id, FULL, json!({"kind":"mesh","frame":frame}), None);
    Ok(())
}
fn actor(v: &mut View, id: u32, a: &stage::Actor, rect: [f32; 4], opacity: u8) {
    for (idx, member) in std::iter::once(&a.body).chain(a.face.iter()).enumerate() {
        let item = &mut v.layer(
            id + idx as u32,
            FULL,
            json!({"kind":"image","asset":member}),
            None,
        )["layer"];
        item["rect"] = json!(rect);
        item["opacity"] = json!(opacity);
        item["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
    }
}

fn same_images(a: &stage::Actor, b: &stage::Actor) -> bool {
    a.body == b.body && a.face == b.face
}

fn shake_stage(v: &mut View, dy: f64) {
    if dy != 0. {
        for (_, op) in v.0.range_mut(2..=22) {
            if let Some(y) = op["layer"]["rect"][1].as_f64() {
                op["layer"]["rect"][1] = json!(y + dy);
            }
        }
    }
}

fn actor_rect(
    flow: &Flow,
    i: i32,
    a: &stage::Actor,
    movement: Option<&stage::Actor>,
    alpha: u8,
) -> [f32; 4] {
    let mut rect = a.rect(i);
    // 4692a0 builds a four-step relative gesture and 469320
    // restores the original anchor on release.
    if let Some((slot, axis, amount)) = flow.gesture
        && slot == i
    {
        let step = (u32::from(alpha) * 4).div_ceil(255).min(3) as usize;
        let [x, y] = if axis == 0 {
            [0, [-amount / 2, -amount, -amount / 2, 0][step]]
        } else {
            [[-amount, amount, 0, 0][step], 0]
        };
        rect[0] += x as f32;
        rect[1] += y as f32;
    }
    if let Some((slot, n, distance)) = flow.sway
        && slot == i
    {
        let x = (u32::from(alpha) * 4 * n as u32).div_ceil(255) as i32;
        let phase = if x <= n {
            x
        } else if x <= 3 * n {
            2 * n - x
        } else {
            x - 4 * n
        };
        rect[0] += (distance * phase / n) as f32;
    }
    if let Some(b) = movement {
        // A transform alone moves one opaque plane, without ghosts.
        let from = a.rect(i);
        let to = b.rect(i);
        for k in 0..4 {
            rect[k] = from[k] + (to[k] - from[k]) * alpha as f32 / 255.;
        }
    }
    rect
}

const REPLACEMENT: u32 = 22;

fn planes(v: &mut View, flow: &Flow, progress: Option<u8>, shake: f64) {
    let alpha = progress.unwrap_or(0);
    let next = progress.and(flow.pending.as_ref());
    // A joined replacement interpolates two finished pictures. Fading the
    // individual planes out and in with source-over exposes the backdrop by
    // t*(1-t), even for a face change over two identical opaque bodies.
    let mut after = next
        .filter(|set| {
            set.iter()
                .any(|(i, b)| flow.planes.get(i).is_some_and(|a| !same_images(a, b)))
        })
        .map(|_| View(v.0.clone()));
    for i in (0..=2).rev() {
        let base = 11 + (2 - i) as u32 * 4;
        let old = flow.planes.get(&i);
        let new = next.and_then(|set| set.get(&i));
        if let Some(a) = old {
            let same = new.filter(|b| same_images(a, b));
            let rect = actor_rect(flow, i, a, same.filter(|&b| b != a), alpha);
            let leaving = after.is_none() && next.is_some() && new.is_none();
            actor(v, base, a, rect, if leaving { 255 - alpha } else { 255 });
            if let Some(b) = same {
                if let Some(dest) = &mut after {
                    actor(dest, base, b, rect, 255);
                }
                continue;
            }
        }
        if let Some(b) = new {
            if let Some(dest) = &mut after {
                actor(dest, base, b, b.rect(i), 255);
            } else {
                actor(v, base, b, b.rect(i), alpha);
            }
        }
    }
    shake_stage(v, shake);
    if let Some(mut after) = after {
        shake_stage(&mut after, shake);
        // Layer 1 is the opaque full-canvas backing. The target includes
        // all actors in their original order, but not snow or the dialog.
        let mut layers = Vec::new();
        for (id, mut op) in after.0 {
            let mut layer = op["layer"].take();
            if id != 1 {
                layer["parent"] = json!(1);
            }
            layers.push(layer);
        }
        let paint = json!({"kind":"snapshot","size":profile::CANVAS,"layers":layers});
        let target = &mut v.layer(REPLACEMENT, FULL, paint, None)["layer"];
        target["opacity"] = json!(alpha);
        target["blend"] = json!({"stored_byte":{"mode":"alpha_over255"}});
    }
}
impl Session {
    pub(super) fn stage(&mut self, v: &mut View, shake: f64) -> Result<()> {
        let flow = &self.flow;
        if let Some([x, y]) = flow.shift {
            v.screen_shift(self.photos.asset(&flow.bg)?, x, y);
            for id in [655, 656] {
                v.0.get_mut(&id).unwrap()["layer"]["order"] = json!([7, id]);
            }
        }
        let progress = match &self.wait {
            Some(Wait::Stage(t)) if t.steps() > 1 => Some(t.opacity()),
            _ => None,
        };
        planes(v, flow, progress, shake);
        if let Some(t) = flow.snow {
            let seed = flow.vm.random_seed.context("missing effect seed")?;
            let flakes = self
                .snow
                .get_or_insert_with(|| snow::Snow::new(seed))
                .publish(seed, t);
            if !flakes.is_empty() {
                batch(v, 23, "silky/layer/SNOWBALL.AKB", [64, 64], &flakes)?;
            }
        } else {
            self.snow = None;
        }
        if let Some(Wait::Transition(t)) = &self.wait {
            let k = t.step as f32 / t.steps as f32;
            match &t.effect {
                EffectKind::Spin(_) | EffectKind::ReverseSpin => {
                    let reverse = matches!(t.effect, EffectKind::ReverseSpin);
                    let reveal = reverse || matches!(t.effect, EffectKind::Spin(true));
                    let angle = spin_angle(t.step, reveal);
                    let z = if reveal { k } else { 1. - k };
                    v.panel(24, FULL, [0, 0, 0, 255]);
                    if z > 0. {
                        batch(
                            v,
                            25,
                            self.photos.asset(&flow.bg)?,
                            [1280, 720],
                            &[sprite(
                                [640., 360.],
                                z,
                                if reverse { -angle } else { angle },
                            )],
                        )?;
                    }
                    let op = v.layer(
                        26,
                        FULL,
                        json!({"kind":"image","asset":"silky/layer/WHITE.AKB"}),
                        None,
                    );
                    op["layer"]["filter"] = json!({"mask":{"asset":self.rules[&17],"channel":"red","scale":-1.0,"offset":((1.-z)*512.) as u32}});
                }
                EffectKind::Flash(id) => {
                    let op = v.layer(
                        24,
                        FULL,
                        json!({"kind":"image","asset":"silky/layer/BLACK.AKB"}),
                        None,
                    );
                    op["layer"]["filter"] = json!({"mask":{"asset":self.rules[id],"channel":"red","scale":-1.0,"offset":(512.*k)as u32}});
                }
                EffectKind::Impact | EffectKind::Pulse => {
                    let pulse = matches!(t.effect, EffectKind::Pulse);
                    let k = if pulse {
                        t.step.saturating_sub(1) as f32 / 16.
                    } else {
                        k
                    };
                    if pulse && t.step == 0 {
                        v.panel(25, FULL, [255; 4]);
                    }
                    let z = if pulse { 1.2 } else { 1.2 - 0.2 * k };
                    // The captured canvas is drawn over the unchanged scene.
                    for id in 4..=22 {
                        let Some(mut op) = v.0.get(&id).cloned() else {
                            continue;
                        };
                        let layer = &mut op["layer"];
                        let [x, y, w, h]: [f32; 4] = serde_json::from_value(layer["rect"].clone())?;
                        layer["id"] = json!(300 + id);
                        layer["order"] = json!([24, id]);
                        layer["rect"] =
                            json!([640. + (x - 640.) * z, 360. + (y - 360.) * z, w * z, h * z]);
                        layer["opacity"] = json!(((1. - k) * 255.) as u8);
                        v.0.insert(300 + id, op);
                    }
                }
                EffectKind::Slash(path) => {
                    v.pic(24, FULL, path);
                    let a = if t.step < 4 {
                        t.step as f32 / 4.
                    } else {
                        (10 - t.step) as f32 / 6.
                    };
                    v.0.get_mut(&24).unwrap()["layer"]["opacity"] = json!((a * 255.) as u8);
                }
            }
        } else if flow.white {
            v.panel(24, FULL, [255; 4]);
        }
        Ok(())
    }
}

// CFutureAnime 475f30. The outgoing spin has a fixed 16-update
// period. The incoming spin decelerates at 32, 64 and 128.
fn spin_angle(step: u32, reveal: bool) -> f32 {
    let period = if reveal {
        match step {
            0..32 => 16,
            32..64 => 32,
            64..128 => 64,
            _ => 128,
        }
    } else {
        16
    };
    (360. - (step % period) as f32 * 360. / period as f32)
        .trunc()
        .to_radians()
}
#[test]
fn incoming_spin_doubles_the_period_at_each_breakpoint() {
    for (step, deg) in [(8, 180.), (32, 360.), (48, 180.), (80, 270.), (160, 270.)] {
        assert!((spin_angle(step, true).to_degrees() - deg).abs() < 0.001);
    }
    assert!((spin_angle(48, false).to_degrees() - 360.).abs() < 0.001);
}

#[test]
fn expression_change_keeps_body_opaque() {
    let mut flow = Flow::new(0, true);
    let mut actor = stage::Actor::new("body".into(), 50, [0; 2]);
    actor.face = Some("face_a".into());
    flow.planes.insert(2, actor);
    flow.edit(16).get_mut(&2).unwrap().face = Some("face_b".into());
    let mut v = View::default();
    v.panel(1, FULL, [0, 0, 0, 255]);
    v.pic(4, FULL, "background");
    planes(&mut v, &flow, Some(128), 0.);
    assert_eq!(v.0[&11]["layer"]["opacity"], 255);
    let target = &v.0[&REPLACEMENT]["layer"];
    assert_eq!(target["opacity"], 128);
    assert_eq!(target["paint"]["kind"], "snapshot");
    assert_eq!(target["blend"]["stored_byte"]["mode"], "alpha_over255");
    let layers = target["paint"]["layers"].as_array().unwrap();
    assert_eq!(layers[0]["paint"]["color"], json!([0, 0, 0, 255]));
    assert!(layers[1..].iter().all(|l| l["parent"] == 1));
    for (id, old, new) in [(11, "body", "body"), (12, "face_a", "face_b")] {
        let src = &v.0[&id]["layer"];
        let dst = layers.iter().find(|l| l["id"] == id).unwrap();
        assert_eq!(src["opacity"], 255, "{old}");
        assert_eq!(dst["opacity"], 255, "{new}");
        assert_eq!(src["paint"]["asset"], old);
        assert_eq!(dst["paint"]["asset"], new);
    }
}

#[test]
fn pose_replacement_preserves_other_planes_and_ends_on_join() -> Result<()> {
    let mut flow = Flow::new(0, true);
    for (slot, name) in [(1, "left"), (2, "old")] {
        flow.planes
            .insert(slot, stage::Actor::new(name.into(), 50, [0; 2]));
    }
    flow.edit(16).get_mut(&2).unwrap().body = "new".into();
    let draw = |flow: &Flow, t| {
        let mut v = View::default();
        v.panel(1, FULL, [0, 0, 0, 255]);
        v.pic(4, FULL, "background");
        planes(&mut v, flow, t, -4.);
        v
    };
    assert!(!draw(&flow, None).0.contains_key(&REPLACEMENT));
    for t in [0, 15, 127, 239] {
        let v = draw(&flow, Some(t));
        let target = &v.0[&REPLACEMENT]["layer"];
        assert_eq!(target["opacity"], t);
        assert_eq!(v.0[&11]["layer"]["paint"]["asset"], "old");
        let layers = target["paint"]["layers"].as_array().unwrap();
        assert_eq!(layers[2]["paint"]["asset"], "new");
        assert_eq!(layers[3]["paint"]["asset"], "left");
        for layer in &layers[1..] {
            let id = layer["id"].as_u64().unwrap() as u32;
            assert_eq!(layer["rect"], v.0[&id]["layer"]["rect"]);
        }
    }
    flow.finish_join()?;
    let v = draw(&flow, None);
    assert!(!v.0.contains_key(&REPLACEMENT));
    assert_eq!(v.0[&11]["layer"]["paint"]["asset"], "new");
    Ok(())
}

#[test]
fn move_and_exit_keep_the_direct_path() -> Result<()> {
    let mut flow = Flow::new(0, true);
    let a = stage::Actor::new("body".into(), 50, [0; 2]);
    let from = a.rect(0);
    flow.planes.insert(0, a);
    flow.edit(16).get_mut(&0).unwrap().offset[0] = 255;
    let mut v = View::default();
    planes(&mut v, &flow, Some(127), 0.);
    assert_eq!(v.0.len(), 1);
    assert_eq!(v.0[&19]["layer"]["rect"][0], json!(from[0] + 127.));
    assert_eq!(v.0[&19]["layer"]["opacity"], 255);
    flow.finish_join()?;
    flow.edit(16).clear();
    let mut v = View::default();
    planes(&mut v, &flow, Some(127), 0.);
    assert_eq!(v.0.len(), 1);
    assert_eq!(v.0[&19]["layer"]["opacity"], 128);
    Ok(())
}
