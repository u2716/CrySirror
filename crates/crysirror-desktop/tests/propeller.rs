// SPDX-License-Identifier: MPL-2.0
//! Authored compact MSC program, with no external game files.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn volume(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut data = vec![0; 4];
    data.extend((files.len() as u32).to_le_bytes());
    let mut table = Vec::new();
    for (name, entry) in files {
        let mut field = [0; 32];
        field[..name.len()].copy_from_slice(name.as_bytes());
        table.extend(field);
        table.extend((data.len() as u32).to_le_bytes());
        table.extend((entry.len() as u32).to_le_bytes());
        data.extend(entry);
    }
    let offset = data.len() as u32;
    data[..4].copy_from_slice(&offset.to_le_bytes());
    data.extend(table);
    data
}
fn string(code: &mut Vec<u8>, s: &str) {
    code.extend((s.len() as u16).to_le_bytes());
    code.extend(s.as_bytes());
}
fn script(mut code: Vec<u8>) -> Vec<u8> {
    let mut file = vec![0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    file.append(&mut code);
    file
}
fn install(root: &Path) -> usize {
    let mut system = vec![1, 0];
    string(&mut system, "Start");
    system.extend([1, 1, 2]);
    string(&mut system, "scenario/setup.msc");
    system.extend([0, 8]);
    string(&mut system, "scenario/story.msc");
    system.extend([0, 7, 2]);
    let mut setup = vec![1, 0];
    string(&mut setup, "Setup ran");
    setup.extend([1, 8]);
    for v in [7, 200, 100, 80, 0, 0, 0] {
        setup.extend([0, v, 0]);
    }
    setup.extend([1, 22, 0, 7, 0, 0, 6]);
    let mut story = vec![0, 15, 5, 1];
    for v in [2, 15, 50, 25, 1, 1, 1, 1] {
        story.extend([0, v, 0])
    }
    // On a fresh profile quick load falls through. With slot 100 present
    // it restores the previous line and the PC after the quick save.
    story.extend([0, 20, 5, 0, 0, 1, 0]);
    string(&mut story, "OK");
    story.extend([0, 19]);
    let resume = story.len();
    story.extend([5, 0, 0, 2, 0]);
    string(&mut story, "Next");
    story.extend([0, 6]);
    fs::write(
        root.join("Scenario.mpk"),
        volume(&[
            ("system.msc", script(system)),
            ("setup.msc", script(setup)),
            ("story.msc", script(story)),
        ]),
    )
    .unwrap();
    fs::write(
        root.join("System.mpk"),
        volume(&[("item.txt", b"fixture".to_vec())]),
    )
    .unwrap();
    resume
}

#[test]
#[ignore = "requires the desktop offscreen player and GPU"]
fn compact_setup_dialog_apply_cancel_and_reopen() {
    let game = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let resume = install(game.path());
    let run = |clicks: &[[u32; 2]], keys: &[&str]| {
        let mut track = vec![];
        for (i, pos) in clicks.iter().enumerate() {
            let frame = 550 + i * 150;
            track.push(json!({"frame":frame-1,"pointer":pos}));
            track.push(
                json!({"frame":frame,"pointer":pos,"pressed":["mouse_left"],"down":["mouse_left"]}),
            );
            track.push(json!({"frame":frame+1,"pointer":pos,"down":[]}));
        }
        for (i, key) in keys.iter().enumerate() {
            track.push(json!({"frame":1800+3500*i,"pressed":[key]}));
        }
        let path = state.path().join("clicks.json");
        fs::write(&path, serde_json::to_vec(&track).unwrap()).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_crysirror"));
        cmd.arg("play")
            .arg(game.path())
            .args([
                "--headless",
                "--no-audio",
                "--frames",
                "12000",
                "--data-dir",
            ])
            .arg(state.path());
        if !track.is_empty() {
            cmd.arg("--input-track").arg(path);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut result: Value = serde_json::from_slice(&out.stdout).unwrap();
        let rt = result["runtime"].take();
        assert_eq!(rt["engine"]["ui"]["title"][1], "Setup ran");
        assert_eq!(rt["sessions"][0]["native"]["script"], "scenario/story.msc");
        rt
    };
    let slider = |rt: &Value, id: &str, expected: f64| {
        assert_eq!(rt["sessions"][0]["native"]["wait"], "Panel");
        let actual = rt["engine"]["ui"]["clients"]["1"][id]["value"]
            .as_f64()
            .unwrap();
        assert!((actual - expected).abs() < 1e-5, "slider {id} = {actual}");
    };
    let resumed = |rt: Value| {
        assert_eq!(rt["sessions"][0]["native"]["wait"], "Message");
        assert_eq!(rt["sessions"][0]["native"]["lines"], 1);
        assert!(rt["engine"]["ui"]["panel_window"].is_null());
    };
    slider(&run(&[], &[]), "1200", 0.);
    let audio = [370, 40];
    let system = [610, 40];
    resumed(run(
        &[
            [679, 105],
            audio,
            [469, 105],
            system,
            [598, 210],
            [490, 545],
        ],
        &[],
    ));
    slider(&run(&[audio], &[]), "1209", 0.4);
    let applied = run(&[system], &[]);
    slider(&applied, "1220", 0.6);
    let swatch = |rt: &Value| rt["engine"]["ui"]["clients"]["1"]["1305"]["spec"]["color"].clone();
    assert_eq!(swatch(&applied), json!([80, 40, 32, 255]));
    let edited = run(&[system, [355, 210]], &[]);
    assert_eq!(swatch(&edited), json!([200, 100, 80, 255]));
    resumed(run(&[[358, 105], [675, 544]], &[]));
    resumed(run(&[[444, 105]], &["escape"]));
    slider(&run(&[], &[]), "1200", 0.8);
    let saved = run(&[], &["escape", "enter"]);
    assert_eq!(saved["sessions"][0]["native"]["lines"], 2);
    let reopened = run(&[], &["escape"]);
    let vm = &reopened["sessions"][0]["native"];
    assert_eq!(vm["wait"], "Message");
    assert_eq!(vm["pc"], resume);
    assert_eq!(vm["lines"], 0);
    let advanced = run(&[], &["escape", "enter"]);
    assert_eq!(
        advanced["sessions"][0]["native"]["pc"],
        saved["sessions"][0]["native"]["pc"]
    );
    assert_eq!(advanced["sessions"][0]["native"]["lines"], 1);
}

fn rule_mgr() -> Vec<u8> {
    // Two 24-bit grayscale pixels, one padded scanline, one literal MGR frame.
    let mut bmp = vec![0u8; 62];
    bmp[..2].copy_from_slice(b"BM");
    for (offset, n) in [(2, 62u32), (10, 54), (14, 40), (18, 2), (22, 1), (34, 8)] {
        bmp[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }
    bmp[26] = 1;
    bmp[28] = 24;
    bmp[57..60].fill(255);
    let mut mgr = vec![1, 0, 62, 0, 0, 0, 64, 0, 0, 0];
    for chunk in bmp.chunks(32) {
        mgr.push(chunk.len() as u8 - 1);
        mgr.extend(chunk);
    }
    mgr
}

#[test]
#[ignore = "requires the desktop offscreen player and GPU"]
fn compact_volume_alias_transition_and_movie_scan() {
    let game = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut code = vec![1, 0];
    string(&mut code, "Effects");
    for (alias, source) in [("draw", "System.mpk"), ("story", "Scenario.MPK")] {
        code.extend([1, 23]);
        string(&mut code, alias);
        string(&mut code, source);
        // A false registration would jump to an undefined label.
        code.extend([0, 51, 0, 37, 0]);
    }
    code.extend([0, 8]);
    string(&mut code, "story/check.msc");
    code.extend([0, 7, 2]);
    let mut story = vec![0, 22, 0, 2, 0, 0, 1, 0];
    string(&mut story, r"draw\image.mgr");
    for effect in [0, 1, 2, 3, 7, 11, 16, 23, 24, 25, 26, 27, 46] {
        story.extend([3, 0, 0, effect, 0]);
        string(
            &mut story,
            if matches!(effect, 2 | 46) {
                r"draw\rule.mgr"
            } else {
                ""
            },
        );
        story.extend([0, 48, 0, 1]);
    }
    for effect in 0..=5 {
        story.extend([3, 1, 0, effect, 0, 0, 48, 0, 1]);
    }
    // Compact 0.48 scans past even a mandatory movie. Attempting to
    // open the missing file would fail the player before the final stop.
    story.extend([0, 22, 1, 0, 48, 3, 3]);
    string(&mut story, "absent.mpk");
    story.extend([0, 0, 6]);
    let stop = story.len() - 2;
    fs::write(
        game.path().join("System.mpk"),
        volume(&[("image.mgr", rule_mgr()), ("Rule.mgr", rule_mgr())]),
    )
    .unwrap();
    fs::write(
        game.path().join("Scenario.mpk"),
        volume(&[("system.msc", script(code)), ("check.msc", script(story))]),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_crysirror"))
        .arg("play")
        .arg(game.path())
        .args(["--headless", "--no-audio", "--frames", "5500", "--data-dir"])
        .arg(state.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output: Value = serde_json::from_slice(&output.stdout).unwrap();
    let vm = &output["runtime"]["sessions"][0]["native"];
    assert_eq!(vm["pc"], stop, "{vm}");
    assert_eq!(vm["wait"], "Input");
    assert_eq!(vm["layers"], 1);
}
