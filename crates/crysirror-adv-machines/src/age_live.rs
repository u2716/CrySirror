// SPDX-License-Identifier: MPL-2.0
//! AGE 4.60B (SYS4450) and 4.85Q (SYS4485) Live2D. The ten models own their
//! textures and motion queues. The independently keyed scene records
//! carry only a slot number and the 143-dword record's world transform.
use super::*;
use glam::{Mat4, Quat, Vec3, Vec4};

pub(super) fn argc(op: u32) -> Option<u32> {
    Some(match op {
        0x341 | 0x344 | 0x34f => 2,
        0x342 | 0x346 | 0x350 => 1,
        0x343 => 0,
        0x345 | 0x351 | 0x352 => 3,
        0x347 | 0x349 | 0x34a | 0x34e => 4,
        0x348 => 5,
        0x34b | 0x34d => 6,
        0x34c => 7,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Load {
    Model {
        file: u32,
        slot: u32,
        cubism3: bool,
    },
    Texture {
        file: u32,
        slot: u32,
        number: u32,
        cubism3: bool,
    },
    Motion {
        file: u32,
        slot: u32,
        cubism3: bool,
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Live {
    pub slots: BTreeMap<u32, Slot>,
    pub objects: BTreeMap<u32, Object>,
    pub now: u64,
    #[serde(skip)]
    last_sample: Option<u64>,
    serial: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Slot {
    pub cubism3: bool,
    // 4A77B0: deactivated now, deleted after two manager draw calls.
    pub release: u8,
    pub rgb: [f32; 3],
    // SYS4485 retains both templates independently of queue entries.
    pub held: [Option<Motion>; 2],
    pub which: i32,
    pub activated: bool,
    pub last_update: Option<u64>,
    pub queue_time: f32,
    pub serial: u32,
    pub file: u32,
    pub textures: BTreeMap<u32, Texture>,
    pub parts: BTreeMap<String, f32>,
    #[serde(default)]
    pub pose: BTreeMap<String, f32>,
    pub motions: Vec<Motion>,
    pub stop: u32,
    fades: [Option<i32>; 2],
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Texture {
    pub file: u32,
    pub rgb: [f32; 3],
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Motion {
    pub file: u32,
    pub id: u32,
    pub second: bool,
    pub looping: bool,
    pub fade_in: Option<i32>,
    pub fade_out: Option<i32>,
    // Starting a motion gives the older entries their fade-out deadlines.
    // Its own fade-in starts at its first update, possibly much later.
    pub start: u64,
    #[serde(default)]
    pub drawn: Option<u64>,
    #[serde(default)]
    pub end: Option<u64>,
    // 567F60 requests a fade-out at enqueue. 57D520 supplies the
    // duration as a boolean, sampled before the next update.
    #[serde(default)]
    pub requested_fade: Option<bool>,
    #[serde(default)]
    pub c3_start: Option<f32>,
    #[serde(default)]
    pub c3_end: Option<f32>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Target {
    pub(super) value: Vec4,
    pub(super) delay: u32,
    pub(super) duration: u32,
}
impl Target {
    // Both retained model maps interpolate axis and angle separately.
    // Normalize the axis only when composing the matrix.
    pub(super) fn at(self, base: Vec4, elapsed: u64, force: bool) -> (Vec4, bool) {
        if force || elapsed >= u64::from(self.delay) + u64::from(self.duration) {
            return (self.value, true);
        }
        if elapsed <= u64::from(self.delay) {
            return (base, false);
        }
        let ms = (elapsed - u64::from(self.delay)) as u32;
        (
            (self.value * ms as f32 + base * (self.duration - ms) as f32)
                * (1.0 / self.duration as f32),
            false,
        )
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Object {
    pub slot: Option<u32>,
    pivot: Vec3,
    // Scale, axis + degrees, translation. The scalar rotation operands
    // survive 0x346 even though the rotation matrix becomes identity.
    base: [Vec4; 3],
    shown: [Vec4; 3],
    targets: [Option<Target>; 3],
    elapsed: Option<u64>,
    control: i32,
}
const IDENTITY: [Vec4; 3] = [Vec4::new(1., 1., 1., 0.), Vec4::ZERO, Vec4::ZERO];
impl Default for Object {
    fn default() -> Self {
        Self {
            slot: None,
            pivot: Vec3::ZERO,
            base: IDENTITY,
            shown: IDENTITY,
            targets: [None; 3],
            elapsed: None,
            control: 0,
        }
    }
}

impl Object {
    // 4A07F0: the view and extra axis matrix are identity for 4.60B
    // Live2D. Apply the already canvas-offset position about this pivot.
    pub fn matrix(&self) -> Mat4 {
        let [scale, axis_angle, offset] = self.shown;
        let rotation = axis_angle
            .truncate()
            .try_normalize()
            .map_or(Quat::IDENTITY, |axis| {
                Quat::from_axis_angle(axis, axis_angle.w * std::f32::consts::PI / 180.)
            });
        Mat4::from_translation(self.pivot)
            * Mat4::from_scale_rotation_translation(scale.truncate(), rotation, offset.truncate())
            * Mat4::from_translation(-self.pivot)
    }

    #[cfg(test)]
    pub fn transform(&self, xyz: [f32; 3]) -> [f32; 3] {
        self.matrix().transform_point3(xyz.into()).to_array()
    }

    fn pending(&self) -> bool {
        self.targets.iter().any(Option::is_some)
    }

    fn sample(&mut self, dt: u32, force: bool) {
        // All three tweens share +18, seeded by the first frame walk.
        let elapsed = self.elapsed.map_or(0, |n| n.saturating_add(u64::from(dt)));
        self.elapsed = Some(elapsed);
        for (i, track) in self.targets.iter_mut().enumerate() {
            let Some(t) = *track else { continue };
            let (shown, done) = t.at(self.base[i], elapsed, force);
            self.shown[i] = shown;
            if done {
                self.base[i] = shown;
                *track = None;
            }
        }
        if !self.pending() {
            self.elapsed = None;
            self.control &= !1;
        }
    }
}

impl Slot {
    fn override_fade(&mut self, which: usize, ms: i32) {
        self.fades[which] = Some(ms);
        if self.cubism3 {
            // 4A9240 / 4A92A0 target the two retained motion objects,
            // not older queue entries displaced by another A or B.
            for held in self.held.iter_mut().flatten() {
                for m in self.motions.iter_mut().filter(|m| m.id == held.id) {
                    m.set_fade(which, ms);
                }
                held.set_fade(which, ms);
            }
        }
    }
}
impl Motion {
    fn set_fade(&mut self, which: usize, ms: i32) {
        if which == 0 {
            self.fade_in = Some(ms)
        } else {
            self.fade_out = Some(ms)
        }
    }
}

impl Live {
    fn active(&self, slot: u32) -> bool {
        self.slots.get(&slot).is_some_and(|s| s.release == 0)
    }
    fn release_slot(&mut self, slot: u32) {
        if let Some(s) = self.slots.get_mut(&slot) {
            if s.cubism3 {
                if s.release == 0 {
                    s.release = 2;
                }
            } else {
                self.slots.remove(&slot);
            }
        }
    }
    pub(crate) fn release_all(&mut self) {
        for slot in 0..10 {
            self.release_slot(slot);
        }
    }
    // 4A76C0 is called by every manager draw, not once per VM frame.
    pub(crate) fn tick_releases(&mut self) {
        self.slots.retain(|_, s| {
            if s.release == 0 {
                return true;
            }
            s.release -= 1;
            s.release != 0
        });
    }
    // 45F7F0 reports a texture error and resumes. Only bind a new PNG
    // after successful decoding. A failed restore of a previously saved
    // binding must also retire that missing reference, to avoid retries.
    pub(crate) fn texture_result(&mut self, load: Load, success: bool) {
        if let Load::Texture {
            file,
            slot,
            number,
            cubism3: true,
        } = load
            && let Some(s) = self.slots.get_mut(&slot)
            && s.release == 0
            && s.cubism3
            && number < 10
        {
            if success {
                s.textures.insert(number, Texture { file, rgb: [1.; 3] });
            } else if s.textures.get(&number).is_some_and(|tex| tex.file == file) {
                s.textures.remove(&number);
            }
        }
    }
    fn serial(&mut self) -> Result<u32> {
        self.serial = self
            .serial
            .checked_add(1)
            .context("AGE Live2D serial exhausted")?;
        Ok(self.serial)
    }
    fn loaded(&mut self, slot: u32) -> Result<&mut Slot> {
        self.slots
            .get_mut(&slot)
            .filter(|s| s.release == 0)
            .with_context(|| format!("empty AGE Live2D slot {slot}"))
    }
    fn record(&mut self, id: i32) -> Result<&mut Object> {
        let key = id as u32;
        ensure!(
            self.objects.len() < 65536 || self.objects.contains_key(&key),
            "AGE Live2D object budget"
        );
        Ok(self.objects.entry(key).or_default())
    }
    pub(super) fn copy_record(&mut self, from: i32, to: i32) -> Result<()> {
        if let Some(o) = self.objects.get(&(from as u32)).cloned() {
            *self.record(to)? = o;
        }
        Ok(())
    }
    pub(super) fn remove_range(&mut self, start: i32, end: i64) {
        self.objects
            .retain(|&id, _| (id as i32) < start || i64::from(id as i32) >= end);
    }
    pub(super) fn detach(&mut self, id: i32, flags: i32) -> Result<()> {
        self.record(id)?.control = flags;
        Ok(())
    }
    pub(super) fn restart(&mut self) {
        for o in self.objects.values_mut().filter(|o| o.pending()) {
            o.elapsed = None;
        }
    }
    pub(super) fn force(&mut self, flags: u32) {
        if flags & 2 == 0 {
            for o in self.objects.values_mut() {
                if o.pending() && (o.control & 1 == 0 || flags & 4 != 0) {
                    o.sample(0, true);
                }
            }
        }
    }
    // The wrapper's MTN queue uses the CRT clock (4BF8D0), not the
    // finite AGE effect timer. Keep the time origin stable across loads.
    pub(crate) fn sample_clock(&mut self, now: u64, dt: u32) {
        let delta = self
            .last_sample
            .replace(now)
            .map_or(u64::from(dt), |last| now.saturating_sub(last));
        self.now = self.now.saturating_add(delta);
    }
    pub(super) fn running(&self) -> bool {
        self.objects
            .values()
            .any(|o| o.control & 1 == 0 && o.pending() && o.slot.is_some_and(|k| self.active(k)))
    }
    pub(super) fn tick(&mut self, dt: u32) -> bool {
        // 4A9380 advances every activated slot in Runtime::update.
        // Only an attached model needs a fresh draw of this scene.
        let mut dirty = false;
        for o in self.objects.values_mut() {
            let Some(slot) = o
                .slot
                .and_then(|s| self.slots.get(&s))
                .filter(|s| s.release == 0)
            else {
                continue;
            };
            if o.pending() {
                o.sample(dt, false);
                dirty = true;
            }
            dirty |= !slot.motions.is_empty()
                || (slot.cubism3 && slot.which == 1 && slot.held[0].is_some());
        }
        dirty
    }

    pub(crate) fn valid(&self) -> bool {
        self.objects.len() <= 65536
            && self.objects.values().all(|o| {
                o.slot.is_none_or(|k| k < 10)
                    && o.pivot.is_finite()
                    && o.base.iter().chain(&o.shown).all(|v| v.is_finite())
                    && o.targets.iter().flatten().all(|t| t.value.is_finite())
            })
            && self.slots.iter().all(|(&i, s)| {
                i < 10
                    && s.release <= 2
                    && (s.cubism3 || s.release == 0)
                    && s.queue_time.is_finite()
                    && s.rgb.iter().all(|v| (0.0..=1.0).contains(v))
                    && s.motions.iter().chain(s.held.iter().flatten()).all(|m| {
                        m.c3_start.is_none_or(f32::is_finite) && m.c3_end.is_none_or(f32::is_finite)
                    })
                    && s.textures
                        .iter()
                        .all(|(&k, t)| k < 10 && t.rgb.iter().all(|v| (0.0..=1.0).contains(v)))
                    && s.parts.len() <= 65536
                    && s.parts.values().all(|v| (0.0..=1.0).contains(v))
                    && s.pose.values().all(|v| v.is_finite())
                    && s.motions.len() <= 65536
            })
    }
}

fn index(n: i32) -> Result<u32> {
    ensure!(
        (0..10).contains(&n),
        "invalid AGE Live2D slot/texture index {n}"
    );
    Ok(n as u32)
}

impl Script {
    pub(super) fn live_step(&self, s: &mut State, op: u32, a: &[Arg]) -> Result<Output> {
        let cubism3 = self.bytes.starts_with(b"SYS4485");
        ensure!(
            cubism3 || self.bytes.starts_with(b"SYS4450"),
            "unsupported AGE Live2D ABI for {op:#x}"
        );
        let n = |i: usize| self.num(s, a[i]);
        let mut output = Output::Continue;
        match op {
            0x341 => {
                let (file, slot) = (n(0)? as u32, index(n(1)?)?);
                let serial = s.age.live.serial()?;
                s.age.live.slots.insert(
                    slot,
                    Slot {
                        file,
                        serial,
                        cubism3,
                        rgb: [1.; 3],
                        // 4A84A0 initializes both overrides to zero, so
                        // motion3 JSON fades never win over AGE's defaults.
                        fades: if cubism3 { [Some(0); 2] } else { [None; 2] },
                        ..Default::default()
                    },
                );
                output = Output::AgeLive(Load::Model {
                    file,
                    slot,
                    cubism3,
                });
            }
            0x342 => {
                let slot = index(n(0)?)?;
                s.age.live.release_slot(slot);
            }
            0x343 => s.age.live.release_all(),
            0x344 => {
                let (id, slot) = (n(0)?, index(n(1)?)?);
                s.age.live.record(id)?.slot = Some(slot);
            }
            0x345 => {
                let (file, slot, number) = (n(0)? as u32, n(1)? as u32, n(2)? as u32);
                if cubism3 {
                    if number >= 10 || !s.age.live.active(slot) {
                        eprintln!(
                            "AGE Live2D: texture load failed for file {file} (slot {slot}, texture {number}, E_INVALIDARG)"
                        );
                        return Ok(Output::Continue);
                    }
                } else {
                    index(number as i32)?;
                    index(slot as i32)?;
                    s.age
                        .live
                        .loaded(slot)?
                        .textures
                        .insert(number, Texture { file, rgb: [1.; 3] });
                }
                output = Output::AgeLive(Load::Texture {
                    file,
                    slot,
                    number,
                    cubism3,
                });
            }
            0x346 => {
                let id = n(0)?;
                let o = s.age.live.record(id)?;
                o.base[0] = IDENTITY[0];
                o.base[2] = IDENTITY[2];
                o.shown = IDENTITY;
            }
            0x347..=0x34d => {
                let id = n(0)?;
                let timed = op >= 0x34b;
                let channel = (op - if timed { 0x34b } else { 0x347 }) as usize;
                let mut v = Vec4::ZERO;
                for (i, &arg) in a[if timed { 3 } else { 1 }..].iter().enumerate() {
                    v[i] = self.float(s, arg)? as f32;
                }
                ensure!(v.is_finite(), "nonfinite AGE Live2D transform");
                if channel == 0 {
                    v /= 100.;
                }
                if timed {
                    let (delay, duration) = (n(1)? as u32, n(2)? as u32);
                    let o = s.age.live.record(id)?;
                    if o.slot.is_some() {
                        o.elapsed = None;
                        o.targets[channel] = Some(Target {
                            value: v,
                            delay,
                            duration,
                        });
                    }
                } else {
                    let o = s.age.live.record(id)?;
                    if op == 0x34a {
                        o.pivot = v.truncate();
                    } else {
                        o.base[channel] = v;
                        o.shown[channel] = v;
                    }
                }
            }
            0x34e => {
                let (file, which, slot, repeat) = (n(0)? as u32, n(1)?, index(n(2)?)?, n(3)?);
                let second = which != 0;
                let live = &mut s.age.live;
                let start = live.now;
                let id = live.serial()?;
                let model = live.loaded(slot)?;
                ensure!(
                    model.motions.len() < 65536,
                    "AGE Live2D motion queue budget"
                );
                let [fade_in, fade_out] = if cubism3 {
                    model.fades
                } else {
                    std::mem::take(&mut model.fades)
                };
                let motion = Motion {
                    file,
                    id,
                    second,
                    looping: !second && if cubism3 { repeat != 0 } else { repeat > 0 },
                    fade_in,
                    fade_out,
                    start,
                    drawn: None,
                    end: None,
                    requested_fade: None,
                    c3_start: None,
                    c3_end: None,
                };
                if cubism3 {
                    for queued in &mut model.motions {
                        queued.requested_fade = Some(queued.fade_out.unwrap_or(0) != 0);
                    }
                    model.held[usize::from(second)] = Some(motion);
                    model.which = which;
                }
                model.motions.push(motion);
                output = Output::AgeLive(Load::Motion {
                    file,
                    slot,
                    cubism3,
                });
            }
            0x34f => {
                let (slot, colour) = (n(0)?, n(1)?);
                if cubism3 && !s.age.live.active(slot as u32) {
                    return Ok(Output::Continue);
                }
                let slot = index(slot)?;
                let [r, g, b, _] = s.age.effect_color(slot as i32, -1, colour);
                let rgb = [r, g, b].map(|v| v as f32 / 255.);
                let model = s.age.live.loaded(slot)?;
                if cubism3 {
                    model.rgb = rgb;
                } else {
                    for texture in model.textures.values_mut() {
                        texture.rgb = rgb;
                    }
                }
            }
            0x350 => {
                let slot = n(0)?;
                if cubism3 && !s.age.live.active(slot as u32) {
                    return Ok(Output::Continue);
                }
                let slot = index(slot)?;
                let serial = s.age.live.serial()?;
                let model = s.age.live.loaded(slot)?;
                model.motions.clear();
                model.which = 0;
                model.stop = serial;
            }
            0x351 => {
                let (slot, part, opacity) = (n(0)?, self.text(s, a[1])?, n(2)?.clamp(0, 255));
                if cubism3 && !s.age.live.active(slot as u32) {
                    return Ok(Output::Continue);
                }
                let model = s.age.live.loaded(index(slot)?)?;
                ensure!(
                    model.parts.len() < 65536 || model.parts.contains_key(&part),
                    "AGE Live2D part budget"
                );
                model.parts.insert(part, opacity as f32 / 255.);
            }
            0x352 => {
                let (slot, which, ms) = (n(0)?, usize::from(n(1)? != 0), n(2)?);
                if cubism3 && (ms < 0 || !s.age.live.active(slot as u32)) {
                    return Ok(Output::Continue);
                }
                s.age.live.loaded(index(slot)?)?.override_fade(which, ms);
            }
            _ => bail!("invalid AGE Live2D opcode {op:#x}"),
        }
        s.scene.dirty = true;
        Ok(output)
    }
}

#[cfg(test)]
#[path = "age_live_tests.rs"]
mod tests;
