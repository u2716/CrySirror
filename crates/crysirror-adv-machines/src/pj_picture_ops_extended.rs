// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 2019, dispatch at 40E206 and 40E9C4.
use super::*;
use crate::agf::Bitmap;
use serde_json::Value;

impl Settings {
    fn drop_picture_slot(&mut self, scene: &mut Scene, slot: i32) {
        self.planes.forget(slot);
        self.contexts.forget(slot);
        self.copy_order.remove(&slot);
        self.thumbnails.0.remove(&slot);
        self.alpha.remove(&slot);
        self.transforms.remove(&slot);
        self.channels.remove(slot);
        self.picture_ops.remove(slot);
        self.playback.objects.remove(&slot);
        scene.remove(slot);
    }

    // 42033F -> 43A8B0 removes child graphics, not animation cursors
    // started on the same destination. Both 01020F05 button attachments
    // and ANM1 child graphics have separate lifetimes from the parent.
    pub(in crate::pajamas) fn release_children(&mut self, scene: &mut Scene, slot: i32) -> bool {
        let removed = self.clear_object_children(scene, slot);
        let Some(owner) = self.groups.entries.get_mut(&slot) else {
            return removed;
        };
        let children = std::mem::take(&mut owner.children);
        let changed = removed || !children.is_empty();
        for child in children {
            self.drop_picture_slot(scene, child);
        }
        changed
    }

    // 420355 -> 43A940: discard the owner including all ten program
    // bindings. Slot IDs are independent of the 0404xx capture objects.
    pub(in crate::pajamas) fn release_picture(&mut self, scene: &mut Scene, slot: i32) {
        self.drop_object_anim(scene, slot);
        self.release_children(scene, slot);
        self.groups.remove_entry(slot, scene);
        if (8192..32768).contains(&slot) {
            for button in self.groups.entries.values_mut() {
                button.children.retain(|&child| child != slot);
            }
        }
        self.drop_picture_slot(scene, slot);
    }
}

impl Script {
    pub(super) fn picture_extended(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let mut a = [0; 9];
        for (i, v) in a.iter_mut().take((op & 255) as usize - 1).enumerate() {
            *v = value(s, word(&self.code, pos + 4 * (i + 1))?)?;
        }
        let [handle, x, y, z, denom, ..] = a;
        let slot = s.pj.planes.slot(handle);
        // 40E998 and 40E79B both call 43B9E0, which releases each live
        // object before dropping the draw list. Do not reset script variables.
        if op == 0x04000201 || (op == 0x04000102 && handle == -1) {
            let slots = s
                .scene
                .sprites
                .keys()
                .chain(s.scene.pictures.keys())
                .chain(s.pj.thumbnails.0.keys())
                .copied()
                .collect::<BTreeSet<_>>();
            for id in slots {
                s.pj.drop_picture_slot(&mut s.scene, id);
            }
            return Ok(Output::Continue);
        }
        if op == 0x04000102 {
            s.pj.drop_picture_slot(&mut s.scene, slot);
            return Ok(Output::Continue);
        }
        if matches!(op, 0x04001704 | 0x04001705) {
            let src = s.pj.planes.slot(x);
            return duplicate(s, handle, src, y, z);
        }
        if !s.scene.sprites.contains_key(&slot)
            && !s.scene.pictures.contains_key(&slot)
            && !s.pj.thumbnails.0.contains_key(&slot)
        {
            if op == 0x04001803 {
                s.put(0x40000000, 0)?;
            }
            return Ok(Output::Continue);
        }
        match op {
            0x04000403 => {
                // 40EA42 -> 437970. The same placement table used at load.
                let sp = s
                    .scene
                    .sprites
                    .get_mut(&slot)
                    .context("PJ placement missing sprite geometry")?;
                let dims = sp
                    .crop
                    .map(|[_, _, w, h]| [w, h])
                    .or(sp.size)
                    .context("PJ placement missing size")?;
                let mut at = crate::pj_planes::Planes::origin(x, dims, self.screen_size);
                if self.screen_size == [1280, 720]
                    && let Some(&[px, py, _, _]) = s.pj.transforms.get(&slot)
                {
                    if !matches!(x, 0 | 6) {
                        at[0] = (at[0] + dims[0] / 2)
                            .checked_sub(px)
                            .context("PJ anchor x overflow")?;
                    }
                    at[1] = 360i32.checked_sub(py).context("PJ anchor y overflow")?;
                }
                let mut pose = sp.pose;
                pose[..2].copy_from_slice(&at);
                sp.animate(pose, 0)?;
            }
            0x04000606 => {
                // 40EB4D -> 433B00. All three components share one signed
                // denominator, rounded to float before angle normalization.
                let [rx, ry, rz] = [x, y, z].map(|v| {
                    f64::from(
                        (v as f32 / if denom == 0 { 1. } else { denom as f32 }).rem_euclid(360.),
                    )
                });
                s.pj.channels.tilt(slot, [rx, ry]);
                s.pj.transforms.entry(slot).or_insert([0, 0, 0, 100])[2] = rz as i32;
                s.pj.picture_ops.fractions.insert(slot, rz.fract());
            }
            0x04000a0a | 0xf000000a => {
                // 435570 -> 4442F0. Per-vertex deltas accumulate across calls.
                let mut corners =
                    s.pj.picture_ops
                        .warp
                        .get(&slot)
                        .copied()
                        .unwrap_or_default();
                for (v, d) in corners.iter_mut().zip(&a[1..]) {
                    *v = v.checked_add(*d).context("PJ grid delta overflow")?;
                    ensure!(v.unsigned_abs() <= 16384, "PJ grid delta too large");
                }
                if corners == [0; 8] {
                    s.pj.picture_ops.warp.remove(&slot);
                } else {
                    s.pj.picture_ops.warp.insert(slot, corners);
                }
            }
            0x04001803 => {
                ensure!(
                    !s.pj
                        .groups
                        .entries
                        .get(&slot)
                        .is_some_and(|b| !b.children.is_empty()),
                    "unsupported recursive PJ child picture filter"
                );
                // 40F3B2 -> 43BA40. The replacement owns a private texture.
                let mode = match x {
                    9 => 1,
                    1 => 2,
                    other => other,
                };
                if let Some(image) = s.pj.thumbnails.0.get(&slot).cloned() {
                    filter(s, slot, mode, image)?;
                } else if let Some(path) = s.scene.pictures.get(&slot) {
                    return Ok(Output::GraphicTransfer(
                        path.clone(),
                        graphic::Transfer::Filter { slot, mode },
                    ));
                } else {
                    s.put(0x40000000, 0)?;
                }
            }
            _ => anyhow::bail!("unknown PJ picture operation {op:#x}"),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

// 40F43F/40F2E4 -> 43CEA0 -> 437470. A bit-0 copy clones the animation
// records; bit 1 recurses into linked pictures, absent for leaf images.
fn duplicate(s: &mut State, dst: i32, src: i32, offset: i32, flags: i32) -> Result<Output> {
    ensure!(
        (1..4096).contains(&dst) && (0..=65535).contains(&src),
        "unsupported PJ copy handle"
    );
    ensure!(
        flags & 2 == 0
            || !s
                .pj
                .groups
                .entries
                .get(&src)
                .is_some_and(|b| !b.children.is_empty()),
        "unsupported recursive PJ child picture copy"
    );
    let file = s.scene.pictures.get(&src).cloned();
    let pixels = s.pj.thumbnails.0.get(&src).cloned();
    if file.is_none() && pixels.is_none() {
        s.put(0x40000000, 0)?;
        return Ok(Output::Continue);
    }
    let sprite = s.scene.sprites.get(&src).cloned();
    let group =
        s.pj.picture_ops
            .group(src)
            .or_else(|| s.pj.copy_order.get(&src).copied())
            .unwrap_or(src)
            .wrapping_add(offset);
    if let Some(img) = pixels {
        s.pj.thumbnails.set(dst, img)?;
    } else {
        s.pj.thumbnails.0.remove(&dst);
    }
    s.scene.remove(dst);
    if let Some(file) = file {
        s.scene.pictures.insert(dst, file);
    }
    if let Some(sprite) = sprite {
        s.scene.sprites.insert(dst, sprite);
    }
    s.pj.planes.forget(dst);
    s.pj.contexts.layer(dst);
    s.pj.channels.copy(src, dst);
    s.pj.picture_ops.copy(src, dst);
    s.pj.picture_ops.order.remove(&dst);
    s.pj.picture_ops.set_group(dst, group);
    s.pj.copy_order.insert(dst, group);
    if flags & 1 == 0 {
        s.pj.picture_ops.sheets.remove(&dst);
        s.pj.picture_ops.programs.remove(&dst);
    }
    if let Some(a) = s.pj.alpha.get(&src).copied() {
        s.pj.alpha.insert(dst, a);
    } else {
        s.pj.alpha.remove(&dst);
    }
    if let Some(t) = s.pj.transforms.get(&src).copied() {
        s.pj.transforms.insert(dst, t);
    } else {
        s.pj.transforms.remove(&dst);
    }
    s.put(0x40000000, dst)?;
    Ok(Output::Continue)
}

// 40F3B2 maps script mode 1 to kernel 2 and 9 to 1. The asset bytes are
// BGRA in the 2019 player and RGBA in the host image service.
pub(in crate::pajamas) fn filter(
    s: &mut State,
    slot: i32,
    mode: i32,
    mut image: Bitmap,
) -> Result<()> {
    ensure!(image.valid(), "invalid PJ filter image");
    let hue = hue(mode as u32);
    if mode != 0 {
        for p in std::sync::Arc::make_mut(&mut image.rgba).chunks_exact_mut(4) {
            let [r, g, b] = [p[0], p[1], p[2]].map(u32::from);
            let rgb = match mode {
                1 => [((77 * (r + 2 * g) + 25 * b) >> 8) as u8; 3],
                2 => {
                    let y = (0.299f32 as f64 * r as f64
                        + 0.587f32 as f64 * g as f64
                        + 0.114f32 as f64 * b as f64) as f32;
                    [0.866f32, 0.768, 0.647].map(|c| (y as f64 * c as f64) as u8)
                }
                _ => tint([r, g, b], hue),
            };
            p[..3].copy_from_slice(&rgb);
        }
    }
    s.pj.thumbnails.set(slot, image)?;
    s.scene.pictures.remove(&slot);
    s.scene.dirty = true;
    s.put(0x40000000, 1)
}

// 4406D0 selects the last channel on ties. Color arithmetic is unsigned
// until the sign test before packing the hue into the high word.
fn hue(rgb: u32) -> u32 {
    let [b, g, r, _] = rgb.to_le_bytes().map(u32::from);
    let high = r.max(g).max(b);
    let range = high - r.min(g).min(b);
    if range == 0 {
        return 0;
    }
    let (base, a, c) = if high == b {
        (240, r, g)
    } else if high == g {
        (120, b, r)
    } else {
        (0, g, b)
    };
    let angle = (a.wrapping_sub(c).wrapping_mul(60) / range).wrapping_add(base);
    (if (angle as i32) < 0 {
        angle.wrapping_add(360)
    } else {
        angle
    }) & 0xffff
}
fn tint([r, g, b]: [u32; 3], h: u32) -> [u8; 3] {
    let v = r.max(g).max(b);
    if v == 0 {
        return [0; 3];
    }
    let sat = 255 * (v - r.min(g).min(b)) / v;
    let f = h * 6 % 360;
    let scale = |q| v * (255 - q) / 255;
    let low = scale(sat);
    let up = scale((360 - f) * sat / 360);
    let down = scale(f * sat / 360);
    match h / 60 {
        0 => [v, up, low],
        1 => [down, v, low],
        2 => [low, v, up],
        3 => [low, down, v],
        4 => [up, low, v],
        _ => [v, low, down],
    }
    .map(|c| c as u8)
}

impl Pictures {
    pub(super) fn decorate_extended(&self, layers: &mut Layers) {
        for (&slot, &z) in &self.fractions {
            if let Some(l) = layers.get_mut(&(100002 + slot as u32)) {
                let base = l["transform"]["rotate"].as_f64().unwrap_or(0.);
                l["transform"]["rotate"] = json!(base + z.to_radians());
            }
        }
        for (&slot, &corner) in &self.warp {
            if let Some(l) = layers.get_mut(&(100002 + slot as u32)) {
                grid(l, corner.map(f64::from));
            }
        }
    }
}

// 4178E8 (both 04000A0A and F000000A) -> 4442F0. The worker walks
// 256px texture tiles; deltas at tile boundaries are shared by both
// neighboring quads. Its two Y slopes use +18 - +10 and +28 - +20,
// but 4443C3 loads the right intercept from +18, too.
fn grid(l: &mut Value, d: [f64; 8]) {
    if l["paint"]["kind"] != "image" {
        return;
    }
    let width = l["rect"][2].as_f64().unwrap_or(1.).clamp(1., 16384.);
    let height = l["rect"][3].as_f64().unwrap_or(1.).clamp(1., 16384.);
    let [u, v, r, b]: [f64; 4] =
        std::array::from_fn(|i| l["uv"][i].as_f64().unwrap_or(if i < 2 { 0. } else { 1. }));
    let color: [f32; 4] = std::array::from_fn(|i| {
        let c = l["paint"]["tint"][i].as_u64().unwrap_or(255) as u8;
        if i == 3 {
            c as f32 / 255.
        } else {
            crysirror_image::color::srgb8_to_linear(c)
        }
    });
    let (cols, rows) = ((width / 256.).ceil() as u32, (height / 256.).ceil() as u32);
    let mut points = Vec::new();
    let mut indices = Vec::new();
    let mut min = [f64::MAX; 2];
    let mut max = [f64::MIN; 2];
    for j in 0..=rows {
        let y = (j as f64 * 256.).min(height);
        let fy = y / height;
        let left = [d[0] + fy * (d[4] - d[0]), d[1] + fy * (d[3] - d[1])];
        let right = [d[2] + fy * (d[6] - d[2]), d[3] + fy * (d[7] - d[5])];
        for i in 0..=cols {
            let x = (i as f64 * 256.).min(width);
            let fx = x / width;
            let at = [
                x + left[0] + fx * (right[0] - left[0]),
                y + left[1] + fx * (right[1] - left[1]),
            ];
            for k in 0..2 {
                min[k] = min[k].min(at[k]);
                max[k] = max[k].max(at[k]);
            }
            points.push((at, [u + fx * (r - u), v + fy * (b - v)]));
            if i < cols && j < rows {
                let n = j * (cols + 1) + i;
                indices.extend([n, n + 1, n + cols + 1, n + cols + 1, n + 1, n + cols + 2]);
            }
        }
    }
    let dims = [0, 1].map(|k| (max[k] - min[k]).ceil().clamp(1., 16384.) as u32);
    let vertices = points
        .into_iter()
        .map(|([x, y], uv)| json!({"position":[x-min[0],y-min[1],0.5,1.],"uv":uv,"color":color}))
        .collect::<Vec<_>>();
    for k in 0..2 {
        l["rect"][k] = json!(l["rect"][k].as_f64().unwrap_or(0.) + min[k]);
        l["rect"][k + 2] = json!(dims[k]);
        let key = ["pivot_x", "pivot_y"][k];
        if let Some(pivot) = l["transform"][key].as_f64() {
            l["transform"][key] = json!(pivot - min[k]);
        }
    }
    let texture = l["paint"]["asset"].take();
    l.as_object_mut().unwrap().remove("uv");
    l["paint"] = json!({"kind":"projected_mesh","frame":{"size":dims,"parts":[{"texture":texture,"vertices":vertices,"indices":indices}]}});
}
