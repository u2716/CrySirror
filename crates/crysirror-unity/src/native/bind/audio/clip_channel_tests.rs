// SPDX-License-Identifier: MPL-2.0
use crate::native::{bind, bind::audio, session};
use crysirror_dotnet::clr::{Runtime, Value};
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires original UnityEngine CoreModule and AudioModule"]
fn original_audio_clip_pcm_metadata_and_interleaved_frames() -> anyhow::Result<()> {
    const CLIP: &str = "UnityEngine.AudioClip";
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "Unity.Scripting", "UnityEngine.SharedInternalsModule", "UnityEngine.ManagedKernelModule",
        "UnityEngine.ScriptingModule", "UnityEngine.CoreModule",
    ] {
        let path = dir.join(format!("{name}.dll"));
        if path.is_file() { vm.load_assembly(&fs::read(path)?)?; }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AudioModule.dll"))?)?;
    let target = if version.starts_with("6000.") || version.starts_with("2023.") { 24 } else { 19 };
    let e = session::empty_engine_for_target(&version, [320, 180], Some(target));
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, CLIP)?;
    let obj = vm.new_object(&ty)?;
    let mut fields = crate::managed::Fields::default();
    bind::props::set_field(&mut fields, "m_Channels", crate::managed::Value::Int(1));
    bind::props::set_field(&mut fields, "m_Frequency", crate::managed::Value::Int(44100));
    let key = bind::material::new_asset(&e, &mut vm, obj, 83, "Probe", fields)?;
    let clip = e.world()?.wrapper(key)?;
    let float = vm.builtin("System.Single");
    let params = [vm.sz_array_type(&float)?, vm.builtin("System.Int32")];
    let read = vm.find_method_by_signature(&ty, "GetData", &params)?;
    let write = vm.find_method_by_signature(&ty, "SetData", &params)?;
    let input = vm.new_array(float.clone(), [0.5, -0.5, 0.75, -0.25].map(Value::F32).into())?;
    let output = vm.new_array(float, vec![Value::F32(-1.); 8])?;
    let _roots = [vm.root(input)?, vm.root(output)?];
    let input = Value::Object(input);
    let output = Value::Object(output);
    for (rate, frames) in [(24_000u32, 4usize), (48_000, 16)] {
        audio::set_runtime_stereo(&e, key, rate, vec![[0.; 2]; frames])?;
        for (name, expected) in [
            ("get_samples", Value::I32(frames as i32)),
            ("get_channels", Value::I32(2)),
            ("get_frequency", Value::I32(rate as i32)),
            ("get_length", Value::F32(frames as f32 / rate as f32)),
        ] {
            let entry = vm.find_method(asm, CLIP, name, 0)?;
            assert_eq!(vm.invoke(entry, std::slice::from_ref(&clip))?, Some(expected), "{name}");
        }
        let tail = Value::I32(frames as i32 - 1);
        assert_eq!(vm.invoke(write.clone(), &[clip.clone(), input.clone(), tail])?, Some(Value::I32(1)));
        assert_eq!(vm.invoke(read.clone(), &[clip.clone(), output.clone(), Value::I32(frames as i32 - 2)])?, Some(Value::I32(1)));
        let expected = [0., 0., 0.5, -0.5, 0.75, -0.25, 0., 0.].map(Value::F32);
        assert_eq!(vm.array_values(&output)?, expected);
    }
    Ok(())
}
