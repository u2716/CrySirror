// SPDX-License-Identifier: MPL-2.0
//! Object handles survive surface replacement. A bind changes the source
//! rectangle without discarding the handle's transform or animation channels.
use super::*;
use serde_json::json;
#[path = "age_cycle.rs"]
mod cycle;
#[path = "age_gfx.rs"]
mod gfx;
pub(in crate::age) use gfx::Coverage;
pub(crate) use gfx::SurfaceText;
#[path = "age_transform.rs"]
mod transform;
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Registry {
    objects: BTreeMap<i32, Object>,
    #[serde(default)]
    resident: std::collections::BTreeSet<u32>,
    // SYS3288 picture alpha belongs to the slot, not later raster writes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    planes: BTreeMap<u32, crate::agf::Plane>,
    // A colour key belongs to the original load, not the per-blit key table.
    #[serde(default)]
    load_keys: BTreeMap<u32, [u8; 3]>,
    #[serde(skip)]
    changed_key: Option<u32>,
    #[serde(default)]
    range: transform::Range,
    #[serde(default)]
    digits: BTreeMap<i32, [i32; 7]>,
    #[serde(default)]
    polygons: BTreeMap<i32, Polygon>,
    #[serde(default)]
    waiting: bool,
    #[serde(default)]
    window_ms: u32,
    #[serde(default)]
    seeded: bool,
    #[serde(default)]
    service_flags: u32,
    depth: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Tween {
    start: [u8; 4],
    end: [u8; 4],
    delay: u32,
    duration: u32,
    elapsed: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Object {
    #[serde(default)]
    cycles: Option<Box<cycle::Cycles>>,
    #[serde(default)]
    cells: Option<cycle::Cells>,
    #[serde(default)]
    motion: transform::Motion,
    #[serde(default)]
    control: i32,
    surface: Option<u32>,
    source: [i32; 4],
    position: [f32; 2],
    translate: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 4],
    tint: [u8; 4],
    mode: i32,
    tween: Option<Tween>,
}
impl Default for Object {
    fn default() -> Self {
        Self {
            control: 0,
            cycles: None,
            cells: None,
            motion: Default::default(),
            surface: None,
            source: [0; 4],
            position: [0.; 2],
            translate: [0.; 3],
            scale: [1.; 3],
            rotation: [0.; 4],
            tint: [255; 4],
            mode: 0,
            tween: None,
        }
    }
}
impl Registry {
    fn force(&mut self) {
        if self.service_flags & 2 != 0 {
            return;
        }
        self.window_ms = 0;
        for o in self.objects.values_mut().filter(|o| o.control & 1 == 0) {
            o.advance_motion(u32::MAX);
            o.tick_cycles(0);
            finish_color(&mut o.tint, &mut o.tween);
        }
        self.range.tick(u32::MAX);
        for p in self.polygons.values_mut().filter(|p| p.animating()) {
            finish_color(&mut p.tint, &mut p.tween);
        }
    }
    fn clear_once(&mut self) {
        if self.service_flags & 0x10000 != 0 {
            self.service_flags = 0;
        }
    }
}
impl Display {
    // gfx_object_get_color (4.43B, 0x49c8f0) returns white for an
    // unallocated handle. Reading a component never allocates an object.
    pub(super) fn effect_color(&self, handle: i32, alpha: i32, rgb: i32) -> [u8; 4] {
        let old = self
            .graphics
            .objects
            .get(&handle)
            .map_or([255; 4], |o| o.tint);
        color(old, alpha, rgb)
    }
    pub(super) fn bind_text_line(
        &mut self,
        id: i32,
        surface: u32,
        source: [i32; 4],
        position: [i32; 2],
        [mode, alpha, rgb]: [i32; 3],
        [delay, duration, ta, trgb]: [i32; 4],
    ) -> Result<()> {
        ensure!(surface < 1000, "invalid AGE line surface {surface}");
        ensure!(
            self.graphics.objects.len() < 65536 || self.graphics.objects.contains_key(&id),
            "object budget"
        );
        let mut obj = Object {
            surface: Some(surface),
            source,
            position: position.map(|v| v as f32),
            mode,
            tint: color([255; 4], alpha, rgb),
            ..Default::default()
        };
        if duration > 0 {
            obj.tween = Some(Tween {
                start: obj.tint,
                end: color(obj.tint, ta, trgb),
                delay: delay.max(0) as u32,
                duration: duration as u32,
                elapsed: 0,
            });
        }
        self.graphics.objects.insert(id, obj);
        Ok(())
    }
    pub(super) fn clear_text_line(&mut self, id: i32) {
        self.graphics.objects.remove(&id);
        self.graphics.polygons.remove(&id);
        self.d2d.remove_range(id, i64::from(id) + 1);
        self.live.remove_range(id, i64::from(id) + 1);
        self.models.erase(id, 1);
    }
    pub fn batching(&self) -> bool {
        self.graphics.depth != 0
    }
    pub(super) fn tick_cycles(&mut self, dt: u32) -> bool {
        let mut dirty = false;
        for obj in self.graphics.objects.values_mut() {
            dirty |= obj.tick_cycles(dt);
        }
        dirty
    }
    #[cfg(test)]
    pub fn animate_objects(&mut self, dt: u32) -> bool {
        self.animate_objects_at(dt, dt)
    }
    pub(crate) fn animate_objects_at(&mut self, dt: u32, cycle_dt: u32) -> bool {
        if self.batching() && !self.graphics.waiting {
            return false;
        }
        let mut dirty = self.graphics.range.tick(dt) | self.d2d.animated() | self.live.tick(dt);
        for command in self.commands.values_mut() {
            dirty |= command.advance(dt);
        }
        for obj in self.graphics.objects.values_mut() {
            dirty |= obj.advance_motion(dt);
            dirty |= obj.tick_cycles(cycle_dt);
            dirty |= advance_color(&mut obj.tint, &mut obj.tween, dt);
            if obj.tween.is_none() && !obj.pending() {
                obj.control &= !1;
            }
        }
        for poly in self
            .graphics
            .polygons
            .values_mut()
            .filter(|p| p.animating())
        {
            dirty |= advance_color(&mut poly.tint, &mut poly.tween, dt);
        }
        if self.graphics.waiting && self.graphics.window_ms > 0 {
            if self.graphics.seeded {
                self.graphics.window_ms = self.graphics.window_ms.saturating_sub(dt);
            }
            self.graphics.seeded = true;
        }
        if self.graphics.waiting && self.graphics.window_ms == 0 && !self.has_effects() {
            self.graphics.clear_once();
            self.graphics.waiting = false;
        }
        dirty
    }
    pub(crate) fn effect_rect(&self, handle: i32) -> Option<[i32; 4]> {
        self.graphics.objects.get(&handle).map(|o| {
            [
                o.position[0] as i32,
                o.position[1] as i32,
                o.source[2],
                o.source[3],
            ]
        })
    }
    pub(crate) fn draw_objects(
        &self,
        layers: &mut crate::scene::Layers,
        paths: &BTreeMap<u32, (String, [u32; 2])>,
    ) {
        for (&id, obj) in &self.graphics.objects {
            let Some((path, [w, h])) = obj.surface.and_then(|k| paths.get(&k)) else {
                continue;
            };
            let [x, y, width, height] = obj.sample_rect();
            if width <= 0 || height <= 0 {
                continue;
            }
            let Some(matrix) = obj.draw_matrix(id, &self.graphics.range) else {
                continue;
            };
            let [dx, dy] = obj.position.map(|v| v as i32);
            let (w, h) = (*w as f32, *h as f32);
            let blend = match obj.mode {
                1 => "add",
                2 => "opaque",
                3 => "subtract",
                _ => "normal",
            };
            let key = id as u32;
            layers.insert(
                key,
                json!({"id":key,"order":[id,0],"rect":[dx,dy,width,height],
                "paint":{"kind":"image","asset":path,"tint":obj.sample_tint()},"blend":blend,
                "transform":{"local_matrix":matrix},
                "uv":[x as f32/w,y as f32/h,(x as f32+width as f32)/w,(y as f32+height as f32)/h]}),
            );
        }
    }
}
pub(super) fn argc(op: u32) -> Option<u32> {
    Some(match op {
        0x1f4..=0x1f6 | 0x21c | 0x243 | 0x244 => 0,
        0x214 | 0x21d | 0x242 => 2,
        0x20c | 0x20e | 0x23d => 0,
        0x20d | 0x238 | 0x24e => 1,
        0x222 => 2,
        0x230 => 1,
        0x231 | 0x232 => 4,
        0x233..=0x235 | 0x264 => 5,
        0x239 => 6,
        0x13a => 6,
        0x217..=0x21a | 0x22b => 4,
        0x21e | 0x220 | 0x227 | 0x22e | 0x255 => 6,
        0x21f => 7,
        0x226 | 0x228 | 0x229 | 0x22d | 0x22f | 0x254 | 0x256 | 0x257 => 5,
        0x22a | 0x22c => 3,
        0x253 => 2,
        0x2da => 8,
        0x13b | 0x23b => 7,
        0x320 => 10,
        0x321 => 3,
        0x322 => 4,
        0x323 => 5,
        0x324 | 0x32b => 0,
        0x327 | 0x32a | 0x32f | 0x340 => 1,
        0x325 | 0x329 | 0x32d => 2,
        0x328 | 0x33d | 0x33f => 3,
        0x326 => 4,
        0x32c => 6,
        0x32e => 11,
        0x1fa | 0x1fc | 0x20a => 1,
        0x1f7 | 0x215 => 2,
        0x208 | 0x249 | 0x24a => 3,
        0x89 | 0x204 | 0x221 => 4,
        0x8a | 0x205 => 6,
        0x1fd | 0x1ff | 0x203 => 4,
        0x1fe | 0x202 => 5,
        0x1fb | 0x207 => 8,
        _ => return None,
    })
}
fn color(old: [u8; 4], alpha: i32, rgb: i32) -> [u8; 4] {
    let [_, r, g, b] = rgb.to_be_bytes();
    let mut out = old;
    if alpha >= 0 {
        out[3] = alpha.min(255) as u8;
    }
    if rgb >= 0 {
        out[..3].copy_from_slice(&[r, g, b]);
    }
    out
}
impl Script {
    pub(super) fn object_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        if matches!(op, 0x89 | 0x8a | 0x204 | 0x205 | 0x221 | 0x249 | 0x24a) {
            return self.surface_op(s, op, a);
        }
        if matches!(op, 0x230..=0x235 | 0x239 | 0x264) {
            return self.cycle_op(s, op, a);
        }
        if matches!(op, 0x324..=0x32f | 0x33d | 0x33f | 0x340) {
            return self.weather_op(s, op, a);
        }
        if matches!(op,0x217..=0x21a|0x21e..=0x220|0x226..=0x22f|0x253..=0x257) {
            return self.transform_op(s, op, a);
        }
        if op == 0x320 {
            let id = n(0)?;
            let count = n(8)?;
            ensure!(
                (1..=1_000_000).contains(&count),
                "invalid polygon vertex count {count}"
            );
            let count = count as u32;
            let flags = n(9)?;
            let mut starts = [0; 7];
            for i in 0..7 {
                let first = a[i + 1];
                let last = Arg(
                    first.0,
                    first
                        .1
                        .checked_add(count - 1)
                        .context("polygon index overflow")?,
                );
                starts[i] = if matches!(i, 3 | 4) {
                    self.key(last, false)?;
                    self.key(first, false)?
                } else {
                    self.float_key(last)?;
                    self.float_key(first)?
                };
            }
            let reg = &mut s.age.graphics;
            reg.check_space(id, count as usize)?;
            let mut vertices = Vec::with_capacity(count as usize);
            for i in 0..count {
                let f =
                    |k: usize| f32::from_bits(s.floats.get(&(starts[k] + i)).copied().unwrap_or(0));
                let int = |k: usize| s.ints.get(&(starts[k] + i)).copied().unwrap_or(0) as u32;
                let [alpha, r, g, b] = ((int(3) << 24) | int(4)).to_be_bytes();
                let p = Point {
                    position: [f(0), f(1), f(2)],
                    uv: [f(5), f(6)],
                    rgba: [r, g, b, alpha],
                };
                ensure!(p.valid(), "nonfinite polygon coordinate at {i}");
                vertices.push(p);
            }
            let poly = reg.polygons.entry(id).or_default();
            poly.vertices = vertices;
            poly.fan = flags & 1 != 0;
            s.scene.dirty = true;
            return Ok(Output::Continue);
        }
        let mut values = [0i32; 8];
        let mut floats = [0f32; 4];
        for i in 0..argc(op).context("invalid object command")? as usize {
            if i > 0 && matches!(op, 0x1fd..=0x1ff) {
                floats[i - 1] = self.float(s, a[i])? as f32;
                ensure!(floats[i - 1].is_finite(), "invalid object transform");
            } else if !(op == 0x215 && i == 0 || op == 0x208 && i > 0) {
                values[i] = n(i)?;
            }
        }
        let [id, v1, v2, v3, v4, v5, v6, v7] = values;
        if matches!(op, 0x13a | 0x2da | 0x23b) && self.fixed_sys4_tables() {
            let style = if op == 0x23b { v1 } else { id };
            if (style as u32) > 10 {
                eprintln!("AGE CGNumber: invalid style {style}");
                return Ok(Output::Continue);
            }
            ensure!(style != 10, "AGE digit style outside the ten-entry table");
            if op == 0x23b && !s.age.graphics.digits.contains_key(&style) {
                eprintln!("AGE CGNumber: unregistered style {style}");
                return Ok(Output::Continue);
            }
        }
        let reg = &mut s.age.graphics;
        match op {
            0x238 => {
                reg.window_ms = id as u32;
                reg.seeded = false;
            }
            0x24e => reg.service_flags = id as u32,
            0x23d => return Ok(Output::FreeSurfaces(42, 999)),
            0x20d => {
                s.age.target = ((id as u32) < 1000).then_some(id as u32);
                return Ok(Output::Continue);
            }
            0x20e => return Ok(Output::ClearTarget),
            0x222 => {
                s.scene.dirty = true;
                return Ok(Output::PresentRange(id, v1.max(0)));
            }
            0x20c => {
                s.scene.dirty = true;
                return Ok(Output::Present);
            }
            0x13a | 0x2da => {
                if (0..=10).contains(&id) {
                    reg.digits.insert(id, [v1, v2, v3, v4, v5, v6, v7]);
                }
            }
            0x13b | 0x23b => {
                let pictures = op == 0x13b;
                let (style, value) = if pictures { (id, v1) } else { (v1, v2) };
                let Some(&[slot, x, y, w, h, src, dst]) = reg.digits.get(&style) else {
                    return Ok(Output::Continue);
                };
                if pictures && slot == 0 {
                    return Ok(Output::Continue);
                }
                ensure!(
                    (0..4096).contains(&slot) && w > 0 && h > 0,
                    "invalid digit atlas"
                );
                let cap = v5.max(0);
                ensure!(cap <= 65536, "digit range overflow");
                let mut digits = Vec::new();
                let mut remaining = value;
                for _ in 0..cap {
                    digits.push(remaining % 10);
                    remaining /= 10;
                    if remaining == 0 && v6 & 1 == 0 {
                        break;
                    }
                }
                if pictures {
                    if digits.is_empty() {
                        return Ok(Output::Continue);
                    }
                    ensure!((0..4096).contains(&v2), "invalid digit destination");
                } else {
                    ensure!(
                        id.checked_add(cap.saturating_sub(1)).is_some(),
                        "digit handle overflow"
                    );
                    let end = id as i64 + cap as i64;
                    let keep = |key: &i32| *key < id || *key as i64 >= end;
                    reg.objects.retain(|key, _| keep(key));
                    reg.polygons.retain(|key, _| keep(key));
                    s.age.d2d.remove_range(id, end);
                    s.age.live.remove_range(id, end);
                    s.age.models.erase(id, cap);
                    ensure!(reg.objects.len() + digits.len() <= 65536, "object budget");
                }
                let step = w.wrapping_add(dst);
                let space = (cap - digits.len() as i32).wrapping_mul(step);
                let offset = if v6 & 2 != 0 {
                    space / 2
                } else if v6 & 4 != 0 && !(pictures && self.bytes.starts_with(b"SYS3309")) {
                    0
                } else {
                    space
                };
                let mut copies = Vec::new();
                for (i, digit) in digits.into_iter().rev().enumerate() {
                    let sx = x.wrapping_add(digit.wrapping_mul(w.wrapping_add(src)));
                    let dx = v3
                        .wrapping_add(offset)
                        .wrapping_add((i as i32).wrapping_mul(step));
                    if pictures {
                        copies.push(crate::agf::Copy {
                            source: slot as u32,
                            destination: v2 as u32,
                            src: [sx, y, w, h],
                            dst: [dx, v4, w, h],
                            opaque: v6 & 0x10000 != 0,
                            ..Default::default()
                        });
                    } else {
                        reg.objects.insert(
                            id + i as i32,
                            Object {
                                surface: Some(slot as u32),
                                source: [sx, y, w, h],
                                position: [dx as f32, v4 as f32],
                                ..Default::default()
                            },
                        );
                    }
                }
                if pictures {
                    // SYS3288 0x41a770 copies the last digit first, including
                    // when the destination aliases the style's own surface.
                    copies.reverse();
                    return Ok(Output::AgeDigits(copies));
                }
            }
            0x1f4 => {
                ensure!(reg.depth < 256, "draw block nesting");
                reg.depth += 1;
            }
            0x1f5 => {
                reg.depth = reg.depth.saturating_sub(1);
            }
            0x1f6 => {
                reg.window_ms = 0;
                reg.clear_once();
                reg.objects.clear();
                reg.polygons.clear();
                s.age.d2d.clear();
                s.age.live.objects.clear();
                s.age.models.clear();
            }
            0x214 => {
                if id != v1 {
                    let one = reg.objects.remove(&id);
                    if let Some(other) = reg.objects.remove(&v1) {
                        reg.objects.insert(id, other);
                    }
                    if let Some(obj) = one {
                        reg.objects.insert(v1, obj);
                    }
                }
            }
            0x21d => {
                if id != v1 {
                    s.age.d2d.copy_record(id, v1)?;
                    s.age.live.copy_record(id, v1)?;
                    if let Some(p) = reg.polygons.get(&id) {
                        reg.check_space(v1, p.vertices.len())?;
                    }
                    if let Some(obj) = reg.objects.get(&id).cloned() {
                        ensure!(
                            reg.objects.len() < 65536 || reg.objects.contains_key(&v1),
                            "object budget"
                        );
                        reg.objects.insert(v1, obj);
                    }
                    if let Some(poly) = reg.polygons.get(&id).cloned() {
                        reg.polygons.insert(v1, poly);
                    }
                }
            }
            0x21c => {
                if s.age.messages.skipping() {
                    if reg.service_flags & 2 == 0 {
                        s.age
                            .commands
                            .values_mut()
                            .for_each(composite::Command::finish);
                    }
                    s.age.d2d.force(reg.service_flags);
                    s.age.live.force(reg.service_flags);
                    s.age.models.force(reg.service_flags);
                    reg.force();
                }
                reg.waiting = s.age.service_movie
                    || s.age.d2d.running()
                    || s.age.live.running()
                    || s.age.models.running(&s.age.weather)
                    || s.age.commands.values().any(composite::Command::pending)
                    || reg.window_ms != 0
                    || reg
                        .objects
                        .values()
                        .any(|o| o.control & 1 == 0 && (o.tween.is_some() || o.pending()))
                    || reg.range.pending()
                    || reg.polygons.values().any(Polygon::animating);
                if !reg.waiting {
                    reg.clear_once();
                }
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            0x243 => {
                if reg.service_flags & 2 == 0 {
                    s.age
                        .commands
                        .values_mut()
                        .for_each(composite::Command::finish);
                }
                s.age.d2d.force(reg.service_flags);
                s.age.live.force(reg.service_flags);
                s.age.models.force(reg.service_flags);
                reg.force();
            }
            0x244 => {
                s.age.live.restart();
                s.age.models.restart();
                for obj in reg.objects.values_mut() {
                    if let Some(t) = &mut obj.tween {
                        t.elapsed = 0;
                        obj.tint = t.start;
                        obj.restart_motion();
                    }
                }
            }
            0x321..=0x323 => {
                // SYS4438 gfx_polygon_get_or_create (0x4938f0). Colour
                // and texture state can precede the first vertex buffer.
                if op == 0x321 {
                    ensure!(
                        (0..2).contains(&v1) && (-1..1000).contains(&v2),
                        "invalid polygon texture binding"
                    );
                }
                ensure!(
                    reg.polygons.len() < 65536 || reg.polygons.contains_key(&id),
                    "polygon count budget"
                );
                let poly = reg.polygons.entry(id).or_default();
                match op {
                    0x321 => {
                        poly.textures[v1 as usize] = (v2 >= 0).then_some(v2 as u32);
                    }
                    0x322 => {
                        poly.mode = v1;
                        poly.tint = color(poly.tint, v2, v3);
                    }
                    _ if v2 > 0 => {
                        poly.tween = Some(Tween {
                            start: poly.tint,
                            end: color(poly.tint, v3, v4),
                            delay: v1.max(0) as u32,
                            duration: v2 as u32,
                            elapsed: 0,
                        })
                    }
                    _ => poly.tween = None,
                }
            }
            0x1f7 => {
                let end = id as i64 + v1.max(1) as i64;
                reg.objects.retain(|k, _| *k < id || *k as i64 >= end);
                reg.polygons.retain(|k, _| *k < id || *k as i64 >= end);
                s.age.d2d.remove_range(id, end);
                s.age.live.remove_range(id, end);
                s.age.models.erase(id, v1.max(1));
            }
            0x1fa => {
                ensure!((id as u32) < self.texture_limit(), "invalid texture");
                return Ok(Output::FreeSurfaces(id as u32, id as u32));
            }
            0x207 => {
                let b = crate::agf::Copy {
                    source: id as u32,
                    destination: v1 as u32,
                    src: [v2, v3, v4, v5],
                    dst: [v6, v7, v4, v5],
                    opaque: true,
                    ..Default::default()
                };
                ensure!(
                    b.source < self.texture_limit() && b.destination < self.texture_limit(),
                    "invalid copy slots"
                );
                return Ok(Output::Blit(b));
            }
            0x208 => {
                return Ok(Output::TextureSize(
                    id as u32,
                    [self.key(a[1], false)?, self.key(a[2], false)?],
                ));
            }
            0x20a => {
                ensure!((0..10).contains(&id), "invalid text slot");
                Display::publish_layout(s, id as u32)?;
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            0x215 => {
                let result = reg.objects.get(&v1).map_or(-1, |o| {
                    o.surface.map_or(
                        if self.bytes.starts_with(b"SYS4433") {
                            -1
                        } else {
                            0
                        },
                        |k| k as i32,
                    )
                });
                s.put(self.key(a[0], false)?, result)?;
                return Ok(Output::Continue);
            }
            _ => {
                ensure!(
                    reg.objects.len() < 65536 || reg.objects.contains_key(&id),
                    "object budget"
                );
                let obj = reg.objects.entry(id).or_default();
                match op {
                    0x1fb => {
                        ensure!((0..4096).contains(&v1), "invalid texture source");
                        obj.surface = Some(v1 as u32);
                        obj.source = [v2, v3, v4, v5];
                        obj.position = [v6 as f32, v7 as f32];
                    }
                    0x1fc => {
                        obj.scale = [1.; 3];
                        obj.motion.reset_rotation = true;
                        obj.translate = [0.; 3];
                    }
                    0x242 => {
                        obj.control = v1;
                        if self.bytes.starts_with(b"SYS4443") || !s.age.models.is_empty() {
                            s.age.models.detach(id, v1)?;
                        }
                        if matches!(&self.bytes[..7], b"SYS4450" | b"SYS4485") {
                            s.age.live.detach(id, v1)?;
                        }
                        if self.bytes.starts_with(b"SYS4482") || self.bytes.starts_with(b"SYS4485")
                        {
                            s.age.d2d.detach(id, v1)?;
                        }
                    }
                    0x1fd => obj.scale = [floats[0] / 100., floats[1] / 100., floats[2] / 100.],
                    0x1fe => {
                        obj.rotation = floats;
                        obj.motion.reset_rotation = false;
                    }
                    0x1ff => obj.translate = [floats[0], floats[1], floats[2]],
                    0x202 => {
                        obj.restart_motion();
                        obj.tween = Some(Tween {
                            start: obj.tint,
                            end: color(obj.tint, v3, v4),
                            delay: v1.max(0) as u32,
                            duration: v2.max(0) as u32,
                            elapsed: 0,
                        })
                    }
                    0x203 => {
                        obj.mode = v1;
                        obj.tint = color(obj.tint, v2, v3);
                    }
                    _ => bail!("invalid object opcode {op:#x}"),
                }
            }
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

// SYS4438 stores a polygon independently of a sprite at the same handle.
// Copy vertex data at creation, but resolve texture slots at presentation.
#[derive(Clone, Serialize, Deserialize)]
struct Point {
    position: [f32; 3],
    uv: [f32; 2],
    rgba: [u8; 4],
}
impl Point {
    fn valid(&self) -> bool {
        self.position.iter().chain(&self.uv).all(|v| v.is_finite())
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Polygon {
    vertices: Vec<Point>,
    textures: [Option<u32>; 2],
    fan: bool,
    tint: [u8; 4],
    mode: i32,
    tween: Option<Tween>,
}
impl Default for Polygon {
    fn default() -> Self {
        Self {
            vertices: Vec::new(),
            textures: [None; 2],
            fan: false,
            tint: [255; 4],
            mode: 0,
            tween: None,
        }
    }
}
impl Polygon {
    fn animating(&self) -> bool {
        !self.vertices.is_empty() && self.tween.is_some()
    }
}
impl Registry {
    fn check_space(&self, id: i32, count: usize) -> Result<()> {
        ensure!(
            self.polygons.len() < 65536 || self.polygons.contains_key(&id),
            "polygon count budget"
        );
        let others = self
            .polygons
            .iter()
            .filter(|(k, _)| **k != id)
            .map(|(_, p)| p.vertices.len())
            .sum::<usize>();
        ensure!(others + count <= 1_000_000, "polygon vertex budget");
        Ok(())
    }
}
fn finish_color(tint: &mut [u8; 4], tween: &mut Option<Tween>) {
    if let Some(t) = tween.take() {
        *tint = t.end;
    }
}
fn advance_color(tint: &mut [u8; 4], tween: &mut Option<Tween>, dt: u32) -> bool {
    let Some(t) = tween else {
        return false;
    };
    t.elapsed = t.elapsed.saturating_add(dt);
    if t.elapsed < t.delay {
        return false;
    }
    let n = t.elapsed - t.delay;
    if n >= t.duration {
        finish_color(tint, tween);
    } else {
        for (i, c) in tint.iter_mut().enumerate() {
            *c = ((u64::from(t.start[i]) * u64::from(t.duration - n)
                + u64::from(t.end[i]) * u64::from(n))
                / u64::from(t.duration)) as u8;
        }
    }
    true
}
// ProjectedMesh programs consume gamma-space values. Interpolate retail
// bytes after the integer colour product. The unbound first sampler is white.
const SINGLE: &str = r#"uniform sampler2D surface0;
varying vec2 texCoord;
varying vec4 diffuse;
void main(){gl_FragColor=texture2D(surface0,texCoord)*diffuse;}"#;
const DUAL: &str = r#"uniform sampler2D surface0;
uniform sampler2D surface1;
varying vec2 texCoord;
varying vec4 diffuse;
void main(){
    vec4 a=texture2D(surface0,texCoord);
    vec4 b=texture2D(surface1,texCoord);
    gl_FragColor=mix(a,b,b.a)*diffuse;
}"#;
impl Display {
    fn has_effects(&self) -> bool {
        self.service_movie
            || self.d2d.running()
            || self.live.running()
            || self.models.running(&self.weather)
            || self.commands.values().any(composite::Command::pending)
            || self
                .graphics
                .objects
                .values()
                .any(|o| o.control & 1 == 0 && (o.tween.is_some() || o.pending()))
            || self.graphics.range.pending()
            || self.graphics.polygons.values().any(Polygon::animating)
    }
    pub(super) fn replace_effect_wait(&mut self, waiting: bool) -> bool {
        std::mem::replace(&mut self.graphics.waiting, waiting)
    }
    pub(crate) fn waiting_effects(&self) -> bool {
        self.graphics.waiting
    }
    pub(crate) fn valid_graphics(&self) -> bool {
        let r = &self.graphics;
        self.history.valid()
            && self.wait_layout < 10
            && self.commands.len() <= 1024
            && self.commands.values().all(composite::Command::valid)
            && self.persistence.iter().all(|(k, v)| *k < 1000 && *v <= 3)
            && self.page_sources.keys().all(|&k| k < 1000)
            && self.target.is_none_or(|t| t < 1000)
            && self.weather.valid()
            && self.models.valid()
            && self.d2d.valid()
            && self.live.valid()
            && r.digits.keys().all(|i| (0..=10).contains(i))
            && r.resident.iter().all(|&slot| slot < 4096)
            && r.load_keys.keys().all(|&slot| slot < 4096)
            && r.depth <= 256
            && r.polygons.len() <= 65536
            && r.objects.len() <= 65536
            && r.objects.values().all(Object::cycle_valid)
            && r.range.pose.cycle_valid()
            && r.polygons.values().map(|p| p.vertices.len()).sum::<usize>() <= 1_000_000
            && r.polygons.values().all(|p| {
                p.vertices.iter().all(Point::valid)
                    && p.textures.iter().flatten().all(|&i| i < 1000)
            })
    }
    pub(crate) fn draw_polygons(
        &self,
        layers: &mut crate::scene::Layers,
        paths: &BTreeMap<u32, (String, [u32; 2])>,
        [w, h]: [u32; 2],
    ) {
        let mut key = 0x7000_0000;
        for (&id, p) in &self.graphics.polygons {
            if p.vertices.len() < 3 {
                continue;
            }
            let mut images: Vec<_> = p
                .textures
                .iter()
                .flatten()
                .filter_map(|s| paths.get(s))
                .map(|(asset, _)| json!({"asset":asset,"linear":true}))
                .collect();
            if images.is_empty() {
                images.push(json!({"asset":null}));
            }
            let glsl = if images.len() == 2 { DUAL } else { SINGLE };
            let vertices=p.vertices.iter().map(|v|{
                let [x,y,z]=v.position;
                let rgba:[f32;4]=std::array::from_fn(|i|(u16::from(v.rgba[i])*u16::from(p.tint[i])/255)as f32/255.);
                json!({"position":[x,y,z,1.],"uv":v.uv,"color":rgba,"varyings":[[v.uv[0],v.uv[1],0.,0.],rgba]})
            }).collect::<Vec<_>>();
            let mut indices = Vec::with_capacity((vertices.len() - 2) * 3);
            for i in 2..vertices.len() as u32 {
                let triangle = if p.fan {
                    [0, i - 1, i]
                } else if i % 2 == 1 {
                    [i - 1, i - 2, i]
                } else {
                    [i - 2, i - 1, i]
                };
                // D3D swaps the first two strip vertices for odd triangles
                // before the winding test. A fan can contain both windings.
                if self.weather.visible(triangle.map(|k| {
                    let [x, y, _] = p.vertices[k as usize].position;
                    [x, y]
                })) {
                    indices.extend(triangle);
                }
            }
            if indices.is_empty() {
                continue;
            }
            while layers.contains_key(&key) {
                key += 1;
            }
            let blend = match p.mode {
                1 => "add",
                2 => "opaque",
                3 => "subtract",
                _ => "normal",
            };
            let depth = !self.models.is_empty() && self.target.is_none();
            let part = json!({"depth_test":depth,"depth_write":depth,"vertices":vertices,"indices":indices,"program":{"glsl":glsl,"varyings":["texCoord","diffuse"],"images":images}});
            layers.insert(key,json!({"id":key,"rect":[0,0,w,h],"order":[id,-1],"blend":blend,"paint":{"kind":"projected_mesh","frame":{"size":[w,h],"parts":[part]}}}));
            key += 1;
        }
    }
}
