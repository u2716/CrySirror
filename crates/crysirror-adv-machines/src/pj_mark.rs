// SPDX-License-Identifier: MPL-2.0
//! ANM1 wait indicators. The asset table and the bytecode share no offsets.
use super::*;
use crate::player::Output;
use crate::scene::Layers;

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Reference {
    Index(i32),
    // Older snapshots stored the already-resolved FL name.
    Name(String),
}

pub(crate) fn definition(id: usize, bytes: &[u8]) -> Result<Output> {
    ensure!(bytes.len() <= 65536, "oversize PJADV mark definition");
    from_fields(id, &sjis(bytes)?)
}
pub(crate) fn from_fields(id: usize, def: &str) -> Result<Output> {
    ensure!(id < 2, "invalid mark slot");
    let field = |k: &str| {
        def.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case(k))
            .map(|(_, v)| v.trim())
    };
    let program = field("anime").context("missing PJADV click animation")?;
    ensure!(
        !program.is_empty() && !program.to_ascii_lowercase().ends_with(".def"),
        "invalid PJADV click program"
    );
    let xy = [
        field("xpos").unwrap_or("0").parse()?,
        field("ypos").unwrap_or("0").parse()?,
    ];
    let mut atlas = Atlas::parse(
        field("src"),
        field("filepos"),
        Some(field("pivot").unwrap_or("0,0")),
    )?;
    if let Some(a) = &mut atlas {
        a.additive = field("layer").is_some_and(|l| l.eq_ignore_ascii_case("l_trueadd"));
    }
    Ok(Output::WaitMark(id, program.to_owned(), xy, atlas))
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Mark {
    origin: [i32; 2],
    images: Vec<(String, [i32; 2])>,
    code: Vec<Step>,
    next: usize,
    current: Option<usize>,
    wait_ms: u32,
    #[serde(default)]
    sounds: Vec<usize>,
    #[serde(default)]
    tracks: tracks::Tracks,
    #[serde(default)]
    raster: Option<Box<blit::Raster>>,
    #[serde(default)]
    bound: Option<Motion>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Step {
    Show(usize, [i32; 6]),
    Blit(usize, [i32; 6]),
    Composite(usize, [i32; 6], u8, bool),
    Delay(u32),
    Frame,
    Restart,
    Jump(usize),
    Chance(i32, usize),
    Move([f32; 2], u32),
    Fade(i32, u32),
    Stop,
    Rotate([i32; 3], u32),
    Visible(bool),
    WaitVisible,
    WaitClock,
    Advance,
    Tween(tween::Tween, u32),
    Sound(String, audio::Cue),
    Start(usize, bool),
}
#[derive(Clone, Debug)]
pub(crate) struct Atlas {
    source: String,
    crop: [i32; 4],
    additive: bool,
    pivot: [f32; 2],
}
impl Atlas {
    pub(crate) fn parse(
        src: Option<&str>,
        crop: Option<&str>,
        pivot: Option<&str>,
    ) -> Result<Option<Self>> {
        let (Some(source), Some(crop), Some(pivot)) = (src, crop, pivot) else {
            return Ok(None);
        };
        let crop = crop
            .split(',')
            .map(str::parse::<i32>)
            .collect::<std::result::Result<Vec<_>, _>>()?
            .try_into()
            .ok()
            .context("invalid mark crop")?;
        let (x, y) = pivot.split_once(',').context("invalid mark pivot")?;
        Ok(Some(Self {
            source: source.to_owned(),
            crop,
            additive: false,
            pivot: [x.parse()?, y.parse()?],
        }))
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Motion {
    pivot: [f32; 2],
    pub(crate) degrees: [f32; 3],
    #[serde(default)]
    pub(crate) offset: [f32; 2],
    #[serde(default)]
    alpha_delta: i32,
    #[serde(default)]
    alpha_start: i32,
    #[serde(default = "unit_scale")]
    pub(crate) scale: [f32; 2],
    #[serde(default)]
    pub(crate) tint: [i32; 3],
    #[serde(default)]
    tint_start: [i32; 3],
    #[serde(default)]
    clip_delta: [i32; 4],
    #[serde(default)]
    clip_start: [i32; 4],
    #[serde(default)]
    pub(crate) ripple: [f32; 3],
    #[serde(default)]
    phase: f64,
    #[serde(default)]
    wait_clock: Option<u32>,
    pub(crate) elapsed: u32,
    start: [f32; 3],
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    additive: bool,
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            pivot: [0.; 2],
            degrees: [0.; 3],
            offset: [0.; 2],
            alpha_delta: 0,
            alpha_start: 0,
            scale: unit_scale(),
            tint: [0; 3],
            tint_start: [0; 3],
            clip_delta: [0; 4],
            clip_start: [0; 4],
            ripple: [0.; 3],
            phase: 0.,
            wait_clock: None,
            hidden: false,
            additive: false,
            elapsed: 0,
            start: [0.; 3],
        }
    }
}
fn unit_scale() -> [f32; 2] {
    [100.; 2]
}
impl Mark {
    #[cfg(test)]
    pub fn read(data: &[u8], origin: [i32; 2]) -> Result<Self> {
        Self::read_bound(data, origin, None)
    }
    pub fn read_bound(data: &[u8], origin: [i32; 2], atlas: Option<Atlas>) -> Result<Self> {
        ensure!(data.starts_with(b"ANM1"), "unsupported wait indicator");
        let count = word(data, 4)? as usize;
        let start = word(data, 8)? as usize;
        let end = word(data, 12)? as usize;
        ensure!(
            ((1..=16).contains(&count) || (count == 0 && atlas.is_some()))
                && start >= 16 + 32 * count
                && start <= end
                && end <= data.len()
                && end - start <= 65536,
            "invalid ANM1 directory"
        );
        let mut images = Vec::new();
        let mut ids = std::collections::BTreeMap::new();
        let mut names = std::collections::BTreeMap::new();
        for r in data[16..16 + count * 32].chunks_exact(32) {
            // 4100D5 and 4199C1: 10/20 records name a resource, not an
            // image. 41D5A1 likewise uses the low nibble as the name slot.
            if matches!(r[0] & 0xf0, 0x10 | 0x20) {
                let name = sjis(&r[1..])?;
                ensure!(
                    !name.is_empty()
                        && VfsPath::new(Mount::Asset, &name).is_ok()
                        && names.insert(u32::from(r[0] & 15), name).is_none(),
                    "invalid ANM1 resource name"
                );
                continue;
            }
            ensure!(
                r[0] < 16 && ids.insert(u32::from(r[0]), images.len()).is_none(),
                "invalid image id"
            );
            images.push((sjis(&r[1..])?, [0, 0]));
        }
        let mut code = Vec::new();
        // LYRSADV: graphics can bind an external sheet. The base rectangle is
        // already visible when ANM starts; it isn't a command in the loop.
        let mut bound = None;
        let mut size = [0, 0];
        if images.is_empty() {
            let Atlas {
                source,
                additive,
                crop: [u, v, w, h],
                pivot,
            } = atlas.context("unbound ANM1 sheet")?;
            images.push((source, [0, 0]));
            size = [w, h];
            code.push(Step::Show(0, [0, 0, w, h, u, v]));
            bound = Some(Motion {
                pivot,
                additive,
                ..Motion::default()
            });
        }
        let body = &data[start..end];
        let mut p = 0;
        let mut offsets = std::collections::BTreeMap::new();
        let mut furthest = 0;
        while p < body.len() {
            offsets.insert(p, code.len());
            let op = word(body, p)?;
            p += 4;
            let item = match op {
                0 => Step::Stop,
                2 => {
                    // 40EF7B, 416EDE, 41F1C7: byte offset from program
                    // base, not the ANM header or a decoded instruction index.
                    let dest = word(body, p)? as usize;
                    p += 4;
                    furthest = furthest.max(dest);
                    Step::Jump(dest)
                }
                3 => Step::Restart,
                // 40F167,4170BC,41F356 start the child and yield. 4175B2
                // and 41F753 dispatch the next parent instruction too.
                10 | 29 => {
                    let dest = word(body, p)? as usize;
                    p += 4;
                    furthest = furthest.max(dest);
                    Step::Start(dest, op == 29)
                }
                4 => {
                    let threshold = word(body, p)?;
                    let dest = word(body, p + 4)? as usize;
                    p += 8;
                    // 40EFB9 and 416F1C compare unsigned, 41F1FD signed.
                    ensure!(
                        bound.is_some() || threshold <= i32::MAX as u32,
                        "ambiguous ANM1 probability"
                    );
                    furthest = furthest.max(dest);
                    Step::Chance(threshold as i32, dest)
                }
                5 => {
                    let ms = word(body, p)?;
                    p += 4;
                    Step::Delay(if bound.is_some() {
                        (ms / 17).max(1)
                    } else {
                        ms
                    })
                }
                6 | 24 | 41 | 42 => {
                    let image = *ids.get(&word(body, p)?).context("missing ANM1 image")?;
                    p += 4;
                    let mut r = [0; 6];
                    for x in &mut r {
                        *x = word(body, p)? as i32;
                        p += 4;
                    }
                    if matches!(op, 41 | 42) {
                        let mode = word(body, p)?;
                        ensure!(mode <= 12, "unsupported ANM1 blend {mode}");
                        p += 4;
                        Step::Composite(image, r, mode as u8, op == 42)
                    } else if op == 24 {
                        Step::Blit(image, r)
                    } else {
                        Step::Show(image, r)
                    }
                }
                // 40F1A0/40F47A, 41756E, 41F378 advance one word.
                11 | 20 | 21 => Step::Frame,
                16 | 17 | 40 | 46 | 50 => audio::decode(op, body, &mut p, &names)?,
                // 40F006, 4173E2, 41F5F6 advance two words without
                // dereferencing the second or changing sprite state.
                18 => {
                    word(body, p)?;
                    p += 4;
                    Step::Frame
                }
                // 41F29A -> 41DF43 -> 432D90 adds the interpolated
                // displacement to the sprite. 41F38A -> 41E0DE -> 4334F0
                // does the same for integer alpha before clipping to 0..255.
                7 | 12 | 48 if bound.is_some() => {
                    let x = word(body, p)? as i32;
                    p += 4;
                    let y = if op != 12 {
                        let y = word(body, p)? as i32;
                        p += 4;
                        y
                    } else {
                        0
                    };
                    // 41FD31 divides both components by the optional
                    // common divisor before entering the same move state.
                    let divisor = if op == 48 {
                        let d = word(body, p)? as i32;
                        p += 4;
                        if d == 0 { 1 } else { d }
                    } else {
                        1
                    };
                    let ms = word(body, p)? as i32;
                    ensure!(ms >= 0, "negative ANM1 duration");
                    p += 4;
                    let frames = (ms as u32 / 17).max(1);
                    if op == 12 {
                        Step::Fade(x, frames)
                    } else {
                        Step::Move([x, y].map(|v| v as f32 / divisor as f32), frames)
                    }
                }
                8 | 13 | 14 | 30..=39 | 43 | 45 if bound.is_some() => {
                    tween::decode(op, body, &mut p)?
                }
                // 41F6FC waits for visibility bits 0 and 2. A bound sheet
                // already supplies bit 2. 41F60F (47) advances without yield.
                27 if bound.is_some() => Step::WaitVisible,
                44 if bound.is_some() => Step::WaitClock,
                47 if bound.is_some() => Step::Advance,
                // 41F31F / 41F692: Z or XYZ rotation, frame count trunc(ms/17).
                9 | 25 if bound.is_some() => {
                    let mut angles = [0; 3];
                    for v in &mut angles[if op == 9 { 2 } else { 0 }..] {
                        *v = word(body, p)? as i32;
                        p += 4;
                    }
                    let frames = (word(body, p)? / 17).max(1);
                    p += 4;
                    Step::Rotate(angles, frames)
                }
                // 41F62C -> 434280 toggles bit 0 of the sprite visibility
                // mask. 446A26 requires bits 0 and 2 before drawing.
                23 if bound.is_some() => {
                    let visible = word(body, p)? != 0;
                    p += 4;
                    Step::Visible(visible)
                }
                // 41F6D5 -> 434830 changes only the sheet origin.
                26 if bound.is_some() => {
                    let (u, v) = (word(body, p)? as i32, word(body, p + 4)? as i32);
                    p += 8;
                    Step::Show(0, [0, 0, size[0], size[1], u, v])
                }
                _ => anyhow::bail!("unsupported ANM1 wait instruction {op:#x}"),
            };
            let stop = matches!(item, Step::Restart | Step::Jump(_) | Step::Stop);
            code.push(item);
            if stop && p > furthest {
                break;
            }
        }
        // Resolve only to actual instruction starts, excluding the implicit
        // Show at index zero of bound animations and any operand words.
        for step in &mut code {
            if let Step::Jump(to) | Step::Chance(_, to) | Step::Start(to, _) = step {
                *to = *offsets.get(to).context("invalid ANM1 branch destination")?;
            }
        }
        ensure!(
            code.iter()
                .any(|s| matches!(s, Step::Show(..) | Step::Blit(..) | Step::Composite(..)))
                && (bound.is_none() || code.len() > 1),
            "empty ANM1 sequence"
        );
        Ok(Self {
            origin,
            images,
            code,
            next: usize::from(bound.is_some()),
            current: bound.as_ref().map(|_| 0),
            bound,
            wait_ms: 0,
            sounds: Vec::new(),
            tracks: Default::default(),
            raster: None,
        })
    }
    pub(crate) fn check_blends(&self, limit: Option<u8>) -> Result<()> {
        for step in &self.code {
            if let Step::Composite(_, _, mode, _) = step {
                ensure!(limit.is_some_and(|n| *mode <= n), "unavailable ANM1 blend {mode} for this PJADV dialect");
            }
        }
        Ok(())
    }
    pub fn images(&mut self) -> &mut [(String, [i32; 2])] {
        &mut self.images
    }
    pub fn valid(&self) -> bool {
        self.next <= self.code.len()
            && self.code.len() <= 16384
            && self
                .raster
                .as_ref()
                .is_none_or(|r| self.bound.is_none() && r.valid(&self.images))
            && self.tracks.valid(self.code.len(), self.bound.is_some())
            && self.sounds.len() <= 512
            && self
                .sounds
                .iter()
                .all(|&pc| matches!(self.code.get(pc), Some(Step::Sound(..))))
            && self.bound.as_ref().is_none_or(|m| {
                matches!(self.code.first(), Some(Step::Show(..)))
                    && m.pivot.iter().all(|x| x.abs() <= 16384.)
                    && m.scale.iter().all(|x| x.is_finite())
                    && m.offset.iter().all(|x| x.is_finite())
                    && m.phase.is_finite()
                    && m.degrees
                        .iter()
                        .chain(&m.start)
                        .chain(&m.ripple)
                        .all(|x| x.is_finite())
            })
            && self.current.is_none_or(|i| {
                matches!(
                    self.code.get(i),
                    Some(Step::Show(..) | Step::Blit(..) | Step::Composite(..))
                )
            })
            && self.origin.iter().all(|n| n.unsigned_abs() <= 16384)
            && self.images.iter().all(|(path, sz)| {
                VfsPath::new(Mount::Asset, path).is_ok()
                    && sz.iter().all(|n| (1..=16384).contains(n))
            })
            && self.code.iter().all(|op| match op {
                Step::Composite(_, _, mode, _) if *mode > 12 => false,
                Step::Show(id, [x, y, w, h, u, v])
                | Step::Blit(id, [x, y, w, h, u, v])
                | Step::Composite(id, [x, y, w, h, u, v], _, _) => {
                    self.images.get(*id).is_some_and(|(_, [tw, th])| {
                        x.unsigned_abs() <= 16384
                            && y.unsigned_abs() <= 16384
                            && *u >= 0
                            && *v >= 0
                            && *w > 0
                            && *h > 0
                            && *w <= *tw - *u
                            && *h <= *th - *v
                    })
                }
                Step::Sound(name, _) => {
                    !name.is_empty() && VfsPath::new(Mount::Asset, name).is_ok()
                }
                Step::Tween(track, n) => self.bound.is_some() && *n > 0 && track.valid(),
                Step::Move(d, n) => {
                    self.bound.is_some() && *n > 0 && d.iter().all(|x| x.is_finite())
                }
                Step::Rotate(_, n) | Step::Fade(_, n) => self.bound.is_some() && *n > 0,
                Step::Jump(to) | Step::Chance(_, to) | Step::Start(to, _) => {
                    *to >= usize::from(self.bound.is_some()) && *to < self.code.len()
                }
                _ => true,
            })
    }
    pub fn reset(&mut self) {
        self.next = 0;
        self.current = None;
        self.wait_ms = 0;
        self.sounds.clear();
        self.tracks = Default::default();
        if let Some(r) = &mut self.raster {
            r.reset();
        }
        if let Some(m) = &mut self.bound {
            self.current = Some(0);
            self.next = 1;
            m.elapsed = 0;
            m.hidden = false;
            m.start = [0.; 3];
            m.degrees = [0.; 3];
            m.offset = [0.; 2];
            m.alpha_delta = 0;
            m.alpha_start = 0;
            m.scale = unit_scale();
            m.tint = [0; 3];
            m.tint_start = [0; 3];
            m.clip_delta = [0; 4];
            m.clip_start = [0; 4];
            m.ripple = [0.; 3];
            m.phase = 0.;
            m.wait_clock = None;
        }
    }
    #[cfg(test)]
    pub fn tick(&mut self, dt: u32) -> bool {
        self.tick_with_rng(dt, &mut (1, 1), 0)
    }
    #[cfg(test)]
    pub fn tick_with_rng(&mut self, dt: u32, rng: &mut (u32, u32), clock: u32) -> bool {
        self.advance_checked(dt, rng, clock).unwrap()
    }
    fn tick_track(
        &mut self,
        dt: u32,
        rng: &mut (u32, u32),
        clock: u32,
        entry: Option<usize>,
    ) -> Result<bool> {
        if self.bound.is_some() && self.wait_ms > 0 {
            self.wait_ms -= 1;
            return Ok(false);
        }
        self.wait_ms = self.wait_ms.saturating_sub(dt);
        if self.wait_ms != 0 {
            return Ok(false);
        }
        if matches!(self.code.get(self.next), Some(Step::Restart)) && self.bound.is_none() {
            self.next = entry.unwrap_or(0);
        }
        // 40F4E8/417496/41F686: unlike 6, 24 advances the sprite and
        // immediately dispatches another command on the same tick.
        let mut dirty = false;
        for _ in 0..self.code.len() {
            match self.code.get(self.next) {
                Some(Step::Composite(id, r, mode, immediate)) => {
                    let yield_frame = !*immediate;
                    self.stamp(*id, *r, *mode)?;
                    dirty = true;
                    if yield_frame {
                        self.next += 1;
                        return Ok(true);
                    }
                }
                Some(Step::Blit(id, r) | Step::Show(id, r)) if self.raster.is_some() => {
                    let yield_frame = matches!(self.code[self.next], Step::Show(..));
                    self.stamp(*id, *r, 9)?;
                    dirty = true;
                    if yield_frame {
                        self.next += 1;
                        return Ok(true);
                    }
                }
                Some(Step::Blit(..)) => {
                    self.current = Some(self.next);
                    dirty = true;
                }
                Some(Step::Start(target, instant)) => {
                    self.tracks.start(*target, self.bound.is_some())?;
                    if !instant {
                        self.next += 1;
                        return Ok(dirty);
                    }
                }
                Some(Step::Advance) => {}
                Some(Step::WaitVisible) if self.bound.as_ref().is_some_and(|m| !m.hidden) => {}
                _ => break,
            }
            self.next += 1;
        }
        Ok(dirty | self.tick_command(rng, clock, entry))
    }
    fn tick_command(&mut self, rng: &mut (u32, u32), clock: u32, entry: Option<usize>) -> bool {
        let Some(op) = self.code.get(self.next) else {
            return false;
        };
        match op {
            Step::Show(..) | Step::Blit(..) => {
                self.current = Some(self.next);
                self.next += 1;
                return true;
            }
            Step::Start(..) | Step::Composite(..) => unreachable!(),
            Step::Sound(..) => self.sounds.push(self.next),
            Step::WaitVisible => return false,
            Step::WaitClock => {
                // 41FC9B and 41EBA1 compare the same 472AB0 clock.
                // Repeated callbacks at the same logical time cannot release.
                let Some(m) = self.bound.as_mut() else {
                    return false;
                };
                if *m.wait_clock.get_or_insert(clock) == clock {
                    return false;
                }
                m.wait_clock = None;
            }
            Step::Advance => {}
            Step::Tween(track, frames) => {
                let Some(m) = self.bound.as_mut() else {
                    return false;
                };
                if track.apply(m, *frames, rng) {
                    self.next += 1;
                }
                return true;
            }
            Step::Visible(visible) => {
                let Some(m) = self.bound.as_mut() else {
                    return false;
                };
                m.hidden = !*visible;
                self.next += 1;
                return true;
            }
            Step::Move(_, frames) | Step::Fade(_, frames) | Step::Rotate(_, frames) => {
                let Some(m) = self.bound.as_mut() else {
                    return false;
                };
                // 420117 dispatches and 420132 advances on the very same tick.
                // 41D650 resets the tween delta, leaving the sprite rotated.
                if m.elapsed == 0 {
                    m.start = if matches!(op, Step::Move(..)) {
                        [m.offset[0], m.offset[1], 0.]
                    } else {
                        m.degrees
                    };
                    m.alpha_start = m.alpha_delta;
                }
                m.elapsed = m.elapsed.saturating_add(1);
                let t = (m.elapsed as f32 / *frames as f32).min(1.);
                match op {
                    Step::Rotate(target, _) => {
                        m.degrees =
                            std::array::from_fn(|i| (m.start[i] + target[i] as f32 * t) % 360.)
                    }
                    Step::Move(delta, _) => {
                        m.offset = std::array::from_fn(|i| m.start[i] + delta[i] * t)
                    }
                    Step::Fade(delta, _) => {
                        m.alpha_delta = m.alpha_start.wrapping_add((*delta as f32 * t) as i32)
                    }
                    _ => unreachable!(),
                }
                if m.elapsed >= *frames {
                    m.elapsed = 0;
                    self.next += 1;
                }
                return true;
            }
            Step::Delay(ms) => self.wait_ms = ms.saturating_sub(u32::from(self.bound.is_some())),
            Step::Stop => {
                self.next = self.code.len();
                // 420374 unlinks the finished cursor. The externally
                // supplied sheet outlives the parent and any child tracks.
                return self.bound.is_none() && entry.is_none() && self.current.take().is_some();
            }
            Step::Frame => {}
            Step::Restart => {
                self.next = entry.unwrap_or_else(|| usize::from(self.bound.is_some()));
                return false;
            }
            Step::Jump(to) => {
                self.next = *to;
                return false;
            }
            Step::Chance(threshold, to) => {
                // 40EFA6,416F09,41F1EE call the VM's time-mixed CRT
                // stream even for 0% or 100% thresholds.
                rng.0 = rng.0.wrapping_mul(214013).wrapping_add(2531011);
                let sum = ((rng.0 >> 16) & 32767)
                    .wrapping_add(clock & 65535)
                    .wrapping_add(rng.1);
                rng.1 = rng.1.wrapping_add(1);
                self.next = if ((sum % 100) as i32) < *threshold {
                    *to
                } else {
                    self.next + 1
                };
                return false;
            }
        }
        self.next += 1;
        false
    }
    pub fn draw(&self, layers: &mut Layers) {
        if let Some(r) = &self.raster {
            if self.current.is_some() {
                r.draw(layers, self.origin);
            }
            return;
        }
        let Some(Step::Show(id, [x, y, w, h, u, v]) | Step::Blit(id, [x, y, w, h, u, v])) =
            self.current.and_then(|i| self.code.get(i))
        else {
            return;
        };
        let (path, [tw, th]) = &self.images[*id];
        // 4347AB adjusts four local clip edges, then 444658 / 459590
        // intersects that rectangle with the atlas tile before transforms.
        let motion = self.bound.as_ref().map(|m| self.tracks.compose(m));
        let [l, t, r, b] = motion.as_ref().map(|m| m.clip_delta).unwrap_or_default();
        let (l, t) = (l.max(0), t.max(0));
        let (r, b) = (w.wrapping_add(r).min(*w), h.wrapping_add(b).min(*h));
        if l >= r || t >= b {
            return;
        }
        let uv = [
            (u + l) as f32 / *tw as f32,
            (v + t) as f32 / *th as f32,
            (u + r) as f32 / *tw as f32,
            (v + b) as f32 / *th as f32,
        ];
        let mut layer = serde_json::json!({"id":159999,"order":[51000,0],"rect":[self.origin[0]+x+l,self.origin[1]+y+t,r-l,b-t],"uv":uv,"paint":{"kind":"image","asset":path}});
        if let Some(m) = &motion {
            if m.hidden {
                return;
            }
            if m.additive {
                layer["blend"] = serde_json::json!("add");
            }
            let (px, py) = (m.pivot[0] - l as f32, m.pivot[1] - t as f32);
            let alpha = 255i32.wrapping_add(m.alpha_delta).clamp(0, 255);
            for i in 0..2 {
                if m.offset[i] != 0. {
                    layer["rect"][i] =
                        serde_json::json!((self.origin[i] + [l, t][i]) as f32 + m.offset[i]);
                }
            }
            let [red, green, blue] = m.tint.map(|d| 255i32.wrapping_add(d).clamp(0, 255));
            if alpha != 255 || m.tint != [0; 3] {
                layer["paint"]["tint"] = serde_json::json!([red, green, blue, alpha]);
            }
            // Pure Y quarter-turns are either flat or edge-on. Intermediate
            // angles also require the depth term, even when X and Z are zero.
            if m.degrees[0] != 0.
                || m.degrees[1] % 90. != 0.
                || (m.degrees[1] != 0. && m.degrees[2] != 0.)
            {
                project::draw(&mut layer, m, [px, py], uv, [red, green, blue, alpha]);
                layers.insert(159999, layer);
                return;
            }
            layer["transform"] = serde_json::json!({
                "pivot_x":px,"pivot_y":py,"rotate":m.degrees[2].to_radians(),
                "scale_x":m.degrees[1].to_radians().cos()*m.scale[0]/100.,"scale_y":m.scale[1]/100.
            });
            if m.ripple[0].abs() >= 0.01 {
                crate::pajamas::draw_mark_ripple(&mut layer, m.ripple, m.phase);
            }
        }
        layers.insert(159999, layer);
    }
}

#[cfg(test)]
#[path = "pj_mark_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "pj_mark_motion_tests.rs"]
mod motion_tests;
#[path = "pj_mark_project.rs"]
mod project;

#[path = "pj_mark_tween.rs"]
pub(crate) mod tween;

#[path = "pj_mark_audio.rs"]
pub(crate) mod audio;

#[path = "pj_mark_tracks.rs"]
mod tracks;

#[path = "pj_mark_blit.rs"]
mod blit;
pub(crate) use blit::{BlitJob, publish_blit};
