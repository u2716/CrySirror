// SPDX-License-Identifier: MPL-2.0
//! SF0001 track constructors and interpolation. Addresses refer to tsadv (2011).
use super::*;
use crate::scene::Scene;
use std::collections::BTreeMap;
#[path = "pj_timeline_field.rs"]
mod field_tracks;
#[path = "pj_tracks.rs"]
mod tracks;
pub(crate) use tracks::draw_mark_ripple;
pub(super) use tracks::Channels;
use tracks::Property;

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Action {
    Property(Property),
    Field(field_tracks::Cue),
    Motion { origin: [i32; 2], path: Path },
    Area { start: i32, delta: f64 },
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Path {
    Acceleration {
        velocity: [i32; 2],
        acceleration: [i32; 2],
    },
    Arrive {
        velocity: [i32; 2],
        end: [i32; 2],
    },
    Orbit {
        pivot: [i32; 2],
        degrees: i32,
    },
    OrbitTo {
        pivot: [i32; 2],
        end: [i32; 2],
        angle: f64,
    },
    ToPosition {
        end: [i32; 2],
    },
    Wave {
        parameters: [i32; 5],
        milli_hz: bool,
        #[serde(default)]
        integer_offsets: bool,
    },
    Bezier {
        end: [i32; 2],
        first: [i32; 2],
        second: Option<[i32; 2]>,
    },
}

impl Path {
    fn at(
        &self,
        origin: [i32; 2],
        t: f64,
        span: u32,
        random: &mut Option<(u32, u32)>,
    ) -> Result<[i32; 2]> {
        let duration = span as f64 / 1000.;
        let seconds = duration * t;
        let u = 1. - t;
        let offset: [f64; 2] = match *self {
            // Types 2 and 11 share 42F75A. 42B364 solves acceleration
            // from the requested endpoint in the latter case.
            Self::Acceleration {
                velocity,
                acceleration,
            } => std::array::from_fn(|i| {
                seconds * (velocity[i] as f64 + 0.5 * seconds * acceleration[i] as f64)
            }),
            Self::Arrive { velocity, end } => {
                std::array::from_fn(|i| seconds * u * velocity[i] as f64 + t * t * end[i] as f64)
            }
            Self::ToPosition { end } => {
                std::array::from_fn(|i| t * (end[i] as f64 - origin[i] as f64))
            }
            // 42C952 commits the explicit endpoint even if the radii
            // differ. Intermediate frames rotate at the initial radius.
            Self::OrbitTo { pivot, end, angle } => {
                if t >= 1. {
                    end.map(f64::from)
                } else {
                    let [x, y] = pivot.map(f64::from);
                    let (sn, cs) = (angle * t).sin_cos();
                    [x - (cs * x + sn * y), y - (cs * y - sn * x)]
                }
            }
            Self::Orbit { pivot, degrees } => {
                let [x, y] = pivot.map(f64::from);
                let (sn, cs) = (t * degrees as f64).to_radians().sin_cos();
                [x - (cs * x + sn * y), y - (cs * y - sn * x)]
            }
            // 42FA25 vs 42FC1E. 42CAFD explicitly restores the start.
            Self::Wave {
                parameters: [amplitude, rate, decay, angle, turn],
                milli_hz,
                integer_offsets,
            } => {
                let amplitude = amplitude as f64 - decay as f64 * seconds;
                if t >= 1. || amplitude < 1. {
                    [0., 0.]
                } else {
                    let phase = if milli_hz {
                        seconds * rate as f64 * std::f64::consts::TAU / 1000.
                    } else {
                        seconds * rate as f64 / std::f64::consts::TAU
                    };
                    // 420bb7 / 42fafb / 42fcfa / 43e83f / 43ea46 use
                    // CRT rand directly, without the SF clock/counter mix.
                    let degrees = if turn == -1 {
                        let (seed, _) = random.get_or_insert((1, 1));
                        *seed = seed.wrapping_mul(214013).wrapping_add(2531011);
                        f64::from(((((*seed >> 16) & 0x7fff) as f64) * 360. / 32767.) as f32)
                    } else {
                        angle as f64 + seconds * turn as f64
                    };
                    let (sn, cs) = degrees.to_radians().sin_cos();
                    let distance = phase.sin() * amplitude;
                    let xy = [distance * cs, -distance * sn];
                    // 420c6e and 420c98 truncate each displacement before
                    // adding the integer origin. Later players use floats.
                    if integer_offsets {
                        xy.map(f64::trunc)
                    } else {
                        xy
                    }
                }
            }
            // 4300FF converts only the quadratic X displacement to an
            // integer before adding it to the origin. 4301BA uses both floats.
            Self::Bezier { end, first, second } => std::array::from_fn(|i| {
                if let Some(second) = second {
                    t * (t * t * end[i] as f64
                        + 3. * u * (u * first[i] as f64 + t * second[i] as f64))
                } else {
                    let d = t * (t * end[i] as f64 + 2. * u * first[i] as f64);
                    if i == 0 { d.trunc() } else { d }
                }
            }),
        };
        let mut result = origin;
        for i in 0..2 {
            let x = origin[i] as f64 + offset[i];
            ensure!(x.abs() <= 65536., "motion outside canvas bounds");
            result[i] = x.trunc() as i32;
        }
        Ok(result)
    }
}

// 42f73e / 42fc02 translate by each key's displacement since its last
// update. Combine relative motions per sprite rather than overwriting an
// earlier track's contribution. Rebuilding from key origins allows reload.
#[derive(Default)]
pub(super) struct Positions(BTreeMap<i32, [i64; 2]>);
impl Positions {
    pub(super) fn add(&mut self, slot: i32, origin: [i32; 2], pos: [i32; 2]) {
        let xy = self.0.entry(slot).or_insert(origin.map(i64::from));
        for i in 0..2 {
            xy[i] += i64::from(pos[i]) - i64::from(origin[i]);
        }
    }
    pub(super) fn commit(self, scene: &mut Scene) -> Result<()> {
        for (slot, xy) in self.0 {
            ensure!(
                xy.iter().all(|v| v.unsigned_abs() <= 65536),
                "motion outside canvas bounds"
            );
            let sp = scene
                .sprites
                .get_mut(&slot)
                .context("missing moving sprite")?;
            sp.pose[..2].copy_from_slice(&xy.map(|v| v as i32));
        }
        Ok(())
    }
}

impl Action {
    pub(super) fn apply(
        &self,
        scene: &mut Scene,
        transforms: &mut BTreeMap<i32, [i32; 4]>,
        channels: &mut Channels,
        positions: &mut Positions,
        random: &mut Option<(u32, u32)>,
        slot: i32,
        t: f64,
        span: u32,
    ) -> Result<()> {
        match self {
            Self::Field(_) => bail!("PJ field cue attached to a sprite"),
            Self::Property(v) => v.apply(scene, transforms, channels, slot, t)?,
            Self::Motion { origin, path } => {
                let pos = path.at(*origin, t, span, random)?;
                positions.add(slot, *origin, pos);
            }
            // 42B3D1 / 42FFDE interpolate squared scales. The finalizer
            // at 42CA35 applies the signed endpoint, not its magnitude.
            Self::Area { start, delta } => {
                let x = *start as f64;
                let y = x + delta;
                let v = if t >= 1. {
                    y
                } else {
                    ((1. - t) * x * x + t * y * y).sqrt()
                };
                ensure!(v.abs() <= 65536., "invalid area scale");
                transforms.entry(slot).or_insert([0, 0, 0, 100])[3] = v.round() as i32;
            }
        }
        Ok(())
    }
}

// 2004 uses a fixed 20x20 table (41f870 / 420310). In the two
// later tables 42e6d0 / 43d2c0 compare the ID as unsigned and reserve
// the first hole, then the first all-pause track. A null allocation
// leaves both the script and the tracks running, including on key 21.
fn reserve(settings: &mut Settings, requested: i32, append: bool, early: bool) -> Option<i32> {
    if early && requested as u32 >= 20 {
        return None;
    }
    let automatic = requested as u32 >= 64;
    let id = if automatic {
        (0..64)
            .find(|id| !settings.tracks.contains_key(id) && !settings.sequences.contains_key(id))
            .or_else(|| {
                (0..64).find(|id| {
                    !settings.tracks.contains_key(id)
                        && settings.sequences.get(id).is_some_and(|keys| {
                            keys.iter().all(|k| k.slot == -1 && k.action.is_none())
                        })
                })
            })?
    } else {
        requested
    };
    if automatic || !append {
        settings.tracks.remove(&id);
        settings.sequences.remove(&id);
    } else if settings
        .sequences
        .get(&id)
        .is_some_and(|keys| keys.len() >= 20)
    {
        return None;
    }
    Some(id)
}

pub(super) fn dispatch(s: &mut State, op: u32, operands: &[u8], script: &Script) -> Result<()> {
    let wide = script.voice_capacity == 64;
    let early = script.early_timeline;
    let mut args = [0i32; 9];
    let n = (op & 255) as usize - 1;
    ensure!(
        n <= args.len() && operands.len() == n * 4,
        "invalid motion length"
    );
    for (i, v) in args[..n].iter_mut().enumerate() {
        *v = value(s, word(operands, i * 4)?)?;
    }
    if matches!(
        op,
        0x04012006 | 0x04012007 | 0x04012106 | 0x04012107 | 0x04012204 | 0x04012205 | 0x04018004
    ) {
        return field_tracks::append(&mut s.pj, op, &args[..n]);
    }
    let [id, handle, a, b, c, d, e, f, _] = args;
    let slot = s.pj.planes.slot(handle);
    // 40C99F -> 42D2D0(id, false), discard without applying endpoints.
    if op == 0x04010c02 {
        ensure!((0..64).contains(&id), "invalid animation track");
        s.pj.tracks.remove(&id);
        s.pj.sequences.remove(&id);
        return Ok(());
    }
    if op == 0x04010b03 {
        ensure!(handle >= 0, "invalid animation pause");
        if let Some(id) = reserve(&mut s.pj, id, true, early) {
            s.pj.sequences.entry(id).or_default().push(Keyframe {
                action: None,
                slot: -1,
                channel: 0,
                movement: None,
                from: 0,
                delta: 0,
                ms: handle as u32,
            });
        }
        return Ok(());
    }
    let timed = match op {
        0x04010205 | 0x04010307 | 0x04010504 | 0x04010604 | 0x04010704 => false,
        0x04010206 | 0x04010505 | 0x04010605 | 0x04010705 => true,
        0x04010308 | 0x04010407 | 0x04010809 | 0x04010e08 | 0x04011006 | 0x04011308
        | 0x0401140a | 0x04011509 | 0x04010907 | 0x04010a08 | 0x04010d05 | 0x04011106
        | 0x04011206 | 0x04011607 | 0x04011706 | 0x04011808 | 0x04010f09 => true,
        0x04010406 | 0x04010808 | 0x04010e07 | 0x04011005 | 0x04011307 | 0x04011409
        | 0x04011508 | 0x04010906 | 0x04010a07 | 0x04010d04 | 0x04011105 | 0x04011205
        | 0x04011606 | 0x04011705 | 0x04011807 | 0x04010f08 => false,
        _ => bail!("unsupported motion {op:#x}"),
    };
    let ms = if timed { args[n - 1] } else { 0 };
    // 40bc0c / 40bd40 test the resolved handle before allocation.
    let Some(sp) = s.scene.sprites.get(&slot) else {
        return Ok(());
    };
    ensure!(
        ms >= 0 && s.pj.planes.editable(slot),
        "invalid motion record"
    );
    let Some(id) = reserve(&mut s.pj, id, timed, early) else {
        return Ok(());
    };
    let previous = s.pj.sequences.get(&id).map(Vec::as_slice).unwrap_or(&[]);
    if matches!(op >> 8, 0x040105..=0x040107) {
        let channel = ((op >> 8) & 255) as usize - 5;
        let base = if channel == 0 {
            *s.pj.alpha.get(&slot).unwrap_or(&sp.pose[4])
        } else {
            s.pj.transforms
                .get(&slot)
                .copied()
                .unwrap_or([0, 0, 0, 100])[4 - channel]
        };
        let from = previous
            .iter()
            .rev()
            .find(|k| {
                k.slot == slot && k.movement.is_none() && k.action.is_none() && k.channel == channel
            })
            .map_or(base, |k| k.from.saturating_add(k.delta));
        s.pj.sequences.entry(id).or_default().push(Keyframe {
            slot,
            channel,
            from,
            delta: a,
            ms: ms as u32,
            action: None,
            movement: None,
        });
        return Ok(());
    }
    let mut movement = None;
    let action = if matches!(
        op >> 8,
        0x040109 | 0x04010a | 0x040111 | 0x040112 | 0x040116..=0x040118
    ) {
        Action::Property(Property::new(s, slot, previous, op >> 8, [a, b, c, d])?)
    } else if op >> 8 == 0x040110 {
        let start = previous
            .iter()
            .rev()
            .find_map(|k| {
                if k.slot != slot {
                    return None;
                }
                match k.action.as_ref() {
                    Some(Action::Area { start, delta }) => {
                        Some((*start as f64 + delta).round() as i32)
                    }
                    None if k.channel == 1 => Some(k.from.saturating_add(k.delta)),
                    _ => None,
                }
            })
            .unwrap_or_else(|| s.pj.transforms.get(&slot).map_or(100, |v| v[3]));
        let delta = if b == 0 {
            a as f64
        } else {
            a as f64 / b as f64
        };
        Action::Area { start, delta }
    } else {
        let origin = previous
            .iter()
            .rev()
            .filter(|k| k.slot == slot)
            .find_map(|k| k.movement.map(|m| m[1]))
            .unwrap_or([sp.pose[0], sp.pose[1]]);
        let path = match op >> 8 {
            // 40bbb4 and 40bcd7 pass 0 and 1 respectively as the
            // final argument to 42e820. Both take relative coordinates.
            0x040102 => Path::ToPosition {
                end: [origin[0].saturating_add(a), origin[1].saturating_add(b)],
            },
            0x040103 => Path::Acceleration {
                velocity: [a, b],
                acceleration: [c, d],
            },
            0x040104 => Path::Orbit {
                pivot: [a, b],
                degrees: c,
            },
            0x040108 | 0x040115 => Path::Wave {
                parameters: [a, b, c, d, e],
                milli_hz: op >> 8 == 0x040115,
                integer_offsets: early,
            },
            // 42EF50 asks 42C370 to place the graphic, measures the delta,
            // restores its old origin, then enqueues a type 1 move.
            0x04010d => {
                let dims = sp
                    .crop
                    .map(|[_, _, w, h]| [w, h])
                    .or(sp.size)
                    .context("missing sprite placement dimensions")?;
                let canvas = if wide { [1280, 720] } else { [800, 600] };
                let mut end = crate::pj_planes::Planes::origin(a, dims, canvas);
                if let Some([x, y, _, _]) = s.pj.transforms.get(&slot).copied() {
                    if !matches!(a, 0 | 6) {
                        end[0] = end[0].saturating_add(dims[0] / 2).saturating_sub(x);
                    }
                    end[1] = (canvas[1] as i32).saturating_sub(y);
                }
                Path::ToPosition { end }
            }
            // tsadv 42EA70 -> 442680, LYRSADV 43D670 -> 459B70.
            // Normalize the direction difference before adding full turns.
            0x04010f => {
                ensure!(
                    (a, b) != (0, 0) && (c, d) != (a, b),
                    "undefined orbit direction"
                );
                let [x, y, ex, ey] = [a, b, c, d].map(f64::from);
                let from = (-y).atan2(-x);
                let to = (ey - y).atan2(ex - x);
                let tau = std::f64::consts::TAU;
                Path::OrbitTo {
                    pivot: [a, b],
                    end: [c, d],
                    angle: (to - from).rem_euclid(tau) + e as f64 * tau,
                }
            }
            0x04010e => Path::Arrive {
                velocity: [a, b],
                end: [c, d],
            },
            0x040113 | 0x040114 => Path::Bezier {
                end: [a, b],
                first: [c, d],
                second: (op >> 8 == 0x040114).then_some([e, f]),
            },
            _ => bail!("unsupported motion {op:#x}"),
        };
        movement = Some([origin, path.at(origin, 1., ms as u32, &mut None)?]);
        Action::Motion { origin, path }
    };
    s.pj.sequences.entry(id).or_default().push(Keyframe {
        slot,
        channel: 0,
        action: Some(action),
        movement,
        from: 0,
        delta: 0,
        ms: ms as u32,
    });
    Ok(())
}

#[cfg(test)]
#[path = "pj_timeline_alloc_tests.rs"]
mod allocation;

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn run(ops: &[u32], dt: u32) -> Result<State> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        let p = Script::new(code, vec![], vec![])?;
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.scene.pictures.insert(1, "actor.epa".into());
        s.scene.set_sprite(1, 40, 60);
        s.scene.sprites.get_mut(&1).unwrap().size = Some([200, 100]);
        while (s.pc as usize) < 32 + ops.len() * 4 {
            p.step(&mut s)?;
        }
        s.pj.advance(&mut s.scene, dt)?;
        Ok(s)
    }

    #[test]
    fn acceleration_and_arrival_use_local_seconds_after_a_pause() -> Result<()> {
        let a = run(
            &[
                0x04010b03, 3, 100, 0x04010308, 3, 1, 20, 0, 40, 0, 1000, 0x04010103, 1100, 1,
            ],
            600,
        )?;
        assert_eq!(a.scene.sprites[&1].pose[..2], [55, 60]);
        let b = run(
            &[0x04010e08, 3, 1, 20, 0, 100, 80, 1000, 0x04010103, 1000, 1],
            500,
        )?;
        assert_eq!(b.scene.sprites[&1].pose[..2], [70, 80]);
        let end = run(
            &[0x04010e07, 3, 1, 20, 0, 100, 80, 0x04010103, 1000, 1],
            1000,
        )?;
        assert_eq!(end.scene.sprites[&1].pose[..2], [140, 140]);
        Ok(())
    }

    #[test]
    fn bezier_endpoint_precedes_controls_and_timed_keys_chain() -> Result<()> {
        let words = [
            0x04011308, 2, 1, 80, 0, 40, 80, 100, 0x0401140a, 2, 1, 80, 0, 0, 80, 80, 80, 100,
            0x04010103, 200, 1,
        ];
        let mid = run(&words, 50)?;
        assert_eq!(mid.scene.sprites[&1].pose[..2], [80, 100]);
        let second = run(&words, 150)?;
        assert_eq!(second.scene.sprites[&1].pose[..2], [160, 120]);
        let end = run(&words, 200)?;
        assert_eq!(end.scene.sprites[&1].pose[..2], [200, 60]);
        Ok(())
    }

    #[test]
    fn cancel_discards_one_sequence_without_snap_or_affecting_other_tracks() -> Result<()> {
        let s = run(
            &[
                0x04010406, 1, 1, 20, 20, 180, 0x04011005, 2, 1, 200, 2, 0x04010c02, 1, 0x04010103,
                100, 1,
            ],
            50,
        )?;
        assert_eq!(s.scene.sprites[&1].pose[..2], [40, 60]);
        assert_eq!(s.pj.transforms[&1][3], 158);
        assert!(!s.pj.sequences.contains_key(&1));
        let s = run(&[0x04010406, 1, 1, 20, 20, 180, 0x04010103, 100, 1], 50)?;
        assert_eq!(s.scene.sprites[&1].pose[..2], [40, 100]);
        Ok(())
    }

    #[test]
    fn waves_have_distinct_periods_and_restore_the_origin() -> Result<()> {
        let words = [
            0x04011509, 1, 1, 20, 1000, 0, 0, 0, 1000, 0x04010103, 1000, 1,
        ];
        let s = run(&words, 250)?;
        assert_eq!(s.scene.sprites[&1].pose[..2], [60, 60]);
        assert_eq!(run(&words, 1000)?.scene.sprites[&1].pose[..2], [40, 60]);
        let old = run(
            &[0x04010808, 1, 1, 20, 100, 0, 0, 0, 0x04010103, 1000, 1],
            250,
        )?;
        assert_eq!(old.scene.sprites[&1].pose[..2], [25, 60]);
        Ok(())
    }
    fn image(s: &State) -> serde_json::Value {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        layers.remove(&100003).unwrap()
    }

    #[test]
    fn turn_on_y_axis_does_not_change_sprite_scale_or_origin() -> Result<()> {
        // Aneimo SF 15C444. 04010906 runs concurrently with a scale key.
        let ops = [
            0x04010604,
            2,
            1,
            0x0fff_fed4,
            0x04010906,
            3,
            1,
            0,
            360,
            0,
            0x04010102,
            650,
        ];
        let s = run(&ops, 325)?;
        let layer = image(&s);
        let tr = &layer["transform"];
        assert!((tr["rotate_y"].as_f64().unwrap() - std::f64::consts::PI).abs() < 1e-6);
        assert_eq!(tr["scale_x"], -0.5);
        assert_eq!(s.scene.sprites[&1].pose[..2], [40, 60]);
        let end = run(&ops, 650)?;
        assert_eq!(image(&end)["transform"]["scale_x"], -2.0);
        assert!(image(&end)["transform"]["rotate_y"].is_null());
        Ok(())
    }

    #[test]
    fn horizontal_then_vertical_scale_uses_each_keys_own_time() -> Result<()> {
        // Trouble Spiral SF 4BB4..4BF8. Uniform scale to 5% in 1 ms,
        // then a 95-point horizontal expansion followed by a vertical one.
        let ops = [
            0x04010605,
            0,
            1,
            0x0fff_ffa1,
            1,
            0x04011106,
            0,
            1,
            9025,
            95,
            200,
            0x04011206,
            0,
            1,
            9025,
            95,
            200,
            0x04010103,
            401,
            0,
        ];
        for (dt, x, y) in [
            (101, 0.525, 0.05),
            (201, 1., 0.05),
            (301, 1., 0.525),
            (401, 1., 1.),
        ] {
            let state = run(&ops, dt)?;
            let layer = image(&state);
            let tr = &layer["transform"];
            assert!((tr["scale_x"].as_f64().unwrap() - x).abs() < 0.00001);
            assert!((tr["scale_y"].as_f64().unwrap() - y).abs() < 0.00001);
        }
        let mut s = run(&[0x04011105, 0, 1, 25, 0, 0x04010103, 10, 1], 10)?;
        s.pj.channels.copy(1, 3);
        assert_eq!(image(&s)["transform"]["scale_x"], 1.25);
        s.pj.channels.uniform(1);
        assert!(image(&s)["transform"]["scale_x"].is_null());
        s.pj.channels.remove(3);
        Ok(())
    }

    #[test]
    fn preset_five_moves_from_right_edge_to_bottom_anchored_mark() -> Result<()> {
        // Trouble Spiral SF 1AEA48, with a 200x100 synthetic image.
        let ops = [
            0x04000304, 1, 800, 500, 0x04010d04, 0, 1, 5, 0x04010103, 600, 0,
        ];
        assert_eq!(run(&ops, 300)?.scene.sprites[&1].pose[..2], [750, 500]);
        assert_eq!(run(&ops, 600)?.scene.sprites[&1].pose[..2], [700, 500]);
        Ok(())
    }

    #[test]
    fn signed_rgb_interpolates_even_if_alpha_has_its_own_track() -> Result<()> {
        // Three -255 deltas at SF 33408. Preserve the original alpha.
        let neg = 0x0fff_ff01;
        let ops = [
            0x04000503, 1, 91, 0x04011607, 0, 1, neg, neg, neg, 1100, 0x04010103, 1500, 1,
        ];
        let s = run(&ops, 550)?;
        assert_eq!(
            image(&s)["paint"]["tint"],
            serde_json::json!([127, 127, 127, 91])
        );
        assert_eq!(
            image(&run(&ops, 1200)?)["paint"]["tint"],
            serde_json::json!([0, 0, 0, 91])
        );
        let uneven = run(
            &[0x04011606, 3, 1, neg, 0, 0x0fff_ffff, 0x04010102, 100],
            100,
        )?;
        assert_eq!(
            image(&uneven)["paint"]["tint"],
            serde_json::json!([0, 255, 254, 255])
        );
        Ok(())
    }

    #[test]
    fn source_edges_are_independent_of_uv_scroll_and_invalid_crops_fail() -> Result<()> {
        let s = run(
            &[
                0x04010a07,
                2,
                1,
                20,
                10,
                0x0fff_ffec,
                0x0fff_fff6,
                0x04011706,
                3,
                1,
                20,
                10,
                200,
                0x04010102,
                200,
            ],
            100,
        )?;
        assert_eq!(s.scene.sprites[&1].crop, Some([10, 5, 180, 90]));
        let l = image(&s);
        assert!(l["uv"][0].as_f64().unwrap().abs() < 1e-5);
        assert!((l["uv"][3].as_f64().unwrap() - 0.9).abs() < 1e-5);
        assert!(run(&[0x04010a07, 2, 1, 0, 0, 1, 0, 0x04010102, 100], 100).is_err());
        Ok(())
    }

    #[test]
    fn ripple_bends_rows_advances_after_wait_and_roundtrips() -> Result<()> {
        // SF AF1C. 10 pixels, 2/100 radians per line, phase rate 30.
        let mut s = run(
            &[0x04011808, 0, 1, 10, 2, 100, 30, 500, 0x04010103, 500, 0],
            500,
        )?;
        let layer = image(&s);
        let mesh = &layer["paint"]["frame"]["parts"][0];
        assert_eq!(mesh["texture"], "actor.epa");
        let v = mesh["vertices"].as_array().unwrap();
        assert_eq!(v.len(), 400);
        let x = |i: usize| v[i]["position"][0].as_f64().unwrap();
        assert!((x(0) - (10. + 10. * (0.6f64 / 33.3).sin())).abs() < 1e-5);
        assert!(x(100) > x(0) + 4.);
        assert!(s.pj.valid());
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        s.pj.advance(&mut s.scene, 16)?;
        restored.pj.advance(&mut restored.scene, 16)?;
        assert_ne!(image(&s), layer);
        assert_eq!(image(&s), image(&restored));
        Ok(())
    }

    #[test]
    fn orbit_uses_extra_turns_and_finishes_at_the_explicit_endpoint() -> Result<()> {
        let short = [0x04010f08, 0, 1, 10, 0, 25, 0, 0, 0x04010102, 200];
        let extra = [0x04010f09, 0, 1, 10, 0, 25, 0, 1, 200, 0x04010102, 300];
        assert_eq!(run(&short, 100)?.scene.sprites[&1].pose[..2], [50, 70]);
        assert_eq!(run(&extra, 100)?.scene.sprites[&1].pose[..2], [50, 50]);
        assert_eq!(run(&extra, 200)?.scene.sprites[&1].pose[..2], [65, 60]);
        assert!(run(&[0x04010f08, 0, 1, 0, 0, 25, 0, 0, 0x04010102, 200], 1).is_err());
        Ok(())
    }
}
