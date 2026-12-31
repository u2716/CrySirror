// SPDX-License-Identifier: MPL-2.0
//! Synthetic impulses enter the same resident PCM channel and DSP as AGE.
use super::*;
use crate::age::LOCAL;
use crysirror_audio::channels::ChannelAudio;
use crysirror_core::{
    Result as CoreResult,
    service::{AudioParameters, FileSystem, PcmAudio},
    state::Command,
};

fn run(s: &mut State, rev: &[u8; 8], code: &[u32]) -> Result<Output> {
    let n = code.len() as u32;
    let mut bytes = rev.to_vec();
    for v in [8, 0, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n]
        .into_iter()
        .chain(code.iter().copied())
    {
        bytes.extend(v.to_le_bytes());
    }
    s.pc = 0;
    let out = Script::new(bytes)?.step(s)?;
    assert_eq!(s.pc, n);
    Ok(out)
}
fn apply(s: &mut State, op: u32, k: u32, n: i32, v: [i32; 3]) -> Result<Output> {
    for (i, x) in v.into_iter().enumerate() {
        s.ints.insert(LOCAL + i as u32, x);
    }
    run(s, b"SYS4485 ", &[op, 0, k, 0, n as u32, 9, 0, 9, 1, 9, 2])
}
fn arm(s: &mut State, k: u32, n: u32, on: i32) -> Result<()> {
    run(s, b"SYS4485 ", &[0x363, 0, k, 0, n, 0, on as u32])?;
    Ok(())
}
fn query(s: &mut State, k: u32, n: i32) -> Result<i32> {
    s.ints.insert(123, 37);
    run(s, b"SYS4485 ", &[0x364, 0, k, 0, n as u32, 3, 123])?;
    Ok(s.ints[&123])
}

#[derive(Default)]
struct Host(ChannelAudio);
impl FileSystem for Host {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
        unreachable!()
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
        unreachable!()
    }
}
impl HostServices for Host {
    fn now_ms(&self) -> u64 {
        0
    }
    fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
        unreachable!()
    }
    fn submit_audio(&mut self, id: ClientId, request: AudioRequest) -> CoreResult<()> {
        self.0.submit(id.0, request).expect("mixer request");
        Ok(())
    }
}
fn impulse(s: &State, ch: u32, ms: u64) -> Result<Vec<[f32; 2]>> {
    let mut host = Host::default();
    let mut frames = vec![[0.; 2]; 48 * ms as usize + 1];
    frames[0] = [0.5, 0.];
    let client = ClientId(1);
    let fx = &s.age.music.fx;
    host.submit_audio(
        client,
        AudioRequest::PlayPcm {
            channel: ch,
            source: PcmAudio::new(48000, frames)?,
            parameters: AudioParameters {
                pan: fx.pan(ch),
                paused: fx.has_loaded(ch),
                ..Default::default()
            },
        },
    )?;
    if fx.publish(&mut host, client, ch)? {
        host.submit_audio(
            client,
            AudioRequest::Pause {
                channel: ch,
                paused: false,
                fade_ms: 0.,
            },
        )?;
    }
    host.0.render(ms)?;
    Ok(host.0.take_output())
}

#[test]
fn age_fx_voice_default_echo_is_latched_once_per_load() -> Result<()> {
    let mut s = State::default();
    assert!(matches!(
        apply(&mut s, 0x35a, 2, 0, [-1; 3])?,
        Output::ChannelFade(12, channels::Command::Cancel)
    ));
    assert_eq!(query(&mut s, 2, 0)?, 1);
    assert_eq!(query(&mut s, 2, 1)?, 0);
    s.age.music.fx.loaded(12);
    arm(&mut s, 2, 0, 1)?;
    assert!(s.age.music.fx.will_apply(12));
    assert!(!s.age.music.fx.has_loaded(12));
    s.age.music.fx.loaded(12);
    assert!(!s.age.music.fx.will_apply(12));
    assert_eq!(query(&mut s, 2, 0)?, 1);
    // Clear the next setting without changing the existing voice.
    run(&mut s, b"SYS4485 ", &[0x35b, 0, 2, 0, 0])?;
    assert_eq!(query(&mut s, 2, 0)?, 0);
    let out = impulse(&s, 12, 1001)?;
    assert_eq!(out[0], [0.25, 0.]);
    assert_eq!(out[24000], [0.25, 0.]);
    assert_eq!(out[48000], [0.125, 0.]);
    assert_eq!(out.iter().filter(|x| x[0] != 0.).count(), 3);
    s.age.music.fx.loaded(12);
    assert_eq!(impulse(&s, 12, 10)?[0], [0.5, 0.]);
    Ok(())
}

#[test]
fn age_fx_room_has_wet_tail_and_independent_diffusion_and_size() -> Result<()> {
    let mut s = State::default();
    let mut render = |v| {
        assert!(matches!(
            apply(&mut s, 0x358, 1, 42, v)?,
            Output::ChannelFade(11, channels::Command::Cancel)
        ));
        assert_eq!(query(&mut s, 1, 0)?, 2);
        arm(&mut s, 1, 10, 1)?;
        s.age.music.fx.loaded(11);
        impulse(&s, 11, 350)
    };
    let default = render([-1; 3])?;
    assert!(default == render([100, 8, 100])?);
    assert!(default[..240].iter().all(|p| *p == [0., 0.]));
    assert!(default[240][0] > 0.);
    assert!(default[10000..].iter().flatten().any(|v| v.abs() > 1e-6));
    assert!(default.iter().flatten().all(|v| v.is_finite()));
    let hard = render([100, 0, 100])?;
    assert_eq!(hard[240], [0.5, 0.]);
    assert!(default != hard);
    let small = render([100, 8, 10])?;
    assert!(default[241..4800] != small[241..4800]);
    let dry = render([0, 15, 1])?;
    assert_eq!(dry[0], [0.5, 0.]);
    assert!(dry[1..].iter().all(|p| *p == [0., 0.]));
    Ok(())
}

#[test]
fn age_fx_bad_values_keep_setting_and_fade_and_invalid_routes_distinguish_writes() -> Result<()> {
    let mut s = State::default();
    assert!(matches!(
        apply(&mut s, 0x35a, 0, 11, [100, 0, 1])?,
        Output::ChannelFade(15, channels::Command::Cancel)
    ));
    arm(&mut s, 0, 11, 2)?;
    for (op, v) in [
        (0x358, [101, 8, 2]),
        (0x358, [50, 16, 1]),
        (0x358, [1, 1, 0]),
        (0x358, [1, 1, 101]),
        (0x35a, [-2, 50, 1]),
        (0x35a, [1, 101, 1]),
        (0x35a, [1, 50, 0]),
        (0x35a, [1, 50, 2001]),
    ] {
        assert!(matches!(apply(&mut s, op, 0, 11, v)?, Output::Continue));
        assert_eq!(query(&mut s, 0, 11)?, 1);
        assert!(s.age.music.fx.will_apply(15));
    }
    assert_eq!(query(&mut s, 1, -1)?, 37);
    assert_eq!(query(&mut s, 3, 0)?, 37);
    assert_eq!(query(&mut s, 2, 50)?, 0);
    assert_eq!(query(&mut s, 0, 37)?, 0);
    s.age.music.fx.loaded(15);
    let out = impulse(&s, 15, 4)?;
    assert_eq!(out[0], [0., 0.]);
    assert_eq!(out[48], [0.5, 0.]);
    assert_eq!(out[96], [0., 0.]);
    arm(&mut s, 0, 11, 1)?;
    arm(&mut s, 0, 11, -1)?;
    s.age.music.fx.loaded(15);
    assert!(!s.age.music.fx.has_loaded(15));
    assert_eq!(query(&mut s, 0, 11)?, 1);
    assert!(s.age.music.valid());
    Ok(())
}

#[test]
fn age_fx_earlier_setters_cannot_enable_the_later_oneshot() -> Result<()> {
    for rev in [b"SYS4472 ", b"SYS4482 "] {
        let mut s = State::default();
        assert!(matches!(
            run(&mut s, rev, &[0x358, 0, 2, 0, 0, 0, 100, 0, 15, 0, 100])?,
            Output::ChannelFade(12, _)
        ));
        assert!(run(&mut s, rev, &[0x363, 0, 2, 0, 0, 0, 1]).is_err());
        assert!(run(&mut s, rev, &[0x364, 0, 2, 0, 0, 3, 0]).is_err());
        s.age.music.fx.loaded(12);
        assert!(!s.age.music.fx.has_loaded(12));
    }
    Ok(())
}

#[test]
fn age_fx_echo_percent_uses_single_precision_multiply_through_feedback() -> Result<()> {
    let mut s = State::default();
    apply(&mut s, 0x35a, 2, 1, [60, 15, 1])?;
    arm(&mut s, 2, 1, 1)?;
    s.age.music.fx.loaded(13);
    let out = impulse(&s, 13, 3)?;
    let wet = 60.0f32 * 0.01;
    let feedback = 15.0f32 * 0.01;
    assert_ne!(wet, 60.0 / 100.);
    assert_ne!(feedback, 15.0 / 100.);
    assert_eq!(out[0], [0.5 * (1. - wet), 0.]);
    assert_eq!(out[48], [0.5 * wet, 0.]);
    assert_eq!(out[96], [0.5 * feedback * wet, 0.]);
    Ok(())
}

#[test]
fn age_fx_voice_pan_is_revision_specific_and_latches_on_source_creation() -> Result<()> {
    let mut s = State::default();
    let pan = |s: &mut State, rev, value: i32| run(s, rev, &[0x2f8, 0, 1, 0, value as u32]);
    assert!(matches!(
        pan(&mut s, b"SYS4445 ", 11000)?,
        Output::VoicePan(13, 10000)
    ));
    assert!(matches!(
        run(&mut s, b"SYS4445 ", &[0x2f8, 0, 3, 0, 10000])?,
        Output::Continue
    ));
    assert!(matches!(pan(&mut s, b"SYS4472 ", 10000)?, Output::Continue));
    assert!(matches!(
        run(&mut s, b"SYS4482 ", &[0x2f8, 12, 1, 12, 2])?,
        Output::Continue
    ));
    s.age.music.fx.loaded(13);
    assert_eq!(impulse(&s, 13, 1)?[0], [0.5, 0.]);
    assert!(matches!(pan(&mut s, b"SYS4485 ", 10000)?, Output::Continue));
    assert_eq!(impulse(&s, 13, 1)?[0], [0.5, 0.]);
    s.age.music.fx.loaded(13);
    assert_eq!(impulse(&s, 13, 1)?[0], [0., 0.]);
    pan(&mut s, b"SYS4485 ", -5000)?;
    pan(&mut s, b"SYS4485 ", 10001)?;
    run(&mut s, b"SYS4485 ", &[0x35b, 0, 2, 0, 1])?;
    // Existing source is still panned hard right. Clearing effects and
    // restoring the checkpoint must not discard the pending -0.5 pan.
    s.age.music.fx = serde_json::from_slice(&serde_json::to_vec(&s.age.music.fx)?)?;
    assert_eq!(s.age.music.fx.pan(13), 1.);
    s.age.music.fx.loaded(13);
    assert_eq!(s.age.music.fx.pan(13), 0.25);
    assert!(impulse(&s, 13, 1)?[0][0] > 0.5);
    assert_eq!(s.age.music.fx.pan(12), 0.5);
    Ok(())
}

#[test]
fn age_fx_stop_all_voices_drops_pending_starts_without_stopping_effects() -> Result<()> {
    for rev in [
        b"SYS4445 ",
        b"SYS4448 ",
        b"SYS4450 ",
        b"SYS4460 ",
        b"SYS4472 ",
        b"SYS4482 ",
        b"SYS4485 ",
    ] {
        let mut s = State::default();
        s.age.sounds.insert(3, 999);
        for n in 0..3 {
            run(&mut s, rev, &[0x2f4, 0, 100 + n, 0, 0, 0, n])?;
            assert_eq!(s.age.sounds[&(12 + n)], 100 + n);
        }
        run(&mut s, rev, &[0x2f5, 0, 201, 0, 0, 0, 10, 0, 2])?;
        assert!(matches!(run(&mut s, rev, &[0x1bc])?, Output::ResetVoices));
        assert!(s.age.messages.starts(0).is_empty());
        assert_eq!(s.age.sounds.len(), 4);
        assert_eq!(s.age.messages.due(50, [false; 3]), [(14, 201)]);
        assert_eq!(s.age.messages.starts(0), [(14, false, false)]);
        run(&mut s, rev, &[0x2f5, 0, 202, 0, 0, 0, 10, 0, 2])?;
        assert!(matches!(
            run(&mut s, rev, &[0x2f6, 0, 2])?,
            Output::ResetSfx(14)
        ));
        assert!(s.age.messages.due(50, [false; 3]).is_empty());
        assert!(!s.age.sounds.contains_key(&14));
        assert_eq!(s.age.sounds[&3], 999);
    }
    Ok(())
}
