// SPDX-License-Identifier: MPL-2.0
use super::{capture::Capture, playables::tests::Mixer, *};
use crate::native::{bind, bind::audio, session};
use crysirror_dotnet::clr::{Runtime, Value};
use std::{env, fs, path::PathBuf, time::Instant};

#[test]
fn audio_transport_tap_ends_on_completed_stereo_frames() -> Result<()> {
    let e = session::empty_engine("6000.0.85f2", [320, 180]);
    let mut pcm = vec![[0.; 2]; 64];
    pcm[26] = [0.25, -0.5];
    pcm[27] = [-0.25, 0.5];
    audio::set_runtime_stereo(&e, 1, 48_000, pcm)?;
    for (position, expected) in [
        (26.75, [0., 0.]),
        (27., [0.25, -0.5]),
        (27.75, [0.25, -0.5]),
        (28., [-0.25, 0.5]),
    ] {
        let (_, frames) = tap_window(&e, 1, position / 48_000., 1)?;
        assert_eq!(frames, [expected], "at {position}");
    }
    Ok(())
}

#[test]
fn audio_transport_deadline_does_not_rewind_live_or_stopped_source() -> Result<()> {
    let e = session::empty_engine("6000.0.85f2", [320, 180]);
    e.clock.lock().unwrap().realtime = 3.;
    audio::reschedule(&e, 1, true, 4.)?;
    assert!(!e.audio()?.voices.contains_key(&1));
    let mut voice = Voice::default();
    voice.playing = true;
    voice.started = 2.;
    e.audio()?.voices.insert(1, voice);
    audio::reschedule(&e, 1, true, 5.)?;
    assert_eq!(e.audio()?.voices[&1].started, 2.);
    audio::reschedule(&e, 1, false, 7.)?;
    assert_eq!(e.audio()?.voices[&1].scheduled_end, Some(7.));
    audio::stop(&e, 1, false)?;
    audio::reschedule(&e, 1, true, 6.)?;
    let v = e.audio()?.voices[&1].clone();
    assert!(!v.playing && v.scheduled_end.is_none());
    assert_eq!(v.started, 2.);
    Ok(())
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_seek_schedule_and_pause_pcm() -> Result<()> {
    run_transport(Case::Seek)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_loop_pitch_and_published_pcm_history() -> Result<()> {
    run_transport(Case::History)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_listener_freezes_dsp_and_deadlines() -> Result<()> {
    run_transport(Case::Listener)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_provider_follows_live_source_and_owner() -> Result<()> {
    run_transport(Case::Provider)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_listener_taps_completed_renderer_blocks() -> Result<()> {
    run_transport(Case::Capture)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_echo_stereo_impulses_feedback_and_bypass() -> Result<()> {
    run_transport(Case::Echo)
}

#[test]
#[ignore = "requires original Linux 2023/6000.x Mono CoreModule and AudioModule"]
fn original_audio_transport_injected_clip_provider_slice_and_loop_reset() -> Result<()> {
    run_transport(Case::ClipProvider)
}

enum Case {
    Seek,
    History,
    Listener,
    Provider,
    Capture,
    Echo,
    ClipProvider,
}

fn run_transport(case: Case) -> Result<()> {
    const AS: &str = "UnityEngine.AudioSource";
    const RATE: f64 = 48_000.;
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "Unity.Scripting",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule",
    ] {
        let path = dir.join(format!("{name}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AudioModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(24));
    bind::install(&mut vm, &e);
    for name in [
        "Play_Injected",
        "set_time_Injected",
        "set_timeSamples_Injected",
        "SetScheduledStartTime_Injected",
        "SetScheduledEndTime_Injected",
    ] {
        vm.find_method(asm, AS, name, 2)?;
        assert!(vm.has_any_binding(AS, name, 2, true), "{name}");
    }
    let scene = e.world()?.new_scene("Audio", "Audio.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "speaker", false)?;
    let ty_source = vm.find_type(asm, AS)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty_source)?;
    let source = e.world()?.wrapper(id)?;
    let ty = vm.find_type(asm, "UnityEngine.AudioClip")?;
    let obj = vm.new_object(&ty)?;
    // Deliberately no serialized frequency. The live stereo PCM owns the
    // clock. Floor(27 / 48000 * 48000) gives 26, rounding to ms gives 48.
    let key = bind::material::new_asset(&e, &mut vm, obj, 83, "pulse", Default::default())?;
    let mut pcm = vec![[0.; 2]; 4096];
    pcm[0] = [0.75, 0.75]; // not part of either seek
    pcm[27..34].fill([0.5, -0.25]);
    pcm[750..754].fill([-0.25, 0.5]);
    audio::set_runtime_stereo(&e, key, RATE as u32, pcm)?;
    let clip = e.world()?.wrapper(key)?;
    if matches!(case, Case::ClipProvider) {
        use crate::native::{assets, world};
        const EXT: &str = "UnityEngine.Experimental.Audio.AudioClipExtensionsInternal";
        const OPEN: &str = "Internal_CreateAudioClipSampleProvider";
        assert!(vm.has_any_binding(EXT, &format!("{OPEN}_Injected"), 6, true));
        let open = |vm: &mut Runtime, clip: &Value, reset| {
            vm.invoke_static(asm, EXT, OPEN, &[
                clip.clone(), Value::I64(1), Value::I64(-1),
                Value::I32(1), Value::I32(0), Value::I32(reset),
            ])
        };
        // A runtime-created clip is not a persistent asset even with PCM.
        let err = open(&mut vm, &clip, 0).unwrap_err().to_string();
        assert!(err.contains("persistent assets"), "{err}");
        let obj = vm.new_object(&ty)?;
        let imported = {
            let mut w = e.world()?;
            let id = w.allocate_id(false);
            w.insert(&mut vm, id, obj, audio::CLASS_AUDIO_CLIP, ty, "Stereo".into(),
                world::Kind::Asset(world::Asset {
                    source: Some(assets::Source { file: 0, path_id: 7 }), fields: None,
                }))?;
            id
        };
        let asset = e.world()?.wrapper(imported)?;
        let err = open(&mut vm, &asset, 0).unwrap_err().to_string();
        assert!(err.contains("Current state: 0"), "{err}");
        let frames = [[0.125, -0.25], [-0.25, 0.5], [0.5, -0.75], [1., 1.]];
        audio::set_runtime_stereo(&e, imported, 24_000, frames.to_vec())?;
        for (reset, expected) in [(0, [1usize, 2, 1, 2, 1]), (1, [1, 2, 0, 1, 2])] {
            let p = open(&mut vm, &asset, reset)?.unwrap().as_i32()?;
            assert_eq!(audio::provider::format(&e, p)?, Some((2, 24_000)));
            audio::clip_provider::feed_all(&e, &mut vm)?;
            let samples = audio::provider::take_samples(&e, p, 10)?.unwrap();
            assert_eq!(samples, expected.into_iter().flat_map(|i| frames[i]).collect::<Vec<_>>());
            audio::provider::remove(&e, p)?;
            audio::clip_provider::feed_all(&e, &mut vm)?;
            assert!(!e.audio()?.clip_feeders.contains_key(&p));
        }
        return Ok(());
    }
    macro_rules! call {
        ($name:literal $(, $arg:expr)?) => {{
            let args = [source.clone() $(, $arg)?];
            let m = vm.find_method(asm, AS, $name, args.len() - 1)?;
            assert!(vm.assembly(asm)?.method(m.token)?.body.is_some(), "{}", $name);
            vm.invoke(m, &args).context($name)?
        }};
    }
    call!("set_clip", clip);
    if matches!(case, Case::Capture) {
        audio::set_runtime_stereo(&e, key, RATE as u32, vec![[0.25, -0.125]; 256])?;
        assert_eq!(vm.invoke_static(asm, "UnityEngine.AudioRenderer", "Start", &[])?, Some(Value::I32(1)));
        call!("Play");
        return check_listener_renderer(&e, &mut vm, asm);
    }
    let float = vm.builtin("System.Single");
    let array = vm.sz_array_type(&float)?;
    let int = vm.builtin("System.Int32");
    let window = vm.find_type(asm, "UnityEngine.FFTWindow")?;
    let output_data = vm.find_method_by_signature(
        &ty_source, "GetOutputData", &[array.clone(), int.clone()],
    )?;
    let spectrum = vm.find_method_by_signature(
        &ty_source, "GetSpectrumData", &[array, int, window],
    )?;
    let read = |vm: &mut Runtime, fft: bool, channel: i32| -> Result<Vec<f32>> {
        let sample = vm.new_array(float.clone(), vec![Value::F32(-2.); 64])?;
        let _root = vm.root(sample)?;
        let mut args = vec![source.clone(), Value::Object(sample), Value::I32(channel)];
        let method = if fft {
            args.push(Value::I32(0)); // FFTWindow.Rectangular
            spectrum.clone()
        } else {
            output_data.clone()
        };
        assert_eq!(vm.invoke(method, &args)?, None);
        vm.array_values(&Value::Object(sample))?
            .iter()
            .map(|v| Ok(v.as_f32()?))
            .collect()
    };
    let mut output = Output::default();
    let mut mixer = Mixer::default();
    let client = ClientId(2);
    let pool = TaskPool::new("transport-pcm", 1, 2)?;
    let publish = |out: &mut Output, mix: &mut Mixer| -> Result<()> {
        let start = Instant::now();
        loop {
            out.sync(&e, mix, client, &pool)?;
            if out.channels.len() == 1 && matches!(out.channels[0].stage, Stage::Live) {
                return Ok(());
            }
            ensure!(start.elapsed().as_secs() < 3, "audio transport publication timeout");
            std::thread::yield_now();
        }
    };
    if matches!(case, Case::Echo) {
        const FILTER: &str = "UnityEngine.AudioEchoFilter";
        let echo = vm.find_type(asm, FILTER)?;
        let effect_id = bind::core::add_component(&e, &mut vm, go, &echo)?;
        let effect = e.world()?.wrapper(effect_id)?;
        for (property, value) in [("delay", 10.), ("wetMix", 0.75), ("dryMix", 0.5), ("decayRatio", 0.5)] {
            let get = format!("get_{property}");
            let set = format!("set_{property}");
            for (name, arity) in [(&get, 1), (&set, 2)] {
                assert!(vm.has_any_binding(FILTER, &format!("{name}_Injected"), arity, true));
            }
            let setter = vm.find_method(asm, FILTER, &set, 1)?;
            vm.invoke(setter, &[effect.clone(), Value::F32(value)])?;
            let getter = vm.find_method(asm, FILTER, &get, 0)?;
            assert_eq!(vm.invoke(getter, std::slice::from_ref(&effect))?, Some(Value::F32(value)));
        }
        let mut impulses = vec![[0.; 2]; 2880];
        impulses[0] = [0.25, -0.125];
        impulses[1440] = impulses[0];
        impulses[1920] = impulses[0];
        audio::set_runtime_stereo(&e, key, RATE as u32, impulses)?;
        call!("Play");
        publish(&mut output, &mut mixer)?;
        let mut recording = Capture::default();
        for (index, level) in [0.5, 0.75, 0.375, 1., 0.5].into_iter().enumerate() {
            if index == 3 {
                call!("set_bypassEffects", Value::I32(1));
            }
            if index == 4 {
                call!("set_bypassEffects", Value::I32(0));
            }
            output.sync(&e, &mut mixer, client, &pool)?;
            mixer.0.render(10)?;
            let live = mixer.0.take_output();
            e.clock.lock().unwrap().realtime = (index + 1) as f64 * 0.01;
            let offline = recording.mix(&e, 480)?;
            for samples in [&live[..], &offline[0][..]] {
                assert_eq!(samples.len(), 480);
                let [l, r] = samples[0];
                assert!((l - level * 0.25).abs() < 1e-6, "block {index}: {l}");
                assert!((r + level * 0.125).abs() < 1e-6, "block {index}: {r}");
                assert!(samples[1..].iter().all(|x| *x == [0.; 2]));
            }
        }
        return Ok(());
    }
    if matches!(case, Case::Provider) {
        let p = audio::provider::create(&e, 2, RATE as u32)?;
        let samples = [0.25, -0.125].repeat(4096);
        assert_eq!(audio::provider::feed(&e, &mut vm, p, &samples)?, 4096);
        let register = |vm: &mut Runtime, target: &Value, add: bool| {
            let name = if add {
                "Internal_RegisterSampleProviderWithAudioSource"
            } else {
                "Internal_UnregisterSampleProviderFromAudioSource"
            };
            assert!(vm.has_any_binding("UnityEngine.Experimental.Audio.AudioSourceExtensionsInternal",
                &format!("{name}_Injected"), 2, true));
            vm.invoke_static(asm, "UnityEngine.Experimental.Audio.AudioSourceExtensionsInternal",
                name, &[target.clone(), Value::I32(p)])
        };
        let go2 = bind::core::create_game_object(&e, &mut vm, None, "receiver", false)?;
        let other = bind::core::add_component(&e, &mut vm, go2, &ty_source)?;
        let receiver = e.world()?.wrapper(other)?;
        register(&mut vm, &source, true)?;
        let err = register(&mut vm, &receiver, false).unwrap_err().to_string();
        assert!(err.contains("Provider not registered with source"), "{err}");
        output.sync(&e, &mut mixer, client, &pool)?;
        let first = output.provider_rings[&p].channel;
        let check = |out: &mut Output, mix: &mut Mixer, want: [f32; 2]| -> Result<()> {
            out.sync(&e, mix, client, &pool)?;
            mix.0.render(1)?;
            let got = *mix.0.take_output().last().unwrap();
            for i in 0..2 {
                assert!((got[i] - want[i]).abs() < 1e-5, "{got:?} vs {want:?}");
            }
            Ok(())
        };
        e.clock.lock().unwrap().realtime = 0.0625;
        check(&mut output, &mut mixer, [0.25, -0.125])?;
        call!("set_volume", Value::F32(0.5));
        check(&mut output, &mut mixer, [0.125, -0.0625])?;
        call!("set_mute", Value::I32(1));
        check(&mut output, &mut mixer, [0.; 2])?;
        call!("set_mute", Value::I32(0));
        call!("set_panStereo", Value::F32(1.));
        let right = [0., -0.0625 * std::f32::consts::SQRT_2];
        check(&mut output, &mut mixer, right)?;
        let pause = vm.find_method(asm, "UnityEngine.AudioListener", "set_pause", 1)?;
        vm.invoke(pause.clone(), &[Value::I32(1)])?;
        check(&mut output, &mut mixer, [0.; 2])?;
        let free = audio::provider::free_frames(&e, p)?;
        e.clock.lock().unwrap().realtime += 3.;
        check(&mut output, &mut mixer, [0.; 2])?;
        vm.invoke(pause, &[Value::I32(0)])?;
        check(&mut output, &mut mixer, right)?;
        assert_eq!(audio::provider::free_frames(&e, p)?, free);
        register(&mut vm, &source, false)?;
        register(&mut vm, &receiver, true)?;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert_ne!(output.provider_rings[&p].channel, first);
        assert!(!mixer.0.is_playing(client.0, first));
        e.clock.lock().unwrap().realtime += 0.015625;
        check(&mut output, &mut mixer, [0.25, -0.125])?;
        audio::provider::remove(&e, p)?;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.provider_rings.is_empty());
        return Ok(());
    }
    if matches!(case, Case::Listener) {
        let pause = vm.find_method(asm, "UnityEngine.AudioListener", "set_pause", 1)?;
        let dsp = vm.find_method(asm, "UnityEngine.AudioSettings", "get_dspTime", 0)?;
        let time = |vm: &mut Runtime, expected| -> Result<()> {
            assert_eq!(vm.invoke(dsp.clone(), &[])?, Some(Value::F64(expected)));
            Ok(())
        };
        e.clock.lock().unwrap().realtime = 1.;
        call!("PlayScheduled", Value::F64(4.));
        call!("SetScheduledEndTime", Value::F64(4.0625));
        e.clock.lock().unwrap().realtime = 2.;
        vm.invoke(pause.clone(), &[Value::I32(1)])?;
        e.clock.lock().unwrap().realtime = 8.;
        vm.invoke(pause.clone(), &[Value::I32(1)])?;
        time(&mut vm, 2.)?;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.channels.is_empty());
        assert_eq!(call!("get_timeSamples"), Some(Value::I32(0)));
        vm.invoke(pause.clone(), &[Value::I32(0)])?;
        e.clock.lock().unwrap().realtime = 9.5;
        time(&mut vm, 3.5)?;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.channels.is_empty());
        e.clock.lock().unwrap().realtime = 10.;
        time(&mut vm, 4.)?;
        publish(&mut output, &mut mixer)?;
        mixer.0.render(1)?;
        assert!(mixer.0.take_output()[0][0] > 0.5);
        output.observe_transport(&e, &mixer, client)?;
        assert_eq!(call!("get_timeSamples"), Some(Value::I32(48)));
        vm.invoke(pause.clone(), &[Value::I32(1)])?;
        output.sync(&e, &mut mixer, client, &pool)?;
        e.clock.lock().unwrap().realtime = 12.;
        mixer.0.render(1)?;
        output.observe_transport(&e, &mixer, client)?;
        assert_eq!(call!("get_timeSamples"), Some(Value::I32(48)));
        // The same live channel may opt out while the global clock is held.
        call!("set_ignoreListenerPause", Value::I32(1));
        output.sync(&e, &mut mixer, client, &pool)?;
        mixer.0.render(1)?;
        output.observe_transport(&e, &mixer, client)?;
        assert_eq!(call!("get_timeSamples"), Some(Value::I32(96)));
        time(&mut vm, 4.)?;
        call!("set_ignoreListenerPause", Value::I32(0));
        call!("PlayScheduled", Value::F64(4.25));
        e.clock.lock().unwrap().realtime = 13.;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.channels.is_empty());
        vm.invoke(pause, &[Value::I32(0)])?;
        e.clock.lock().unwrap().realtime = 13.125;
        time(&mut vm, 4.125)?;
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.channels.is_empty());
        e.clock.lock().unwrap().realtime = 13.25;
        publish(&mut output, &mut mixer)?;
        mixer.0.render(1)?;
        assert!(mixer.0.take_output()[0][0] > 0.5);
        return Ok(());
    }
    if matches!(case, Case::History) {
        let pcm = (0..32).map(|i| {
            let x = (i + 1) as f32 / 64.;
            [x, -x]
        }).collect();
        audio::set_runtime_stereo(&e, key, RATE as u32, pcm)?;
        call!("set_loop", Value::I32(1));
        call!("set_timeSamples", Value::I32(29));
        call!("Play");
        publish(&mut output, &mut mixer)?;
        let _ = read(&mut vm, false, 0)?;
        let mut history = vec![[0.; 2]; 64];
        for (step, gain) in [(1., 1.), (0.5, 0.5), (2., 0.75)] {
            call!("set_pitch", Value::F32(step));
            call!("set_volume", Value::F32(gain));
            output.sync(&e, &mut mixer, client, &pool)?;
            // A later edit cannot change already published PCM or past taps.
            audio::set_runtime_stereo(&e, key, RATE as u32, vec![[0.; 2]; 32])?;
            mixer.0.render(1)?;
            let block = mixer.0.take_output();
            assert_eq!(block.len(), 48);
            assert!(block.iter().all(|f| f[0] > 0. && f[1] < 0.));
            history.extend(block);
            output.observe_transport(&e, &mixer, client)?;
            for channel in 0..2 {
                let values = read(&mut vm, false, channel)?;
                for (i, (v, expected)) in values.iter().zip(&history[history.len() - 64..]).enumerate() {
                    assert!((*v - expected[channel as usize]).abs() < 1e-6,
                        "pitch {step} channel {channel} sample {i}: {v}, expected {expected:?}");
                }
            }
        }
        call!("Stop");
        output.sync(&e, &mut mixer, client, &pool)?;
        assert!(output.channels.is_empty());
        assert!(e.audio()?.voices[&id].history.is_none());
        return Ok(());
    }
    let at = |n: u32| 10. + f64::from(n) / RATE;
    e.clock.lock().unwrap().realtime = at(0);
    call!("PlayScheduled", Value::F64(at(32)));
    call!("set_timeSamples", Value::I32(27));
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(27)));
    assert_eq!(e.audio()?.voices[&id].started, at(32));
    let mut capture = Capture::default();
    e.clock.lock().unwrap().realtime = at(8);
    assert_eq!(capture.mix(&e, 8)?[0], [[0.; 2]; 8]);
    // The track already exists. Moving its boundaries must affect this mix.
    call!("SetScheduledStartTime", Value::F64(at(24)));
    call!("SetScheduledEndTime", Value::F64(at(28)));
    e.clock.lock().unwrap().realtime = at(40);
    let block = capture.mix(&e, 32)?;
    for (i, &[l, r]) in block[0].iter().enumerate() {
        if (16..20).contains(&i) {
            assert!(l > 0.01 && r < -0.01, "frame {i}: {l}, {r}");
        } else {
            assert_eq!([l, r], [0.; 2], "frame {i}");
        }
    }
    assert_eq!(call!("get_isPlaying"), Some(Value::I32(0)));

    // Exercise the actual host request, worker conversion and mixer,
    // independently of the capture path. No device or audio file is used.
    output.sync(&e, &mut mixer, client, &pool)?;
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(0)));
    e.clock.lock().unwrap().realtime = 20.;
    call!("set_timeSamples", Value::I32(27));
    call!("PlayDelayed", Value::F32(0.125));
    e.clock.lock().unwrap().realtime = 20.0625;
    output.sync(&e, &mut mixer, client, &pool)?;
    assert!(output.channels.is_empty());
    assert_eq!(read(&mut vm, false, 0)?, [0.; 64]);
    assert_eq!(read(&mut vm, true, 0)?, [0.; 64]);
    e.clock.lock().unwrap().realtime = 20.125;
    publish(&mut output, &mut mixer)?;
    mixer.0.render(1)?;
    let samples = mixer.0.take_output();
    assert!(samples[0][0] > 0.01 && samples[0][1] < -0.01);
    output.observe_transport(&e, &mixer, client)?;
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(75)));
    // The guest clock hasn't advanced. Read the actual 75-frame mixer
    // cursor, with frames 27..34 at indices 16..23 in the 64-frame suffix.
    for (channel, value) in [(0, 0.5), (1, -0.25)] {
        let mut expected = [0.; 64];
        expected[16..23].fill(value);
        assert_eq!(read(&mut vm, false, channel)?, expected);
    }
    // The 128-frame FFT window reaches clip frame zero. The skipped
    // 0.75 sentinel must not contribute to DC in any player version.
    let dc = read(&mut vm, true, 0)?[0];
    assert!((dc - 3.5 / 64.).abs() < 1e-6, "DC magnitude {dc}");
    call!("Pause");
    call!("set_time", Value::F32(0.015625));
    publish(&mut output, &mut mixer)?;
    e.clock.lock().unwrap().realtime += 0.5;
    mixer.0.render(1)?;
    assert!(mixer.0.take_output().iter().all(|v| *v == [0.; 2]));
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(750)));
    assert_eq!(call!("get_time"), Some(Value::F32(0.015625)));
    assert_eq!(call!("get_isPlaying"), Some(Value::I32(0)));
    assert_eq!(read(&mut vm, false, 0)?, [0.; 64]);
    call!("UnPause");
    output.sync(&e, &mut mixer, client, &pool)?;
    mixer.0.render(1)?;
    let samples = mixer.0.take_output();
    assert!(samples[0][0] < -0.01 && samples[0][1] > 0.01);
    assert_eq!(call!("get_isPlaying"), Some(Value::I32(1)));
    output.observe_transport(&e, &mixer, client)?;
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(798)));
    call!("SetScheduledEndTime", Value::F64(20.75));
    e.clock.lock().unwrap().realtime = 20.75;
    output.sync(&e, &mut mixer, client, &pool)?;
    assert!(output.channels.is_empty());
    assert_eq!(call!("get_timeSamples"), Some(Value::I32(0)));
    Ok(())
}

fn check_listener_renderer(e: &Engine, vm: &mut Runtime, asm: usize) -> Result<()> {
    const RENDER: &str = "UnityEngine.AudioRenderer";
    const LISTENER: &str = "UnityEngine.AudioListener";
    let ty = vm.find_type(asm, LISTENER)?;
    let f = vm.builtin("System.Single");
    let array = vm.sz_array_type(&f)?;
    let int = vm.builtin("System.Int32");
    let window = vm.find_type(asm, "UnityEngine.FFTWindow")?;
    let raw = vm.find_method_by_signature(&ty, "GetOutputData", &[array.clone(), int.clone()])?;
    let fft = vm.find_method_by_signature(&ty, "GetSpectrumData", &[array, int, window])?;
    let tap = |vm: &mut Runtime, spectrum: bool, channel: i32| -> Result<Vec<f32>> {
        let values = vm.new_array(f.clone(), vec![Value::F32(-2.); 64])?;
        let _root = vm.root(values)?;
        let mut args = vec![Value::Object(values), Value::I32(channel)];
        let method = if spectrum {
            args.push(Value::I32(0));
            fft.clone()
        } else {
            raw.clone()
        };
        vm.invoke(method, &args)?;
        vm.array_values(&Value::Object(values))?.iter().map(|v| Ok(v.as_f32()?)).collect()
    };
    let dst = vm.allocate_domain_storage(32 * 8, 16)?;
    let render = |vm: &mut Runtime, samples| -> Result<bool> {
        let args = [Value::NativeInt(dst as isize), Value::I32(samples)];
        Ok(vm.invoke_static(asm, RENDER, "Internal_AudioRenderer_Render", &args)?.unwrap().as_i32()? != 0)
    };
    assert_eq!(tap(vm, false, 0)?, [0.; 64]);
    let mut history = vec![[0.; 2]; 64];
    for (index, gain) in [1., 0.5, 0.].into_iter().enumerate() {
        vm.invoke_static(asm, LISTENER, "set_volume", &[Value::F32(gain)])?;
        {
            let mut t = e.clock.lock().unwrap();
            t.unscaled_time = (index + 1) as f64 * 32. / 48000.;
            t.realtime = t.unscaled_time;
        }
        assert!(!render(vm, 62)?);
        assert!(render(vm, 64)?);
        assert!(!render(vm, 64)?);
        for frame in vm.read_native(dst, 32 * 8)?.chunks_exact(8) {
            let block = [f32::from_ne_bytes(frame[..4].try_into()?),
                f32::from_ne_bytes(frame[4..].try_into()?)];
            assert!((block[0] - 0.25 * gain).abs() < 1e-6);
            assert!((block[1] + 0.125 * gain).abs() < 1e-6);
            history.push(block);
        }
        for channel in 0..2 {
            let expected: Vec<_> = history[history.len() - 64..].iter().map(|f| f[channel]).collect();
            assert_eq!(tap(vm, false, channel as i32)?, expected);
        }
        // The FFT starts on first request, independently of the PCM window.
        let dc = tap(vm, true, 0)?[0];
        let expected = if index == 0 { 0. } else { 32. * 0.125 / 64. };
        assert!((dc - expected).abs() < 1e-6, "block {index} DC {dc}");
    }
    vm.release_domain_storage(dst)?;
    assert_eq!(vm.invoke_static(asm, RENDER, "Stop", &[])?, Some(Value::I32(1)));
    Ok(())
}
