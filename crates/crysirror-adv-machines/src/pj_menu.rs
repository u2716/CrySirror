// SPDX-License-Identifier: MPL-2.0
//! SF0001 menu groups. A group can be just a table of keyboard accelerators.
//! Graphics, when present, are ordinary PJADV picture slots in the shared scene.
use super::object_anim::menu_tracks::Program;
use super::*;
use crate::scene::{Layers, Scene};
use crysirror_core::service::{InputFrame, buttons};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Menus {
    groups: BTreeMap<i32, Menu>,
    #[serde(default)]
    animations: BTreeMap<i32, MenuAnimation>,
    open: Vec<i32>,
    interrupted: Vec<Interrupt>,
    canvas: [i32; 2],
}

// 41D456 reads six ANM2 entry points (including initialization). Event
// dispatch at 420440 uses a distinct entry for leaving and pressing. In
// particular a press cannot be inferred from either of the first two crops.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Change {
    End,
    Crop([i32; 2]),
    Visible(bool),
}

#[derive(Clone, Serialize, Deserialize)]
enum MenuAnimation {
    Object,
    Atlas { entries: [Change; 6], visible: bool },
    Sequence(Box<Program>),
    // Resolved by the existing ButtonImages worker for full-image blits.
    Images(Option<Box<crate::pj_buttons::Images>>),
}

fn atlas(data: &[u8]) -> Result<MenuAnimation> {
    ensure!(data.starts_with(b"ANM2"), "expected ANM2 menu atlas");
    let count = word(data, 4)? as usize;
    ensure!(count <= 16, "menu animation resource count");
    let mut entries = [Change::End; 6];
    for (i, entry) in entries.iter_mut().enumerate() {
        let start = word(data, 8 + i * 4)? as usize;
        let end = if i == 5 {
            data.len()
        } else {
            word(data, 12 + i * 4)? as usize
        };
        ensure!(
            start >= 32 + count * 32
                && start < end
                && end <= data.len()
                && start % 4 == 0
                && end % 4 == 0,
            "invalid menu animation state {i}"
        );
        let body = &data[start..end];
        let (change, used) = match word(body, 0)? {
            0 => (Change::End, 4),
            // 41F62C and 41F6D5 update the visibility bit / sheet origin.
            23 => (Change::Visible(word(body, 4)? != 0), 8),
            26 => {
                let xy = [word(body, 4)?, word(body, 8)?];
                ensure!(xy.iter().all(|&v| v < 16384), "invalid menu atlas origin");
                (Change::Crop(xy.map(|v| v as i32)), 12)
            }
            op => bail!("unsupported menu ANM2 state {i} instruction {op}"),
        };
        ensure!(
            body[used..].iter().all(|&x| x == 0),
            "unsupported menu ANM2 command sequence in state {i}"
        );
        *entry = change;
    }
    Ok(MenuAnimation::Atlas {
        entries,
        visible: true,
    })
}

// 4385D7 passes esp+38 to 441B00. 4386B0 reads count at esp+1658,
// 4386DE..4387B1 walks esp+DC in 70h strides. Each enabled slot loads
// its own program at +21h, regardless of the graphic's drawing group.
// Keep these properties local to menus: ordinary image and script button
// consumers of the same definition have separate activation semantics.
pub(super) fn compiled_menu(entry: &[u8], def: &mut String) -> Result<()> {
    let n = word(entry, 5664)? as usize;
    if entry[164] == 0
        || n == 0
        || !entry[197..229]
            .split(|b| *b == 0)
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .ends_with(b".bnm")
    {
        return Ok(());
    }
    ensure!(n <= 10, "invalid compiled menu track count");
    for j in 0..n {
        let at = 164 + j * 112;
        if entry[at] == 0 {
            continue;
        }
        let name = sjis(&entry[at + 33..at + 65])?;
        ensure!(
            !name.contains(['\r', '\n', ';']) && !name.is_empty(),
            "invalid compiled menu track"
        );
        def.push_str(&format!("\nmenuanime={name}"));
    }
    let [x, y, px, py] =
        [5620, 5624, 5628, 5632].map(|i| f32::from_le_bytes(entry[i..i + 4].try_into().unwrap()));
    ensure!(
        [x, y, px, py].iter().all(|v| v.is_finite()),
        "invalid menu position"
    );
    def.push_str(&format!(
        "\nmenux={}\nmenuy={}\nmenupivot={px},{py}",
        x as i32, y as i32
    ));
    let [u, v, w, h] =
        [5704, 5708, 5712, 5716].map(|i| i32::from_le_bytes(entry[i..i + 4].try_into().unwrap()));
    if w > 0 && h > 0 {
        def.push_str(&format!("\nmenurect={u},{v},{w},{h}"));
    }
    // 438B80 selects the initial (unclamped) alpha when bit 20h is set.
    if word(entry, 20)? & 32 != 0 {
        def.push_str(&format!("\nmenualpha={}", word(entry, 5656)? as i32));
    }
    Ok(())
}

fn programs(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .filter_map(|s| s.strip_prefix("menuanime="))
        .chain(field(body, "anime"))
}

fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
        .filter(|v| !v.is_empty())
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Menu {
    backdrop: Option<i32>,
    mode: i32,
    direction: i32,
    edges: [i32; 2],
    items: BTreeMap<u8, Item>,
    keys: BTreeMap<i32, u8>,
    suspended: bool,
    full: bool,
    focus: Option<u8>,
    child: Option<(u8, i32)>,
    origin: [i32; 2],
    // The native dock moves in five updates, with a final residual correction.
    slide: Option<([i32; 2], u8)>,
    expanded: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Item {
    slot: Option<i32>,
    bounds: [i32; 4],
    modes: i32,
    key: i32,
    enabled: bool,
    action: Action,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Action {
    Call(u32),
    Accelerator(u32),
    Toggle { on: u32, off: u32, checked: bool },
    Submenu(i32),
}

#[derive(Clone, Serialize, Deserialize)]
struct Interrupt {
    depth: usize,
    waiting: bool,
    #[serde(default)]
    timeout: Option<u32>,
    delay: u32,
    skippable: bool,
    typing: Option<(u32, u32, u32)>,
    polling: bool,
    choosing: bool,
}

fn dimensions(scene: &Scene, slot: i32) -> Result<[i32; 2]> {
    let sprite = scene.sprites.get(&slot).context("missing menu image")?;
    sprite
        .crop
        .map(|[_, _, w, h]| [w, h])
        .or(sprite.size)
        .context("menu image dimensions not resolved")
}

impl Menu {
    fn slots(&self) -> impl Iterator<Item = i32> + '_ {
        self.backdrop
            .into_iter()
            .chain(self.items.values().filter_map(|v| v.slot))
    }

    // 427120 -> 457D00 stores into a single array indexed by VK, in slot order.
    // The keyboard map doesn't test the windowed/fullscreen graphics mask.
    fn bindings(&mut self) {
        self.keys.clear();
        if !self.suspended {
            for (&index, entry) in &self.items {
                if entry.enabled && (1..=255).contains(&entry.key) {
                    self.keys.insert(entry.key, index);
                }
            }
        }
    }

    fn visible(&self, item: &Item) -> bool {
        item.enabled && item.modes & if self.full { 1 } else { 2 } != 0
    }

    fn docked(&self) -> bool {
        self.full && self.mode == 0 && self.direction & 0x10000 != 0
    }

    fn position(&mut self, scene: &Scene, canvas: [i32; 2]) -> Result<()> {
        let Some(slot) = self.backdrop else {
            return Ok(());
        };
        let image = scene
            .sprites
            .get(&slot)
            .context("missing menu background")?;
        self.origin = [image.pose[0], image.pose[1]];
        if self.mode == 0 && self.direction != 0 {
            // 426FB7..4270EF anchors the background to the selected screen edge.
            let [w, h] = dimensions(scene, slot)?;
            let hidden = self.direction & 0x10000 != 0;
            self.origin = match self.direction & 0xffff {
                1 => [0, if hidden { -h } else { 0 }],
                2 => [0, if hidden { canvas[1] } else { canvas[1] - h }],
                3 => [if hidden { -w } else { 0 }, 0],
                4 => [if hidden { canvas[0] } else { canvas[0] - w }, 0],
                _ => self.origin,
            };
        }
        Ok(())
    }

    fn hit(&self, point: [i32; 2]) -> Option<u8> {
        if self.suspended
            || self.backdrop.is_none()
            || self.slide.is_some()
            || (self.docked() && !self.expanded)
        {
            return None;
        }
        let [x, y] = std::array::from_fn(|i| point[i].saturating_sub(self.origin[i]));
        self.items.iter().find_map(|(&index, item)| {
            let [l, t, r, b] = item.bounds;
            (item.slot.is_some()
                && self.visible(item)
                && (l..r).contains(&x)
                && (t..b).contains(&y))
            .then_some(index)
        })
    }

    fn edge(&mut self, scene: &mut Scene, [x, y]: [i32; 2]) -> Result<()> {
        let Some(slot) = self.backdrop else {
            return Ok(());
        };
        if !self.docked() || self.suspended || self.slide.is_some() || self.child.is_some() {
            return Ok(());
        }
        // 427351 and 42727B build different trigger rectangles for opening
        // and closing. Their operands are screen coordinates, not widths.
        let [open, close] = self.edges;
        let [w, h] = dimensions(scene, slot)?;
        let (enter, leave, delta) = match self.direction & 0xffff {
            1 => (y < open, y >= close, [0, h]),
            2 => (y >= open, y < close, [0, -h]),
            3 => (x < open, x >= close, [w, 0]),
            4 => (x >= open, x < close, [-w, 0]),
            _ => return Ok(()),
        };
        if enter && !self.expanded {
            self.expanded = true;
            self.slide = Some((delta, 5));
        } else if leave && self.expanded {
            self.retract(scene)?;
        }
        Ok(())
    }

    fn retract(&mut self, scene: &mut Scene) -> Result<()> {
        if self.expanded {
            if let Some(slot) = self.backdrop {
                let [w, h] = dimensions(scene, slot)?;
                let delta = match self.direction & 0xffff {
                    1 => [0, -h],
                    2 => [0, h],
                    3 => [-w, 0],
                    4 => [w, 0],
                    _ => [0, 0],
                };
                self.origin = std::array::from_fn(|i| self.origin[i].saturating_add(delta[i]));
                scene.dirty = true;
            }
            self.expanded = false;
            self.slide = None;
        }
        Ok(())
    }
}

impl Menus {
    pub(crate) fn animated(&self, slot: i32) -> bool {
        matches!(self.animations.get(&slot), Some(MenuAnimation::Images(_)))
    }

    pub(crate) fn publish_images(
        &mut self,
        scene: &mut Scene,
        slot: i32,
        images: crate::pj_buttons::Images,
    ) -> Result<()> {
        let Some(MenuAnimation::Images(target)) = self.animations.get_mut(&slot) else {
            bail!("missing menu animation destination");
        };
        *target = Some(Box::new(images));
        self.change(scene, slot, 1)?;
        Ok(())
    }

    fn dispatch(s: &mut State, slot: i32, entry: usize) -> Result<()> {
        if matches!(
            s.pj.menus.animations.get(&slot),
            Some(MenuAnimation::Sequence(_))
        ) {
            // Temporarily detach the program while the object scheduler
            // takes ownership of its active cursor, including fork tracks.
            let Some(MenuAnimation::Sequence(mut p)) = s.pj.menus.animations.remove(&slot) else {
                unreachable!()
            };
            let result = p.play(s, slot, entry);
            s.pj.menus
                .animations
                .insert(slot, MenuAnimation::Sequence(p));
            return result;
        }
        let entry = if entry >= 6 { entry - 5 } else { entry };
        if let Some(cue) = s.pj.menus.change(&mut s.scene, slot, entry)? {
            s.pj.groups.cue = Some(cue);
        }
        Ok(())
    }

    fn change(&mut self, scene: &mut Scene, slot: i32, entry: usize) -> Result<Option<String>> {
        match self.animations.get_mut(&slot) {
            Some(MenuAnimation::Atlas { entries, visible }) => {
                match entries[entry] {
                    Change::End => return Ok(None),
                    Change::Visible(on) => *visible = on,
                    Change::Crop([x, y]) => {
                        let sprite = scene
                            .sprites
                            .get_mut(&slot)
                            .context("missing menu sprite")?;
                        let crop = sprite
                            .crop
                            .as_mut()
                            .context("missing menu atlas rectangle")?;
                        if let Some([w, h]) = sprite.size {
                            ensure!(
                                x >= 0
                                    && y >= 0
                                    && i64::from(x) + i64::from(crop[2]) <= i64::from(w)
                                    && i64::from(y) + i64::from(crop[3]) <= i64::from(h),
                                "menu animation frame outside atlas"
                            );
                        }
                        crop[..2].copy_from_slice(&[x, y]);
                    }
                }
                scene.dirty = true;
            }
            Some(MenuAnimation::Images(Some(images))) if entry != 0 => {
                let visual = &images.states[entry - 1];
                if let Some(name) = &visual.image {
                    scene.pictures.insert(slot, name.clone());
                    scene.dirty = true;
                }
                return Ok(visual.cue.clone());
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn drop_choice_wait(&mut self) {
        if let Some(v) = self.interrupted.iter_mut().rev().find(|x| x.choosing) {
            v.choosing = false;
        }
    }
    pub(super) fn has_choice_wait(&self) -> bool {
        self.interrupted.iter().any(|v| v.choosing)
    }
    pub fn valid(&self) -> bool {
        let mut slots = BTreeSet::new();
        let mut bytes = 0usize;
        self.groups.len() <= 256
            && self.open.len() <= self.groups.len()
            && self
                .open
                .iter()
                .enumerate()
                .all(|(i, k)| self.groups.contains_key(k) && !self.open[..i].contains(k))
            && self.canvas.iter().all(|n| (0..=65536).contains(n))
            && self.interrupted.len() <= 256
            && self
                .interrupted
                .iter()
                .all(|v| (1..=256).contains(&v.depth))
            && self.groups.values().all(|m| {
                m.slots()
                    .all(|slot| (45000..59000).contains(&slot) && slots.insert(slot))
                    && m.keys
                        .iter()
                        .all(|(k, i)| (1..=255).contains(k) && m.items.contains_key(i))
                    && m.origin.iter().all(|n| n.unsigned_abs() <= 131072)
                    && m.slide.is_none_or(|(d, n)| {
                        (1..=5).contains(&n) && d.iter().all(|v| v.unsigned_abs() <= 16384)
                    })
                    && m.child.is_none_or(|(i, k)| {
                        m.items.contains_key(&i) && self.groups.contains_key(&k)
                    })
            })
            && self.animations.iter().all(|(slot, anim)| {
                slots.contains(slot)
                    && match anim {
                        MenuAnimation::Sequence(p) => {
                            bytes = bytes.saturating_add(p.bytes());
                            bytes <= 8 << 20 && p.check().is_ok()
                        }
                        _ => true,
                    }
            })
    }

    pub fn decorate(&self, layers: &mut Layers) {
        for (&id, menu) in &self.groups {
            let depth = self.open.iter().position(|&v| v == id);
            let mut place = |slot: i32, visible: bool, index: i32| {
                let key = 100002 + slot as u32;
                let hidden = matches!(
                    self.animations.get(&slot),
                    Some(MenuAnimation::Atlas { visible: false, .. })
                );
                let Some(order) = depth.filter(|_| visible && !hidden) else {
                    // Keep a hidden root for Objects::decorate to propagate
                    // invisibility to attached graphics on a closed menu.
                    if matches!(self.animations.get(&slot), Some(MenuAnimation::Sequence(_))) {
                        if let Some(l) = layers.get_mut(&key) {
                            l["visible"] = false.into();
                        }
                    } else {
                        layers.remove(&key);
                    }
                    return;
                };
                if let Some(layer) = layers.get_mut(&key) {
                    for axis in 0..2 {
                        let local = if index < 0 {
                            0
                        } else {
                            layer["rect"][axis].as_i64().unwrap_or_default()
                        };
                        layer["rect"][axis] = (local + i64::from(menu.origin[axis])).into();
                    }
                    layer["order"] = serde_json::json!([45000 + order, index + 1]);
                }
            };
            if let Some(panel) = menu.backdrop {
                place(panel, true, -1);
            }
            for (&i, item) in &menu.items {
                if let Some(slot) = item.slot {
                    place(
                        slot,
                        menu.backdrop.is_some() && menu.visible(item),
                        i as i32,
                    );
                }
            }
        }
    }

    pub fn advance(&mut self, scene: &mut Scene, _dt: u32) -> Result<()> {
        // An ANM1 program can release its own graphic (19). Drop the
        // reference before the slot can be reused by a different group.
        self.animations.retain(|slot, anim| {
            if !matches!(anim, MenuAnimation::Object) || scene.sprites.contains_key(slot) {
                return true;
            }
            for m in self.groups.values_mut() {
                if m.backdrop == Some(*slot) {
                    m.backdrop = None;
                    m.slide = None;
                }
                for item in m.items.values_mut() {
                    if item.slot == Some(*slot) {
                        item.slot = None;
                    }
                }
            }
            false
        });
        // 427B80/427BE0 use a frame counter rather than elapsed milliseconds.
        for m in self.groups.values_mut() {
            let Some((delta, remaining)) = m.slide else {
                continue;
            };
            ensure!((1..=5).contains(&remaining), "invalid PJADV menu motion");
            let step = delta[0].max(delta[1]) / 5 + 1;
            for (pos, d) in m.origin.iter_mut().zip(delta) {
                if d != 0 {
                    *pos = pos.saturating_add(if remaining == 1 { d - step * 4 } else { step });
                }
            }
            m.slide = (remaining > 1).then_some((delta, remaining - 1));
            scene.dirty = true;
        }
        Ok(())
    }

    fn close(&mut self, id: i32) {
        let mut next = Some(id);
        while let Some(id) = next {
            self.open.retain(|&v| v != id);
            let Some(m) = self.groups.get_mut(&id) else {
                break;
            };
            m.keys.clear();
            m.focus = None;
            next = m.child.take().map(|(_, child)| child);
        }
        for m in self.groups.values_mut() {
            if m.child.is_some_and(|(_, k)| k == id) {
                m.child = None;
            }
        }
    }

    fn reset(&mut self, id: i32) -> Result<Vec<i32>> {
        // 40D44D destroys all for -1; otherwise it creates a fresh empty
        // group immediately, so an item can follow without a background.
        let mut removed = Vec::new();
        if id == -1 {
            removed.extend(self.groups.values().flat_map(Menu::slots));
            self.groups.clear();
            self.open.clear();
        } else {
            self.close(id);
            ensure!(
                self.groups.len() < 256 || self.groups.contains_key(&id),
                "PJADV menu budget"
            );
            if let Some(old) = self.groups.insert(id, Menu::default()) {
                removed.extend(old.slots());
            }
        }
        Ok(removed)
    }

    fn show(&mut self, id: i32, full: bool, scene: &Scene) -> Result<()> {
        let Some(menu) = self.groups.get_mut(&id) else {
            return Ok(());
        };
        if !self.open.contains(&id) {
            menu.full = full;
            menu.suspended = false;
            menu.position(scene, self.canvas)?;
            menu.bindings();
            self.open.push(id);
        }
        Ok(())
    }

    fn suspend(&mut self, id: i32, stop: bool) {
        if stop && let Some(child) = self.groups.get(&id).and_then(|m| m.child) {
            self.close(child.1);
        }
        if let Some(m) = self.groups.get_mut(&id) {
            m.suspended = stop;
            if self.open.contains(&id) {
                m.bindings();
            }
        }
    }

    fn submenu(&mut self, id: i32, index: u8, child: i32, scene: &Scene) -> Result<()> {
        let parent = &self.groups[&id];
        let full = parent.full;
        let base = parent.origin;
        let slot = parent.items[&index].slot;
        if let Some((old, previous)) = parent.child {
            self.close(previous);
            if old == index {
                return Ok(());
            }
        }
        if !self.groups.contains_key(&child) {
            return Ok(());
        }
        ensure!(!self.open.contains(&child), "cyclic PJADV menu link");
        self.show(child, full, scene)?;
        let m = self.groups.get_mut(&child).unwrap();
        if m.mode != 0
            && let (Some(item), Some(panel)) = (slot, m.backdrop)
            && (1..=4).contains(&m.direction)
        {
            // 4280ED -> 427EC0 places the child relative to the button
            // image, independently of the clickable rectangle.
            let [w, h] = dimensions(scene, item)?;
            let [cw, ch] = dimensions(scene, panel)?;
            let offset = match m.direction {
                1 => [0, -ch],
                2 => [0, h],
                3 => [-cw, 0],
                _ => [w, 0],
            };
            let pose = scene.sprites[&item].pose;
            m.origin = std::array::from_fn(|i| {
                m.origin[i]
                    .saturating_add(base[i])
                    .saturating_add(pose[i])
                    .saturating_add(offset[i])
            });
        }
        self.groups.get_mut(&id).unwrap().child = Some((index, child));
        Ok(())
    }

    fn activate(&mut self, id: i32, index: u8, scene: &mut Scene) -> Result<u32> {
        let menu = self.groups.get_mut(&id).context("missing active menu")?;
        let item = menu.items.get(&index).context("missing menu entry")?;
        let action = item.action;
        menu.focus = item.slot.map(|_| index);
        let target =
            match action {
                Action::Call(pc) => pc,
                Action::Accelerator(pc) => {
                    // 428642 clears keyboard focus without closing the group.
                    menu.focus = None;
                    pc
                }
                Action::Toggle { on, off, checked } => {
                    // 4284E0 -> 4276E0. Deselecting a previous entry in a
                    // radio group invokes its visual change, not its script.
                    if !checked && matches!(menu.mode, 0 | 1) && menu.direction & 1 != 0 {
                        if let Some(Item {
                            action: Action::Toggle { checked, .. },
                            ..
                        }) = menu.items.values_mut().find(|item| {
                            matches!(item.action, Action::Toggle { checked: true, .. })
                        }) {
                            *checked = false;
                        }
                    }
                    menu.items.get_mut(&index).unwrap().action = Action::Toggle {
                        on,
                        off,
                        checked: !checked,
                    };
                    if checked { off } else { on }
                }
                Action::Submenu(child) => {
                    self.submenu(id, index, child, scene)?;
                    scene.dirty = true;
                    return Ok(0xffff_fffe);
                }
            };
        if (target as i32) >= 0 {
            // 4277E0 stops at a persistent type-3 ancestor; other groups
            // complete through 4281F0 on a successful script activation.
            let mut root = id;
            for _ in 0..self.open.len() {
                if self.groups[&root].mode == 3 {
                    return Ok(target);
                }
                let Some(parent) = self
                    .open
                    .iter()
                    .find(|g| self.groups[g].child.is_some_and(|c| c.1 == root))
                else {
                    break;
                };
                root = *parent;
            }
            if let Some((_, child)) = self.groups[&root].child {
                self.close(child);
            }
            match self.groups[&root].mode {
                0 => {
                    let menu = self.groups.get_mut(&root).unwrap();
                    menu.focus = None;
                    menu.retract(scene)?;
                }
                1 | 2 => self.close(root),
                _ => {}
            }
            scene.dirty = true;
        }
        Ok(target)
    }

    fn invoke(s: &mut State, id: i32, index: u8, keys: u64, mask: u64) -> Result<u64> {
        let menu = &s.pj.menus.groups[&id];
        let item = &menu.items[&index];
        // 4284BB, 4276E0 and 428605: ordinary press, toggle on/off and
        // submenu entry route events 5, 6, 10 to the same ANM2 section.
        // Radio buttons also dispatch the previous item's off animation.
        let clicked = item
            .slot
            .filter(|_| !matches!(item.action, Action::Accelerator(_)));
        let previous = if matches!(item.action, Action::Toggle { checked: false, .. })
            && matches!(menu.mode, 0 | 1)
            && menu.direction & 1 != 0
        {
            menu.items
                .values()
                .find(|other| matches!(other.action, Action::Toggle { checked: true, .. }))
                .and_then(|old| old.slot)
        } else {
            None
        };
        let checked = matches!(item.action, Action::Toggle { checked: true, .. });
        if let Some(slot) = previous {
            Self::dispatch(s, slot, 9)?;
        }
        if let Some(slot) = clicked {
            Self::dispatch(s, slot, if checked { 9 } else { 4 })?;
        }
        let target = s.pj.menus.activate(id, index, &mut s.scene)?;
        if let Some(slot) = clicked
            && (target as i32) >= 0
            && s.pj.menus.groups[&id].mode == 0
        {
            // 42825B restores entry 2 on the focused dock item.
            Self::dispatch(s, slot, 1)?;
        }
        match target {
            u32::MAX => return Ok(keys),
            0xffff_fffe => {}
            // 419269: reserved keyboard destinations are skip/auto
            // toggles. They never enter the SF0001 call stack.
            0xffff0001..=0xffff0004 => {
                if s.pj.skip & 3 != 0 {
                    s.pj.skip &= !0xff;
                    s.pj.button_skip = false;
                } else {
                    match target {
                        0xffff0001 => {
                            if !s.pj.skip_unread {
                                s.pj.skip |= 2
                            }
                        }
                        0xffff0002 => s.pj.skip |= if s.pj.skip_unread { 0x40 } else { 0x42 },
                        _ => {
                            s.pj.button_skip = true;
                            s.pj.skip |= if target == 0xffff0003 { 1 } else { 0x81 };
                        }
                    }
                }
                s.pj.auto_elapsed = 0;
            }
            0xffff0101 => {
                s.pj.skip ^= 0x800;
                s.pj.auto_elapsed = 0;
            }
            pc => {
                Self::interrupt(s, pc)?;
            }
        }
        Ok(keys & !mask)
    }

    pub(super) fn reset_interrupts(&mut self) {
        self.interrupted.clear();
    }
    pub(crate) fn interrupt(s: &mut State, pc: u32) -> Result<()> {
        // 4192F3 -> 46A1B0 saves the interrupted wait with the
        // return PC. A nested ordinary call must not restore it.
        s.call(pc)?;
        s.pj.menus.interrupted.push(Interrupt {
            depth: s.returns.len(),
            waiting: std::mem::take(&mut s.scene.waiting),
            timeout: s.scene.pj_timeout.take(),
            delay: std::mem::take(&mut s.scene.delay),
            skippable: std::mem::take(&mut s.scene.skippable),
            typing: s.pj.typing.take(),
            polling: std::mem::take(&mut s.pj.groups.polling),
            choosing: std::mem::take(&mut s.scene.choosing),
        });
        Ok(())
    }
    pub fn returned(s: &mut State, depth: usize) -> bool {
        if s.pj
            .menus
            .interrupted
            .last()
            .is_none_or(|v| v.depth != depth)
        {
            return false;
        }
        let v = s.pj.menus.interrupted.pop().unwrap();
        s.scene.waiting = v.waiting;
        s.scene.pj_timeout = v.timeout;
        s.scene.delay = v.delay;
        s.scene.skippable = v.skippable;
        s.scene.choosing = v.choosing;
        s.pj.typing = v.typing;
        s.pj.groups.polling = v.polling;
        s.scene.dirty = true;
        true
    }

    pub fn input(
        s: &mut State,
        f: &InputFrame,
        keys: u64,
        previous: u64,
        canvas: [u32; 2],
    ) -> Result<u64> {
        let menus = &mut s.pj.menus;
        menus.canvas = canvas.map(|x| x.min(65536) as i32);
        if menus.open.is_empty() {
            return Ok(keys);
        }
        let point = [f.pointer_x, f.pointer_y];
        let mut pointer = None;
        let mut action = None;
        let mut switch = None;
        let mut changes = Vec::new();
        for &id in menus.open.iter().rev() {
            let menu = menus.groups.get_mut(&id).unwrap();
            if menu.suspended {
                continue;
            }
            menu.edge(&mut s.scene, point)?;
            let before = menu.focus;
            if pointer.is_none()
                && let Some(index) = menu.hit(point)
            {
                pointer = Some((id, index));
                if menu.focus != Some(index) {
                    menu.focus = Some(index);
                    if let Some((old, _)) = menu.child
                        && old != index
                    {
                        switch = Some((id, index));
                    }
                }
            } else if menu.child.is_none() {
                menu.focus = None;
            }
            // 4282E4 short-circuits unchanged focus. For ANM2 the checked
            // events 9/8 fall back to 4/3 (4204C7 / 4204BB).
            if before != menu.focus {
                for (index, section) in [(before, 3), (menu.focus, 2)] {
                    if let Some(item) = index.and_then(|n| menu.items.get(&n))
                        && let Some(slot) = item.slot
                    {
                        let checked = matches!(item.action, Action::Toggle { checked: true, .. });
                        changes.push((slot, if checked { section + 5 } else { section }));
                    }
                }
            }
            // 458888..45898F: only Space and Page Up/Down can reach
            // accelerators on repeated WM_KEYDOWN. Do not make repeats
            // from held input. Arrows go to controls, Enter to focus.
            for (&vk, &idx) in &menu.keys {
                if matches!(vk, 1 | 2 | 4 | 13 | 27 | 37..=40) {
                    continue;
                }
                // 419E79 and 405009 check the script event table first.
                let event = match vk {
                    32..=34 => Some(vk - 18),
                    35 => Some(18),
                    36 => Some(17),
                    _ => None,
                };
                if event.is_some_and(|n| s.pj.groups.events.contains_key(&n)) {
                    continue;
                }
                if let Some(mask) = buttons::windows_virtual_key(vk as u32)
                    && keys & mask != 0
                    && (previous & mask == 0 || matches!(vk, 32..=34))
                {
                    action = Some((id, idx, mask));
                    break;
                }
            }
            if action.is_some() {
                break;
            }
        }
        for (slot, section) in changes {
            Self::dispatch(s, slot, section)?;
        }
        let menus = &mut s.pj.menus;
        if let Some((id, index, mask)) = action {
            return Self::invoke(s, id, index, keys, mask);
        }
        if let Some((id, index)) = switch {
            if let Action::Submenu(child) = menus.groups[&id].items[&index].action {
                menus.submenu(id, index, child, &s.scene)?;
            } else if let Some((_, child)) = menus.groups[&id].child {
                menus.close(child);
            }
            s.scene.dirty = true;
        }
        if let Some((id, index)) = pointer {
            let mask = keys & (buttons::MOUSE_LEFT | buttons::ENTER);
            if mask != 0 {
                return Self::invoke(s, id, index, keys, mask);
            }
        } else if keys & buttons::MOUSE_LEFT != 0 {
            // 4283F3: an outside click dismisses popup modes, but not a
            // keyboard-only menu. A dismissed popup consumes the click.
            if let Some(&id) = menus.open.iter().rev().find(|id| {
                let m = &menus.groups[id];
                !m.suspended && m.backdrop.is_some() && matches!(m.mode, 1 | 2)
            }) {
                menus.close(id);
                s.scene.dirty = true;
                return Ok(keys & !buttons::MOUSE_LEFT);
            }
        }
        Ok(keys)
    }
}

impl Script {
    // Share load_sheets' worker, bounded reads and aggregate program budget.
    // The four menu instructions carry raw file ordinals, not expressions.
    pub(super) fn need_menu_program(
        &self,
        pos: usize,
        needed: &mut BTreeSet<String>,
    ) -> Result<()> {
        let operand = match word(&self.code, pos)? {
            0x01060107 => 2,
            0x0106020b | 0x0106030c => 8,
            0x0106040a => 7,
            _ => return Ok(()),
        };
        let file = word(&self.code, pos + 4 * operand)?;
        if file as i32 > 0
            && let Ok(name) = self.file(file)
            && let Some(body) = self.defs.get(&name.to_ascii_lowercase())
            && field(body, "src").is_some()
        {
            needed.extend(programs(body).map(str::to_ascii_lowercase));
        }
        Ok(())
    }

    fn release_menu_picture(s: &mut State, slot: i32) {
        s.pj.menus.animations.remove(&slot);
        s.pj.release_picture(&mut s.scene, slot);
    }

    fn menu_picture(&self, s: &mut State, file: u32) -> Result<(Option<i32>, Output)> {
        // 402340 returns NULL for a non-positive raw FL number.
        if file as i32 <= 0 {
            return Ok((None, Output::Continue));
        }
        let name = self.file(file)?;
        let slot = (45000..59000)
            .find(|k| !s.scene.sprites.contains_key(k) && !s.scene.pictures.contains_key(k))
            .context("PJADV menu image capacity")?;
        let mut ordinary = false;
        let mut require_cursor = false;
        let mut animation = None;
        let definition = self.defs.get(&name.to_ascii_lowercase());
        if let Some(body) = definition
            && let Some(program) = programs(body).next()
        {
            let kind = field(body, "type").unwrap_or("normal");
            let key = program.to_ascii_lowercase();
            // 426F4A and 427553 both allocate an ordinary graphic via
            // 438560. ANM1 objects use the same cursors as scene layers.
            let source = field(body, "src").is_some();
            if key.ends_with(".anm")
                && ((source && kind.eq_ignore_ascii_case("normal"))
                    || (!source && kind.eq_ignore_ascii_case("filter")))
            {
                ensure!(
                    self.anim_sheets
                        .0
                        .get(&key)
                        .is_some_and(|data| data.starts_with(b"ANM1")),
                    "missing or unsupported menu ANM1 {program}"
                );
                ordinary = true;
                require_cursor = source;
                animation = Some(MenuAnimation::Object);
            } else if source {
                let data = self
                    .anim_sheets
                    .0
                    .get(&key)
                    .with_context(|| format!("missing menu atlas program {program}"))?;
                animation = Some(
                    if self.elapsed_api
                        && (field(body, "menuanime").is_some() || atlas(data).is_err())
                    {
                        let pivot = if let Some((x, y)) = field(body, "menupivot")
                            .or_else(|| field(body, "pivot"))
                            .and_then(|p| p.split_once(','))
                        {
                            [x.trim().parse()?, y.trim().parse()?]
                        } else {
                            [
                                field(body, "xcenter").unwrap_or("0").parse()?,
                                field(body, "ycenter").unwrap_or("0").parse()?,
                            ]
                        };
                        let mut p = Program::decode(data, pivot)?;
                        for name in programs(body).skip(1) {
                            let other = self
                                .anim_sheets
                                .0
                                .get(&name.to_ascii_lowercase())
                                .with_context(|| format!("missing parallel menu track {name}"))?;
                            p.add(other)?;
                        }
                        let bytes =
                            s.pj.menus
                                .animations
                                .values()
                                .fold(p.bytes(), |n, a| match a {
                                    MenuAnimation::Sequence(p) => n.saturating_add(p.bytes()),
                                    _ => n,
                                });
                        ensure!(bytes <= 8 << 20, "menu animation budget exceeded");
                        MenuAnimation::Sequence(Box::new(p))
                    } else {
                        atlas(data)?
                    },
                );
            } else {
                animation = Some(MenuAnimation::Images(None));
            }
        }
        let out = self.place(s, slot, name, !ordinary)?;
        if require_cursor && !s.pj.object_anim.playing(slot) {
            Self::release_menu_picture(s, slot);
            bail!("menu ANM1 did not bind an animation cursor");
        }
        ensure!(
            matches!(out, Output::Picture(..) | Output::ButtonImages(..)),
            "menu graphic has no visible source"
        );
        if !s.scene.sprites.contains_key(&slot) {
            s.scene.set_sprite(slot, 0, 0);
        }
        if let Some(body) = definition
            && let Some(x) = field(body, "menux")
        {
            let sp = s
                .scene
                .sprites
                .get_mut(&slot)
                .context("missing menu graphic")?;
            let mut pose = sp.pose;
            pose[0] = x.parse()?;
            pose[1] = field(body, "menuy").context("missing menu y")?.parse()?;
            if let Some(rect) = field(body, "menurect") {
                let mut parts = rect.split(',');
                let mut r = [0i32; 4];
                for n in &mut r {
                    *n = parts.next().context("short menu rectangle")?.parse()?;
                }
                ensure!(
                    r[0] >= 0 && r[1] >= 0 && r[2] > 0 && r[3] > 0,
                    "invalid menu rectangle"
                );
                sp.crop = Some(r);
            }
            if let Some(raw) = field(body, "menualpha") {
                let alpha = raw.parse::<i32>()?;
                s.pj.alpha.insert(slot, alpha);
                pose[4] = alpha.clamp(0, 255);
            }
            sp.animate(pose, 0)?;
        }
        if let Some(anim) = animation {
            s.pj.menus.animations.insert(slot, anim);
            if let Err(err) = Menus::dispatch(s, slot, 0) {
                Self::release_menu_picture(s, slot);
                return Err(err);
            }
        }
        Ok((Some(slot), out))
    }

    fn menu_target(&self, pc: u32) -> Result<u32> {
        match pc {
            0xffff0001..=0xffff0004 | 0xffff0101 | 0xffff_fffe | u32::MAX => Ok(pc),
            _ => self.target(pc),
        }
    }

    pub(super) fn menu_op(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |n: usize| word(&self.code, pos + n * 4);
        let arg = |n| value(s, raw(n)?);
        let id = arg(1)?;
        match op {
            0x01060002 => {
                for slot in s.pj.menus.reset(id)? {
                    Self::release_menu_picture(s, slot);
                }
            }
            0x01060107 => {
                let file = raw(2)?;
                let mode = arg(3)?;
                let direction = arg(4)?;
                let edges = [arg(5)?, arg(6)?];
                ensure!(
                    (0..=3).contains(&mode),
                    "unsupported PJADV menu mode {mode}"
                );
                if !s.pj.menus.groups.contains_key(&id) {
                    ensure!(s.pj.menus.groups.len() < 256, "PJADV menu budget");
                }
                let (backdrop, out) = self.menu_picture(s, file)?;
                if let Some(old) = s.pj.menus.groups.get(&id).and_then(|m| m.backdrop) {
                    Self::release_menu_picture(s, old);
                }
                let menu = s.pj.menus.groups.entry(id).or_default();
                menu.backdrop = backdrop;
                menu.mode = mode;
                menu.direction = direction;
                menu.edges = edges;
                // Picture sizing completes on the shared storage worker before
                // the following instruction. Docking therefore happens on show.
                menu.origin = [0, 0];
                return Ok(out);
            }
            0x0106020b | 0x0106030c | 0x0106040a => {
                // 40D1F5, 40D493, 40D6AB. File indices and destinations
                // are raw words; the submenu number and VK are expressions.
                let request = arg(2)?;
                let [x, y, w, h] = [arg(3)?, arg(4)?, arg(5)?, arg(6)?];
                let bounds = [
                    x,
                    y,
                    x.checked_add(w).context("menu right overflow")?,
                    y.checked_add(h).context("menu bottom overflow")?,
                ];
                let link = op == 0x0106040a;
                let modes = if link { 3 } else { arg(7)? };
                let file = raw(if link { 7 } else { 8 })?;
                let key = arg(9)?;
                let child = if link { arg(8)? } else { 0 };
                let Some(menu) = s.pj.menus.groups.get(&id) else {
                    return Ok(Output::Continue);
                };
                let graphic = file as i32 > 0;
                let index = if request == -1 && graphic {
                    (0..=255u8).find(|i| menu.items.get(i).is_none_or(|v| v.slot.is_none()))
                } else {
                    u8::try_from(request).ok()
                };
                let Some(index) = index else {
                    // 42761B rejects an out-of-range accelerator, but
                    // 40D361 still returns the requested item number.
                    let result = if !graphic && op == 0x0106020b {
                        request
                    } else {
                        -1
                    };
                    s.put(0x40000000, result)?;
                    return Ok(Output::Continue);
                };
                if !graphic && op != 0x0106020b {
                    s.put(0x40000000, -1)?;
                    return Ok(Output::Continue);
                }
                let action = match op {
                    0x0106020b if !graphic => Action::Accelerator(self.menu_target(raw(10)?)?),
                    0x0106020b => Action::Call(self.menu_target(raw(10)?)?),
                    0x0106030c => Action::Toggle {
                        on: self.menu_target(raw(10)?)?,
                        off: self.menu_target(raw(11)?)?,
                        checked: false,
                    },
                    _ => Action::Submenu(child),
                };
                let (slot, out) = self.menu_picture(s, file)?;
                // 40D346 skips 4274E0 entirely: rebinding an occupied
                // slot leaves its image and existing hit rectangle intact.
                let replaced = s.pj.menus.groups.get_mut(&id).unwrap().items.remove(&index);
                let (slot, bounds) = if let Some(old) = replaced {
                    if graphic {
                        if let Some(previous) = old.slot {
                            Self::release_menu_picture(s, previous)
                        }
                        (slot, bounds)
                    } else {
                        (old.slot, old.bounds)
                    }
                } else {
                    (slot, bounds)
                };
                let item = Item {
                    slot,
                    bounds,
                    modes,
                    key,
                    enabled: true,
                    action,
                };
                s.pj.menus
                    .groups
                    .get_mut(&id)
                    .unwrap()
                    .items
                    .insert(index, item);
                s.put(0x40000000, i32::from(index))?;
                return Ok(out);
            }
            0x01060502 => {
                s.pj.menus
                    .show(id, s.pj.flags & 0x80000000 != 0, &s.scene)?
            }
            0x01060602 => s.pj.menus.close(id),
            0x01060703 => {
                let stop = arg(2)? != 0;
                s.pj.menus.suspend(id, stop);
            }
            0x01060804 => {
                let index = u8::try_from(arg(2)?).context("invalid PJADV menu entry")?;
                let enabled = arg(3)? != 0;
                if let Some(menu) = s.pj.menus.groups.get(&id) {
                    let live = s.pj.menus.open.contains(&id) && !menu.suspended;
                    if live {
                        s.pj.menus.suspend(id, true);
                    }
                    if let Some(item) =
                        s.pj.menus
                            .groups
                            .get_mut(&id)
                            .unwrap()
                            .items
                            .get_mut(&index)
                    {
                        item.enabled = enabled;
                    }
                    if live {
                        s.pj.menus.suspend(id, false);
                    }
                }
            }
            _ => bail!("invalid PJADV menu opcode {op:#x}"),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

#[cfg(test)]
#[path = "pj_menu_tests.rs"]
mod tests;
