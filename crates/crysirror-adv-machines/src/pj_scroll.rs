// SPDX-License-Identifier: MPL-2.0
//! SF0001 scrolling controls. Keep logical coordinates separate from atlas
//! coordinates. A hidden history bar may be registered before its range exists.
use super::*;
use crate::{
    player::State,
    scene::{Layers, Scene},
};
use crysirror_core::service::{InputFrame, buttons};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Scrolls(BTreeMap<i32, Bar>);
#[derive(Clone, Default, Serialize, Deserialize)]
struct Bar {
    parts: Vec<Part>,
    axis: i32,
    travel: i32,
    range: [i32; 2],
    steps: [i32; 2],
    link: Option<u32>,
    #[serde(default)]
    target: Option<[i32; 2]>,
    #[serde(skip)]
    gain: Option<usize>,
    clip: Option<[i32; 4]>,
    value: i32,
    visible: bool,
    dragging: bool,
    #[serde(default)]
    hover: Option<usize>,
    #[serde(skip)]
    pointer: Option<[i32; 2]>,
    #[serde(default)]
    atlases: BTreeMap<usize, ButtonAtlas>,
}
#[derive(Clone, Serialize, Deserialize)]
struct ButtonAtlas {
    file: String,
    frames: Option<[[i32; 2]; 2]>,
    cue: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Part {
    graphic: u32,
    pos: [i32; 2],
    bounds: [i32; 4],
    action: i32,
    #[serde(default)]
    intrinsic: bool,
}
const fn slot(group: i32) -> i32 {
    // The menu allocator owns 45000..59000. Preserve the older ten IDs.
    if group < 10 {
        42000 + group * 256
    } else {
        59000 + (group - 10) * 256
    }
}

// Earlier tables reserve 255 buttons in addition to rail and thumb.
// Keep old save slot IDs, with just the last button outside the 256 stride.
const fn part_slot(group: i32, index: usize) -> i32 {
    if index == 256 {
        60537 + group
    } else {
        slot(group) + index as i32
    }
}

fn inside([x, y]: [i32; 2], [l, t, r, b]: [i32; 4]) -> bool {
    (l..=r).contains(&x) && (t..=b).contains(&y)
}
fn translated(r: [i32; 4], xy: [i32; 2]) -> [i32; 4] {
    std::array::from_fn(|i| r[i].saturating_add(xy[i % 2]))
}
impl Bar {
    fn coord(&self) -> usize {
        1 - (self.axis & 1) as usize
    }
    fn sign(&self) -> i64 {
        if self.axis < 2 { 1 } else { -1 }
    }
    fn position(&self, index: usize) -> [i32; 2] {
        let mut xy = self.parts[index].pos;
        let span = i64::from(self.range[1]) - i64::from(self.range[0]);
        if index == 1 && span > 0 {
            // LYRSADV 425710. Absolute set is not clamped like a button step.
            let delta =
                (i64::from(self.value) - i64::from(self.range[0])) * i64::from(self.travel) / span;
            let c = self.coord();
            xy[c] = (i64::from(xy[c]) + self.sign() * delta).clamp(-65536, 65536) as i32;
        }
        xy
    }
    fn hit(&self, index: usize, p: [i32; 2]) -> bool {
        let r = self.parts[index].bounds;
        inside(
            p,
            if index < 2 {
                translated(r, self.position(index))
            } else {
                r
            },
        )
    }
    fn update(&self, id: i32, scene: &mut Scene) {
        for i in 0..self.parts.len() {
            if self.parts[i].intrinsic {
                continue;
            }
            if let Some(sprite) = scene.sprites.get_mut(&part_slot(id, i)) {
                sprite.pose[..2].copy_from_slice(&self.position(i));
            }
        }
        scene.dirty = true;
    }
    // LYRSADV 425C90: focus belongs to one of the separate buttons
    // (+74h), never the rail or thumb. Leaving dispatches state 3 and
    // entering dispatches state 2, without writing the linked value.
    fn focus(&mut self, id: i32, index: Option<usize>, scene: &mut Scene) -> Option<String> {
        if index == self.hover {
            return None;
        }
        let old = self.hover;
        self.hover = index;
        for i in [old, index].into_iter().flatten() {
            if let Some(frames) = self.atlases.get(&i).and_then(|a| a.frames)
                && let Some(rect) = scene
                    .sprites
                    .get_mut(&part_slot(id, i))
                    .and_then(|sp| sp.crop.as_mut())
            {
                rect[..2].copy_from_slice(&frames[usize::from(index == Some(i))]);
                scene.dirty = true;
            }
        }
        self.atlases.get(&index?)?.cue.clone()
    }
    fn input(&mut self, p: [i32; 2], pressed: bool, held: bool) -> bool {
        if !held && !pressed {
            self.dragging = false;
            return false;
        }
        let [lo, hi] = self.range;
        if self.parts.len() < 2 || hi <= lo || self.travel <= 0 {
            return false;
        }
        if !self.dragging && (!pressed || self.clip.is_some_and(|r| !inside(p, r))) {
            return false;
        }
        if !self.dragging {
            for i in 2..self.parts.len() {
                if !self.hit(i, p) {
                    continue;
                }
                // 426b57, 426cf8. The two end buttons follow screen direction.
                self.value = match self.parts[i].action {
                    1 => self.value.saturating_add(self.steps[0]),
                    2 => self.value.saturating_sub(self.steps[0]),
                    3 => self.value.saturating_add(self.steps[1]),
                    4 => self.value.saturating_sub(self.steps[1]),
                    a @ (5 | 6) => {
                        if (a == 5) == (self.axis < 2) {
                            lo
                        } else {
                            hi
                        }
                    }
                    _ => return false,
                }
                .clamp(lo, hi);
                return true;
            }
            if !self.hit(1, p) && !self.hit(0, p) {
                return false;
            }
            self.dragging = true;
        }
        let k = self.coord();
        let thumb = &self.parts[1];
        let offset =
            (i64::from(p[k]) - i64::from(thumb.bounds[k + 2]) / 2 - i64::from(thumb.pos[k]))
                * self.sign();
        let distance = offset.clamp(0, i64::from(self.travel));
        self.value = (i64::from(lo)
            + distance * (i64::from(hi) - i64::from(lo)) / i64::from(self.travel))
            as i32;
        true
    }
}
impl Scrolls {
    fn button_slot(&self, key: i32) -> Option<(i32, usize)> {
        self.0.iter().find_map(|(&id, b)| {
            let offset = if key == part_slot(id, 256) {
                256
            } else {
                let n = key.checked_sub(slot(id))?;
                if n >= 256 {
                    return None;
                }
                usize::try_from(n).ok()?
            };
            (2..b.parts.len()).contains(&offset).then_some((id, offset))
        })
    }
    pub(crate) fn bind_animation(&mut self, key: i32, definition: Option<&str>) {
        let Some((id, i)) = self.button_slot(key) else {
            return;
        };
        let file = definition.and_then(|body| {
            body.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("anime"))
                .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
                .filter(|v| !v.is_empty())
        });
        let atlases = &mut self.0.get_mut(&id).unwrap().atlases;
        if let Some(file) = file {
            atlases.insert(
                i,
                ButtonAtlas {
                    file: file.into(),
                    frames: None,
                    cue: None,
                },
            );
        } else {
            atlases.remove(&i);
        }
    }
    pub(crate) fn animation(&self, key: i32) -> Option<&str> {
        let (id, i) = self.button_slot(key)?;
        Some(&self.0.get(&id)?.atlases.get(&i)?.file)
    }
    pub(crate) fn publish(
        &mut self,
        key: i32,
        size: [i32; 2],
        crop: Option<[i32; 4]>,
        frames: [[i32; 2]; 2],
        cues: crate::pj_buttons::Images,
    ) -> Result<()> {
        let (id, i) = self.button_slot(key).context("missing scrollbar button")?;
        let [_, _, w, h] = crop.context("scrollbar atlas needs a rectangle")?;
        ensure!(
            w > 0
                && h > 0
                && frames.iter().all(|[x, y]| *x >= 0
                    && *y >= 0
                    && i64::from(*x) + i64::from(w) <= i64::from(size[0])
                    && i64::from(*y) + i64::from(h) <= i64::from(size[1])),
            "scrollbar frame outside atlas"
        );
        let a = self
            .0
            .get_mut(&id)
            .and_then(|b| b.atlases.get_mut(&i))
            .context("missing scrollbar atlas")?;
        a.frames = Some(frames);
        a.cue = cues.states[1].cue.clone();
        Ok(())
    }
    pub(crate) fn release_hover(&mut self, scene: &mut Scene, legacy: bool) {
        // tsadv 40712E visits only groups 0..9 (41EED0). LYRSADV
        // 4299D0 visits the active controllers, including extended IDs.
        for (&id, b) in &mut self.0 {
            if b.visible && b.hover.is_some() && (!legacy || id < 10) {
                // tsadv 41E484 latches the thumb grab with the mouse
                // and thumb origins. 41EEE0 clears it only for a focused
                // button. LYRSADV 425C90 leaves the drag latch alone.
                if legacy {
                    b.dragging = false;
                }
                let _ = b.focus(id, None, scene);
            }
        }
    }

    pub fn valid(&self) -> bool {
        self.0.iter().all(|(&id, b)| {
            (0..16).contains(&id)
                && (0..4).contains(&b.axis)
                && b.parts.len() <= 257
                && b.hover.is_none_or(|i| (2..b.parts.len()).contains(&i))
                && b.atlases.iter().all(|(i, a)| {
                    (2..b.parts.len()).contains(i)
                        && !a.file.is_empty()
                        && a.file.len() <= 512
                        && a.frames
                            .is_none_or(|f| f.iter().flatten().all(|n| (0..=16384).contains(n)))
                })
                && (b.parts.is_empty() || b.parts.len() >= 2)
                && b.parts
                    .iter()
                    .all(|x| x.pos.iter().all(|n| n.unsigned_abs() <= 65536))
        })
    }
    pub fn clear(&mut self, id: i32, extended: bool, scene: &mut Scene) {
        let count = if extended { 16 } else { 10 };
        for group in 0..count {
            if group == id || id as u32 >= count as u32 {
                if let Some(b) = self.0.remove(&group) {
                    for i in 0..b.parts.len() {
                        scene.remove(part_slot(group, i));
                    }
                }
            }
        }
    }
    pub fn rail(&mut self, id: i32, a: [i32; 23], scene: &mut Scene) -> Result<()> {
        ensure!(
            (0..16).contains(&id) && (0..4).contains(&a[20]),
            "invalid scrollbar group or orientation"
        );
        let mut parts = vec![];
        for i in 0..2 {
            let j = 3 + 6 * i;
            parts.push(Part {
                graphic: a[1 + i] as u32,
                pos: [a[j], a[j + 1]],
                bounds: [a[j + 2], a[j + 3], a[j + 4], a[j + 5]],
                action: 0,
                intrinsic: false,
            });
        }
        let bar = self.0.entry(id).or_default();
        parts.extend(bar.parts.drain(..).skip(2));
        bar.parts = parts;
        bar.axis = a[20];
        bar.travel = a[15];
        bar.range = [a[16], a[17]];
        bar.value = a[16];
        bar.steps = [a[18], a[19]];
        bar.link = (a[21] & 255 == 1).then_some(a[22] as u32);
        bar.target = (2..=8)
            .contains(&(a[21] & 255))
            .then_some([a[21] & 255, a[22]]);
        bar.dragging = false;
        for i in 0..2 {
            scene.remove(slot(id) + i);
        }
        Ok(())
    }
    // 424c37 stops at FD; 41e3e8 and 415807 at FF. Excess controls
    // are released by the native add routine without changing the group.
    pub fn accepts_button(&self, id: i32, extended: bool) -> bool {
        self.0
            .get(&id)
            .is_some_and(|b| b.parts.len() < if extended { 255 } else { 257 })
    }
    pub fn button(&mut self, id: i32, a: [i32; 8]) -> Result<()> {
        ensure!((0..16).contains(&id), "invalid scrollbar group");
        let bar = self.0.entry(id).or_default();
        if bar.parts.is_empty() {
            for _ in 0..2 {
                bar.parts.push(Part {
                    graphic: 0,
                    pos: [0; 2],
                    bounds: [0; 4],
                    action: 0,
                    intrinsic: false,
                });
            }
        }
        ensure!(bar.parts.len() < 257, "scrollbar button budget");
        bar.parts.push(Part {
            graphic: a[0] as u32,
            pos: [a[1], a[2]],
            bounds: [a[3], a[4], a[5], a[6]],
            action: a[7],
            intrinsic: false,
        });
        Ok(())
    }
    // LYRSADV 4242e0 and 424b10 use the loaded graphic for all geometry
    // omitted by the short forms. Resolve it once, after the host reports size.
    pub fn intrinsic(&mut self, id: i32, button: bool) {
        let b = self.0.get_mut(&id).unwrap();
        if button {
            b.parts.last_mut().unwrap().intrinsic = true;
        } else {
            b.parts[0].intrinsic = true;
            b.parts[1].intrinsic = true;
        }
    }
    pub fn native_position(&self, key: i32) -> bool {
        self.0.iter().any(|(&id, b)| {
            let offset = key - slot(id);
            let index = if key == part_slot(id, 256) {
                256
            } else if (0..256).contains(&offset) {
                offset as usize
            } else {
                return false;
            };
            b.parts.get(index).is_some_and(|p| p.intrinsic)
        })
    }
    pub fn prepare(&mut self, scene: &mut Scene) -> Result<()> {
        for (&id, b) in &mut self.0 {
            if !b.visible {
                continue;
            }
            let mut changed = false;
            for i in 0..b.parts.len() {
                if !b.parts[i].intrinsic {
                    continue;
                }
                let key = part_slot(id, i);
                if !scene.pictures.contains_key(&key) {
                    break;
                }
                let sp = scene
                    .sprites
                    .get(&key)
                    .context("missing scrollbar sprite")?;
                let [w, h] = sp
                    .crop
                    .map(|[_, _, w, h]| [w, h])
                    .or(sp.size)
                    .context("scrollbar size unavailable")?;
                ensure!(
                    (1..=65536).contains(&w) && (1..=65536).contains(&h),
                    "invalid scrollbar dimensions"
                );
                let mut pos = std::array::from_fn(|k| sp.pose[k].saturating_add(b.parts[i].pos[k]));
                if i == 1 {
                    let rail = &b.parts[0];
                    let d = [
                        rail.bounds[2].saturating_sub(w),
                        rail.bounds[3].saturating_sub(h),
                    ];
                    let c = b.coord();
                    b.travel = d[c];
                    pos = rail.pos;
                    if b.axis >= 2 {
                        pos[c] = pos[c].saturating_add(d[c]);
                    }
                    pos[1 - c] = pos[1 - c].saturating_add(d[1 - c] / 2);
                }
                ensure!(
                    pos.iter().all(|x| x.unsigned_abs() <= 65536),
                    "scrollbar position out of bounds"
                );
                let p = &mut b.parts[i];
                p.pos = pos;
                p.bounds = if i >= 2 {
                    translated([0, 0, w, h], pos)
                } else {
                    [0, 0, w, h]
                };
                p.intrinsic = false;
                changed = true;
            }
            if changed {
                b.update(id, scene);
            }
        }
        Ok(())
    }
    pub fn take_gain(&mut self) -> Option<usize> {
        self.0.values_mut().find_map(|b| b.gain.take())
    }
    pub fn show(&mut self, id: i32, on: bool, scene: &mut Scene) {
        if let Some(b) = self.0.get_mut(&id) {
            if !on {
                b.hover = None;
                b.pointer = None;
                b.atlases.clear();
            }
            b.visible = on;
            b.dragging = false;
            if !on {
                for i in 0..b.parts.len() {
                    scene.remove(part_slot(id, i));
                }
            }
            scene.dirty = true;
        }
    }
    pub fn range(&self, id: i32) -> [i32; 2] {
        self.0.get(&id).map(|b| b.range).unwrap_or_default()
    }
    pub fn visible(&self, id: i32) -> Option<bool> {
        self.0.get(&id).map(|b| b.visible)
    }
    pub fn set(&mut self, id: i32, n: i32, scene: &mut Scene) {
        if let Some(b) = self.0.get_mut(&id) {
            b.value = n;
            b.update(id, scene);
        }
    }
    pub fn clip(&mut self, id: i32, r: [i32; 4]) {
        if let Some(b) = self.0.get_mut(&id) {
            b.clip = Some(r);
        }
    }
    pub fn translate(
        &mut self,
        id: i32,
        delta: [i32; 2],
        scene: &mut Scene,
    ) -> Result<Option<bool>> {
        let Some(b) = self.0.get_mut(&id) else {
            return Ok(None);
        };
        if b.parts.len() < 2 || b.parts[0].graphic == 0 {
            return Ok(Some(false));
        }
        for (i, part) in b.parts.iter_mut().enumerate() {
            for (n, d) in part.pos.iter_mut().zip(delta) {
                *n = n.saturating_add(d);
                ensure!(
                    n.unsigned_abs() <= 65536,
                    "scrollbar position out of bounds"
                );
            }
            if i >= 2 {
                part.bounds = translated(part.bounds, delta);
            }
        }
        b.update(id, scene);
        Ok(Some(true))
    }
    pub fn input(s: &mut State, f: &InputFrame, keys: u64) -> Result<u64> {
        let left = buttons::MOUSE_LEFT;
        let p = [f.pointer_x, f.pointer_y];
        for (&id, b) in s.pj.scrolls.0.iter_mut().rev() {
            if b.visible && (b.pointer.replace(p) != Some(p) || keys & left != 0) && !b.dragging {
                let hit = if b.clip.is_some_and(|r| !inside(p, r)) {
                    None
                } else {
                    (2..b.parts.len()).find(|&i| !b.parts[i].intrinsic && b.hit(i, p))
                };
                if let Some(cue) = b.focus(id, hit, &mut s.scene) {
                    s.pj.groups.cue = Some(cue);
                }
            }
            if b.visible
                && b.input(
                    [f.pointer_x, f.pointer_y],
                    keys & left != 0,
                    f.buttons_down & left != 0,
                )
            {
                b.update(id, &mut s.scene);
                let link = b.link.map(|key| (key, b.value & 0xffffff));
                if let Some([mode, target]) = b.target {
                    let (axis, n) = (b.axis, b.value);
                    let bus = s.pj.scroll_target(&mut s.scene, mode, target, axis, n)?;
                    s.pj.scrolls.0.get_mut(&id).unwrap().gain = bus;
                }
                if let Some((key, n)) = link {
                    s.put(key, n)?;
                }
                return Ok(keys & !left);
            }
        }
        Ok(keys)
    }
    pub fn pending(&self, scene: &Scene) -> Option<(i32, u32, [i32; 2])> {
        for (&id, b) in &self.0 {
            if !b.visible {
                continue;
            }
            for (i, part) in b.parts.iter().enumerate() {
                let key = part_slot(id, i);
                if part.graphic != 0 && !scene.pictures.contains_key(&key) {
                    return Some((key, part.graphic, b.position(i)));
                }
            }
        }
        None
    }
    pub fn decorate(&self, layers: &mut Layers) {
        for (&id, b) in &self.0 {
            let Some([left, top, right, bottom]) = b.clip else {
                continue;
            };
            for i in 0..b.parts.len() {
                let key = 100002 + part_slot(id, i) as u32;
                let Some(layer) = layers.get_mut(&key) else {
                    continue;
                };
                let [x, y, w, h] = std::array::from_fn(|j| layer["rect"][j].as_i64().unwrap_or(0));
                let (l, t, r, d) = (
                    x.max(left as i64),
                    y.max(top as i64),
                    (x + w).min(right as i64),
                    (y + h).min(bottom as i64),
                );
                if r <= l || d <= t {
                    layers.remove(&key);
                    continue;
                }
                let [u, v, a, c] = std::array::from_fn(|j| {
                    layer["uv"][j]
                        .as_f64()
                        .unwrap_or(if j < 2 { 0. } else { 1. })
                });
                let (du, dv) = ((a - u) / w as f64, (c - v) / h as f64);
                layer["rect"] = json!([l, t, r - l, d - t]);
                layer["uv"] = json!([
                    u + (l - x) as f64 * du,
                    v + (t - y) as f64 * dv,
                    u + (r - x) as f64 * du,
                    v + (d - y) as f64 * dv
                ]);
            }
        }
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;

    #[test]
    fn legacy_release_resets_only_a_focused_bars_grab() -> Result<()> {
        for (legacy, focused, dragging) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
        ] {
            let mut state = State::default();
            let bars = &mut state.pj.scrolls;
            bars.rail(0, [0; 23], &mut state.scene)?;
            bars.button(0, [3, 10, 10, 10, 10, 25, 25, 1])?;
            bars.show(0, true, &mut state.scene);
            let bar = bars.0.get_mut(&0).unwrap();
            bar.hover = focused.then_some(2);
            bar.dragging = true;
            bars.release_hover(&mut state.scene, legacy);
            assert_eq!(bars.0[&0].hover, None);
            assert_eq!(bars.0[&0].dragging, dragging);
            assert!(bars.0[&0].visible);
        }
        Ok(())
    }
}
