// SPDX-License-Identifier: MPL-2.0
//! Self-authored PAC and BIN records. No original data required.
use std::{fs, path::Path, process::Command};

fn pac(dir: &Path, name: &str, files: &[(&str, Vec<u8>)]) {
    let mut out = b"PAC\0".to_vec();
    out.extend((files.len() as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    let mut offset = 12 + files.len() as u32 * 76;
    for (file, data) in files {
        let mut record = [0; 64];
        record[..file.len()].copy_from_slice(file.as_bytes());
        out.extend(record);
        let size = data.len() as u32;
        for word in [offset, size, size] {
            out.extend(word.to_le_bytes());
        }
        offset += size;
    }
    for (_, data) in files {
        out.extend(data);
    }
    fs::write(dir.join(name), out).unwrap();
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn install(dir: &Path, selector: u32) {
    let mut system = words(&[13]);
    system.extend(words(&[2; 13]));
    system.extend(words(&[0; 11]));
    system.extend(words(&[640, 480]));
    pac(
        dir,
        "CONFIG.PAC",
        &[
            ("System.dat", system),
            ("Visual.dat", words(&[9, 1, 1, 1, 1, 1, 1, 1, 1, 1])),
            ("Bgm.dat", words(&[1, 1])),
        ],
    );
    let code = [
        (0, 0),
        (5, 1),
        (7, (1 << 16) | selector),
        (0, 9),
        (5, 0),
        (0, 2),
        (5, 0),
        (7, (2 << 16) | 350),
        (0, 9),
        (5, 0),
        (7, (1 << 16) | 351),
        (14, 1),
        (0, 0),
        (5, 0),
        (0, 0),
        (5, 0),
        (7, (2 << 16) | 343),
        (0, 2),
        (5, 0),
        (0, 0),
        (5, 0),
        (0, 1),
        (5, 1),
        (0, 1),
        (8, 0),
        (5, 1),
        (7, (4 << 16) | 345),
        (0, 0),
        (5, 0),
        (7, (1 << 16) | 344),
        (28, 0),
    ];
    let mut data = words(&[code.len() as u32]);
    for (op, value) in code {
        data.extend(words(&[op, value]));
    }
    data.extend(words(&[3]));
    data.extend(b"System.dat\0Name\0First@nSecond\0");
    data.extend(words(&[0, 0]));
    pac(dir, "script.PAC", &[("System.bin", data)]);
}
#[test]
fn pac_boot_dialogue_wait_and_unknown_selector() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    let play = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crysirror"));
        command
            .arg("play")
            .arg(dir.path())
            .arg("--data-dir")
            .arg(state.path());
        command
    };
    let out = play().arg("--detect-only").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(plan["engine"], "NeXAS");
    assert_eq!(plan["project"]["canvas"], serde_json::json!([640, 480]));
    for key in ["left", "enter"] {
        let track = state.path().join("input.json");
        fs::write(&track, format!(r#"[{{"frame":120,"pressed":["{key}"]}}]"#)).unwrap();
        let out = play()
            .args(["--headless", "--frames", "160", "--input-track"])
            .arg(track)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let vm = &report["runtime"]["sessions"][0]["native"];
        assert_eq!(vm["dialogue"], key != "enter", "{vm}");
        assert_eq!(vm["waiting_key"], key != "enter", "{vm}");
        assert_eq!(vm["halted"], key == "enter", "{vm}");
    }
    install(dir.path(), 405);
    let out = play()
        .args(["--headless", "--frames", "120"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("record 2") && error.contains("selector 405"),
        "{error}"
    );
}

#[test]
fn external_call_preserves_caller_variables_and_returns_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    // Keep a string index in local 1, then call an entry that writes its
    // own local 1. A shared or lost bank would make the next string invalid.
    let mut code = vec![(0, 1), (14, 1), (0, 0), (5, 1), (0, 13), (5, 0)];
    for _ in 0..8 {
        code.extend([(0, 99999), (5, 0)]);
    }
    code.extend([
        (7, (10 << 16) | 365),
        (0, 1),
        (8, 0),
        (5, 1),
        (7, (1 << 16) | 0),
        (28, 0),
    ]);
    let mut main = words(&[code.len() as u32]);
    for (op, word) in code {
        main.extend(words(&[op, word]));
    }
    main.extend(words(&[2]));
    main.extend(b"side.bin\0System.dat\0");
    main.extend(words(&[0, 0]));
    let side = words(&[5, 7, 405, 27, 13, 0, 999, 14, 1, 7, 367, 0, 0, 0]);
    pac(
        dir.path(),
        "script.PAC",
        &[("System.bin", main), ("SIDE.BIN", side)],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_crysirror"))
        .arg("play")
        .arg(dir.path())
        .arg("--data-dir")
        .arg(state.path())
        .args(["--headless", "--frames", "1500"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let vm = &report["runtime"]["sessions"][0]["native"];
    assert_eq!(vm["script"], "System.bin", "{vm}");
    assert_eq!(vm["calls"], 3, "{vm}");
    assert_eq!(vm["halted"], true, "{vm}");
}

#[test]
fn continuation_resumes_after_shake_and_requires_a_second_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    let mut code = Vec::new();
    let mut call = |selector: u32, args: &[(u32, u32)]| {
        for &(value, tag) in args {
            code.extend([(0, value), (5, tag)]);
        }
        code.push((7, (args.len() as u32) << 16 | selector));
    };
    call(343, &[(1, 0), (0, 0)]);
    call(345, &[(0, 0), (0, 0), (0, 1), (1, 1)]);
    call(245, &[(50, 0), (1, 0), (8, 0), (1, 0), (1, 0)]);
    call(346, &[(2, 1)]);
    call(344, &[(0, 0)]);
    code.push((28, 0));
    let mut main = words(&[code.len() as u32]);
    for (op, value) in code {
        main.extend(words(&[op, value]));
    }
    main.extend(words(&[3]));
    main.extend(b"Speaker\0First@k\0@n@s3030Second\0");
    main.extend(words(&[0, 0]));
    pac(dir.path(), "script.PAC", &[("System.bin", main)]);
    let track = state.path().join("track.json");
    fs::write(&track, r#"[{"frame":100,"pressed":["enter"]},{"frame":105,"pressed":["space"]},{"frame":200,"pressed":["enter"]}]"#).unwrap();
    for (frames, selector, halted) in [(110, 245, false), (180, 346, false), (230, 344, true)] {
        let out = Command::new(env!("CARGO_BIN_EXE_crysirror"))
            .arg("play")
            .arg(dir.path())
            .arg("--data-dir")
            .arg(state.path())
            .args([
                "--headless",
                "--frames",
                &frames.to_string(),
                "--input-track",
            ])
            .arg(&track)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let vm = &report["runtime"]["sessions"][0]["native"];
        assert_eq!(vm["selector"], selector, "{vm}");
        assert_eq!(vm["halted"], halted, "{vm}");
        assert_eq!(vm["waiting_key"], selector == 346, "{vm}");
    }
}

#[test]
fn system_rule_is_loaded_before_transition_and_bad_dimensions_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    // The first selector passes a zero-based rule index. The native file is one-based.
    let main = words(&[
        9,
        0,
        20,
        5,
        0,
        0,
        3,
        5,
        0,
        0,
        0,
        5,
        0,
        7,
        (3 << 16) | 226,
        7,
        240,
        28,
        0,
        0,
        0,
        0,
    ]);
    pac(dir.path(), "script.PAC", &[("System.bin", main)]);
    for width in [640, 639] {
        let mut fil = words(&[width, 480]);
        fil.extend((0..width * 480).map(|i| i as u8));
        pac(dir.path(), "System.pac", &[("Rule04.fil", fil)]);
        let out = Command::new(env!("CARGO_BIN_EXE_crysirror"))
            .arg("play")
            .arg(dir.path())
            .arg("--data-dir")
            .arg(state.path())
            // Leave the worker time to decode the 300 KiB mask even under parallel test load.
            .args(["--headless", "--frames", "8000"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        if width == 640 {
            assert!(out.status.success(), "{err}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let vm = &report["runtime"]["sessions"][0]["native"];
            assert_eq!(vm["halted"], true, "{vm}");
            assert_eq!(vm["calls"], 2, "{vm}");
        } else {
            assert!(!out.status.success());
            assert!(err.contains("invalid NeXAS FIL rule"), "{err}");
        }
    }
}

#[test]
fn choice_result_selects_event_script_and_label() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut system = words(&[13]);
    system.extend(words(&[2; 13]));
    system.extend(words(&[0; 11]));
    system.extend(words(&[640, 480]));
    let mut events = words(&[6, 2, 1, 1, 1, 1, 2]);
    for label in [12, 13] {
        events.extend(words(&[0]));
        events.extend(b"\0\0\0side.bin\0");
        events.extend(words(&[label]));
    }
    pac(
        dir.path(),
        "CONFIG.PAC",
        &[
            ("System.dat", system),
            ("Visual.dat", words(&[9, 1, 1, 1, 1, 1, 1, 1, 1, 1])),
            ("Bgm.dat", words(&[1, 1])),
            ("Event.dat", events),
        ],
    );
    let mut code = Vec::new();
    for slot in [0, 1] {
        code.extend([
            (0, slot),
            (5, 0),
            (0, slot),
            (5, 1),
            (0, 0),
            (5, 0),
            (7, 3 << 16 | 168),
        ]);
    }
    for n in [0, 0, 0, 1] {
        code.extend([(0, n), (5, 0)]);
    }
    code.extend([(7, 4 << 16 | 169), (5, 0)]);
    for _ in 0..8 {
        code.extend([(0, 99999), (5, 0)]);
    }
    code.push((7, 9 << 16 | 363));
    let mut main = words(&[code.len() as u32]);
    for (op, word) in code {
        main.extend(words(&[op, word]));
    }
    main.extend(words(&[2]));
    main.extend(b"First\0Second\0");
    main.extend(words(&[0, 0]));
    let side = words(&[5, 27, 12, 7, 405, 27, 13, 7, 52, 28, 0, 0, 0, 0]);
    pac(
        dir.path(),
        "script.PAC",
        &[("System.bin", main), ("side.bin", side)],
    );
    let track = state.path().join("input.json");
    fs::write(
        &track,
        r#"[{"frame":120,"pressed":["down"]},{"frame":125,"pressed":["enter"]}]"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_crysirror"))
        .arg("play")
        .arg(dir.path())
        .arg("--data-dir")
        .arg(state.path())
        .args(["--headless", "--frames", "4000", "--input-track"])
        .arg(track)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let vm = &report["runtime"]["sessions"][0]["native"];
    assert_eq!(vm["script"], "side.bin", "{vm}");
    assert_eq!(vm["replay"], 1, "{vm}");
    assert_eq!(vm["choices"], 0, "{vm}");
    assert_eq!(vm["halted"], true, "{vm}");
}

// Build native records for selectors that do not appear in every installation.
// Use negative numbers only as integer values. String indices are explicit.
#[derive(Default)]
struct Program {
    code: Vec<u32>,
}
impl Program {
    fn call(&mut self, op: u32, args: &[i32]) {
        self.tagged(op, args, &[]);
    }
    fn tagged(&mut self, op: u32, args: &[i32], strings: &[usize]) {
        for (n, &v) in args.iter().enumerate() {
            self.code
                .extend([0, v as u32, 5, u32::from(strings.contains(&n))]);
        }
        self.code.extend([7, op | (args.len() as u32) << 16]);
    }
    fn bin(mut self, strings: &[&str]) -> Vec<u8> {
        self.code.extend([28, 0]);
        let mut data = words(&[self.code.len() as u32 / 2]);
        data.extend(words(&self.code));
        data.extend(words(&[strings.len() as u32]));
        for s in strings {
            data.extend(s.as_bytes());
            data.push(0);
        }
        data.extend(words(&[0, 0]));
        data
    }
}

fn run_records(root: &Path, state: &Path, program: Program, strings: &[&str]) -> serde_json::Value {
    let mut side = Program::default();
    for label in [10, 20, 30] {
        side.code.extend([27, label, 34, 2, 28, 0]);
    }
    pac(
        root,
        "script.PAC",
        &[
            ("System.bin", program.bin(strings)),
            ("child.bin", side.bin(&[])),
        ],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_crysirror"))
        .arg("play")
        .arg(root)
        // The headless clock advances independently of worker I/O. Leave
        // enough ticks for consecutive atomic writes even under parallel tests.
        .args(["--headless", "--frames", "80000", "--data-dir"])
        .arg(state)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let vm = &report["runtime"]["sessions"][0]["native"];
    assert_eq!(vm["halted"], true, "{vm}");
    vm.clone()
}

#[test]
fn picture_stand_effects_and_all_wait_masks() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 32, image::Rgba([25, 80, 150, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let tile = png.into_inner();
    let mut atlas = b"SPM VER-2.00\0".to_vec();
    atlas.extend(words(&[
        1, 1, 32, 32, 0, 0, 32, 32, 0, 0, 0, 0, 0, 0, 0, 32, 32, 32, 32, 0, 0, 32, 32, 0, 256, 0, 1,
    ]));
    atlas.extend(b"tile.png\0");
    pac(
        dir.path(),
        "System.PAC",
        &[
            ("tile.png", tile.clone()),
            ("sheet.spm", atlas.clone()),
            ("RadialLine.png", tile.clone()),
            ("SpeedLine.png", tile.clone()),
        ],
    );
    pac(
        dir.path(),
        "Stand.PAC",
        &[("pose.spm", atlas), ("tile.png", tile.clone())],
    );
    let mut system = words(&[13]);
    system.extend(words(&[2; 13]));
    system.extend(words(&[0; 11]));
    system.extend(words(&[640, 480]));
    let mut stands = words(&[4, 2, 2, 2, 1, 0, 0, 0]);
    let mut visual = words(&[9, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
    visual.extend([0; 8]);
    visual.extend(b"bg.png\0");
    pac(dir.path(), "Visual.PAC", &[("bg.png", tile.clone())]);
    stands.extend(b"pose.spm\0");
    pac(
        dir.path(),
        "CONFIG.PAC",
        &[
            ("System.dat", system),
            ("Visual.dat", visual),
            ("Bgm.dat", words(&[1, 1])),
            ("Stand.dat", stands),
            ("StandPos.dat", words(&[3, 2, 2, 2, 320, 240, 0])),
        ],
    );
    let mut p = Program::default();
    p.tagged(70, &[0, 0, 0, 0, 50, 50, 1], &[1]);
    p.call(100, &[0, 0, 3, 100, 0, 0]);
    p.call(73, &[1, 2, 3, 40, 50, 70, 90, 120, 1, 0, 100, 100, 100]);
    p.call(74, &[2, 1, 2, 3, 42, 53, 140, 80, 1, 0, 100, 100, 100]);
    p.call(288, &[0, 0, 0, 0, 0, 0, 100, 100, 100]);
    p.call(75, &[3, 0, 320, 240, 352, 272, 20, 20, 1, 0, 100, 100, 100]);
    p.call(16, &[]);
    p.call(76, &[4, 0, 0, 100, 90, 190, 30, 1, 0, 100, 100, 100]);
    for op in [80, 81, 89, 303] {
        p.call(op, &[0, 1, 30, 20, 0, 1]);
    }
    p.call(82, &[0, 1, 90, 0, 1]);
    p.call(296, &[0, 1, 90, 0, 0]);
    p.call(318, &[0, 1]);
    p.call(297, &[0, 1, 90, 110, 1, 1]);
    p.call(298, &[0, 4, 95, 95, 105, 105, 0]);
    for op in [92, 93, 94, 95, 306, 307, 308, 309] {
        p.call(op, &[0, 1, 3, 4, 1, 0, 1]);
    }
    for op in [96, 97, 310, 311] {
        p.call(op, &[0, 1, 2, 1, 0, 1]);
    }
    for op in [98, 312] {
        p.call(op, &[0, 1, 0, 100, 4, 2, 0, 1]);
    }
    for op in [99, 313] {
        p.call(op, &[0, 1, 2, 0, 20, 3, 100, 130, 100, 0, 1]);
    }
    p.call(102, &[0, 1, 10, 10, 50, 60, 0, 1]);
    for op in [103, 104] {
        p.call(op, &[0, 100, 100, 100, 100]);
    }
    p.call(105, &[0, 1]);
    for op in [106, 107] {
        p.call(op, &[0, 1, 0]);
    }
    for op in 110..=127 {
        p.call(op, &[0, 0]);
    }
    for op in 128..=131 {
        if op == 128 {
            p.call(op, &[0]);
        } else {
            p.call(op, &[0, 10, 8]);
        }
    }
    for op in 133..=142 {
        p.call(op, &[0]);
    }
    p.call(143, &[5, 0]);
    p.tagged(144, &[0, 0, 5, 1, 1], &[1]);
    p.call(146, &[0, 20, 30]);
    for op in 147..=151 {
        p.call(op, &[0, 2, 3, 100, 100]);
    }
    for op in 152..=153 {
        p.call(op, &[0, 2, 30]);
    }
    p.call(154, &[0, 150, 120, 240]);
    p.call(155, &[0, 1, 4, 80, 1]);
    p.call(156, &[0, 1]);
    p.call(157, &[0]);
    p.call(145, &[0]);
    p.tagged(158, &[0, 1, 10, 20, 30, 0, 0, 0, 0, 0, 0, 0, 0], &[1]);
    p.call(160, &[0]);
    p.call(16, &[]);
    p.call(159, &[0]);
    p.call(16, &[]);
    p.tagged(161, &[0, 0], &[1]);
    p.tagged(162, &[1, 0, 0], &[1]);
    p.call(163, &[2, 0]);
    p.call(164, &[3, 0]);
    p.call(167, &[0]);
    p.call(166, &[0]);
    p.call(166, &[-1]);
    p.call(174, &[0, 0, 100, 100, 100]);
    p.call(177, &[1, 0, 100, 5, 2, 1]);
    p.call(179, &[1, 50, 1]);
    for op in 180..=184 {
        p.call(op, &[]);
    }
    for op in 186..=223 {
        let args: &[i32] = match op {
            193..=198 => &[1, 120, 110, 320, 240, 0],
            199 => &[1, 100, 100, 300, 200, 110, 110, 300, 200, 0],
            200..=205 => &[1, 30, 120, 120, 320, 240, 0],
            206 => &[1, 0, 100, 100, 320, 240, 5, 130, 130, 320, 240, 0],
            220 | 223 => &[1, 1, 5, 0],
            214..=222 => &[1, 1, 0],
            _ => &[1, 0],
        };
        p.call(op, args);
    }
    for op in 231..=234 {
        p.call(op, &[1, 0, 0]);
    }
    for op in 235..=239 {
        p.call(op, &[1, 3, 4, 0]);
    }
    for op in [243, 244] {
        p.call(op, &[1, 20, 25, 30, 1]);
    }
    for op in 246..=249 {
        p.call(op, &[1, 4, 8, 1, 1]);
    }
    for op in [250, 251, 254, 260] {
        p.call(op, &[1, 10, 8, 1]);
    }
    p.call(252, &[1, 0, 100, 4, 2, 1]);
    for op in [253, 256, 262] {
        p.call(op, &[1, 80, 1]);
    }
    p.call(259, &[1, 4, 15, 30, 1]);
    p.call(261, &[1, 2, 3, 1]);
    p.call(263, &[1, 8, 45, 320, 240, 40, 80, 200, 150, 255, 1]);
    p.call(
        264,
        &[1, 8, 320, 240, 40, 60, 75, 100, 75, 255, 200, 255, 1],
    );
    p.call(265, &[1, 1, 2, 3, 4, 1]);
    p.call(266, &[1, 3, 4, 5, 1]);
    for op in 267..=287 {
        p.call(op, &[]);
    }
    for op in 316..=330 {
        p.call(op, &[0, 0]);
    }
    for op in 331..=342 {
        p.call(op, &[0]);
    }
    let vm = run_records(dir.path(), state.path(), p, &["sheet.spm", "child.bin"]);
    assert_eq!(vm["selector"], 342);
    assert_eq!(vm["sprites"], 5);
}

#[test]
fn slots_reopen_the_named_bin_and_persistent_flags_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    let mut p = Program::default();
    p.call(352, &[5, 7, 1]);
    p.call(56, &[42]);
    p.call(59, &[]);
    // Only the original invocation loads the slot. The restored continuation
    // skips the load, demonstrating that the original save call is consumed.
    p.code.extend([2, 100]);
    p.call(37, &[]);
    p.code.extend([28, 0, 3, 100]);
    p.call(57, &[42]);
    let vm = run_records(dir.path(), state.path(), p, &[]);
    assert_eq!(vm["selector"], 37);
    let mut second = Program::default();
    second.call(353, &[5]);
    second.code.extend([2, 100, 28, 0, 3, 100]);
    second.call(405, &[]);
    let vm = run_records(dir.path(), state.path(), second, &[]);
    assert_eq!(vm["selector"], 353);
}

#[test]
fn system_controls_timed_waits_and_persistent_banks() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    install(dir.path(), 0);
    let mut p = Program::default();
    p.tagged(0, &[0], &[0]);
    p.call(1, &[]);
    for op in [
        11, 17, 18, 19, 20, 31, 37, 40, 41, 42, 43, 47, 48, 49, 51, 52, 53, 54, 55, 58, 59, 185,
        281,
    ] {
        p.call(op, &[]);
    }
    p.call(12, &[10]);
    p.call(15, &[1, 0]);
    p.call(15, &[2, 1]);
    p.call(26, &[12, 31]);
    p.call(27, &[]);
    p.call(28, &[]);
    p.tagged(33, &[1], &[0]);
    p.tagged(34, &[1], &[0]);
    p.call(39, &[1, 1]);
    p.call(38, &[]);
    p.tagged(50, &[1, 2, 3, 4, 5, 6, 7, 8, 9], &[0]);
    for op in (350..=360).step_by(2) {
        p.call(op, if op == 350 { &[5, 7] } else { &[5, 7, 1] });
        p.call(op + 1, &[5]);
    }
    p.call(343, &[0x400, 0]);
    p.call(35, &[]);
    p.call(343, &[0x800, 0]);
    p.call(36, &[]);
    p.call(44, &[]);
    let vm = run_records(dir.path(), state.path(), p, &["System.dat", "sample"]);
    assert_eq!(vm["message_mode"], 1);
    assert_eq!(vm["window_flag"], false);
    assert_eq!(vm["history_enabled"], false);
    assert_eq!(vm["selector"], 44);
}
