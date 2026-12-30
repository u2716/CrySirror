// SPDX-License-Identifier: MPL-2.0
//! 2019.4 AudioClip sample providers and AudioSource provider playback
//! (A81A60, A82F10, A83060).
//!
//! - A clip provider decodes frames `[start, end)` of a loaded persistent
//!   clip (end 0: the clip end) into its provider queue, wrapping with
//!   `loop`. Without `allowDrop` the decoder waits for free space (fills
//!   what is free each frame); with it, it keeps real time and frames that
//!   do not fit are dropped (the overflow event fires).
//! - Mono clips feed one channel; other clips feed the decoder's stereo.
//! - A provider registered with an AudioSource plays through that source
//!   (its volume, pan and mute) as one streamed voice consuming the queue
//!   in real time; see `output::Output::sync`.
use super::{output, provider};
use crate::native::{Engine, R, Shared, host};
use crysirror_dotnet::clr::{Runtime, Value};

pub(crate) struct Feeder {
    decoder: Box<dyn crysirror_audio::decoder::AudioSource>,
    start: u64,
    end: u64,
    looping: bool,
    drop: bool,
    position: u64,
    mono: bool,
    // The epoch never advances by a rounded frame duration. Keep the total
    // number already due so fractional frames accumulate across updates.
    clock: Option<(f64, u64)>,
    done: bool,
}

impl Feeder {
    fn due(&mut self, now: f64, free: usize) -> R<usize> {
        if !self.drop {
            return Ok(free);
        }
        let Some((epoch, sent)) = self.clock else {
            // The first update fills available room; a second update at
            // the same time must not refill any samples consumed meanwhile.
            self.clock = Some((now, 0));
            return Ok(free);
        };
        let pos = (now - epoch).max(0.) * f64::from(self.decoder.sample_rate());
        let total = (pos + pos * f64::EPSILON) as u64;
        let due = u32::try_from(total.saturating_sub(sent))
            .map_err(|_| host("audio sample provider overflow exceeds UInt32 frames"))?;
        self.clock = Some((epoch, total));
        Ok(due as usize)
    }

    fn read(&mut self, frames: &mut [[f32; 2]]) -> R<usize> {
        let mut got = 0;
        while !self.done && got < frames.len() {
            let room = (self.end - self.position).min((frames.len() - got) as u64) as usize;
            let n = if room == 0 {
                0
            } else {
                self.decoder.read(&mut frames[got..got + room]).map_err(|err| host(err.to_string()))?
            };
            got += n;
            self.position += n as u64;
            if n == 0 || self.position >= self.end {
                // Empty ranges and failed reads at loop start cannot advance.
                if !self.looping || (n == 0 && self.position == self.start) {
                    self.done = true;
                    break;
                }
                self.decoder.seek(self.start).map_err(|err| host(err.to_string()))?;
                self.position = self.start;
            }
        }
        Ok(got)
    }

    fn discard(&mut self, count: usize) -> R<usize> {
        if self.done || count == 0 {
            return Ok(0);
        }
        // Resident PCM has an exact frame count and an exact seek. Do not
        // infer the end of a compressed stream from packet metadata.
        if self.decoder.is_nonblocking() && self.decoder.frame_count().is_some_and(|n| self.end <= n) {
            let left = self.end - self.position;
            let length = self.end - self.start;
            let (next, skipped) = if (count as u64) < left {
                (self.position + count as u64, count)
            } else if self.looping && length > 0 {
                (self.start + (count as u64 - left) % length, count)
            } else {
                self.done = true;
                (self.end, left as usize)
            };
            self.decoder.seek(next).map_err(|err| host(err.to_string()))?;
            self.position = next;
            return Ok(skipped);
        }
        let mut scratch = [[0.; 2]; 1024];
        let mut skipped = 0;
        while !self.done && skipped < count {
            let room = (count - skipped).min(scratch.len());
            skipped += self.read(&mut scratch[..room])?;
        }
        Ok(skipped)
    }
}

fn argument(message: String) -> crysirror_dotnet::clr::Error {
    crysirror_dotnet::clr::Error::Managed { type_name: "System.ArgumentException".into(), message, stack_trace: Vec::new() }
}
fn invalid_operation(message: &str) -> crysirror_dotnet::clr::Error {
    crysirror_dotnet::clr::Error::Managed { type_name: "System.InvalidOperationException".into(), message: message.into(), stack_trace: Vec::new() }
}

/// Decode due frames into every clip provider's queue.
pub(crate) fn feed_all(e: &Engine, vm: &mut Runtime) -> R<()> {
    let ids: Vec<i32> = e.audio()?.clip_feeders.keys().copied().collect();
    let now = e.clock()?.realtime;
    for id in ids {
        let Some(free) = provider::free_frames(e, id)? else {
            e.audio()?.clip_feeders.remove(&id);
            continue;
        };
        let (samples, generated) = {
            let mut audio = e.audio()?;
            let Some(f) = audio.clip_feeders.get_mut(&id) else { continue };
            if f.done {
                continue;
            }
            let want = f.due(now, free)?;
            let mut frames = vec![[0.0f32; 2]; want.min(free)];
            let got = f.read(&mut frames)?;
            frames.truncate(got);
            let discarded = f.discard(want - got)?;
            let samples = if f.mono { frames.iter().map(|x| x[0]).collect::<Vec<_>>() } else { frames.into_iter().flatten().collect() };
            (samples, got + discarded)
        };
        if generated > free {
            // Notify once, with the full dropped frame count, after unlocking.
            provider::push(e, vm, id, generated, samples.into_iter())?;
        } else if !samples.is_empty() {
            provider::feed(e, vm, id, &samples)?;
        }
    }
    Ok(())
}

const SOURCE: &str = "UnityEngine.Experimental.Audio.AudioSourceExtensionsInternal";
const CLIP: &str = "UnityEngine.Experimental.Audio.AudioClipExtensionsInternal";
const OPEN: &str = "Internal_CreateAudioClipSampleProvider";
const REGISTER: &str = "Internal_RegisterSampleProviderWithAudioSource";
const UNREGISTER: &str = "Internal_UnregisterSampleProviderFromAudioSource";

type Handler = fn(&Engine, &[Value]) -> R<Option<Value>>;

/// CoreModule and AudioModule have already passed the owned-clip checks.
/// Preserve the actual CIL receiver conversion; only the pointer ABI is bound.
pub(super) fn install_injected(vm: &mut Runtime, e: &Shared, asm: usize) {
    use crate::native::bind::props::mono6::{asset_receiver, component_receiver, matches_call};
    use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};
    for (owner, name, handler) in [
        (CLIP, OPEN, open as Handler),
        (SOURCE, REGISTER, register as Handler),
        (SOURCE, UNREGISTER, unregister as Handler),
    ] {
        let (receiver, params, names, ret) = if owner == CLIP {
            ("UnityEngine.AudioClip",
             vec![TypeSig::I, TypeSig::U8, TypeSig::I8, TypeSig::Bool, TypeSig::Bool, TypeSig::Bool],
             vec!["System.IntPtr", "System.UInt64", "System.Int64", "System.Boolean", "System.Boolean", "System.Boolean"],
             TypeSig::U4)
        } else {
            ("UnityEngine.AudioSource", vec![TypeSig::I, TypeSig::U4],
             vec!["System.IntPtr", "System.UInt32"], TypeSig::Void)
        };
        let (Ok(receiver), Ok(extension)) = (vm.find_type(asm, receiver), vm.find_type(asm, owner)) else {
            continue;
        };
        let name = format!("{name}_Injected");
        let Ok(m) = vm.find_method(asm, owner, &name, params.len()) else { continue };
        let Ok(d) = vm.assembly(asm).and_then(|a| a.method(m.token)) else { continue };
        if d.owner != extension.token || !matches_call(d, &params, &ret)
            || vm.has_any_binding(owner, &name, params.len(), true)
        {
            continue;
        }
        let e = e.clone();
        vm.bind(MethodKey {
            type_name: owner.into(), name, is_static: true,
            parameter_types: names.into_iter().map(str::to_owned).collect(),
        }, move |vm, args| {
            if args.len() != params.len() {
                return Err(host("wrong AudioSampleProvider native arity"));
            }
            let mut a = args.to_vec();
            a[0] = if owner == CLIP {
                asset_receiver(&e, vm, &receiver, super::CLASS_AUDIO_CLIP, &args[0])?
            } else {
                component_receiver(&e, vm, &receiver, super::CLASS_AUDIO_SOURCE, &args[0])?
            };
            handler(&e, &a)
        });
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if !e.since(2018, 1) {
        return;
    }
    // 2019.1 player 43B4A0 → 42AA90 uses the same five parameters
    // on the extension class itself, before the split into an Internal owner.
    let clip_owner = if super::super::dsp::legacy::matches(vm, e) {
        "UnityEngine.Experimental.Audio.AudioClipExtensions"
    } else {
        CLIP
    };
    // The extra loop flag was backported independently of the major release.
    // Preserve the five-argument end offset semantics when that ABI is present.
    let clip_entry = vm.assemblies().find_map(|(asm, module)| {
        use crysirror_dotnet::clr::metadata::TypeSig as T;
        if module.name != "UnityEngine.AudioModule" {
            return None;
        }
        let clip = T::Class(module.type_def_by_name("UnityEngine.AudioClip")?);
        [5, 6].into_iter().find(|&count| {
            super::super::native_entry(vm, asm, clip_owner, OPEN, count).is_some_and(|sig| {
                !sig.has_this && sig.return_type == T::U4
                    && sig.params == [clip.clone(), T::U8, T::I8, T::Bool, T::Bool, T::Bool][..count]
            })
        })
    });
    if let Some(arity) = clip_entry {
        super::on(vm, e, clip_owner, &[OPEN], arity, true, |e, _, a| open(e, a));
    }
    for (owner, name, count, handler) in [
        (SOURCE, REGISTER, 2, register as Handler),
        (SOURCE, UNREGISTER, 2, unregister as Handler),
    ] {
        if !vm.has_any_binding(owner, &format!("{name}_Injected"), count, true) {
            super::on(vm, e, owner, &[name], count, true, move |e, _, a| handler(e, a));
        }
    }
}

fn open(e: &Engine, a: &[Value]) -> R<Option<Value>> {
    let clip = e.world()?.id(&a[0])?;
    let (start, end, looping, drop) = (a[1].as_i64()? as u64, a[2].as_i64()?, a[3].as_i32()? != 0, a[4].as_i32()? != 0);
    // Runtime-created clips and imported DecompressOnLoad clips both
    // have resident PCM. Persistence follows the asset, not the PCM cache.
    if !matches!(&e.world()?.obj(clip)?.kind,
        crate::native::world::Kind::Asset(asset) if asset.source.is_some()) {
        return Err(argument("AudioClip.GetAudioSampleProviderId can only be used with AudioClips that represent persistent assets.".into()));
    }
    let state = super::loading::state(e, clip)?;
    if state != 2 {
        let name = e.world()?.objects.get(&clip).map(|o| o.name.clone()).unwrap_or_default();
        return Err(argument(format!("AudioClip.GetAudioSampleProviderId needs a loaded AudioClip. Clip: {name}, Current state: {state}")));
    }
    let mut decoder = output::clip_decoder(e, clip).map_err(|err| host(err.to_string()))?;
    let total = decoder.frame_count().unwrap_or(u64::MAX);
    // 2022.3.62f3 Linux player 113f475: negative offsets count
    // back from the clip's end, saturating at frame zero.
    let end = if end < 0 && a.len() == 6 {
        total.saturating_sub(end.unsigned_abs())
    } else if end <= 0 {
        total
    } else {
        (end as u64).min(total)
    };
    let position = start.min(end);
    decoder.seek(position).map_err(|err| host(err.to_string()))?;
    // On completion +c8 selects frame zero instead of the initial
    // offset (+90). 2020.3/21.3/22.3: 121ca7a, 111a26a, 1137f4a.
    let start = if a.len() == 6 && a[5].as_i32()? != 0 { 0 } else { position };
    let resident = e.audio()?.runtime_clips.get(&clip).map(|c| c.channels);
    let channels = match resident {
        Some(n) => n as usize,
        None => super::super::props::get_num(e, clip, "m_Channels", 2.0)? as usize,
    };
    let mono = channels == 1;
    let id = provider::create(e, if mono { 1 } else { 2 }, decoder.sample_rate())?;
    e.audio()?.clip_feeders.insert(id, Feeder { decoder, start, end, looping, drop, position, mono, clock: None, done: false });
    Ok(Some(Value::I32(id)))
}

fn register(e: &Engine, a: &[Value]) -> R<Option<Value>> {
    let source = e.world()?.id(&a[0])?;
    let id = a[1].as_i32()?;
    if provider::format(e, id)?.is_none() {
        return Err(argument("Invalid provider.".into()));
    }
    let mut audio = e.audio()?;
    if audio.provider_sources.contains_key(&id) {
        return Err(argument("Provider already registered with another source.".into()));
    }
    audio.provider_sources.insert(id, Some(source));
    Ok(None)
}

fn unregister(e: &Engine, a: &[Value]) -> R<Option<Value>> {
    let source = e.world()?.id(&a[0])?;
    let id = a[1].as_i32()?;
    if provider::format(e, id)?.is_none() {
        return Err(argument("Invalid provider.".into()));
    }
    let mut audio = e.audio()?;
    if audio.provider_sources.get(&id) != Some(&Some(source)) {
        return Err(invalid_operation("Provider not registered with source."));
    }
    audio.provider_sources.remove(&id);
    Ok(None)
}

#[test]
fn audio_transport_provider_fractional_ticks_overflow_and_loop_position() -> anyhow::Result<()> {
    use crate::native::session;
    use crysirror_core::service::PcmAudio;
    const RATE: u32 = 32_768;
    let e = session::empty_engine("6000.0.85f2", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    let p = provider::create(&e, 2, RATE)?;
    let room = provider::free_frames(&e, p)?.unwrap();
    let frame = |i: usize| [i as f32 / 16., -(i as f32) / 32.];
    let pcm = PcmAudio::new(RATE, (0..7).map(frame).collect())?;
    let mut decoder = crysirror_audio::decoder::open_pcm(pcm);
    decoder.seek(2)?;
    e.audio()?.clip_feeders.insert(p, Feeder {
        decoder, start: 0, end: 7, looping: true, drop: true, position: 2, mono: false,
        clock: None, done: false,
    });
    let tick = |vm: &mut Runtime, samples: f64| -> anyhow::Result<()> {
        e.clock.lock().unwrap().realtime = samples / f64::from(RATE);
        feed_all(&e, vm)?;
        Ok(())
    };
    tick(&mut vm, 0.)?;
    let first = provider::take_samples(&e, p, room * 2)?.unwrap();
    assert_eq!(first.len(), room * 2);
    assert_eq!(&first[..2], &frame(2));
    for i in 0..16 {
        tick(&mut vm, i as f64 / 16.)?;
        assert_eq!(provider::free_frames(&e, p)?, Some(room));
    }
    tick(&mut vm, 1.)?;
    assert_eq!(provider::take_samples(&e, p, 2)?.unwrap(), frame((room + 2) % 7));
    // A long gap produces many more frames than fit. Only the prefix may
    // enter the queue, and the next tick continues after all dropped frames.
    let elapsed = 4_000_003usize;
    tick(&mut vm, elapsed as f64)?;
    assert_eq!(provider::free_frames(&e, p)?, Some(0));
    let queued = provider::take_samples(&e, p, usize::MAX)?.unwrap();
    assert_eq!(&queued[..2], &frame((room + 3) % 7));
    tick(&mut vm, elapsed as f64 + 1.)?;
    assert_eq!(provider::take_samples(&e, p, 2)?.unwrap(), frame((room + 2 + elapsed) % 7));
    let mut audio = e.audio()?;
    let f = audio.clip_feeders.get_mut(&p).unwrap();
    f.looping = false;
    let left = (f.end - f.position) as usize;
    assert_eq!(f.discard(room)?, left);
    assert!(f.done);
    assert_eq!(f.discard(room)?, 0);
    Ok(())
}

#[test]
#[ignore = "Windows Mono 2019.1.15f1 AudioModule"]
fn original_2019_1_imported_provider() -> anyhow::Result<()> {
    use crate::native::{session, bind, world};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["SharedInternalsModule", "CoreModule", "AudioModule"] {
        vm.load_assembly(&std::fs::read(dir.join(format!("UnityEngine.{name}.dll")))?)?;
    }
    let e = session::empty_engine_for_target("2019.1.15f1", [320, 180], Some(19));
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, "UnityEngine.AudioClip")?;
    let obj = vm.new_object(&ty)?;
    let id = {
        let mut w = e.world()?;
        let id = w.allocate_id(false);
        w.insert(&mut vm, id, obj, super::CLASS_AUDIO_CLIP, ty.clone(), "Imported".into(),
            world::Kind::Asset(world::Asset {
                source: Some(crate::native::assets::Source { file: 0, path_id: 7 }),
                fields: None,
            }))?;
        id
    };
    let provider = "UnityEngine.Experimental.Audio.AudioSampleProvider";
    let open = |vm: &mut Runtime, start, end, looping| {
        vm.invoke_static(ty.assembly, "UnityEngine.Experimental.Audio.AudioClipExtensions",
            "CreateAudioSampleProvider", &[Value::Object(obj), Value::I64(start), Value::I64(end),
                Value::I32(looping), Value::I32(0)])
    };
    let err = open(&mut vm, 0, 0, 0).unwrap_err().to_string();
    assert!(err.contains("Imported, Current state: 0"), "{err}");
    // Same states as loading::finish for an imported DecompressOnLoad clip.
    {
        let mut audio = e.audio()?;
        audio.imported.insert(id, super::loading::State::Ready(None));
        audio.runtime_clips.insert(id, super::clip::Resident {
            frames: 4, channels: 1, rate: 24000,
            samples: std::sync::Arc::new(vec![0.25, -0.5, 0.75, -1.0]),
        });
    }
    for (start, end, looping, want) in [
        (1, 3, 0, vec![-0.5, 0.75]),
        (2, 0, 0, vec![0.75, -1.0]),
        (1, 3, 1, vec![-0.5, 0.75, -0.5, 0.75, -0.5]),
        (2, 2, 1, vec![]),
    ] {
        let wrapper = open(&mut vm, start, end, looping)?.unwrap();
        let mut get = |name| -> anyhow::Result<i32> {
            let m = vm.find_method(ty.assembly, provider, name, 0)?;
            Ok(vm.invoke(m, std::slice::from_ref(&wrapper))?.unwrap().as_i32()?)
        };
        let p = get("get_id")?;
        assert_eq!(get("get_channelCount")?, 1);
        assert_eq!(get("get_sampleRate")?, 24000);
        feed_all(&e, &mut vm)?;
        assert_eq!(provider::take_samples(&e, p, 5)?.unwrap(), want);
        let dispose = vm.find_method(ty.assembly, provider, "Dispose", 0)?;
        vm.invoke(dispose, &[wrapper])?;
        feed_all(&e, &mut vm)?;
        assert!(!e.audio()?.clip_feeders.contains_key(&p));
    }
    Ok(())
}

#[test]
#[ignore = "standalone x64 Mono AudioModule, CoreModule and SharedInternalsModule"]
fn original_lts_clip_provider_offsets() -> anyhow::Result<()> {
    use crate::native::{session, bind, world};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["SharedInternalsModule", "CoreModule", "ScriptingModule", "AudioModule"] {
        let path = dir.join(format!("UnityEngine.{name}.dll"));
        if path.is_file() {
            vm.load_assembly(&std::fs::read(path)?)?;
        }
    }
    let target = bind::x64_framework_target()?;
    let e = session::empty_engine_for_target(&version, [160, 90], Some(target));
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, "UnityEngine.AudioClip")?;
    let obj = vm.new_object(&ty)?;
    let id = {
        let mut w = e.world()?;
        let id = w.allocate_id(false);
        w.insert(&mut vm, id, obj, super::CLASS_AUDIO_CLIP, ty.clone(), "Loop".into(),
            world::Kind::Asset(world::Asset {
                source: Some(crate::native::assets::Source { file: 0, path_id: 3 }),
                fields: None,
            }))?;
        id
    };
    let legacy = vm.find_method(ty.assembly, CLIP, OPEN, 5).is_ok();
    let speed_api = vm.find_method(ty.assembly,
        "UnityEngine.Experimental.Audio.AudioSampleProviderExtensionsInternal",
        "InternalGetAudioSampleProviderSpeed", 1).is_ok();
    let open = |vm: &mut Runtime, start, end, looping, reset| {
        let args = [Value::Object(obj), Value::I64(start), Value::I64(end), Value::I32(looping),
            Value::I32(0), Value::I32(reset)];
        vm.invoke_static(ty.assembly, CLIP, OPEN, &args[..if legacy { 5 } else { 6 }])
    };
    assert!(open(&mut vm, 0, 0, 0, 0).unwrap_err().to_string().contains("Current state: 0"));
    {
        let mut audio = e.audio()?;
        audio.imported.insert(id, super::loading::State::Ready(None));
        audio.runtime_clips.insert(id, super::clip::Resident {
            frames: 4, channels: 1, rate: 24000,
            samples: std::sync::Arc::new(vec![0.25, -0.5, 0.75, -1.0]),
        });
    }
    let cases = if legacy {
        vec![
            (1, 3, 0, 0, vec![-0.5, 0.75]),
            (1, 3, 1, 0, vec![-0.5, 0.75, -0.5, 0.75, -0.5]),
            (2, 0, 0, 0, vec![0.75, -1.0]),
            (2, 2, 1, 0, vec![]),
        ]
    } else {
        vec![
        (1, -1, 0, 0, vec![-0.5, 0.75]),
        (1, 3, 1, 0, vec![-0.5, 0.75, -0.5, 0.75, -0.5]),
        (1, 3, 1, 1, vec![-0.5, 0.75, 0.25, -0.5, 0.75]),
        (2, 0, 0, 1, vec![0.75, -1.0]),
        (0, i64::MIN, 1, 1, vec![]),
        ]
    };
    for (start, end, looping, reset, wanted) in cases {
        let p = open(&mut vm, start, end, looping, reset)?.unwrap().as_i32()?;
        let speed = |vm: &mut Runtime| vm.invoke_static(ty.assembly,
            "UnityEngine.Experimental.Audio.AudioSampleProviderExtensionsInternal",
            "InternalGetAudioSampleProviderSpeed", &[Value::I32(p)]);
        if speed_api {
            assert_eq!(speed(&mut vm)?, Some(Value::F32(1.0)));
        }
        feed_all(&e, &mut vm)?;
        assert_eq!(provider::take_samples(&e, p, 5)?, Some(wanted));
        provider::remove(&e, p)?;
        if speed_api {
            assert!(speed(&mut vm).unwrap_err().to_string().contains("Invalid provider."));
        }
        feed_all(&e, &mut vm)?;
        assert!(!e.audio()?.clip_feeders.contains_key(&p));
    }
    Ok(())
}
