// SPDX-License-Identifier: MPL-2.0
//! The desktop Cubism 2 MTN reader and queue differ from the JS
//! framework2 player in key-line scanning, f32 parsing, per-track fades
//! and pose persistence (4.60B 4be490, 4bdb40, 4bca20, 4bfff0).
use super::*;
use age::live::Motion;

struct Channel {
    name: String,
    values: Vec<f32>,
    fades: [Option<i32>; 2],
}
pub(in crate::player) struct Data {
    channels: Vec<Channel>,
    fps: f32,
    frames: usize,
    fades: [i32; 2],
}

fn number(bytes: &[u8]) -> Result<f32> {
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    let mut value = 0f32;
    let mut scale = None;
    let mut any = false;
    for &c in digits {
        match c {
            b'0'..=b'9' => {
                let d = f32::from(c - b'0');
                if let Some(s) = scale {
                    value += s * d;
                    scale = Some(s * 0.1f32);
                } else {
                    value = value * 10. + d;
                }
                any = true;
            }
            b'.' if scale.is_none() => scale = Some(0.1f32),
            _ => bail!("invalid MTN number"),
        }
    }
    ensure!(any && value.is_finite(), "invalid MTN value");
    Ok(if digits.len() == bytes.len() {
        value
    } else {
        -value
    })
}
impl Data {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let mut data = Self {
            channels: Vec::new(),
            frames: 0,
            fps: 30.,
            fades: [1000; 2],
        };
        let mut overrides = BTreeMap::<String, [Option<i32>; 2]>::new();
        for line in bytes.split(|&c| matches!(c, b'\r' | b'\n')) {
            let Some(start) = line
                .iter()
                .position(|&c| matches!(c, b'#' | b'$' | b'_') || c.is_ascii_alphabetic())
            else {
                continue;
            };
            let line = &line[start..];
            if line.starts_with(b"#") {
                continue;
            }
            let Some(eq) = line.iter().position(|&c| c == b'=') else {
                continue;
            };
            let name = String::from_utf8_lossy(&line[..eq]);
            let values = line[eq + 1..]
                .split(|&c| matches!(c, b' ' | b'\t' | b','))
                .filter(|s| !s.is_empty());
            if name.starts_with('$') {
                let (key, param) = name
                    .split_once(':')
                    .map_or((&*name, None), |(k, p)| (k, Some(p)));
                if !matches!(key, "$fps" | "$fadein" | "$fadeout") {
                    continue;
                }
                let Some(last) = values.last() else { continue };
                let v = number(last)?;
                if key == "$fps" {
                    if v > 5. && v < 121. {
                        data.fps = v
                    }
                } else if v >= 0. {
                    let i = usize::from(key == "$fadeout");
                    if let Some(p) = param {
                        overrides.entry(p.to_owned()).or_default()[i] = Some(v as i32);
                    } else {
                        data.fades[i] = v as i32;
                    }
                }
                continue;
            }
            let values = values.map(number).collect::<Result<Vec<_>>>()?;
            data.frames = data.frames.max(values.len());
            if !values.is_empty() && !name.starts_with("LAYOUT:") {
                // VISIBLE: is part of the parameter ID, not a part opacity.
                data.channels.push(Channel {
                    name: name.into_owned(),
                    values,
                    fades: [None; 2],
                });
            }
        }
        ensure!(data.frames > 0, "AGE Live2D MTN has no frames");
        for track in &mut data.channels {
            if let Some(f) = overrides.get(&track.name) {
                track.fades = *f
            }
        }
        Ok(data)
    }
    fn update(
        &self,
        model: &mut Model2,
        pose: &mut BTreeMap<String, f32>,
        m: &mut Motion,
        next: Option<u64>,
        now: u64,
    ) -> bool {
        let fades = [
            m.fade_in.unwrap_or(self.fades[0]),
            m.fade_out.unwrap_or(self.fades[1]),
        ];
        if let Some(t) = next {
            let deadline = t.saturating_add(fades[1].max(0) as u64);
            m.end = Some(m.end.map_or(deadline, |e| e.min(deadline)));
        }
        let start = *m.drawn.get_or_insert(now);
        if m.end.is_none() && !m.looping {
            m.end = Some(start.saturating_add((self.frames as f32 * 1000. / self.fps) as u64));
        }
        let elapsed = now.saturating_sub(start);
        let out = m.end.map(|end| end.saturating_sub(now));
        let fade_weight = |f: [i32; 2]| ease(elapsed, f[0]) * out.map_or(1., |t| ease(t, f[1]));
        let weight = fade_weight(fades);
        let time = elapsed as f32 * self.fps * 0.001;
        let frame = time as usize;
        for t in &self.channels {
            let i = model.param_index(&t.name);
            let (min, max) = model.param_range(i);
            let j = frame.min(t.values.len() - 1);
            let mut v = t.values[j];
            if let Some(&to) = t.values.get(j + 1) {
                let delta = to - v;
                if delta.abs() <= (max - min) * 0.4 {
                    v += delta * (time - frame as f32)
                }
            }
            let w = if t.fades == [None; 2] {
                weight
            } else {
                fade_weight([
                    t.fades[0].unwrap_or(fades[0]),
                    t.fades[1].unwrap_or(fades[1]),
                ])
            };
            let current = model.param(i) as f32;
            let blended = current + (v - current) * w;
            model.set_param(
                i,
                if blended.is_nan() {
                    0.
                } else {
                    f64::from(blended)
                },
            );
            let saved = model.param(i) as f32;
            if let Some(value) = pose.get_mut(&t.name) {
                *value = saved
            } else {
                pose.insert(t.name.clone(), saved);
            }
        }
        if m.end.is_some_and(|e| now > e) {
            return false;
        }
        if frame >= self.frames {
            if !m.looping {
                return false;
            }
            // At the boundary, hold the last key. First frame and
            // fade-in start afresh on the next evaluation.
            m.drawn = Some(now);
        }
        true
    }
}
#[allow(clippy::approx_constant)] // live2d_ease_sine@4c8d00 uses 3.1415.
fn ease(elapsed: u64, ms: i32) -> f32 {
    if ms <= 0 || elapsed >= ms as u64 {
        return 1.;
    }
    0.5 - 0.5 * (3.1415f32 * (elapsed as f32 / ms as f32)).cos()
}

pub(super) fn sample(
    model: &mut Model2,
    tracks: &BTreeMap<u32, Data>,
    slot: &mut Slot,
    now: u64,
) -> Result<()> {
    // The earliest successor starts this entry's fade-out. Store that
    // deadline even if the successor ends before the older entry.
    let mut kept = 0;
    for k in 0..slot.motions.len() {
        let next = slot.motions.get(k + 1).map(|m| m.start);
        let m = &mut slot.motions[k];
        let data = tracks
            .get(&m.file)
            .context("AGE Live2D motion not resident")?;
        if data.update(model, &mut slot.pose, m, next, now) {
            slot.motions.swap(k, kept);
            kept += 1;
        }
    }
    slot.motions.truncate(kept);
    Ok(())
}
