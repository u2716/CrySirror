//! Fuyukuru 1.01 uses logical list coordinates for the content and screen
//! coordinates for the rail, tabs and footer. Only the content scrolls.
use super::*;

pub(in crate::scenario) struct Controls {
    pub(super) pages: [Vec<profile::Area>; 2],
    pub(super) dialog: Vec<profile::Area>,
    pub(super) hints: [Vec<String>; 2],
    pub(in crate::scenario) toolbar: Vec<String>,
}

pub(super) fn parse_hints(bytes: &[u8], count: usize) -> Result<Vec<String>> {
    let word = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
    let header = 4 + 12 * count;
    ensure!(
        bytes.len() >= header && word(bytes) == count,
        "invalid help directory"
    );
    bytes[4..header]
        .chunks_exact(12)
        .map(|r| {
            let start = word(r);
            let end = word(&r[4..]);
            ensure!(
                start >= header && end <= word(&r[8..]) && word(&r[8..]) < bytes.len(),
                "invalid language range"
            );
            let jp = bytes
                .get(start..end)
                .and_then(|s| s.strip_suffix(&[0]))
                .context("unterminated help string")?;
            ensure!(!jp.contains(&0), "embedded zero in help");
            Ok(std::str::from_utf8(jp)?.to_owned())
        })
        .collect()
}

impl Controls {
    pub(in crate::scenario) fn load(s: &dyn ClientStorage) -> Result<Self> {
        for (name, size) in [
            ("SYSTEM_BG", [1280, 720]),
            ("SOUND_BG", [1280, 720]),
            ("SYSTEM_COVER", [980, 1224]),
            ("SOUND_COVER", [980, 1015]),
            ("SYSTEM_P", [2300, 920]),
            ("SOUND_P", [2300, 920]),
            ("DIALOG_P", [1480, 920]),
        ] {
            ensure!(
                profile::dimensions(s, &format!("silky/layer/{name}.AKB"))? == size,
                "unexpected {name} size"
            );
        }
        let hints = |name: &str, digest: &str, count| -> Result<Vec<String>> {
            let bytes = profile::read(s, &format!("silky/data/{name}.HLG"), 4096)?;
            profile::verify_bytes(&bytes, digest, name)?;
            parse_hints(&bytes, count)
        };
        let system = hints(
            "CONFIGHELP",
            "aed2aa7bad298078682ba9691141f63b06777f70082f31238819f5d6edff7b32",
            24,
        )?;
        let sound = hints(
            "SOUNDCONFIGHELP",
            "614616a5a001123dec9c28817be0613a2b8704a7f97e3bb3c51a0663543ee422",
            38,
        )?;
        let buttons = hints(
            "MESBUTTONHELP",
            "81472866a1d29a6b25f85fdf99456297cc53f80b936d5c9aa321781452e654d0",
            16,
        )?;
        let slots = [
            0, 1, 2, 9, 10, 3, 4, 8, 5, 6, 7, 12, 12, 12, 12, 11, 13, 13, 13, 14, 14, 14, 14, 14,
            14, 14, 14, 14, 15, 15, 15, 15, 15, 15, 16, 17, 18, 19, 20, 21, 22,
        ];
        Ok(Self {
            pages: [
                profile::scroll_areas(
                    s,
                    "CONFIG00",
                    "d2be141ac089cca837e9df29c11dc2303f87b1826c01c3f25930587b5faac93a",
                    1254,
                )?,
                profile::scroll_areas(
                    s,
                    "CONFIG01",
                    "73af314a10f9261e69afac5ad87d04c7d2ff972ba64978e1081dd3d7faf28120",
                    1025,
                )?,
            ],
            dialog: profile::areas(
                s,
                "DIALOG",
                "07969c5391f35fab1dc1a0429172fa2f95b1edc29f638715ab8dbdee76e9b68d",
            )?,
            hints: [slots.map(|i| system[i].clone()).into(), sound],
            toolbar: [7, 9, 8, 10, 6, 3, 5, 4, 1, 0, 2, 13, 14, 11, 12]
                .map(|i| buttons[i].replace('\\', ""))
                .into(),
        })
    }
}

pub(super) fn level(d: &Data, sound: bool, id: u32) -> Option<(u8, u32, u32)> {
    let s = &d.settings;
    let i = (id & 255) as usize;
    Some(match (sound, id) {
        (true, 1 | 0x101 | 0x201 | 0x301) => (s.volume[(id >> 8) as usize], 350, 28),
        (true, 0x500..=0x509) => (d.speakers.volume[i], 224, 28),
        (false, 1) => (s.speed, 160, 18),
        (false, 0x401) => (s.skip_speed, 160, 18),
        (false, 0x601) => (s.auto_speed, 160, 18),
        (false, 0x800..=0x803) => (s.window_color[i], if i == 3 { 239 } else { 240 }, 18),
        _ => return None,
    })
}

pub(super) fn selected(d: &Data, sound: bool, id: u32) -> bool {
    let s = &d.settings;
    let i = (id & 255) as usize;
    if sound {
        return match id >> 8 {
            0..=3 => s.audible[(id >> 8) as usize],
            4 | 5 => d.speakers.enabled[i],
            7 => s.stop_voice,
            _ => false,
        };
    }
    match id >> 8 {
        0 => s.progressive,
        1 => s.punctuation,
        2 => s.choice_save,
        3 => s.help,
        4 => s.read_only_skip,
        5 => s.continue_skip,
        6 => s.auto,
        7 => s.continue_auto,
        9 => s.window_locked,
        10 => s.effects as usize == i,
        11 => s.confirm[i],
        12 => s.right_click as usize == i,
        _ => false,
    }
}

pub(super) fn change(d: &mut Data, sound: bool, id: u32, value: Option<u8>) {
    let s = &mut d.settings;
    let i = (id & 255) as usize;
    if sound {
        match id {
            0x400..=0x409 => d.speakers.enabled[i] = !d.speakers.enabled[i],
            0x500..=0x509 => {
                if let Some(v) = value {
                    d.speakers.volume[i] = v
                }
            }
            _ => s.change(true, id, value.unwrap_or(0), value.is_none()),
        }
    } else {
        // The same settings bank has a different group order in CONFIG00.
        let groups = [0u32, 1, 6, 7, 2, 5, 3, 4, 9, 8, 10, 11, 12];
        let Some(g) = groups.get((id >> 8) as usize) else {
            return;
        };
        s.change(
            false,
            (g << 8) | (id & 255),
            value.unwrap_or(0),
            value.is_none(),
        );
        if id == 1 {
            s.progressive = true;
        }
    }
}
