// SPDX-License-Identifier: MPL-2.0
//! PJADV 80010104 / 80010204. The operand is an object handle.
// Native draw groups 1 and 4 are independent of that handle.
use super::*;
use crate::scene::{Layers, Scene};
use std::collections::BTreeMap;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Planes {
    records: BTreeMap<i32, Plane>,
    // Ordinary image layers are sized asynchronously. Their placement
    // does not participate in the two managed plane groups.
    #[serde(default)]
    pending: BTreeMap<i32, (i32, [bool; 2])>,
    #[serde(default)]
    windows: BTreeMap<i32, i32>,
    clear: [bool; 2],
    // Old saves had just the insertion order. Explicit handles advance that
    // order, but only 43CA25 advances the native automatic handle sequence.
    #[serde(default)]
    next_handle: Option<u32>,
    serial: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Plane {
    handle: i32,
    upper: bool,
    // Ordinary images have an independent lifetime and a local draw group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    picture_group: Option<i32>,
    position: i32,
    serial: u32,
}

impl Planes {
    pub fn valid(&self) -> bool {
        self.windows.len() <= 512
            && self.windows.iter().all(|(&slot, &handle)| {
                let tag = (handle as u32) >> 20;
                ((41000..41256).contains(&slot) && (0x80b..=0x810).contains(&tag))
                    || ((41300..41556).contains(&slot) && (0x81a..=0x81c).contains(&tag))
            })
            && self.next_handle.is_none_or(|n| n <= 0xfffff)
            && self.pending.len() <= 4096 + self.records.len()
            && self.pending.iter().all(|(slot, (mode, _))| {
                ((0..4096).contains(slot) || self.is_picture(*slot)) && (1..=6).contains(mode)
            })
            && self.records.len() <= 511
            && self.records.iter().all(|(&slot, p)| {
                (1..=65535).contains(&slot)
                    && p.serial <= self.serial
                    && (p.picture_group.is_none()
                        || ((64024..=65535).contains(&slot)
                            && p.handle < 0
                            && p.position == i32::MIN
                            && !p.upper))
            })
    }
    pub fn presented(&mut self, flags: i32) {
        if flags & 4 == 0 {
            self.clear = [true; 2];
        }
    }
    // 43C9A0 allocates a public handle from the draw group and a
    // shared 20-bit sequence. Window objects have a separate lifetime.
    pub fn window(&mut self, slot: i32, group: i32) -> Result<i32> {
        ensure!(
            ((41000..41256).contains(&slot) && (11..=16).contains(&group))
                || ((41300..41556).contains(&slot) && (26..=28).contains(&group)),
            "invalid window slot"
        );
        let handle = self.generate_handle(group)?;
        self.windows.insert(slot, handle);
        Ok(handle)
    }
    fn generate_handle(&mut self, group: i32) -> Result<i32> {
        // 43CA40 retries collisions, including explicit IDs and windows,
        // and wraps at bit 20 independently of the draw order.
        let mut next = self.next_handle.unwrap_or(self.serial & 0xfffff);
        for _ in 0..=self.windows.len() + self.records.len() {
            let id = (((0x800 | group as u32) << 20) | next) as i32;
            next = (next + 1) & 0xfffff;
            if self.slot(id) == id {
                self.next_handle = Some(next);
                return Ok(id);
            }
        }
        anyhow::bail!("no free PJADV picture handle")
    }
    pub(crate) fn is_picture(&self, slot: i32) -> bool {
        self.records
            .get(&slot)
            .is_some_and(|r| r.picture_group.is_some())
    }
    pub(crate) fn picture_slot(&self, scene: &Scene) -> Option<i32> {
        // 43CB20 rejects a full draw list before touching the file. Count
        // direct image layers once, independently of their loaded textures.
        let direct = scene
            .sprites
            .range(0..4096)
            .filter(|(k, _)| !self.records.contains_key(*k))
            .count();
        if direct + self.windows.len() + self.records.len() >= 511 {
            return None;
        }
        // Above the 63000..64024 child animation range. Managed planes may
        // already occupy the top of the same 16-bit host layer space.
        (64024..=65535).find(|id| {
            !self.records.contains_key(id)
                && !scene.sprites.contains_key(id)
                && !scene.pictures.contains_key(id)
        })
    }
    pub(crate) fn picture(
        &mut self,
        slot: i32,
        requested: i32,
        group: i32,
        level: u8,
    ) -> Result<i32> {
        ensure!(
            (64024..=65535).contains(&slot)
                && self.records.len() < 511
                && !self.records.contains_key(&slot)
                && requested <= 0,
            "invalid automatic picture slot"
        );
        let handle = if requested == 0 {
            self.generate_handle(group.wrapping_add(40 * i32::from(level)))?
        } else {
            requested
        };
        self.next_handle.get_or_insert(self.serial & 0xfffff);
        self.serial = self
            .serial
            .checked_add(1)
            .context("plane serial overflow")?;
        self.records.insert(
            slot,
            Plane {
                handle,
                upper: false,
                picture_group: Some(group),
                position: i32::MIN,
                serial: self.serial,
            },
        );
        Ok(handle)
    }
    pub fn editable(&self, slot: i32) -> bool {
        (0..4096).contains(&slot)
            || self.records.contains_key(&slot)
            || self.windows.contains_key(&slot)
    }
    fn registered_slot(&self, handle: i32) -> Option<i32> {
        self.records
            .iter()
            .find_map(|(&slot, p)| (p.handle == handle).then_some(slot))
            .or_else(|| {
                self.windows
                    .iter()
                    .find_map(|(&slot, &id)| (id == handle).then_some(slot))
            })
    }
    pub fn slot(&self, handle: i32) -> i32 {
        self.registered_slot(handle).unwrap_or(handle)
    }
    pub(crate) fn setter_slot(&self, handle: i32) -> Option<i32> {
        // Internal slots are not a second script-visible way of naming
        // windows or automatic pictures, even when a slot has been reused.
        self.registered_slot(handle)
            .or_else(|| (0..4096).contains(&handle).then_some(handle))
    }
    pub fn forget(&mut self, slot: i32) {
        self.records.remove(&slot);
        self.windows.remove(&slot);
        self.pending.remove(&slot);
    }
    pub fn position(&mut self, slot: i32, mode: i32, absolute: [bool; 2]) {
        self.pending.insert(slot, (mode, absolute));
    }
    pub fn sized(
        &mut self,
        slot: i32,
        size: [i32; 2],
        crop: Option<[i32; 4]>,
        canvas: [u32; 2],
    ) -> Option<[i32; 2]> {
        if let Some((mode, absolute)) = self.pending.remove(&slot) {
            let dims = crop.map(|[_, _, w, h]| [w, h]).unwrap_or(size);
            let [x, y] = Self::origin(mode, dims, canvas);
            return Some([
                if absolute[0] { 0 } else { x },
                if absolute[1] { 0 } else { y },
            ]);
        }
        self.anchor(slot, size, canvas)
    }
    pub fn assign(
        &mut self,
        scene: &mut Scene,
        handle: i32,
        upper: bool,
        position: i32,
    ) -> Result<(i32, i32)> {
        for group in usize::from(upper)..=1 {
            if std::mem::take(&mut self.clear[group]) {
                self.records.retain(|&slot, record| {
                    if record.picture_group.is_none() && usize::from(record.upper) == group {
                        scene.remove(slot);
                        false
                    } else {
                        true
                    }
                });
            }
        }
        self.insert(scene, handle, upper, position)
    }
    pub fn slots(&self) -> Vec<i32> {
        self.records.keys().copied().collect()
    }
    pub fn has(&self, slot: i32) -> bool {
        self.records.contains_key(&slot)
    }
    pub fn group(&self, slot: i32) -> Option<i32> {
        self.records
            .get(&slot)
            .map(|r| r.picture_group.unwrap_or(if r.upper { 4 } else { 1 }))
            .or_else(|| self.windows.get(&slot).map(|v| (v >> 20) & 0x7ff))
    }
    pub fn insert(
        &mut self,
        scene: &Scene,
        handle: i32,
        upper: bool,
        position: i32,
    ) -> Result<(i32, i32)> {
        let group = if upper { 4 } else { 1 };
        let id = if handle == 0 {
            self.generate_handle(group)?
        } else {
            handle
        };
        let slot = if (1..=65535).contains(&id) {
            id
        } else {
            let existing = self.slot(id);
            if existing > 0 {
                existing
            } else {
                (1..=65535)
                    .rev()
                    .find(|s| {
                        !scene.sprites.contains_key(s)
                            && !scene.pictures.contains_key(s)
                            && !self.records.contains_key(s)
                    })
                    .context("PJADV no free layer")?
            }
        };
        ensure!(
            self.records.len() < 511 || self.records.contains_key(&slot),
            "PJADV plane limit"
        );
        self.next_handle.get_or_insert(self.serial & 0xfffff);
        self.serial = self
            .serial
            .checked_add(1)
            .context("plane serial overflow")?;
        self.pending.remove(&slot);
        self.records.insert(
            slot,
            Plane {
                handle: id,
                upper,
                picture_group: None,
                position,
                serial: self.serial,
            },
        );
        Ok((slot, id))
    }
    pub fn draw_order(&self, layers: &mut Layers) {
        for (&slot, p) in &self.records {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                layer["order"] = serde_json::json!([
                    p.picture_group.unwrap_or(if p.upper { 0 } else { -1 }),
                    p.serial
                ]);
            }
        }
    }
    pub(crate) fn upper_slots(&self) -> Vec<i32> {
        self.records
            .iter()
            .filter_map(|(&slot, p)| p.upper.then_some(slot))
            .collect()
    }
    pub fn anchor(&self, slot: i32, [w, h]: [i32; 2], canvas: [u32; 2]) -> Option<[i32; 2]> {
        let mode = self.records.get(&slot)?.position;
        (mode != i32::MIN).then(|| Self::origin(mode, [w, h], canvas))
    }
    pub(crate) fn origin(mode: i32, [w, h]: [i32; 2], canvas: [u32; 2]) -> [i32; 2] {
        let [width, height] = canvas.map(|n| n as i32);
        // 42C392 (2011) uses a bottom baseline. 437970 (2019)
        // uses the vertical midpoint and adds 100-series horizontal marks.
        let wide = canvas == [1280, 720];
        let x = match (mode, wide) {
            (0, _) => -w,
            (6, _) => width,
            _ => {
                let center = match (mode, wide) {
                    (1..=5, _) => (mode - 1) * width / 4,
                    (101, true) => 0,
                    (102, true) => 110,
                    (12 | 103, true) => 160,
                    (122, true) => 240,
                    (104, true) => 270,
                    (105, true) => 380,
                    (223, true) => 400,
                    (106, true) => 430,
                    (23 | 107, true) => 480,
                    (233, true) => 560,
                    (334, true) => 720,
                    (34 | 109, true) => 800,
                    (110, true) => 850,
                    (344, true) => 880,
                    (111, true) => 900,
                    (112, true) => 1010,
                    (445, true) => 1040,
                    (45 | 113, true) => 1120,
                    (114, true) => 1170,
                    (455, true) => 1200,
                    (115, true) => 1280,
                    _ => width / 2,
                };
                center - w / 2
            }
        };
        [x, if wide { height / 2 - h / 2 } else { height - h }]
    }
}
