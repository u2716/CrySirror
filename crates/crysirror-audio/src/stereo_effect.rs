// SPDX-License-Identifier: MPL-2.0
//! Streaming portable chorus/late reverb; bounded history, no song buffering.
use anyhow::Result;
use crysirror_acoustics::reverb::{LateReverb, ReverbSpec};
use crysirror_core::service::StereoEffectSpec;

pub(crate) enum Effect {
    Chorus {
        spec: StereoEffectSpec,
        lines: [Vec<f32>; 2],
        at: usize,
        phase: f64,
        rate: u32,
    },
    Room(Box<Room>),
    Reverb {
        graph: LateReverb,
        input: f32,
        wet: f32,
    },
}
impl Effect {
    pub fn prepare(rate: u32, spec: StereoEffectSpec) -> Result<Self> {
        spec.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
        match spec {
            StereoEffectSpec::Chorus { .. } => {
                let len = (rate as usize * 40 / 1000).max(2) + 2;
                let mut lines = [Vec::new(), Vec::new()];
                for line in &mut lines {
                    line.try_reserve_exact(len)?;
                    line.resize(len, 0.);
                }
                Ok(Self::Chorus {
                    spec,
                    lines,
                    at: 0,
                    phase: 0.,
                    rate,
                })
            }
            StereoEffectSpec::RoomReverb {
                wet,
                diffusion,
                room_feet,
            } => Ok(Self::Room(Box::new(Room::prepare(
                rate, wet, diffusion, room_feet,
            )?))),
            StereoEffectSpec::Reverb {
                input_gain,
                wet,
                decay_seconds,
                damping,
            } => Ok(Self::Reverb {
                graph: LateReverb::prepare(
                    rate,
                    ReverbSpec {
                        room_size_metres: 10.,
                        decay_seconds: f64::from(decay_seconds),
                        damping: f64::from(damping),
                    },
                )?,
                input: input_gain,
                wet,
            }),
        }
    }
    pub fn process(&mut self, input: [f32; 2]) -> Result<[f32; 2]> {
        match self {
            Self::Chorus {
                spec,
                lines,
                at,
                phase,
                rate,
            } => {
                let StereoEffectSpec::Chorus {
                    wet,
                    depth,
                    feedback,
                    delay_ms,
                    frequency_hz,
                    phase_degrees,
                } = *spec
                else {
                    unreachable!()
                };
                let len = lines[0].len();
                let delayed: [f32; 2] = std::array::from_fn(|c| {
                    let angle = *phase
                        + if c == 0 {
                            0.
                        } else {
                            f64::from(phase_degrees).to_radians()
                        };
                    let delay = (f64::from(delay_ms)
                        * (1. + f64::from(depth) * angle.sin())
                        * f64::from(*rate)
                        / 1000.)
                        .max(1.);
                    let read = (*at as f64 - delay).rem_euclid(len as f64);
                    let floor = read.floor() as usize;
                    let mix = (read - floor as f64) as f32;
                    lines[c][floor] * (1. - mix) + lines[c][(floor + 1) % len] * mix
                });
                for c in 0..2 {
                    lines[c][*at] = input[c] + delayed[c] * feedback;
                }
                *at = (*at + 1) % len;
                *phase = (*phase
                    + std::f64::consts::TAU * f64::from(frequency_hz) / f64::from(*rate))
                    % std::f64::consts::TAU;
                Ok(std::array::from_fn(|c| {
                    input[c] * (1. - wet) + delayed[c] * wet
                }))
            }
            Self::Room(room) => room.process(input),
            Self::Reverb {
                graph,
                input: gain,
                wet,
            } => {
                let dry = input.map(|v| v * *gain);
                let tail = graph.process_frame(dry)?;
                Ok(std::array::from_fn(|c| dry[c] + tail[c] * *wet))
            }
        }
    }
}

// Native room reverb controls, implemented with the engine's portable
// late FDN and two Schroeder all-pass diffusers. These are not bit-identical
// XAudio2 filters. The 5 ms early and 5 ms late delays and 1 s decay follow
// xaudio2fx.h defaults. The Windows SDK describes RoomSize in feet:
// https://learn.microsoft.com/windows/win32/api/xaudio2fx/ns-xaudio2fx-xaudio2fx_reverb_parameters
pub(crate) struct Room {
    wet: f32,
    reflections: Delay,
    early: Delay,
    predelay: Delay,
    late: Delay,
    diffusion: f32,
    graph: LateReverb,
}

struct Delay {
    buffer: Vec<[f32; 2]>,
    cursor: usize,
}
impl Delay {
    fn new(rate: u32, seconds: f64) -> Result<Self> {
        let len = (rate as f64 * seconds).round().max(1.) as usize;
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(len)?;
        buffer.resize(len, [0.; 2]);
        Ok(Self { buffer, cursor: 0 })
    }
    fn tick(&mut self, input: [f32; 2]) -> [f32; 2] {
        let out = std::mem::replace(&mut self.buffer[self.cursor], input);
        self.cursor = (self.cursor + 1) % self.buffer.len();
        out
    }
    fn scatter(&mut self, input: [f32; 2], gain: f32) -> [f32; 2] {
        if gain == 1. {
            return input;
        }
        let history = self.buffer[self.cursor];
        let out = std::array::from_fn(|i| gain * input[i] + history[i]);
        self.tick(std::array::from_fn(|i| input[i] - gain * out[i]));
        out
    }
}
impl Room {
    fn prepare(rate: u32, wet: f32, diffusion: u8, feet: u8) -> Result<Self> {
        let metres = f64::from(feet) * 0.3048;
        let graph = LateReverb::prepare(
            rate,
            ReverbSpec {
                room_size_metres: metres.max(1.),
                decay_seconds: 1.,
                damping: 0.,
            },
        )?;
        // Use two distinct path lengths to decorrelate early and late
        // reflections. The direct all-pass coefficient is the cosine
        // of a mixing angle: zero diffusion passes through; at maximum
        // half the impulse energy is scattered into subsequent taps.
        let travel = metres / 343.;
        Ok(Self {
            wet,
            reflections: Delay::new(rate, 0.005)?,
            predelay: Delay::new(rate, 0.005)?,
            early: Delay::new(rate, travel * 0.113)?,
            late: Delay::new(rate, travel * 0.173)?,
            diffusion: (f32::from(diffusion) * std::f32::consts::FRAC_PI_4 / 15.).cos(),
            graph,
        })
    }
    fn process(&mut self, input: [f32; 2]) -> Result<[f32; 2]> {
        if self.wet == 0. {
            return Ok(input);
        }
        let reflected = self.reflections.tick(input);
        let early = self.early.scatter(reflected, self.diffusion);
        let delayed = self.predelay.tick(early);
        let tail = self
            .late
            .scatter(self.graph.process_frame(delayed)?, self.diffusion);
        Ok(std::array::from_fn(|i| {
            input[i] * (1. - self.wet) + (early[i] + tail[i]) * self.wet
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_limits_and_reflection_timing_at_distinct_rates() -> Result<()> {
        let room = |wet, diffusion, room_feet| StereoEffectSpec::RoomReverb {
            wet,
            diffusion,
            room_feet,
        };
        for spec in [
            room(f32::NAN, 0, 1),
            room(1.1, 0, 1),
            room(1., 16, 1),
            room(1., 0, 0),
            room(1., 0, 101),
        ] {
            assert!(spec.validate().is_err());
        }
        for rate in [8000, 48000] {
            let mut r = Effect::prepare(rate, room(0.75, 0, 1))?;
            assert_eq!(r.process([0.5, -0.5])?, [0.125, -0.125]);
            for _ in 1..rate / 200 {
                assert_eq!(r.process([0.; 2])?, [0.; 2]);
            }
            assert_eq!(r.process([0.; 2])?, [0.375, -0.375]);
        }
        Ok(())
    }
}
