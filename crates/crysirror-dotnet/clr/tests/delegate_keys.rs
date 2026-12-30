// SPDX-License-Identifier: MPL-2.0
use std::{fs, path::Path, process::Command};
use unity_clr::{Runtime, RuntimeConfig, Value};

#[test]
#[ignore = "requires mcs and mono"]
fn delegate_dictionary_keys_and_event_removal_match_mono() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!(
        "crysirror-delegate-keys-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir(&dir)?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/harness/DelegateKeys.cs");
    let build = Command::new("mcs")
        .current_dir(&dir)
        .args(["-optimize+", "-out:DelegateKeys.exe"])
        .arg(source)
        .output()?;
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let reference = Command::new("mono").current_dir(&dir).arg("DelegateKeys.exe").output()?;
    let image = fs::read(dir.join("DelegateKeys.exe"))?;
    fs::remove_dir_all(dir)?;
    assert!(reference.status.success(), "Mono {}: {}", reference.status, String::from_utf8_lossy(&reference.stderr));
    let expected = Some(Value::I32(reference.status.code().unwrap()));
    for game in [false, true] {
        for gc_stress in [false, true] {
            let config = RuntimeConfig { gc_stress, ..Default::default() };
            let mut vm = if game { Runtime::with_game_config(config) } else { Runtime::with_config(config) };
            let asm = vm.load_assembly(&image)?;
            let result = vm.invoke_static(asm, "DelegateKeys", "Main", &[])?;
            assert_eq!(result, expected, "game={game} gc_stress={gc_stress}");
        }
    }
    Ok(())
}
