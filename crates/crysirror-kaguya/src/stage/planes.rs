// SPDX-License-Identifier: MPL-2.0
use super::*;
use anyhow::bail;
use crysirror_core::image_processing::{ImageJob, ImageProcessState, ImageResource, RgbaImage};
use crysirror_image::{
    ImageSurface,
    associated::map_coverage_alpha,
    box_blur_clipped::BoxBlurClipped,
    rgb_lut::{RgbLookup, RgbLookupProfile},
};
use crysirror_tasks::{Task, TaskPool};
use std::{collections::BTreeSet, sync::Arc};

type Item = (Rect, Value);
type Items = Vec<Item>;

fn intersect([x, y, w, h]: Rect, [a, b, c, d]: Rect) -> Option<Rect> {
    let left = x.max(a);
    let top = y.max(b);
    let right = x.saturating_add(w).min(a.saturating_add(c));
    let bottom = y.saturating_add(h).min(b.saturating_add(d));
    (left < right && top < bottom).then(|| [left, top, right - left, bottom - top])
}
fn bounds((r, v): &Item) -> Rect {
    let Some(c) = v.get("_crop") else { return *r };
    let [x, y, w, h]: Rect = serde_json::from_value(c.clone()).expect("internal source crop");
    [r[0].saturating_add(x), r[1].saturating_add(y), w, h]
}
fn clipped(item: &Item, area: Rect) -> Option<Item> {
    let r = intersect(bounds(item), area)?;
    let (rect, mut v) = item.clone();
    if r != rect {
        v["_crop"] = json!([r[0] - rect[0], r[1] - rect[1], r[2], r[3]])
    }
    Some((rect, v))
}
fn outside(item: &Item, area: Rect, out: &mut Items) {
    let [x, y, w, h] = bounds(item);
    let Some([a, b, c, d]) = intersect([x, y, w, h], area) else {
        out.push(item.clone());
        return;
    };
    for part in [
        [x, y, w, b - y],
        [x, b, a - x, d],
        [a + c, b, w - (a - x) - c, d],
        [x, b + d, w, h - (b - y) - d],
    ] {
        if let Some(p) = clipped(item, part) {
            out.push(p)
        }
    }
}
pub(super) fn layer(id: usize, rect: Rect, mut paint: Value) -> Value {
    let p = paint.as_object_mut().expect("internal layer paint");
    let alpha = p.remove("alpha").unwrap_or(json!(255));
    let crop = p.remove("_crop");
    json!({"id":id,"order":[id,0],"rect":rect,"paint":paint,"opacity":alpha,"source_crop":crop})
}
fn asset(path: &str, rect: Rect) -> Item {
    (rect, json!({"kind":"image","asset":path}))
}
#[derive(Default)]
pub(super) struct Buffers {
    shots: [Option<Items>; 2],
    live: BTreeSet<String>,
    wipe: Option<(i32, Option<String>, u8, u8, String)>,
}
#[derive(Clone)]
pub(crate) enum Target {
    Plane(i32),
    Image(String),
}
#[derive(Clone, Copy)]
pub(crate) enum Effect {
    Blur(Option<Rect>),
    Alpha(u8),
    Fade(u16, u8),
    Reveal(u8, u8),
}
pub(crate) struct EffectJob {
    dest: Target,
    source: Option<String>,
    rect: Rect,
    effect: Effect,
    capture: Option<ImageJob>,
    processed: Option<Task<RgbaImage>>,
}
fn revealed(mode: u8, t: u8, x: u32, y: u32, height: u32) -> bool {
    match t {
        0 => return false,
        255 => return true,
        _ => {}
    }
    let n = u32::from(t);
    match mode {
        0 => {
            y.abs_diff(height / 2) <= (height / 2) * n / 255
                && y < height / 2 + (height / 2) * n / 255
        }
        1..=3 => {
            let period = 2 << mode;
            x % period < n * period / 256 && y % period < n * period / 256
        }
        _ => {
            let period = if mode & 2 == 0 { 8 } else { 16 };
            let i = if mode < 8 { x } else { y } % period;
            let phase = if mode & 1 == 0 { i } else { period - 1 - i };
            phase <= n * period / 256
        }
    }
}
fn process(
    effect: Effect,
    src: &dyn ImageResource,
    check: &dyn Fn() -> Result<()>,
) -> Result<RgbaImage> {
    let [width, height] = src.size();
    let mut image = ImageSurface {
        width,
        height,
        rgba: src.rgba().to_vec(),
    };
    image.validate()?;
    match effect {
        Effect::Alpha(a) | Effect::Reveal(_, a) => {
            let mut coverage = Vec::with_capacity(image.rgba.len() / 4);
            for (y, row) in image.rgba.chunks_exact(width as usize * 4).enumerate() {
                check()?;
                for (x, p) in row.chunks_exact(4).enumerate() {
                    coverage.push(match effect {
                        Effect::Reveal(m, _) if !revealed(m, a, x as u32, y as u32, height) => 0,
                        _ => p[3],
                    })
                }
            }
            let alpha = if matches!(effect, Effect::Alpha(_)) {
                a
            } else {
                0
            };
            map_coverage_alpha(
                &mut image.rgba,
                &coverage,
                &std::array::from_fn(|v| v as u8 | alpha),
            )?;
        }
        Effect::Blur(region) => {
            let full = [0, 0, width as i32, height as i32];
            if let Some([x, y, w, h]) = intersect(region.unwrap_or(full), full) {
                let blur = BoxBlurClipped {
                    radius: 1,
                    repeat_far_edge: false,
                }
                .apply(&image, check)?;
                for row in y..y + h {
                    let start = 4 * (row as usize * width as usize + x as usize);
                    let r = start..start + 4 * w as usize;
                    image.rgba[r.clone()].copy_from_slice(&blur.rgba[r])
                }
            }
        }
        Effect::Fade(op, a) => {
            let d = 255 - a;
            let lut: Vec<_> = (0..=255u8)
                .map(|v| match op {
                    48 => v.saturating_sub(d),
                    49 => v.saturating_add(d),
                    _ => (v >> 1).max(v.saturating_sub(d >> 1)),
                })
                .collect();
            image = RgbLookup {
                red: lut.clone(),
                green: lut.clone(),
                blue: lut,
                profile: RgbLookupProfile::StraightRgba,
            }
            .apply(&image, check)?;
        }
    }
    Ok(RgbaImage::new(
        src.client(),
        [width, height],
        image.rgba.into(),
    )?)
}
impl EffectJob {
    pub fn present(&self) -> bool {
        matches!(self.dest, Target::Plane(-1))
    }
    pub(crate) fn ready(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        pool: &TaskPool,
        stage: &mut Stage,
    ) -> Result<bool> {
        if let Some(job) = &mut self.capture {
            let src = match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(s) => bail!("Adv05 capture: {s}"),
                ImageProcessState::Ready(src) => src,
            };
            let effect = self.effect;
            self.processed = Some(pool.spawn(move |c| {
                process(effect, src.as_ref(), &|| {
                    c.check()?;
                    Ok(())
                })
            })?);
            self.capture = None;
            return Ok(false);
        }
        let Some(img) = self
            .processed
            .as_mut()
            .context("missing filter job")?
            .try_take()?
        else {
            return Ok(false);
        };
        let path = h
            .publish_image_resource(id, 1, Arc::new(img))?
            .path
            .relative()
            .to_string();
        stage.buffers.live.insert(path.clone());
        match &self.dest {
            Target::Image(key) => stage.image(key)?.path = path,
            Target::Plane(dst) => {
                let item = asset(&path, self.rect);
                if let Effect::Reveal(mode, t) = self.effect {
                    // Progressively wider masks from the same frozen source
                    // replace the last result. Keep intervening draws intact.
                    if let Some((plane, source, kind, previous, old)) = &stage.buffers.wipe
                        && plane == dst
                        && *source == self.source
                        && *kind == mode
                        && *previous <= t
                        && let Some(p) = stage.planes.get_mut(dst)
                        && p.items.last().is_some_and(|(r, v)| {
                            *r == self.rect && v["asset"] == *old && v.get("_crop").is_none()
                        })
                    {
                        p.items.pop();
                    }
                    stage.buffers.wipe = Some((*dst, self.source.clone(), mode, t, path));
                    stage.put(*dst, item.0, item.1, false)?;
                } else {
                    stage.plane(*dst)?.items = vec![item];
                    stage.dirty = true;
                }
            }
        }
        stage.collect(h, id)?;
        Ok(true)
    }
}
impl Stage {
    pub fn erase(&mut self, id: i32, area: Rect) -> Result<()> {
        let p = self.plane(id)?;
        let mut items = vec![];
        for i in &p.items {
            outside(i, area, &mut items)
        }
        ensure!(items.len() <= 2048, "plane fragments");
        p.items = items;
        self.dirty = true;
        Ok(())
    }
    fn source(&self, id: i32) -> Result<Items> {
        if id != -1 {
            return Ok(self
                .planes
                .get(&id)
                .context("missing source plane")?
                .items
                .clone());
        }
        let mut out = vec![];
        for (_, p) in self.planes.range(0..).chain(self.planes.range(..0)) {
            if !p.visible {
                continue;
            }
            let [w, h] = p.size;
            for i in &p.items {
                if let Some((mut rect, paint)) = clipped(i, [0, 0, w, h]) {
                    for j in 0..2 {
                        rect[j] = rect[j].saturating_add(p.origin[j]);
                    }
                    out.push((rect, paint));
                }
            }
        }
        ensure!(out.len() <= 2048, "snapshot layer limit");
        Ok(out)
    }
    pub fn copy_plane(&mut self, dst: i32, src: i32, region: Option<Rect>) -> Result<()> {
        let [w, h] = self.plane(src)?.size;
        let Some(area) = intersect(region.unwrap_or([0, 0, w, h]), [0, 0, w, h]) else {
            return Ok(());
        };
        let items: Items = self
            .source(src)?
            .iter()
            .filter_map(|i| clipped(i, area))
            .collect();
        self.erase(dst, area)?;
        let p = self.plane(dst)?;
        ensure!(p.items.len() + items.len() <= 2048, "plane copy limit");
        p.items.extend(items);
        Ok(())
    }
    pub fn draw(&mut self, id: i32, key: &str, opaque: bool, region: Option<Rect>) -> Result<()> {
        let img = self.image(key)?;
        img.plane = id;
        let item = asset(&img.path, img.rect);
        let [x, y, _, _] = img.rect;
        let item = if let Some([a, b, w, h]) = region {
            let Some(i) = clipped(&item, [x.saturating_add(a), y.saturating_add(b), w, h]) else {
                return Ok(());
            };
            i
        } else {
            item
        };
        if opaque {
            self.erase(id, bounds(&item))?
        }
        self.put(id, item.0, item.1, false)
    }
    pub fn capture(&mut self, index: usize, src: i32) -> Result<()> {
        let shot = self.source(src)?;
        if index == 0 {
            self.release_shots()
        }
        self.buffers.shots[index] = Some(shot);
        Ok(())
    }
    pub fn release_shots(&mut self) {
        self.buffers.wipe = None;
        self.buffers.shots = Default::default()
    }
    fn shot(&self, n: usize) -> Result<Items> {
        self.buffers.shots[n].clone().context("missing fade source")
    }
    pub fn blend(&mut self, dst: i32, t: u8) -> Result<()> {
        let mut items = self.shot(0)?;
        let mut top = self.shot(1)?;
        if t == 255 {
            items.clear()
        } else if t == 0 {
            top.clear()
        } else {
            for (_, v) in &mut top {
                v["alpha"] = json!(v["alpha"].as_u64().unwrap_or(255) * u64::from(t) / 255)
            }
        }
        items.extend(top);
        ensure!(items.len() <= 2048, "blend layer limit");
        self.plane(dst)?.items = items;
        self.dirty = true;
        Ok(())
    }
    pub fn effect(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        dest: Target,
        src: Option<String>,
        effect: Effect,
    ) -> Result<EffectJob> {
        let (items, rect) = match (&dest, &src) {
            (Target::Image(key), _) | (_, Some(key)) => {
                let img = self.image(key)?;
                let [x, y, w, h] = img.rect;
                let pos = if matches!(effect, Effect::Reveal(..)) {
                    [x, y, w, h]
                } else {
                    [0, 0, w, h]
                };
                (vec![asset(&img.path, [0, 0, w, h])], pos)
            }
            (Target::Plane(n), None) => {
                let [w, h] = self.plane(*n)?.size;
                let items = if matches!(effect, Effect::Fade(..) | Effect::Reveal(..)) {
                    self.shot(0)?
                } else {
                    self.source(*n)?
                };
                (items, [0, 0, w, h])
            }
        };
        ensure!(
            i64::from(rect[2]) * i64::from(rect[3]) <= 16_777_216,
            "filter size limit"
        );
        let ops: Vec<_> = items
            .into_iter()
            .enumerate()
            .map(|(i, (r, p))| json!({"op":"put","layer":layer(i+1,r,p)}))
            .collect();
        let capture = h.begin_detached_layers_image(
            id,
            [rect[2] as u32, rect[3] as u32],
            [i32::MAX; 2],
            &serde_json::to_vec(&ops)?,
        )?;
        let source = src
            .map(|key| self.image(&key).map(|img| img.path.clone()))
            .transpose()?;
        Ok(EffectJob {
            dest,
            source,
            rect,
            effect,
            capture: Some(capture),
            processed: None,
        })
    }
    pub(super) fn collect(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if self.buffers.live.is_empty() {
            return Ok(());
        }
        let paths: BTreeSet<&str> = self
            .planes
            .values()
            .flat_map(|p| p.items.iter())
            .chain(self.buffers.shots.iter().flatten().flatten())
            .filter_map(|(_, v)| v["asset"].as_str())
            .chain(self.images.values().map(|i| i.path.as_str()))
            .chain(
                self.shown
                    .iter()
                    .filter_map(|v| v["paint"]["asset"].as_str()),
            )
            .collect();
        for path in self.buffers.live.clone() {
            if !paths.contains(path.as_str()) {
                h.release_image_resource(id, &path)?;
                self.buffers.live.remove(&path);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_crops_and_self_copy_keep_source_coordinates() {
        let mut s = Stage::default();
        s.create(1, 40, 40).unwrap();
        s.load("a".into(), "a".into(), [4, 6], [30, 30]).unwrap();
        s.draw(1, "a", true, Some([2, 3, 17, 19])).unwrap();
        s.erase(1, [8, 10, 5, 6]).unwrap();
        s.copy_plane(1, 1, Some([7, 11, 13, 14])).unwrap();
        let mut visited = BTreeSet::new();
        for item in &s.planes[&1].items {
            assert_eq!(item.0, [4, 6, 30, 30]);
            let [x, y, w, h] = bounds(item);
            for i in x..x + w {
                for j in y..y + h {
                    assert!(visited.insert((i, j)));
                    assert!(!(8..13).contains(&i) || !(10..16).contains(&j));
                }
            }
        }
        assert_eq!(visited.len(), 17 * 19 - 5 * 6);
    }
    #[test]
    fn every_reveal_is_monotone_and_has_both_endpoints() {
        for mode in 0..12 {
            let mut previous = 0;
            for t in 0..=255 {
                let n = (0..1024)
                    .filter(|i| revealed(mode, t, i % 32, i / 32, 32))
                    .count();
                assert!(n >= previous);
                if t == 0 {
                    assert_eq!(n, 0)
                }
                if t == 128 {
                    assert!(n > 0 && n < 1024)
                }
                if t == 255 {
                    assert_eq!(n, 1024)
                }
                previous = n
            }
        }
        assert!(revealed(4, 1, 0, 1, 32));
        assert!(!revealed(5, 1, 0, 1, 32));
        assert!(revealed(9, 1, 0, 7, 32));
    }
    #[test]
    fn stored_bytes_follow_the_adv05_channel_tables() {
        let src = RgbaImage::new(ClientId(1), [1, 1], Arc::from([15, 128, 255, 5])).unwrap();
        for (effect, expected) in [
            (Effect::Alpha(18), [15, 128, 255, 23]),
            (Effect::Fade(48, 128), [0, 1, 128, 5]),
            (Effect::Fade(49, 128), [142, 255, 255, 5]),
            (Effect::Fade(51, 128), [7, 65, 192, 5]),
        ] {
            let img = process(effect, &src, &|| Ok(())).unwrap();
            assert_eq!(img.rgba().as_ref(), &expected);
        }
    }
}
