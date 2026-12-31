// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 2019 types 23–26. These target the 0403 field list and
//! staged effect handles, independent of ordinary sprite slot remapping.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::pajamas) enum Cue {
    Plane {
        handle: i32,
        property: PlaneProperty,
        delta: [f32; 3],
        applied: [f32; 3],
    },
    Sound {
        handle: i32,
        fired: bool,
    },
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(in crate::pajamas) enum PlaneProperty {
    Position,
    Angles,
    Alpha,
}

pub(super) fn append(settings: &mut Settings, op: u32, args: &[i32]) -> Result<()> {
    let (id, handle) = (args[0], args[1]);
    // 411583..411980 call 45E400 before attempting to allocate a key.
    if op != 0x04018004 && !settings.field.planes.contains_key(&handle) {
        return Ok(());
    }
    let ms = match op {
        0x04012007 | 0x04012107 | 0x04012205 | 0x04018004 => args[args.len() - 1] as u32,
        _ => 0,
    };
    let cue = if op == 0x04018004 {
        Cue::Sound {
            handle,
            fired: false,
        }
    } else {
        let (property, delta) = match op >> 8 {
            0x040120 => (
                PlaneProperty::Position,
                [args[2], args[3], args[4]].map(|v| v as f32),
            ),
            // 43E070 uses the stored single-precision full turn and
            // tenths of a degree. 43E0E0 divides alpha by 255, not 100.
            0x040121 => (
                PlaneProperty::Angles,
                [args[2], args[3], args[4]].map(|v| {
                    (f64::from(v as f32) * f64::from(std::f32::consts::TAU) / 3600.) as f32
                }),
            ),
            0x040122 => (PlaneProperty::Alpha, [args[2] as f32 / 255., 0., 0.]),
            _ => bail!("invalid PJ field track {op:#x}"),
        };
        Cue::Plane {
            handle,
            property,
            delta,
            applied: [0.; 3],
        }
    };
    // All seven constructors pass 1 to 43D2C0, including the short
    // forms. Append without dropping an earlier animation in this track.
    if let Some(id) = super::reserve(settings, id, true, false) {
        let keys = settings.sequences.entry(id).or_default();
        keys.push(Keyframe {
            slot: -1,
            channel: 0,
            action: Some(Action::Field(cue)),
            movement: None,
            from: 0,
            delta: 0,
            ms,
        });
    }
    Ok(())
}

impl Settings {
    // 43825E: timed keys use cumulative track offsets; a zero span
    // inherits the batch duration and its original start time. 43E170
    // completes every unfinished record at the batch boundary or skip.
    pub(in crate::pajamas) fn advance_field_actions(&mut self, elapsed: u32) -> Result<()> {
        let finish = elapsed >= self.duration;
        for frames in self.sequences.values_mut() {
            let mut offset = 0u32;
            for key in frames {
                let (start, span) = if key.ms == 0 {
                    (0, self.duration)
                } else {
                    let start = offset;
                    offset = offset.saturating_add(key.ms);
                    (start, key.ms)
                };
                if !finish && elapsed < start {
                    break;
                }
                let tick = elapsed.saturating_sub(start);
                let done = finish || tick >= span;
                if let Some(Action::Field(cue)) = &mut key.action {
                    ensure!(key.slot == -1, "invalid PJ field key slot");
                    match cue {
                        Cue::Plane {
                            handle,
                            property,
                            delta,
                            applied,
                        } => {
                            if let Some(plane) = self.field.planes.get_mut(handle) {
                                // 43F1DE, 43F27F, 43F320: additive frame
                                // increments, independent of overlapping tracks.
                                let values: &mut [f32] = match property {
                                    PlaneProperty::Position => &mut plane.position,
                                    PlaneProperty::Angles => &mut plane.angles,
                                    PlaneProperty::Alpha => std::slice::from_mut(&mut plane.alpha),
                                };
                                for (i, value) in values.iter_mut().enumerate() {
                                    let next = if done {
                                        delta[i]
                                    } else {
                                        (f64::from(delta[i]) * f64::from(tick as f32)
                                            / f64::from(span as f32))
                                            as f32
                                    };
                                    *value += next - applied[i];
                                    applied[i] = next;
                                    ensure!(value.is_finite(), "nonfinite PJ field motion");
                                }
                            }
                        }
                        Cue::Sound { handle, fired } => {
                            if done && !*fired {
                                ensure!(self.timeline_sounds.len() < 64 * 20, "PJ sound cue limit");
                                self.timeline_sounds.push(*handle);
                                *fired = true;
                            }
                        }
                    }
                }
                if !done {
                    break;
                }
            }
        }
        Ok(())
    }
}
impl Script {
    // 43C62D -> 463460(handle, false), the same play request as
    // 05050204/05060204. Resolve the clip at firing time, not registration.
    pub(crate) fn timeline_sounds(&self, settings: &mut Settings) -> Result<Vec<Output>> {
        let mut requests = Vec::new();
        for handle in std::mem::take(&mut settings.timeline_sounds) {
            if let Some(index) = settings.extra.index(handle)
                && let Some(clip) = settings.extra.effects[index]
            {
                let channel = extra::effect_channel(index as u32);
                let name = self.file(clip.file)?;
                settings.effect_routes.insert(channel, clip.secondary);
                requests.push(Output::Pan(channel, name, false, clip.balance));
            }
        }
        Ok(requests)
    }
}

#[cfg(test)]
#[path = "pj_timeline_field_tests.rs"]
mod tests;
