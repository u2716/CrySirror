// SPDX-License-Identifier: MPL-2.0
//! An authored ShiinaRio game without external files.
use serde_json::{Value, json};
use std::{fs, process::Command};

const RED: [u8; 3] = [0xc0, 0x20, 0x40];
/// Address of variable G1.
const G1: i32 = 0x0100_0004;

enum O {
    N(i32),
    G(u16),
    T(&'static str),
}
use O::{G, N, T};

fn op(code: &mut Vec<u8>, op: u16, operands: &[O]) {
    code.extend(op.to_le_bytes());
    for o in operands {
        match o {
            N(v) => {
                code.push(4);
                code.extend(v.to_le_bytes());
            }
            G(v) => {
                code.push(2);
                code.extend(v.to_le_bytes());
            }
            T(text) => {
                code.push(0x10);
                code.extend(encoding_rs::SHIFT_JIS.encode(text).0.iter());
                code.push(0);
            }
        }
    }
}

/// A WARC 1.0 archive, whose entries have no key.
fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file = b"WARC 1.0\0\0\0\0".to_vec();
    let mut index = Vec::new();
    for (name, data) in entries {
        let mut record = [0; 24];
        record[..name.len()].copy_from_slice(name.as_bytes());
        record[16..20].copy_from_slice(&(file.len() as u32).to_le_bytes());
        record[20..].copy_from_slice(&(data.len() as u32).to_le_bytes());
        index.extend(record);
        file.extend_from_slice(data);
    }
    let offset = file.len() as u32;
    file[8..12].copy_from_slice(&offset.to_le_bytes());
    file.extend(index.iter().enumerate().map(|(i, b)| b ^ [0xfe, 0xe5][i & 1]));
    file
}

fn tone() -> Vec<u8> {
    let samples = 22050u32;
    let mut wave = b"RIFF".to_vec();
    wave.extend((36 + samples * 2).to_le_bytes());
    wave.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wave.extend(22050u32.to_le_bytes());
    wave.extend(44100u32.to_le_bytes());
    wave.extend(b"\x02\0\x10\0data");
    wave.extend((samples * 2).to_le_bytes());
    for n in 0..samples {
        let v = if n / 25 % 2 == 0 { 3000i16 } else { -3000 };
        wave.extend(v.to_le_bytes());
    }
    wave
}

fn script() -> Vec<u8> {
    let mut c = Vec::new();
    let c = &mut c;
    op(c, 0xaa82, &[]);
    op(c, 0x0546, &[N(0)]);
    op(c, 0x0546, &[N(1)]);
    // A picture of one colour in the only sprite of list 0.
    op(c, 0x055a, &[N(5), N(200), N(100), N(4), N(1)]);
    let colour = i32::from_le_bytes([0xff, RED[2], RED[1], RED[0]]);
    op(c, 0x055b, &[N(5), N(0), N(0), N(0), N(200), N(100), N(colour)]);
    op(c, 0x04b5, &[N(0), N(16)]);
    op(c, 0x04b8, &[N(0)]);
    op(c, 0x04bd, &[N(5), N(0), N(i32::MIN), N(0), N(400), N(300), N(0), N(0)]);
    op(c, 0x04c4, &[N(1)]);
    op(c, 0x0078, &[N(40), N(40)]);
    op(c, 0x0084, &[N(1), T("椎名里緒 ABC")]);
    let whole = [N(0), N(0), N(0), N(640), N(480), N(1), N(0), N(0), N(640), N(480)];
    let mut blit = whole.into_iter().collect::<Vec<_>>();
    blit.push(N(0x00cc_0020));
    op(c, 0x051e, &blit);
    op(c, 0x04c6, &[N(0), N(1)]);
    op(c, 0x06a6, &[N(1), T("tone.wav")]);
    op(c, 0x06a7, &[N(1), N(0)]);
    // Yes and no, with the focus on no.
    op(c, 0x0780, &[T("Save?"), T("Question"), N(0x104), G(1)]);
    op(c, 0x00d2, &[N(G1), N(4), T("C:\\ShiinaRio\\Answer.dat")]);
    op(c, 0x07bf, &[N(1_000_000)]);
    op(c, 0x0000, &[N(0)]);
    std::mem::take(c)
}

#[test]
#[ignore = "requires the desktop offscreen player and GPU"]
fn a_script_draws_asks_and_saves() {
    let game = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let ini = "[椎名里緒 v2.47]\r\nScn=start.scn\r\nWindowWidth=640\r\nWindowHeight=480\r\n";
    let ini = encoding_rs::SHIFT_JIS.encode(ini).0.into_owned();
    fs::write(game.path().join("rio.ini"), ini).unwrap();
    let (code, wave) = (script(), tone());
    let war = archive(&[("START.SCN", &code), ("TONE.WAV", &wave)]);
    fs::write(game.path().join("Rio.war"), war).unwrap();
    let track = json!([
        {"frame": 400, "pressed": ["enter"], "down": ["enter"]},
        {"frame": 402, "down": []},
    ]);
    let keys = state.path().join("keys.json");
    fs::write(&keys, serde_json::to_vec(&track).unwrap()).unwrap();
    let play = |frames: &str, input: bool| {
        let shot = state.path().join("shot.png");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_crysirror"));
        cmd.arg("play").arg(game.path()).args(["--headless", "--no-audio", "--frames", frames]);
        cmd.arg("--data-dir").arg(state.path()).arg("--capture").arg(&shot);
        if input {
            cmd.arg("--input-track").arg(&keys);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        let native = result["runtime"]["sessions"][0]["native"].clone();
        assert!(native["error"].is_null(), "{native}");
        (native, image::open(&shot).unwrap().to_rgb8())
    };
    let asked = play("300", false);
    println!("{}", asked.0);
    if let Ok(keep) = std::env::var("SHIINARIO_SHOTS") {
        asked.1.save(format!("{keep}/asked.png")).unwrap();
    }
    let (native, picture) = play("900", true);
    println!("{native}");
    if let Ok(keep) = std::env::var("SHIINARIO_SHOTS") {
        picture.save(format!("{keep}/after.png")).unwrap();
    }
    assert_eq!(picture.dimensions(), (640, 480));
    assert_eq!(picture.get_pixel(500, 350).0, RED);
    assert_eq!(picture.get_pixel(300, 350).0, [0; 3]);
    let ink = (30..200).flat_map(|x| (30..80).map(move |y| (x, y)));
    assert!(ink.filter(|(x, y)| picture.get_pixel(*x, *y).0[1] > 128).count() > 100);
    let save = walk(state.path()).into_iter().find(|p| p.ends_with("shiinario/answer.dat"));
    assert_eq!(fs::read(save.unwrap()).unwrap(), 7i32.to_le_bytes());
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { all.extend(walk(&path)) } else { all.push(path) }
    }
    all
}
