// SPDX-License-Identifier: MPL-2.0
use anyhow::{Context, Result, ensure};
use crysirror_core::{service::HostServices, state::ClientId};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub(crate) mod planes;
type Rect = [i32; 4];
#[derive(Default)]
struct Plane {
    size: [i32; 2],
    origin: [i32; 2],
    visible: bool,
    hit_pixels: Option<std::sync::Arc<[u8]>>,
    items: Vec<(Rect, Value)>,
}
pub struct Image {
    pub path: String,
    pub rect: Rect,
    plane: i32,
}
#[derive(Default)]
pub struct Stage {
    pub movie: Option<String>,
    pub hud_visible: bool,
    pub gauges: [Option<([i32; 2], i32)>; 2],
    pub date: Option<String>,
    shake: Option<(usize, u64)>,
    animations: Vec<super::animation::Sequence>,
    pub images: BTreeMap<String, Image>,
    planes: BTreeMap<i32, Plane>,
    shown: Vec<Value>,
    buffers: planes::Buffers,
    pub edit: Option<String>,
    pub dirty: bool,
}
fn contains([x, y, w, h]: Rect, px: i32, py: i32) -> bool {
    px >= x && py >= y && px < x.saturating_add(w) && py < y.saturating_add(h)
}
impl Stage {
    pub fn create(&mut self, id: i32, w: i32, h: i32) -> Result<()> {
        ensure!(
            (-2..=255).contains(&id) && (1..=8192).contains(&w) && (1..=8192).contains(&h),
            "invalid plane {id}: {w}x{h}"
        );
        self.planes.insert(
            id,
            Plane {
                size: [w, h],
                ..Default::default()
            },
        );
        Ok(())
    }
    fn plane(&mut self, id: i32) -> Result<&mut Plane> {
        self.planes
            .get_mut(&id)
            .with_context(|| format!("missing plane {id}"))
    }
    pub fn has_plane(&self, id: i32) -> bool {
        self.planes.contains_key(&id)
    }
    pub fn hit_pixels(&mut self, id: i32, image: std::sync::Arc<[u8]>) -> Result<()> {
        let plane = self.plane(id)?;
        ensure!(
            image.len() == plane.size[0] as usize * plane.size[1] as usize * 4,
            "object hit map size"
        );
        plane.hit_pixels = Some(image);
        Ok(())
    }
    pub fn over(&self, id: i32, x: i32, y: i32) -> bool {
        self.planes.get(&id).is_some_and(|p| {
            if !p.visible || !contains([p.origin[0], p.origin[1], p.size[0], p.size[1]], x, y) {
                return false;
            }
            p.hit_pixels.as_ref().is_none_or(|bytes| {
                let index = (y - p.origin[1]) * p.size[0] + (x - p.origin[0]);
                bytes[index as usize * 4 + 3] != 0
            })
        })
    }
    pub fn remove(&mut self, id: i32) {
        self.planes.remove(&id);
        self.dirty = true
    }
    pub fn visible(&mut self, id: i32, on: bool) -> Result<()> {
        self.plane(id)?.visible = on;
        self.dirty = true;
        Ok(())
    }
    pub fn shift(&mut self, id: i32, pos: [i32; 2]) -> Result<()> {
        self.plane(id)?.origin = pos;
        self.dirty = true;
        Ok(())
    }
    pub fn clear(&mut self, id: i32) -> Result<()> {
        if id == -3 {
            self.planes.retain(|k, _| *k < 0);
            self.images.clear()
        } else {
            self.plane(id)?.items.clear()
        }
        self.dirty = true;
        Ok(())
    }
    pub fn load(&mut self, key: String, path: String, pos: [i32; 2], size: [u32; 2]) -> Result<()> {
        ensure!(
            self.images.len() < 4096 && size.iter().all(|v| (1..=16384).contains(v)),
            "image limits"
        );
        self.images.insert(
            key,
            Image {
                path,
                rect: [pos[0], pos[1], size[0] as i32, size[1] as i32],
                plane: 0,
            },
        );
        Ok(())
    }
    pub fn image(&mut self, key: &str) -> Result<&mut Image> {
        self.images
            .get_mut(key)
            .with_context(|| format!("image not loaded: {key}"))
    }
    pub fn hit(&self, key: &str, x: i32, y: i32) -> Result<bool> {
        let img = self.images.get(key).context("unknown hit target")?;
        let p = self.planes.get(&img.plane).context("unknown hit plane")?;
        Ok(contains(
            img.rect,
            x.saturating_sub(p.origin[0]),
            y.saturating_sub(p.origin[1]),
        ))
    }
    pub(super) fn put(&mut self, id: i32, rect: Rect, paint: Value, opaque: bool) -> Result<()> {
        let p = self.plane(id)?;
        if opaque {
            p.items.retain(|([x, y, w, h], _)| {
                !(*x >= rect[0]
                    && *y >= rect[1]
                    && x.saturating_add(*w) <= rect[0].saturating_add(rect[2])
                    && y.saturating_add(*h) <= rect[1].saturating_add(rect[3]))
            });
        }
        ensure!(p.items.len() < 2048, "plane command limit");
        p.items.push((rect, paint));
        self.dirty = true;
        Ok(())
    }
    pub fn text(&mut self, x: i32, y: i32, text: &str, highlight: bool) -> Result<()> {
        self.visible(-2, true)?;
        let color = if highlight {
            [255, 220, 92, 255]
        } else {
            [255; 4]
        };
        self.put(
            -2,
            [x, y, 640i32.saturating_sub(x).clamp(1, 640), 120],
            json!({"kind":"text","font":"default","text":text,"size":18,"color":color}),
            true,
        )
    }
    pub fn animating(&self) -> bool {
        self.shake.is_some() || !self.animations.is_empty()
    }
    pub fn wait_ticks(&self, target: u16, limit: Option<u16>, now: u64) -> Result<u64> {
        let sequence = self
            .animations
            .iter()
            .find(|s| s.target == target)
            .context("unknown scene animation slot or action")?;
        let cycle = sequence.duration();
        let threshold = limit.map_or(cycle, u64::from);
        Ok(threshold.saturating_sub(sequence.ticks(now) % cycle))
    }
    pub fn animate(&mut self, now: u64) -> bool {
        let Some(plane) = self.planes.get_mut(&0) else {
            return false;
        };
        let mut changed = false;
        if let Some((axis, started)) = self.shake {
            let tick = now.saturating_sub(started).saturating_mul(60) / 1000;
            let mut origin = [0; 2];
            if tick < 10 {
                origin[axis] = if tick % 2 == 0 { 2 } else { -2 };
            } else {
                self.shake = None;
            }
            changed = plane.origin != origin;
            plane.origin = origin;
        }
        for sequence in &self.animations {
            let (path, rect) = sequence.frame(now);
            let (area, paint) = &mut plane.items[sequence.layer];
            if paint["asset"].as_str() != Some(path.as_str()) {
                *area = *rect;
                paint["asset"] = json!(path);
                changed = true;
            }
        }
        self.dirty |= changed;
        changed
    }
    pub fn scene(
        &mut self,
        items: Vec<(String, Rect, u8)>,
        mut animations: Vec<super::animation::Sequence>,
        now: u64,
        shake: i32,
    ) -> Result<()> {
        // 4CA700, CScEffectToss and CScEffectRoll alternate a single axis.
        self.shake = match shake {
            0 => Some((1, now)),
            1 => Some((0, now)),
            _ => None,
        };
        self.shift(0, [0, 0])?;
        for a in &mut animations {
            a.start(now)
        }
        self.animations = animations;
        self.clear(0)?;
        for (path, rect, alpha) in items {
            self.put(
                0,
                rect,
                json!({"kind":"image","asset":path,"alpha":alpha}),
                false,
            )?;
        }
        Ok(())
    }
    fn choice_rect(&self, count: usize, i: usize) -> Result<Rect> {
        let [w, h] = self.planes.get(&-2).context("missing UI plane")?.size;
        let step = (h / i32::try_from(count.max(1))?).clamp(1, 48);
        let width = (w * 3 / 4).max(1);
        let top = (h - step * count as i32) / 2;
        Ok([
            (w - width) / 2,
            top + step * i as i32,
            width,
            (step - 4).max(1),
        ])
    }
    pub fn scene_hit(&self, x: i32, y: i32) -> Option<i32> {
        let plane = self.planes.get(&0)?;
        let x = x.saturating_sub(plane.origin[0]);
        let y = y.saturating_sub(plane.origin[1]);
        plane
            .items
            .iter()
            .rposition(|(r, _)| contains(*r, x, y))
            .map(|i| i as i32)
    }
    pub fn choice_at(&self, count: usize, x: i32, y: i32) -> Result<Option<usize>> {
        for i in 0..count {
            if contains(self.choice_rect(count, i)?, x, y) {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }
    pub fn menu(&mut self, options: &[String], focus: usize) -> Result<()> {
        self.clear(-2)?;
        for (i, opt) in options.iter().enumerate() {
            let rect = self.choice_rect(options.len(), i)?;
            let [x, y, w, h] = rect;
            let color = if i == focus {
                [50, 100, 160, 240]
            } else {
                [22, 30, 50, 232]
            };
            self.put(-2, rect, json!({"kind":"solid","color":color}), false)?;
            let size = (h - 4).clamp(1, 20);
            self.put(-2,[x+16,y+4,(w-32).max(1),(h-4).max(1)],
                json!({"kind":"text","font":"default","size":size,"text":opt,"color":[255,255,255,255]}),
                false,
            )?;
        }
        Ok(())
    }
    pub fn overlay_text(&mut self, x: i32, y: i32, text: &str) -> Result<()> {
        let [w, h] = self.plane(-2)?.size;
        self.put(
            -2,
            [
                x,
                y,
                w.saturating_sub(x).clamp(1, w),
                h.saturating_sub(y).clamp(1, h),
            ],
            json!({"kind":"text","font":"default","size":20,"text":text,"color":[255,255,255,255]}),
            false,
        )
    }
    pub fn publish(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let mut next = vec![];
        let mut add = |rect: Rect, paint: Value| {
            let id = next.len() + 1;
            next.push(planes::layer(id, rect, paint));
        };
        for (_, p) in self.planes.range(0..).chain(self.planes.range(..0)) {
            if !p.visible {
                continue;
            }
            for (rect, paint) in &p.items {
                if rect[0] >= p.size[0] || rect[1] >= p.size[1] {
                    continue;
                }
                let mut r = *rect;
                for j in 0..2 {
                    r[j] = r[j].saturating_add(p.origin[j])
                }
                add(r, paint.clone());
            }
        }
        if let Some(name) = &self.edit {
            add(
                [140, 186, 360, 104],
                json!({"kind":"solid","color":[18,24,38,245]}),
            );
            add(
                [158, 204, 330, 75],
                json!({"kind":"text","font":"default","size":20,"text":name,"color":[255,255,255,255]}),
            );
        }
        if self.hud_visible {
            if let Some(date) = &self.date {
                add(
                    [14, 12, 300, 36],
                    json!({"kind":"text","font":"default","size":20,"text":date,"color":[255,255,255,255]}),
                );
            }
            for ([x, y], n) in self.gauges.into_iter().flatten() {
                add(
                    [x, y, 200, 16],
                    json!({"kind":"solid","color":[15,20,32,210]}),
                );
                if n > 0 {
                    add(
                        [x, y, 2 * n.min(100), 16],
                        json!({"kind":"solid","color":[125,210,255,255]}),
                    );
                }
                add(
                    [x.saturating_add(204), y, 100, 24],
                    json!({"kind":"text","font":"default","size":16,"text":n.to_string(),"color":[255,255,255,255]}),
                );
            }
        }
        if let Some(path) = &self.movie {
            let [w, h] = self.planes[&0].size;
            add([0, 0, w, h], json!({"kind":"image","asset":path}));
        }
        let mut ops = vec![];
        for (i, item) in next.iter().enumerate() {
            if self.shown.get(i) != Some(item) {
                ops.push(json!({"op":"put","layer":item}))
            }
        }
        for i in next.len()..self.shown.len() {
            ops.push(json!({"op":"remove","id":i+1}))
        }
        if !ops.is_empty() {
            h.submit_engine(client, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        }
        self.shown = next;
        self.collect(h, client)?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_hit_regions_follow_the_painted_rows() {
        for [w, h] in [[1024, 600], [1280, 720], [640, 480]] {
            let mut stage = Stage::default();
            stage.create(-2, w, h).unwrap();
            stage.menu(&["a".into(), "b".into()], 0).unwrap();
            let [x, y, width, height] = stage.planes[&-2].items[2].0;
            assert_eq!(stage.choice_at(2, x, y).unwrap(), Some(1));
            assert_eq!(stage.choice_at(2, x + width, y).unwrap(), None);
            assert_eq!(stage.choice_at(2, x, y + height).unwrap(), None);
            assert_eq!(stage.choice_at(2, w / 2, h / 2 - 12).unwrap(), Some(0));
        }
    }
    #[test]
    fn hit_uses_plane_and_sprite_offsets_and_half_open_bounds() {
        let mut s = Stage::default();
        s.create(3, 80, 40).unwrap();
        s.shift(3, [90, 100]).unwrap();
        s.load("button".into(), "test".into(), [1, 3], [20, 10])
            .unwrap();
        s.draw(3, "button", true, None).unwrap();
        assert!(s.hit("button", 91, 103).unwrap());
        assert!(!s.hit("button", 111, 103).unwrap());
        assert!(!s.hit("button", 100, 113).unwrap());
        s.images.clear();
        assert_eq!(s.planes[&3].items.len(), 1);
    }
    #[test]
    fn printing_enables_text_plane_and_replaces_previous_prefix() {
        let mut s = Stage::default();
        s.create(-2, 640, 480).unwrap();
        s.text(10, 10, "A", false).unwrap();
        s.text(10, 10, "AB", false).unwrap();
        assert!(s.planes[&-2].visible);
        assert_eq!(s.planes[&-2].items.len(), 1);
        assert_eq!(s.planes[&-2].items[0].1["text"], "AB");
    }
}
