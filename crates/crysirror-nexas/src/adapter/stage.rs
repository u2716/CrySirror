// SPDX-License-Identifier: MPL-2.0
//! Stand receiver 0x6286a8, 0xe4 bytes per position. The actor's local
//! offset moves with its pose when two StandPos records exchange occupants.
use super::*;
use crysirror_scene::layer::Easing;
use serde_json::Value;

// Entry and exit jump tables at 0x4219d0 and 0x4222f0. Values outside
// 1..8 fall through to opacity only (including the native 20 and 100).
fn slide(style: i32, [w, h]: [u32; 2]) -> [i32; 2] {
    let x = (w / 16) as i32;
    let y = (h / 4) as i32;
    let diag = (w / 8) as i32;
    match style {
        1 => [-x, 0],
        2 => [x, 0],
        3 => [0, -y],
        4 => [0, y],
        5 => [-diag, -y],
        6 => [diag, -y],
        7 => [-diag, y],
        8 => [diag, y],
        _ => [0, 0],
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub anchor: [i32; 2],
    pub exit: bool,
}

impl Slot {
    fn point(self, local: [i32; 2]) -> Result<[i32; 2]> {
        Ok([
            self.anchor[0].checked_add(local[0]).context("stand x")?,
            self.anchor[1].checked_add(local[1]).context("stand y")?,
        ])
    }
}

pub(super) struct Show {
    index: i32,
    /// Motion of the sheet.
    pose: i32,
    pub id: i32,
    point: [i32; 2],
    delta: [i32; 2],
    local: [i32; 2],
    paint: screen::Paint,
    scale: i32,
    ms: u64,
    pub wait: bool,
}
impl Show {
    pub fn parse(op: u16, a: &[Argument], assets: &Assets) -> Result<(Self, String)> {
        let [id, index, x, y, scale, style, time, bg, angle, r, g, b] = if op == 288 || op == 292 {
            let [id, index, style, time, bg, angle, r, g, b] = if op == 288 {
                integer(a)?
            } else {
                let [id, index, angle, r, g, b] = integer(a)?;
                [id, index, 0, 0, 1, angle, r, g, b]
            };
            [id, index, 0, 0, 100, style, time, bg, angle, r, g, b]
        } else if op == 293 {
            let [id, index, x, y, scale, angle, r, g, b] = integer(a)?;
            [id, index, x, y, scale, 0, 0, 1, angle, r, g, b]
        } else {
            integer(a)?
        };
        let paint = screen::Paint::parse(angle, r, g, b)?;
        ensure!((1..=1600).contains(&scale), "invalid stand scale");
        let point = assets.slot(id)?.point([x, y])?;
        let name = assets
            .stands
            .get(index as usize)
            .context("bad NeXAS stand index")?
            .clone();
        Ok((
            Self {
                id,
                index,
                pose: assets.poses.get(index as usize).map_or(0, |&n| n.max(0)),
                point,
                paint,
                delta: slide(style, assets.canvas),
                local: [x, y],
                scale,
                ms: duration(time),
                wait: bg == 0,
            },
            name,
        ))
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Actor {
    index: i32,
    sprite: Sprite,
    local: [i32; 2],
    paint: screen::Paint,
    exit: bool,
}
impl Actor {
    fn busy(&self, track: u16) -> bool {
        match track {
            0 => {
                self.sprite.motion.is_some()
                    || self.sprite.pos.moving()
                    || self.sprite.tracks.busy()
            }
            1 => self.sprite.pos.moving(),
            2..=14 => self.sprite.tracks.active(track + 2),
            15 => self.sprite.remove,
            _ => false,
        }
    }
    fn draw(&mut self, out: &mut Vec<Value>) {
        let start = out.len();
        self.draw_parts(out);
        self.sprite.tracks.history(out, start);
    }
    fn draw_parts(&self, out: &mut Vec<Value>) {
        let sp = &self.sprite;
        let [x, y] = sp.pos.origin;
        for (rect, layer) in &sp.parts {
            let mut layer = layer.clone();
            let [a, b, w, h] = *rect;
            let tx = x.saturating_add(sp.pos.offset[0]);
            let ty = y.saturating_add(sp.pos.offset[1]);
            layer["rect"] = json!([
                tx.saturating_add(a.saturating_sub(x)),
                ty.saturating_add(b.saturating_sub(y)),
                w.max(1),
                h.max(1)
            ]);
            // Stand sheets store zero in the static part opacity. The slot
            // fade controls the PNG's own alpha; system SPMs use part opacity.
            layer["opacity"] = json!(sp.opacity);
            sp.tracks.apply(
                &mut layer,
                [a.saturating_sub(x), b.saturating_sub(y)],
                [w, h],
            );
            self.paint
                .apply(&mut layer, [x.saturating_sub(a), y.saturating_sub(b)]);
            sp.tracks.emit(layer, out);
        }
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Stage {
    active: BTreeMap<i32, Actor>,
    fading: BTreeMap<i32, Actor>,
}
impl Stage {
    pub fn layers(&self, id: i32) -> Result<Vec<Value>> {
        let actor = self.active.get(&id).context("missing stand for crop")?;
        let mut out = Vec::new();
        actor.draw_parts(&mut out);
        Ok(out)
    }

    pub fn query(&self, op: u16, id: i32, slot: Slot) -> Result<i32> {
        let axis = usize::from(op % 2 != 0);
        if matches!(op, 336 | 337) {
            return Ok(slot.anchor[axis]);
        }
        let Some(actor) = self.active.get(&id).filter(|a| !a.sprite.remove) else {
            return Ok(if op == 331 { -1 } else { 0 });
        };
        let sp = &actor.sprite;
        let (start, size) = sp.geometry(axis);
        Ok(match op {
            331 => actor.index,
            332 | 333 => slot.point(actor.local)?[axis].saturating_add(start),
            334 | 335 => sp.query(136 + axis as u16).saturating_add(start),
            338 | 339 => actor.local[axis],
            340 | 341 => size,
            342 => 1,
            _ => unreachable!(),
        })
    }

    pub fn install(&mut self, show: &Show, atlas: &Atlas, now: u64) -> Result<()> {
        let (frame, _) = atlas.sheet.sample(show.pose, 0)?;
        let mut sprite = Sprite::new(atlas, frame, show.point[0], show.point[1])?;
        sprite.tracks.pivot = Some([0, 0]);
        sprite.tracks.initial_scale(show.scale);
        if show.ms == 0 {
            sprite.opacity = 255;
        } else {
            sprite.fade(now, show.ms, 100)?;
            if show.delta != [0, 0] {
                sprite.pos.offset = show.delta;
                sprite
                    .pos
                    .move_to(now, show.ms, show.point, false, Easing::EaseOut)?;
            }
        }
        let actor = Actor {
            index: show.index,
            sprite,
            local: show.local,
            paint: show.paint.clone(),
            exit: false,
        };
        self.fading.remove(&show.id);
        if let Some(mut old) = self.active.insert(show.id, actor)
            && show.ms != 0
        {
            old.sprite.fade(now, show.ms, 0)?;
            old.sprite.remove = true;
            self.fading.insert(show.id, old);
        }
        Ok(())
    }
    pub fn moving(&self) -> bool {
        !self.fading.is_empty()
            || self
                .active
                .values()
                .any(|a| a.busy(0) || a.sprite.tracks.animating())
    }
    pub fn busy(&self, id: i32, track: u16) -> bool {
        self.active
            .iter()
            .any(|(&key, a)| (id < 0 || key == id) && a.busy(track))
            || matches!(track, 0 | 15) && self.fading.keys().any(|&k| id < 0 || k == id)
    }
    pub fn animate(&mut self, now: u64, seed: &mut u32) -> Result<()> {
        for actor in self.active.values_mut().chain(self.fading.values_mut()) {
            let sp = &mut actor.sprite;
            sp.pos.sample(now)?;
            if let Some(t) = &sp.motion {
                sp.opacity = t.sample(now).round() as u8;
                if t.complete(now) {
                    sp.motion = None;
                }
            }
            sp.tracks.position_busy = sp.pos.moving();
            sp.tracks.tick(now, seed)?;
        }
        self.active.retain(|_, a| {
            !(a.sprite.remove && a.sprite.motion.is_none() || a.exit && !a.sprite.pos.moving())
        });
        self.fading.retain(|_, a| a.sprite.motion.is_some());
        Ok(())
    }
    pub fn publish(&mut self, out: &mut Vec<Value>) {
        for a in self.fading.values_mut().chain(self.active.values_mut()) {
            a.draw(out);
        }
    }

    fn hide(&mut self, id: i32, now: u64, ms: u64, delta: [i32; 2]) -> Result<()> {
        self.fading.retain(|&k, _| id >= 0 && k != id);
        if ms == 0 {
            self.active.retain(|&k, _| id >= 0 && k != id);
        } else {
            for (&key, a) in &mut self.active {
                if id < 0 || key == id {
                    a.sprite.remove = true;
                    a.sprite.fade(now, ms, 0)?;
                    if delta != [0, 0] {
                        let p = &mut a.sprite.pos;
                        let target = std::array::from_fn(|i| {
                            p.origin[i]
                                .saturating_add(p.offset[i])
                                .saturating_add(delta[i])
                        });
                        p.move_to(now, ms, target, false, Easing::EaseOut)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn swap(&mut self, from: i32, to: i32, src: Slot, dst: Slot, now: u64, ms: u64) -> Result<()> {
        if from == to {
            return Ok(());
        }
        let left = self.active.remove(&from);
        let right = self.active.remove(&to);
        for (actor, key, pos) in [(left, to, dst), (right, from, src)] {
            if let Some(mut a) = actor {
                a.sprite.pos.go(now, ms, pos.point(a.local)?, false)?;
                a.exit = pos.exit;
                self.active.insert(key, a);
            }
        }
        Ok(())
    }
    pub fn command(
        &mut self,
        op: u16,
        a: &[Argument],
        now: u64,
        assets: &Assets,
    ) -> Result<Option<Wait>> {
        let (id, track, wait) = match op {
            290 | 294 => {
                let [id, mode, time, bg] = if op == 294 {
                    let [id, bg] = integer(a)?;
                    [id, 0, 0, bg]
                } else {
                    integer(a)?
                };
                self.hide(id, now, duration(time), slide(mode, assets.canvas))?;
                (id, 15, bg == 0)
            }
            291 => {
                let [from, to, time, bg] = integer(a)?;
                self.swap(
                    from,
                    to,
                    assets.slot(from)?,
                    assets.slot(to)?,
                    now,
                    duration(time),
                )?;
                (to, 1, bg == 0)
            }
            295 => {
                let [id, time, x, y, queue, wait] = integer(a)?;
                let point = assets.slot(id)?.point([x, y])?;
                if let Some(actor) = self.active.get_mut(&id) {
                    actor
                        .sprite
                        .pos
                        .go(now, duration(time), point, queue != 0)?;
                    actor.local = [x, y];
                }
                (id, 1, wait != 0)
            }
            296..=315 => {
                let (arg, args) = a.split_first().context("missing stand slot")?;
                let [id] = integer(std::slice::from_ref(arg))?;
                let Some(actor) = self.active.get_mut(&id) else {
                    return Ok(None);
                };
                let (track, wait) = actor.sprite.tracks.command(op, args, now)?;
                (id, track - 2, wait)
            }
            316..=330 => {
                let [id, policy] = integer(a)?;
                if policy != 0 {
                    let kind = op - 316;
                    for (&key, a) in &mut self.active {
                        if id < 0 || key == id {
                            a.sprite
                                .tracks
                                .barrier(if kind <= 1 { kind } else { kind + 2 })?;
                        }
                    }
                }
                (id, op - 316, policy == 0)
            }
            _ => bail!("unsupported stand command {op}"),
        };
        Ok((wait && self.busy(id, track)).then_some(Wait::StandMotion(id, track)))
    }
}

#[test]
fn entry_exit_and_swapping_preserve_local_coordinates() -> Result<()> {
    let mut d = b"SPM VER-2.00\0".to_vec();
    d.extend(1u32.to_le_bytes());
    d.extend([0; 44]);
    d.extend(1u32.to_le_bytes());
    d.extend(b"sheet.png\0");
    let atlas = Atlas {
        sheet: crate::spm::parse(&d)?,
        textures: vec![],
    };
    let mut stage = Stage::default();
    let mut seed = 1;
    let left = Slot {
        anchor: [100, 100],
        exit: false,
    };
    let right = Slot {
        anchor: [650, 100],
        exit: false,
    };
    for (id, pos, offset) in [(1, left, 7), (2, right, -4)] {
        let local = [offset, 0];
        let show = Show {
            index: id + 10,
            pose: 0,
            id,
            point: pos.point(local)?,
            local,
            delta: slide(7, [800, 600]),
            paint: Default::default(),
            scale: 100,
            ms: 100,
            wait: true,
        };
        stage.install(&show, &atlas, 0)?;
        assert_eq!(stage.active[&id].sprite.pos.offset, [-100, 150]);
    }
    assert_eq!(stage.query(331, 1, left)?, 11);
    assert_eq!(stage.query(332, 1, left)?, 107);
    assert_eq!(stage.query(334, 1, left)?, 7);
    assert_eq!(stage.query(336, 3, right)?, 650);
    assert_eq!(stage.query(338, 1, left)?, 7);
    assert_eq!(stage.query(342, 1, left)?, 1);
    assert_eq!(stage.query(331, 3, right)?, -1);
    stage.animate(100, &mut seed)?;
    assert!(!stage.moving());
    stage.swap(1, 2, left, right, 100, 100)?;
    assert!(stage.busy(-1, 1));
    stage.animate(200, &mut seed)?;
    assert_eq!(stage.active[&1].local, [-4, 0]);
    assert_eq!(stage.active[&2].sprite.pos.offset, [550, 0]);
    stage.hide(1, 200, 100, slide(8, [800, 600]))?;
    assert!(stage.busy(1, 15));
    stage.animate(300, &mut seed)?;
    assert!(!stage.busy(1, 15));
    assert!(stage.active.contains_key(&2));
    Ok(())
}

#[test]
fn a_figure_takes_the_pose_of_its_table_row() -> Result<()> {
    // Two poses of one sheet, each on its own page.
    let mut d = b"SPM VER-2.00\0".to_vec();
    d.extend(1u32.to_le_bytes());
    d.extend([0; 44]);
    d.extend(1u32.to_le_bytes());
    d.extend(b"a.png\0");
    let mut sheet = crate::spm::parse(&d)?;
    sheet.frames = [0, 1]
        .map(|texture| {
            vec![crate::spm::Part {
                rect: [0, 0, 10, 20],
                source: [0, 0, 10, 20],
                texture,
                alpha: 1.,
            }]
        })
        .into();
    let atlas = Atlas {
        sheet,
        textures: ["a.png", "b.png"]
            .map(|name| Some((name.to_owned(), [10, 20])))
            .into(),
    };
    let mut stage = Stage::default();
    let show = |pose| Show {
        index: 3,
        pose,
        id: 1,
        point: [0; 2],
        local: [0; 2],
        delta: [0; 2],
        paint: Default::default(),
        scale: 100,
        ms: 0,
        wait: false,
    };
    for (pose, page) in [(0, "a.png"), (1, "b.png")] {
        stage.install(&show(pose), &atlas, 0)?;
        let part = &stage.active[&1].sprite.parts[0].1;
        assert_eq!(part["paint"]["asset"], page);
    }
    assert!(stage.install(&show(2), &atlas, 0).is_err());
    Ok(())
}
