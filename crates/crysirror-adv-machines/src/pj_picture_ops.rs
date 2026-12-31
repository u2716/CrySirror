// SPDX-License-Identifier: MPL-2.0
//! PJADV per-picture state. Addresses here refer to LYRSADV unless noted.
use super::*;
use crate::scene::{Layers, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
#[path = "pj_picture_ops_extended.rs"]
mod extended;
#[path = "pj_picture_ops_sheets.rs"]
mod sheets;
pub(super) use extended::filter;
use sheets::Animation;
pub(super) use sheets::Sheets;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Pictures {
    #[serde(default)]
    groups: BTreeMap<i32, i32>,
    hidden: BTreeSet<i32>,
    order: BTreeMap<i32, (i32, u32)>,
    sheets: BTreeMap<i32, Animation>,
    #[serde(default)]
    programs: BTreeMap<i32, sheets::Programs>,
    #[serde(default)]
    fractions: BTreeMap<i32, f64>,
    #[serde(default)]
    warp: BTreeMap<i32, [i32; 8]>,
}
impl Pictures {
    pub(super) fn valid(&self) -> bool {
        self.hidden
            .iter()
            .chain(self.groups.keys())
            .chain(self.order.keys())
            .chain(self.sheets.keys())
            .chain(self.programs.keys())
            .chain(self.fractions.keys())
            .chain(self.warp.keys())
            .all(|slot| (0..=65535).contains(slot))
            && self.sheets.values().all(Animation::valid)
            && self.programs.values().all(sheets::Programs::valid)
            && self.fractions.values().all(|z| (0.0..1.0).contains(z))
            && self
                .warp
                .values()
                .flatten()
                .all(|x| x.unsigned_abs() <= 16384)
    }
    pub(super) fn group(&self, slot: i32) -> Option<i32> {
        self.order
            .get(&slot)
            .map(|v| v.0)
            .or_else(|| self.groups.get(&slot).copied())
    }
    pub(super) fn set_group(&mut self, slot: i32, group: i32) {
        if slot >= 0 {
            self.groups.insert(slot, group);
        }
    }
    pub(super) fn remove(&mut self, slot: i32) {
        self.hidden.remove(&slot);
        self.sheets.remove(&slot);
        self.programs.remove(&slot);
        self.fractions.remove(&slot);
        self.warp.remove(&slot);
        self.groups.remove(&slot);
        self.order.remove(&slot);
    }
    pub(super) fn copy(&mut self, src: i32, dst: i32) {
        if src == dst {
            return;
        }
        self.remove(dst);
        if let Some(g) = self.group(src) {
            self.set_group(dst, g);
        }
        if self.hidden.contains(&src) {
            self.hidden.insert(dst);
        }
        if let Some(&v) = self.fractions.get(&src) {
            self.fractions.insert(dst, v);
        }
        if let Some(&v) = self.warp.get(&src) {
            self.warp.insert(dst, v);
        }
        if let Some(p) = self.programs.get(&src).cloned() {
            self.programs.insert(dst, p);
        }
        if let Some(a) = self.sheets.get(&src).cloned() {
            self.sheets.insert(dst, a);
        }
    }
    pub(super) fn clear_fraction(&mut self, slot: i32) {
        self.fractions.remove(&slot);
    }
    pub(super) fn decorate(&self, layers: &mut Layers) {
        self.decorate_extended(layers);
        for (&slot, &order) in &self.order {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                layer["order"] = json!(order);
            }
        }
        for &slot in &self.hidden {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                layer["visible"] = json!(false);
            }
        }
        for (&slot, a) in &self.sheets {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32))
                && a.screen
            {
                layer["blend"] = json!("screen");
            }
        }
    }
    pub(super) fn is_hidden(&self, slot: i32) -> bool {
        self.hidden.contains(&slot)
    }
    pub(super) fn visibility(&mut self, slot: i32, show: bool) {
        if show {
            self.hidden.remove(&slot);
        } else {
            self.hidden.insert(slot);
        }
    }
    // 4348E0 swaps adjacent entries only while +1C is equal. 432B40
    // changes the group, crossing ties when moving towards higher groups.
    fn sort(
        &mut self,
        scene: &Scene,
        groups: &BTreeMap<i32, i32>,
        slot: i32,
        amount: i32,
        relative: bool,
    ) {
        let mut rows = scene
            .pictures
            .keys()
            .chain(scene.sprites.keys())
            .copied()
            .filter(|s| *s >= 0)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|s| {
                let (group, index) = self
                    .order
                    .get(&s)
                    .copied()
                    .unwrap_or_else(|| (*groups.get(&s).unwrap_or(&s), s as u32));
                (group, index, s)
            })
            .collect::<Vec<_>>();
        rows.sort_unstable();
        let Some(old) = rows.iter().position(|&(_, _, s)| s == slot) else {
            return;
        };
        let mut row = rows.remove(old);
        let group = row.0;
        let to = if relative {
            let first = rows.partition_point(|r| r.0 < group);
            let last = rows.partition_point(|r| r.0 <= group);
            old.saturating_add_signed(amount as isize)
                .clamp(first, last)
        } else {
            if amount == group {
                return;
            }
            row.0 = amount;
            rows.partition_point(|r| r.0 < amount || (amount > group && r.0 == amount))
        };
        rows.insert(to, row);
        for (position, (g, _, s)) in rows.into_iter().enumerate() {
            if g == group || g == row.0 {
                self.order.insert(s, (g, position as u32));
            }
        }
    }
}

impl Script {
    pub(super) fn picture_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        if matches!(
            op,
            0x04000102
                | 0x04000201
                | 0x04000403
                | 0x04000606
                | 0x04000a0a
                | 0xf000000a
                | 0x04001704
                | 0x04001705
                | 0x04001803
        ) {
            return self.picture_extended(s, op, pos);
        }
        let raw = |i: usize| word(&self.code, pos + i * 4);
        let arg = |i| value(s, raw(i)?);
        let handle = arg(1)?;
        let slot = s.pj.planes.slot(handle);
        let exists = s.scene.sprites.contains_key(&slot) || s.scene.pictures.contains_key(&slot);
        if op == 0x04001405 {
            // 40F0F1: raw FL index, then two expressions. 43CEF0 replaces
            // only a live entry. 439720 copies Z, pose, RGB, ripple and mask,
            // resetting source bounds. For loose images 43A315 overrides the
            // loading flags with the renderer's texture mode.
            let file = raw(2)?;
            let flags = arg(3)?;
            let _ = arg(4)?;
            let name = self.file(file)?;
            if !exists {
                // 4079FA writes EBP, zeroed at dispatch entry 406F10.
                s.put(0x40000000, 0)?;
                return Ok(Output::Continue);
            }
            let source = if let Some(def) = self.defs.get(&name.to_ascii_lowercase()) {
                ensure!(
                    flags & 4 == 0 && field(def, "anime").is_none(),
                    "unsupported PJ replacement definition flags or animation"
                );
                field(def, "src")
                    .context("missing replacement texture")?
                    .to_owned()
            } else {
                name
            };
            self.used_file(s, file)?;
            if !s.scene.sprites.contains_key(&slot) {
                s.scene.set_sprite(slot, 0, 0);
            }
            let sp = s.scene.sprites.get_mut(&slot).unwrap();
            sp.size = None;
            sp.crop = None;
            s.pj.picture_ops.sheets.remove(&slot);
            s.pj.thumbnails.0.remove(&slot);
            // 40F156 reads the original handle with one argument still pushed.
            s.put(0x40000000, handle)?;
            s.scene.dirty = true;
            return Ok(Output::Picture(slot, source));
        }
        let x = arg(2)?;
        if !exists {
            return Ok(Output::Continue);
        }
        match op {
            // 40EEC6 / tsadv 40B737 → 434280 / 428D40. Toggle the
            // script visibility mask, independent of opacity and sprite lifetime.
            0x04000e03 => s.pj.picture_ops.visibility(slot, x != 0),
            0x04000f03 | 0x04001003 => {
                s.pj.picture_ops
                    .sort(&s.scene, &s.pj.copy_order, slot, x, op == 0x04000f03)
            }
            // 434B95 / 445772 subtract the scroll from each UV before normalizing.
            0x04001204 => {
                let y = arg(3)?;
                ensure!(
                    x.unsigned_abs() <= 65536 && y.unsigned_abs() <= 65536,
                    "invalid texture scroll"
                );
                s.pj.channels.scroll(slot, [x as f64, y as f64]);
            }
            // 40F1BF: signed ratio for a nonzero divisor, unsigned conversion
            // otherwise. 434CD1 retains phase when replacing an active ripple.
            0x04001306 => {
                let (n, d, speed) = (arg(3)?, arg(4)?, arg(5)?);
                let frequency = if d == 0 {
                    n as u32 as f32
                } else {
                    (n as f64 / d as f64) as f32
                };
                let v = [x as f64, frequency as f64, speed as f64];
                ensure!(
                    v.iter().all(|n| n.abs() <= 65536.),
                    "invalid picture ripple"
                );
                s.pj.channels.ripple(slot, v)
            }
            _ => anyhow::bail!("unknown picture operation {op:#x}"),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
}
#[cfg(test)]
#[path = "pj_picture_ops_tests.rs"]
mod tests;
