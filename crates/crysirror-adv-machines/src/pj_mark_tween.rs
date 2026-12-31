// SPDX-License-Identifier: MPL-2.0
//! LYRSADV's frame-based animation tracks. Positions are displacements
//! from the start of each command, never from the upper left of the screen.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Tween {
    Scale([f32; 2]),
    Area(f32),
    Tint([i32; 3]),
    Ripple([f32; 3]),
    Clip([i32; 4]),
    Ballistic {
        velocity: [f32; 2],
        acceleration: [f32; 2],
        end: [f32; 2],
    },
    Orbit {
        center: [f32; 2],
        sweep: f32,
        end: Option<[f32; 2]>,
    },
    Shake([i32; 5]),
    Quadratic {
        end: [f32; 2],
        control: [f32; 2],
    },
    Cubic {
        end: [f32; 2],
        first: [f32; 2],
        second: [f32; 2],
    },
}

pub(crate) fn decode(op: u32, body: &[u8], p: &mut usize) -> Result<Step> {
    let mut read = || -> Result<i32> {
        let v = word(body, *p)? as i32;
        *p += 4;
        Ok(v)
    };
    // The final operand always supplies milliseconds. The 2019 decoder
    // converts that to a count of 17 ms frames using signed division.
    let count = match op {
        8 => 1,
        33..=35 => 2,
        14 | 38 | 39 => 3,
        13 | 31 | 36 | 43 | 45 => 4,
        30 | 32 => 5,
        37 => 6,
        _ => anyhow::bail!("unsupported ANM1 tween {op}"),
    };
    let mut raw = [0; 6];
    for x in &mut raw[..count] {
        *x = read()?;
    }
    let ms = read()?;
    ensure!(ms >= 0, "negative ANM1 tween duration");
    let seconds = ms as f32 / 1000.;
    let [a, b, c, d, e, f] = raw.map(|v| v as f32);
    let div = |d: f32| if d == 0. { 1. } else { d };
    let track = match op {
        // 41F2D7/41F8F3/41F985/41F9EB/41FB32, renderer mode 1.
        // 4330D0 adds a uniform scale, 4332A0 independent X and Y.
        8 => Tween::Scale([a; 2]),
        33 => Tween::Area(a / div(b)),
        34 => Tween::Scale([a / div(b), 0.]),
        35 => Tween::Scale([0., a / div(b)]),
        39 => Tween::Scale([a / div(c), b / div(c)]),
        // 41FAEF -> 41E92A -> 434A51 accumulates integer RGB channels.
        // 41FC49, state 19 (41EAB7) feeds relative deltas to the
        // same line displacement parameters as 040118 via 434DA0.
        43 => Tween::Ripple([a, b / div(c), d]),
        45 => Tween::Clip([raw[0], raw[1], raw[2], raw[3]]),
        38 => Tween::Tint([raw[0], raw[1], raw[2]]),
        // 41F3C1 supplies velocity/acceleration and computes an endpoint.
        // 41F7C4 supplies endpoint/velocity and solves for acceleration.
        13 => Tween::Ballistic {
            velocity: [a, b],
            acceleration: [c, d],
            end: [
                (a + c * seconds * 0.5) * seconds,
                (b + d * seconds * 0.5) * seconds,
            ],
        },
        31 => {
            ensure!(ms > 0, "zero ANM1 acceleration interval");
            Tween::Ballistic {
                velocity: [c, d],
                acceleration: [
                    2. * (a / seconds - c) / seconds,
                    2. * (b / seconds - d) / seconds,
                ],
                end: [a, b],
            }
        }
        // 41F449 negates the supplied center before rotating the radius.
        14 => Tween::Orbit {
            center: [a, b],
            sweep: c,
            end: None,
        },
        // 41F84A -> 459B70 computes the angular difference of the
        // origin and endpoint about that center, plus whole revolutions.
        32 => {
            ensure!(
                (a != 0. || b != 0.) && (c != -a || d != -b),
                "undefined ANM1 orbit angle"
            );
            // 459B70 receives (-a,-b) and negates the radius again.
            let start = b.atan2(a);
            let finish = (d + b).atan2(c + a);
            let sweep = (finish - start).to_degrees().rem_euclid(360.) + e * 360.;
            Tween::Orbit {
                center: [a, b],
                sweep,
                end: Some([c, d]),
            }
        }
        30 => Tween::Shake(raw[..5].try_into().unwrap()),
        // 41E7A2 and 41E883 put the endpoint before control points.
        36 => Tween::Quadratic {
            end: [a, b],
            control: [c, d],
        },
        37 => Tween::Cubic {
            end: [a, b],
            first: [c, d],
            second: [e, f],
        },
        _ => unreachable!(),
    };
    Ok(Step::Tween(track, (ms as u32 / 17).max(1)))
}

impl Tween {
    pub(crate) fn valid(&self) -> bool {
        let finite = |v: &[f32; 2]| v.iter().all(|x| x.is_finite());
        match self {
            Self::Scale(v) => finite(v),
            Self::Ripple(v) => v.iter().all(|x| x.is_finite()),
            Self::Area(v) => v.is_finite(),
            Self::Clip(_) | Self::Tint(_) | Self::Shake(_) => true,
            Self::Ballistic {
                velocity,
                acceleration,
                end,
            } => finite(velocity) && finite(acceleration) && finite(end),
            Self::Orbit { center, sweep, end } => {
                finite(center) && sweep.is_finite() && end.as_ref().is_none_or(finite)
            }
            Self::Quadratic { control, end } => finite(control) && finite(end),
            Self::Cubic { first, second, end } => finite(first) && finite(second) && finite(end),
        }
    }

    pub(crate) fn apply(&self, m: &mut Motion, frames: u32, rng: &mut (u32, u32)) -> bool {
        if m.elapsed == 0 {
            let [x, y] = if matches!(self, Self::Scale(_) | Self::Area(_)) {
                m.scale
            } else {
                m.offset
            };
            m.start = if matches!(self, Self::Ripple(_)) {
                m.ripple
            } else {
                [x, y, 0.]
            };
            m.tint_start = m.tint;
            m.clip_start = m.clip_delta;
        }
        m.elapsed = m.elapsed.saturating_add(1);
        let done = m.elapsed >= frames;
        let t = (m.elapsed as f32 / frames as f32).min(1.);
        let seconds = m.elapsed as f32 * 0.017;
        let u = 1. - t;
        let from = m.start;
        match self {
            Self::Scale(delta) => m.scale = std::array::from_fn(|i| from[i] + delta[i] * t),
            Self::Area(delta) => {
                // 41E5C8 computes sqrt(scale^2 + t * difference in
                // squared sizes). 41E594 applies the exact delta at end.
                let x = from[0];
                let size = if done {
                    *delta
                } else {
                    (x * x + t * ((x + delta) * (x + delta) - x * x)).sqrt()
                };
                m.scale = [from[0] + size, from[1] + size];
            }
            Self::Clip(edges) => {
                m.clip_delta = std::array::from_fn(|i| {
                    m.clip_start[i].wrapping_add((edges[i] as f32 * t) as i32)
                });
            }
            Self::Ripple(delta) => {
                let previous = (m.elapsed - 1) as f32 / frames as f32;
                m.ripple[0] = from[0] + t * delta[0];
                m.ripple[1] = from[1] + t * delta[1];
                // 47F7E0 converts the difference from the previous
                // fractional sample before adding to integer velocity.
                m.ripple[2] += ((t * delta[2] - previous * delta[2]) as i32) as f32;
            }
            Self::Tint(rgb) => {
                m.tint = std::array::from_fn(|i| {
                    m.tint_start[i].wrapping_add((rgb[i] as f32 * t) as i32)
                })
            }
            _ => {
                let delta = match self {
                    Self::Ballistic {
                        velocity,
                        acceleration,
                        end,
                    } => {
                        // 41E1BD uses elapsed ticks * 17 ms between endpoints,
                        // while 41E176 lands exactly at the authored duration.
                        if done {
                            *end
                        } else {
                            std::array::from_fn(|i| {
                                (velocity[i] + 0.5 * acceleration[i] * seconds) * seconds
                            })
                        }
                    }
                    Self::Orbit {
                        center: [x, y],
                        sweep,
                        end,
                    } => {
                        let (sin, cos) = (sweep * t).to_radians().sin_cos();
                        let d = [x * (1. - cos) - y * sin, y * (1. - cos) + x * sin];
                        if done { end.unwrap_or(d) } else { d }
                    }
                    Self::Shake(data) => {
                        // 41E41A always restores the pre-shake origin. Only
                        // rate -1 consumes a raw CRT sample, with no counter.
                        if done {
                            [0., 0.]
                        } else {
                            let [amplitude, hz, decay, angle, rate] = data.map(|n| n as f32);
                            let dist = (amplitude - decay * seconds)
                                * (hz * seconds * std::f32::consts::PI / 500.).sin();
                            let theta = if rate == -1. {
                                rng.0 = rng.0.wrapping_mul(214013).wrapping_add(2531011);
                                ((rng.0 >> 16) & 32767) as f32 * std::f32::consts::TAU / 32767.
                            } else {
                                (angle + rate * seconds).to_radians()
                            };
                            [dist * theta.cos(), -dist * theta.sin()]
                        }
                    }
                    Self::Quadratic { end, control } => {
                        std::array::from_fn(|i| t * (2. * u * control[i] + t * end[i]))
                    }
                    Self::Cubic { end, first, second } => std::array::from_fn(|i| {
                        t * (3. * u * (u * first[i] + t * second[i]) + t * t * end[i])
                    }),
                    _ => unreachable!(),
                };
                m.offset = [from[0] + delta[0], from[1] + delta[1]];
            }
        }
        if done {
            m.elapsed = 0;
        }
        done
    }
}
