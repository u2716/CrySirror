// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{Error, Result as IoResult};

fn script(header: &[u8; 8], words: &[u32]) -> Script {
    let mut bytes = header.to_vec();
    let old = header.starts_with(b"SYS3087");
    let n = words.len() as u32;
    for v in [4, 0, 0, 0, 0, 0, if old { 20 } else { 28 }, 0, n, 0, n] {
        bytes.extend(v.to_le_bytes());
    }
    if !old {
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(n.to_le_bytes());
    }
    for v in words {
        bytes.extend(v.to_le_bytes());
    }
    Script::new(bytes).unwrap()
}

fn step(s: &mut State, words: &[u32]) -> Result<Output> {
    s.pc = 0;
    script(b"SYS3087 ", words).step(s)
}

#[test]
fn sys3087_modes_restart_or_ignore_and_survive_profile_roundtrip() -> Result<()> {
    let mut s = State::default();
    step(&mut s, &[0xbd, 9, 0])?;
    assert_eq!(s.ints[&LOCAL], 1);
    assert!(matches!(
        step(&mut s, &[0xb4, 0, 69, 0, 9])?,
        Output::ResetSfx(9)
    ));
    assert!(matches!(
        step(&mut s, &[0xba, 0, 9])?,
        Output::StartSfx(9, true)
    ));
    for mode in [1, 0, 0, 2] {
        assert!(matches!(
            step(&mut s, &[0xbb, 0, mode])?,
            Output::ReloadLegacySounds
        ));
        assert!(s.age.read.dirty);
        assert_eq!(s.age.sounds[&9], 69);
        step(&mut s, &[0xbd, 9, 0])?;
        assert_eq!(s.ints[&LOCAL], mode as i32);
        let out = step(&mut s, &[0xb5, 0, 9])?;
        if mode == 0 {
            assert!(matches!(out, Output::Continue));
        } else {
            assert!(matches!(out, Output::StartSfx(9, false)));
        }
    }
    s.age.read.dirty = false;
    assert!(matches!(
        step(&mut s, &[0xbb, 0, u32::MAX])?,
        Output::Continue
    ));
    assert!(!s.age.read.dirty);
    let saved = serde_json::to_vec(&s.age.read)?;
    let read: ReadDb = serde_json::from_slice(&saved)?;
    assert!(read.legacy.wave_out());
    assert!(step(&mut s, &[0xb4, 0, 18, 0, 10]).is_err());
    assert!(matches!(step(&mut s, &[0xb6, 0, 9])?, Output::ResetSfx(9)));
    assert!(s.age.sounds.is_empty());
    Ok(())
}

#[test]
fn sys3087_music_rebind_replays_track_even_after_one_shot() -> Result<()> {
    let mut s = State::default();
    assert!(!s.age.read.legacy.disc()); // never redirect a modern catalog
    step(&mut s, &[0xbe, 3, 1])?;
    assert_eq!(s.ints[&1], 1);
    step(&mut s, &[0xb9, 0, 2])?;
    assert_eq!(s.age.music.active, Some((2, false)));
    assert!(s.age.read.legacy.disc());
    step(&mut s, &[0xbc, 0, 0])?;
    assert_eq!(s.age.music.active, None);
    assert_eq!(s.age.music.retained, 2);
    step(&mut s, &[0xb7, 0, 15])?;
    assert_eq!(s.age.music.retained, 15);
    assert_eq!(s.age.music.active, None);
    step(&mut s, &[0xbe, 3, 1])?;
    assert_eq!(s.ints[&1], 0);
    for _ in 0..2 {
        assert!(matches!(step(&mut s, &[0xbc, 0, 1])?, Output::Music(true)));
        assert_eq!(s.age.music.active, Some((15, true)));
        step(&mut s, &[0xb9, 0, 0])?;
        assert_eq!(s.age.music.active, Some((15, false)));
    }
    step(&mut s, &[0xb8])?;
    step(&mut s, &[0xb7, 0, 0])?;
    assert_eq!(s.age.music.retained, 0);
    assert_eq!(s.age.music.active, None);
    step(&mut s, &[0xbc, 0, 2])?;
    step(&mut s, &[0xbe, 3, 1])?;
    assert_eq!(s.ints[&1], 2);
    assert!(s.age.read.legacy.midi());
    let p = script(b"SYS3087 ", &[0xbe, 3, 1, 0xbc, 0, 3]);
    s.pc = 3;
    assert!(p.step(&mut s).is_err());
    assert_eq!(s.pc, 3);
    assert!(s.age.read.legacy.midi());
    Ok(())
}

struct Files;
impl ClientStorage for Files {
    fn read(&self, path: &VfsPath) -> IoResult<Vec<u8>> {
        assert_eq!(path.mount(), Mount::Asset);
        match path.relative() {
            "DiscMusic/Track15.ogg" => Ok(b"test source 15".to_vec()),
            "op.mpg" => Ok(vec![0, 0, 1, 0xba]),
            _ => Err(Error::NotFound),
        }
    }
    fn list(&self, mount: Mount, _: &str) -> IoResult<Vec<String>> {
        assert_eq!(mount, Mount::Asset);
        Ok(vec!["op.mpg".into()])
    }
    fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> IoResult<()> {
        panic!()
    }
    fn remove(&self, _: &VfsPath) -> IoResult<()> {
        panic!()
    }
}

#[test]
fn sys3087_disc_numbers_and_missing_drive() -> Result<()> {
    assert!(disc_track(&Files, 1)?.is_none());
    assert!(disc_track(&Files, 2)?.is_none());
    assert_eq!(&*disc_track(&Files, 15)?.unwrap(), b"test source 15");
    Ok(())
}

#[test]
fn sys3_modal_movie_opening_and_seen_record_are_revision_specific() -> Result<()> {
    let mut bytes = vec![0u8; 80];
    bytes[..6].copy_from_slice(b"OP.MPG");
    bytes[72..76].copy_from_slice(&u32::MAX.to_le_bytes());
    let catalog = Catalog {
        bytes,
        save_header: vec![],
        archives: 0,
        count: 1,
        records: 0,
        opened: Default::default(),
        appends: Default::default(),
    };
    let mut s = State::default();
    for (header, by_name) in [
        (b"SYS3309 ", true),
        (b"SYS3321 ", true),
        (b"SYS3324 ", false),
        (b"SYS3335 ", false),
    ] {
        s.pc = 0;
        let Output::SurfaceMovie(spec) = script(header, &[0x1c0, 0, 0]).step(&mut s)? else {
            panic!()
        };
        assert!(spec.modal);
        assert_eq!(spec.slot, 2);
        assert_eq!(spec.flags, 0x20006);
        assert_eq!(spec.legacy_by_name, Some(by_name));
        if by_name {
            catalog.movie_by_name(&Files, spec.file)?;
        } else {
            catalog.movie(&Files, spec.file)?;
        }
        assert_eq!(catalog.opened.lock().unwrap().contains(&0), !by_name);
    }
    s.pc = 0;
    assert!(script(b"SYS4422 ", &[0x1c0, 0, 0]).step(&mut s).is_err());
    Ok(())
}

#[test]
fn sys4438_reset_key_jumps_clears_suspended_and_live_flat_and_stepped_targets() -> Result<()> {
    let mut s = State::default();
    let p = script(
        b"SYS4438 ",
        &[
            0xfb, 0, 1, 0, 0, 0x102, 0, 2, 0, 3, 0, 0, 0x103, 0, 4, 0x105, 0, 2, 0xfc, 0x100, 0x104,
        ],
    );
    for _ in 0..2 {
        for _ in 0..4 {
            p.step(&mut s)?;
        }
        let saved = Frame::take(&mut s);
        s.frames.push(saved);
        s.pc = 0;
    }
    for _ in 0..4 {
        p.step(&mut s)?;
    }
    assert_eq!(s.age.callbacks.table.len(), 2);
    assert!(s.frames.iter().all(|f| f.callbacks.table.len() == 2));
    assert_eq!(s.age.controller.steps, 4);
    s.age.register_script(31, 424);
    let cached = &mut s.age.slots.get_mut(&31).unwrap().callbacks;
    cached.table.insert(1, 3);
    cached.table.insert(72, 4);
    s.age.callbacks.boundary = Some(133);
    s.age.callbacks.window[1] = Some(4);
    s.age.callbacks.step = 3;
    s.age.callbacks.pending = 2;
    p.step(&mut s)?;
    assert_eq!(s.age.controller.steps, 0);
    assert!(s.frames.iter().all(|f| f.callbacks.table.is_empty()));
    assert!(s.age.callbacks.table.is_empty());
    assert!(s.age.slots[&31].callbacks.table.is_empty());
    assert_eq!(s.age.controller.repeat, 2);
    assert_eq!(s.age.callbacks.boundary, Some(133));
    assert_eq!(s.age.callbacks.window[1], Some(4));
    assert_eq!(s.age.callbacks.step, 3);
    p.step(&mut s)?;
    assert!(s.returns.is_empty());
    assert!(p.step(&mut s).is_err()); // 0x104 requires a fresh 0x103
    Ok(())
}

#[test]
fn sys4422_shared_annotation_marker_consumes_exactly_one_word() -> Result<()> {
    let p = script(b"SYS4422 ", &[0xaf, 0x1a8, 0x55, 3, 12, 0, 47]);
    let mut s = State::default();
    for pc in [1, 2] {
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert_eq!(s.pc, pc);
        assert!(s.ints.is_empty());
        assert!(!s.halted);
    }
    p.step(&mut s)?;
    assert_eq!(s.ints[&12], 47);
    Ok(())
}

#[test]
fn sys3087_address_text_follows_aliases_and_uses_normal_layout() -> Result<()> {
    let mut s = State::default();
    let mut p = script(
        b"SYS3087 ",
        &[
            0x70, 0, 0, 0, 600, 0, 60, 0, 0, 0, 0, 0x63, 12, 0, 3, 11, 0x7d, 0, 0, 12, 0, 0x55, 3,
            11, 0, 200, 0x7d, 0, 0, 3, 11, 0x61, 12, 0, 12, 0, 0, 1, 0x7d, 0, 0, 12, 0, 0x7d, 0, 0,
            9, 1, 0x7d, 0, 0, 0, 11,
        ],
    );
    p.bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    for _ in 0..8 {
        p.step(&mut s)?;
    }
    let layout = &s.scene.layouts[&1];
    assert_eq!(layout.runs.len(), 4);
    let addresses = layout
        .runs
        .iter()
        .map(|r| u32::from_str_radix(&r.text, 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(addresses[0], addresses[1]);
    assert_eq!(addresses[2], addresses[1] + 4);
    assert_ne!(addresses[3], addresses[0]);
    assert!(layout.runs[1].at[0] > layout.runs[0].at[0]);
    assert_eq!(s.ints[&11], 200);
    assert!(p.step(&mut s).is_err());
    Ok(())
}

#[test]
fn address_text_does_not_publish_a_host_pointer_or_a_cell_value() -> Result<()> {
    let p = script(b"SYS3087 ", &[0x7d, 0, 0, 9, 0]);
    let mut s = State::default();
    s.scene.layouts.insert(
        1,
        Layout {
            rect: [0, 0, 480, 60],
            ..Default::default()
        },
    );
    s.scene.glyph_ms = 15;
    s.put(LOCAL, -1)?;
    p.step(&mut s)?;
    let row = &s.scene.layouts[&1].runs[0];
    assert_eq!(row.visible, 0);
    assert_eq!(s.scene.revealing, Some((1, 0)));
    assert_ne!(row.text, "FFFFFFFF");
    let local = p.operand_address_text(&s, Arg(9, 0))?;
    assert_eq!(row.text, local);
    let global = p.operand_address_text(&s, Arg(3, 0))?;
    let string = p.operand_address_text(&s, Arg(5, 0))?;
    assert_ne!(local, global);
    assert_ne!(string, global);
    s.frames.push(Frame::default());
    assert_eq!(global, p.operand_address_text(&s, Arg(3, 0))?);
    assert_ne!(local, p.operand_address_text(&s, Arg(9, 0))?);
    assert!(p.operand_address_text(&s, Arg(9, 4)).is_err());
    s.age.slot = Some(31);
    let cached = p.operand_address_text(&s, Arg(9, 0))?;
    s.frames.push(Frame::default());
    assert_eq!(cached, p.operand_address_text(&s, Arg(9, 0))?);
    let parent = Frame::take(&mut s);
    s.frames.push(parent);
    assert_ne!(cached, p.operand_address_text(&s, Arg(9, 0))?);
    Ok(())
}
