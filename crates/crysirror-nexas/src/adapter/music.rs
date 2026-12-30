// SPDX-License-Identifier: MPL-2.0
//! Windows BGM receivers 0x64092c and 0x640938. Selector pairs address
//! independent tracks. System voices and script SE keep their own channels.
use super::*;
use crysirror_core::service::PcmBus;
use crysirror_scene::animation::ScalarTween;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Track {
    index: Option<i32>,
    source: Option<i32>,
    position_ms: i32,
    loop_range: Option<(u64, u64)>,
    balance: i32,
    gain: i32,
    rate: f32,
    ramp: Option<ScalarTween>,
}
pub(super) const CHANNELS: [u32; 2] = [0, 81];

fn gain(v: i32) -> Result<f32> {
    ensure!((0..=400).contains(&v), "invalid BGM gain {v}");
    Ok(v as f32 / 100.)
}
fn pan(v: i32) -> Result<f32> {
    ensure!((-100..=100).contains(&v), "invalid BGM pan {v}");
    Ok((v + 100) as f32 / 200.)
}
fn rate(v: i32) -> Result<f32> {
    ensure!(v > 0, "invalid BGM rate {v}");
    Ok(v as f32 / 100.)
}

// 0x41c1d0 stores the starting gain at +0x118, target at +0x11c.
// The last argument advances the source in whole 10 ms units.
pub(super) fn parameters(
    op: u16,
    a: &[Argument],
    loop_point: i32,
) -> Result<(i32, i32, AudioParameters, Option<(f32, f32)>)> {
    let [index, time, target, initial, balance, speed, start] = if op < 384 {
        let [index, target, balance, speed, start] = integer(a)?;
        [index, 0, target, target, balance, speed, start]
    } else {
        integer(a)?
    };
    ensure!(start >= 0, "negative BGM offset");
    let ms = duration(time) as f32;
    let from = gain(initial)?;
    let to = gain(target)?;
    let fade = ms > 0. && from != to;
    let params = AudioParameters {
        bus: PcmBus::Music,
        looping: loop_point >= 0,
        loop_start: loop_point.max(0) as u64,
        start_ms: (start as u64 / 10) * 10,
        pan: pan(balance)?,
        rate: rate(speed)?,
        gain: if fade && initial != 0 { from } else { to },
        fade_ms: if fade && initial == 0 { ms } else { 0. },
        ..Default::default()
    };
    Ok((
        index,
        target,
        params,
        (fade && initial != 0).then_some((to, ms)),
    ))
}

pub(super) fn position(
    host: &dyn HostServices,
    client: ClientId,
    channel: u32,
) -> Result<Option<u64>> {
    Ok(host
        .audio_info(client, channel)?
        .filter(|i| i.source_playing && i.source_rate > 0)
        .map(|i| i.position_frames.saturating_mul(1000) / u64::from(i.source_rate)))
}

impl Track {
    pub fn observe(
        &mut self,
        host: &dyn HostServices,
        client: ClientId,
        channel: u32,
    ) -> Result<()> {
        if self.source.is_some()
            && let Some(ms) = position(host, client, channel)?
        {
            self.position_ms = ms.min(i32::MAX as u64) as i32;
        }
        Ok(())
    }
    pub fn resume_request(&mut self) -> Option<[Argument; 5]> {
        let id = self.source?;
        self.index = None;
        Some(
            [
                id,
                self.gain,
                self.balance,
                (self.rate * 100.).round() as i32,
                self.position_ms,
            ]
            .map(|value| Argument { tag: 0, value }),
        )
    }

    pub fn sound(speed: f32) -> Self {
        Self {
            rate: speed,
            ..Default::default()
        }
    }
    pub fn adjust(
        &mut self,
        op: u16,
        channel: u32,
        time: i32,
        value: i32,
        now: u64,
    ) -> Result<Option<AudioRequest>> {
        let ms = duration(time);
        Ok(Some(match op {
            376 => AudioRequest::SetGain {
                channel,
                gain: gain(value)?,
                fade_ms: ms as f32,
            },
            377 => AudioRequest::SetPan {
                channel,
                pan: pan(value)?,
                fade_ms: ms as f32,
            },
            378 => {
                let to = rate(value)?;
                if ms != 0 {
                    self.ramp = Some(ScalarTween::new(
                        self.rate,
                        to,
                        now,
                        ms,
                        Default::default(),
                    )?);
                    return Ok(None);
                }
                self.rate = to;
                self.ramp = None;
                AudioRequest::SetRate { channel, rate: to }
            }
            _ => bail!("invalid SE control {op}"),
        }))
    }
    pub fn moving(&self) -> bool {
        self.ramp.is_some()
    }
    pub fn sample(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
        channel: u32,
        now: u64,
    ) -> Result<()> {
        if let Some(t) = &self.ramp {
            self.rate = t.sample(now);
            host.submit_audio(
                client,
                AudioRequest::SetRate {
                    channel,
                    rate: self.rate,
                },
            )?;
            if t.complete(now) {
                self.ramp = None;
            }
        }
        Ok(())
    }
}

pub(super) fn dispatch(
    s: &mut Session,
    assets: &Assets,
    host: &mut dyn HostServices,
    client: ClientId,
    op: u16,
    a: &[Argument],
) -> Result<i32> {
    let side = if op >= 403 { op - 403 } else { op % 2 } as usize;
    let channel = CHANNELS[side];
    let track = &mut s.music[side];
    match op {
        382..=385 | 390..=393 | 400 | 401 => {
            let args;
            let (request, a) = match op {
                390 | 391 => {
                    let [id, offset] = integer(a)?;
                    if track.source.is_none() {
                        return Ok(0);
                    }
                    args = [
                        id,
                        track.gain,
                        track.balance,
                        (track.rate * 100.).round() as i32,
                        offset.saturating_mul(10),
                    ];
                    (382, &args.map(|value| Argument { tag: 0, value })[..])
                }
                392 | 393 => {
                    let [start, end] = integer(a)?;
                    track.loop_range = if start < end {
                        Some((u64::try_from(start)?, u64::try_from(end)?))
                    } else {
                        None
                    };
                    if let Some(id) = track.source {
                        let (start, end) = track
                            .loop_range
                            .map_or((assets.bgm[id as usize].1.max(0) as u64, None), |(a, b)| {
                                (a, Some(b))
                            });
                        host.submit_audio(
                            client,
                            AudioRequest::SetLoopSchedule {
                                channel,
                                start,
                                end,
                                passes: None,
                            },
                        )?;
                    }
                    return Ok(0);
                }
                400 | 401 => {
                    integer::<0>(a)?;
                    let Some(id) = track.source else { return Ok(0) };
                    args = [
                        id,
                        track.gain,
                        track.balance,
                        (track.rate * 100.).round() as i32,
                        0,
                    ];
                    (382, &args.map(|value| Argument { tag: 0, value })[..])
                }
                _ => (op, a),
            };
            let id = a.first().context("missing BGM index")?.value;
            let (file, loop_point) = assets.bgm.get(id as usize).context("bad BGM index")?;
            let (index, target, mut parameters, fade) = parameters(request, a, *loop_point)?;
            if let Some((start, end)) = track.loop_range {
                parameters.looping = true;
                parameters.loop_start = start;
                parameters.loop_end = Some(end);
            }
            if op >= 400 && parameters.looping {
                parameters.start_frame = Some(parameters.loop_start);
            }
            let balance = a[a.len() - 3].value;
            // Native 0x442500 skips unchanged tracks with non-zero target gain.
            if op < 390 && track.index == Some(index) && track.gain != 0 {
                return Ok(0);
            }
            let path = assets
                .path("bgm", &format!("{file}.ogg"))
                .or_else(|_| assets.path("bgm", &format!("{file}.wav")))?;
            let source = AudioAsset {
                path: VfsPath::new(Mount::Asset, &path)?,
                frame_limit: None,
            };
            let speed = parameters.rate;
            let ticket = host.begin_audio(
                client,
                AudioRequest::PlayAsset {
                    channel,
                    source,
                    intro: None,
                    parameters,
                },
            )?;
            *track = Track {
                source: Some(index),
                position_ms: a.last().unwrap().value,
                loop_range: track.loop_range,
                balance,
                index: (*loop_point >= 0).then_some(index),
                gain: target,
                rate: speed,
                ramp: None,
            };
            s.wait = Some(Wait::Audio(
                ticket,
                fade.map(|(gain, ms)| (channel, gain, ms)),
            ));
        }
        386 | 387 | 398 | 399 => {
            let [time, wait] = if op < 398 {
                integer(a)?
            } else {
                integer::<0>(a)?;
                [0, 0]
            };
            host.submit_audio(
                client,
                AudioRequest::Stop {
                    channel,
                    fade_ms: duration(time) as f32,
                },
            )?;
            *track = Track::default();
            if wait != 0 {
                s.wait = Some(Wait::Playing(vec![channel]));
            }
        }
        388 | 389 | 394..=397 => {
            let [time, value] = integer(a)?;
            let ms = duration(time);
            if track.source.is_none() {
                return Ok(0);
            }
            if matches!(op, 394 | 395) {
                track.balance = value;
            }
            let update = match op {
                388 | 389 => {
                    let gain = gain(value)?;
                    track.gain = value;
                    AudioRequest::SetGain {
                        channel,
                        gain,
                        fade_ms: ms as f32,
                    }
                }
                394 | 395 => AudioRequest::SetPan {
                    channel,
                    pan: pan(value)?,
                    fade_ms: ms as f32,
                },
                _ => {
                    let to = rate(value)?;
                    if ms != 0 {
                        track.ramp = Some(ScalarTween::new(
                            track.rate,
                            to,
                            host.now_ms(),
                            ms,
                            Default::default(),
                        )?);
                        return Ok(0);
                    }
                    track.ramp = None;
                    track.rate = to;
                    AudioRequest::SetRate { channel, rate: to }
                }
            };
            host.submit_audio(client, update)?;
        }
        403 | 404 => {
            integer::<0>(a)?;
            return Ok(track.index.unwrap_or(-1));
        }
        _ => bail!("unsupported NeXAS music selector {op}"),
    }
    Ok(0)
}

#[test]
fn music_timing_and_channel_parameters() -> Result<()> {
    let args = [5, 200, 100, 0, -50, 120, 139].map(|value| Argument { value, tag: 0 });
    let (id, g, p, after) = parameters(384, &args, 240)?;
    assert_eq!((id, g, p.start_ms, p.loop_start), (5, 100, 130, 240));
    assert!(p.looping && after.is_none());
    assert_eq!((p.fade_ms, p.pan, p.rate), (2000., 0.25, 1.2));
    let args = [2, 100, 30, 80, 0, 100, 0].map(|value| Argument { value, tag: 0 });
    let (_, _, p, after) = parameters(385, &args, -1)?;
    assert_eq!((p.gain, after), (0.8, Some((0.3, 1000.))));
    assert!(!p.looping);
    Ok(())
}
