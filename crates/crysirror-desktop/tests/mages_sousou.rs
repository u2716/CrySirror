// SPDX-License-Identifier: MPL-2.0
//! Locally authored SC3 and MES data. Exercise the real Steam profile detector,
//! table registration, animated Choco queue and player compositor together.
use std::{fs, process::Command};

fn mpk(entries: Vec<(u32, String, Vec<u8>)>) -> Vec<u8> {
    let count = entries.len();
    let mut bytes = vec![0; 64 + 256 * count];
    bytes[..4].copy_from_slice(b"MPK\0");
    bytes[6] = 1;
    bytes[8..12].copy_from_slice(&(count as u32).to_le_bytes());
    for (i, (id, name, data)) in entries.into_iter().enumerate() {
        let start = bytes.len() as u64;
        let row = &mut bytes[64 + 256 * i..][..256];
        row[4..8].copy_from_slice(&id.to_le_bytes());
        row[8..16].copy_from_slice(&start.to_le_bytes());
        row[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes());
        row[24..32].copy_from_slice(&(data.len() as u64).to_le_bytes());
        row[32..32 + name.len()].copy_from_slice(name.as_bytes());
        bytes.extend(data);
    }
    bytes
}

fn startup() -> Vec<u8> {
    // Register tables 7 and 8 at label 1 and clear both channels.
    let mut code = vec![
        1, 33, 0x87, 0, 0, 1, 0, 1, 33, 0x88, 0, 0, 1, 0, 1, 30, 0, 0x80, 0, 0,
    ];
    // work[0x1700] = 256 (visible).
    code.extend([0xfe, 40, 10, 0xe0, 0, 0x17, 0, 0, 0, 20, 1, 0xa1, 0, 0, 0]);
    for i in 0..6 {
        code.extend([
            1,
            30,
            1,
            0x80 + (i % 2),
            0,
            0,
            0x82,
            0,
            0,
            0x80,
            0,
            0,
            0x80,
            0,
            0,
            0,
        ]);
        code.extend([1, 30, 2]); // wait for scroll and reveal
    }
    code.extend([0, 6]);
    let end = code.len() as u32 + 24;
    let mut script = b"SC3\0".to_vec();
    for word in [end, end, 20, end - 4] {
        script.extend(word.to_le_bytes());
    }
    script.extend(code);
    script.extend(100u32.to_le_bytes()); // ordinal zero maps to sparse key 100
    script
}

#[test]
#[ignore = "requires a GPU adapter"]
fn sparse_messages_reach_both_sides_of_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // Only the startup script executes. Other entries describe the directory
    // structure used by the profile probe.
    let mut entries = vec![];
    for i in 0..403 {
        let stem = match i {
            0 => "_anime",
            4 => "_startup",
            5 => "_system",
            7 => "aa00_01",
            244 => "kmmacro",
            245 => "macrosys",
            246 => "macrosys2",
            402 => "zzzz",
            _ => &format!("test{i}"),
        };
        entries.push((
            i,
            format!("{stem}.scx"),
            if i == 4 { startup() } else { vec![0] },
        ));
    }
    fs::write(dir.path().join("script.mpk"), mpk(entries)).unwrap();
    let mut bank = b"MES\0".to_vec();
    for word in [1u32, 1, 24, 100, 0] {
        bank.extend(word.to_le_bytes());
    }
    bank.extend([128, 0, 0, 1, 255]);
    fs::write(
        dir.path().join("mes02.mpk"),
        mpk(vec![(4, "_startup.msb".into(), bank)]),
    )
    .unwrap();
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(256, 128, image::Rgba([255u8; 4]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    fs::write(
        dir.path().join("system_win.mpk"),
        mpk(vec![(12, "font.png".into(), png.into_inner())]),
    )
    .unwrap();
    let frame = state.path().join("frame.png");
    let result = Command::new(env!("CARGO_BIN_EXE_crysirror"))
        .arg("play")
        .arg(dir.path())
        .args(["--headless", "--frames", "180", "--data-dir"])
        .arg(state.path())
        .arg("--capture")
        .arg(&frame)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let vm = &report["runtime"]["sessions"][0]["native"];
    assert_eq!(vm["profile"], "Memories Off Sousou");
    assert!(vm["error"].is_null(), "{vm}");
    assert_eq!(vm["problems"], serde_json::json!([]));
    let pixels = image::open(frame).unwrap().to_rgb8();
    for x in [420, 870] {
        assert!(
            (128..600).any(|y| pixels.get_pixel(x, y).0.iter().any(|&v| v > 30)),
            "no bubble at {x}"
        );
    }
}
