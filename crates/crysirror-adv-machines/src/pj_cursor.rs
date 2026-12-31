// SPDX-License-Identifier: MPL-2.0
//! LoadCursor(module, 110). Read only the PE resource data of the launcher.
use super::*;
use pelite::resources::Name::Id;
use serde_json::{Value, json};

pub const ID: u32 = 0x504a006e;

pub fn definition(fs: &dyn ClientStorage) -> Result<Value> {
    let mut result = None;
    for path in fs.list(Mount::Asset, "")? {
        if !path.to_ascii_lowercase().ends_with(".exe") {
            continue;
        }
        let Ok(bytes) = read(fs, &path) else { continue };
        let Ok(pe) = pelite::PeFile::from_bytes(&bytes) else {
            continue;
        };
        let Ok(resources) = pe.resources() else {
            continue;
        };
        let Ok(group) = resources.find_resource(&[Id(12), Id(110)]) else {
            continue;
        };
        ensure!(result.is_none(), "multiple PJADV launchers with cursor 110");
        ensure!(
            group.len() >= 20 && group[..4] == [0, 0, 2, 0] && group[4..6] != [0, 0],
            "invalid PJADV group cursor"
        );
        let child = u16::from_le_bytes([group[18], group[19]]);
        let data = resources.find_resource(&[Id(1), Id(child as u32)])?;
        result = Some(decode(data)?);
    }
    result.context("missing PJADV launcher cursor 110")
}

fn decode(data: &[u8]) -> Result<Value> {
    ensure!(
        (44..=1 << 20).contains(&data.len()),
        "PJADV cursor resource size"
    );
    let w = word(data, 8)?;
    let h = word(data, 12)? / 2;
    ensure!(
        (1..=256).contains(&w) && (1..=256).contains(&h),
        "PJADV cursor DIB dimensions"
    );
    let mut cur = vec![0, 0, 2, 0, 1, 0, w as u8, h as u8, 0, 0];
    cur.extend_from_slice(&data[..4]);
    cur.extend_from_slice(&((data.len() - 4) as u32).to_le_bytes());
    cur.extend_from_slice(&22u32.to_le_bytes());
    cur.extend_from_slice(&data[4..]);
    let f = crysirror_image::cursor::decode_icon_dir(&cur)?;
    Ok(
        json!({"op":"define_cursor","id":ID,"cursor":{"frames":[{"width":f.image.width,
        "height":f.image.height,"hotspot":f.hotspot,"rgba":f.image.rgba}],"steps":[[0,0]]}}),
    )
}

#[test]
fn cursor_dib_keeps_hotspot_and_alpha() {
    let mut data = vec![0u8; 56];
    data[0] = 1;
    data[4] = 40;
    data[8] = 2;
    data[12] = 2;
    data[16] = 1;
    data[18] = 32;
    data[44..52].copy_from_slice(&[1, 2, 3, 255, 30, 20, 10, 127]);
    let def = decode(&data).unwrap();
    let frame = &def["cursor"]["frames"][0];
    assert_eq!(frame["hotspot"], json!([1, 0]));
    assert_eq!(frame["rgba"], json!([3, 2, 1, 255, 10, 20, 30, 127]));
    assert!(decode(&data[..44]).is_err());
}
