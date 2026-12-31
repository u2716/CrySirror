// SPDX-License-Identifier: MPL-2.0
use super::*;

fn script(rev: &[u8; 8], code: &[u32]) -> Script {
    let n = code.len() as u32;
    let mut bytes = rev.to_vec();
    for v in [8, 0, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n]
        .into_iter()
        .chain(code.iter().copied())
    {
        bytes.extend(v.to_le_bytes());
    }
    Script::new(bytes).unwrap()
}

#[test]
fn clear_array_only_removes_written_cells_in_checked_bank() -> Result<()> {
    let mut s = State::default();
    let clear = |s: &mut State, kind, start, count| {
        s.pc = 0;
        script(b"SYS4415 ", &[0x6c, kind, start, 0, count]).step(s)
    };
    for key in [0, 1, 262144, 262145, LOCAL | 1, LOCAL | 7] {
        s.put(key, 42)?;
    }
    clear(&mut s, 3, 1, 0)?;
    assert_eq!(s.ints[&1], 42);
    clear(&mut s, 3, 1, 262144)?;
    clear(&mut s, 3, 262146, 262144)?;
    assert_eq!(s.ints.len(), 4);
    let p = script(b"SYS4415 ", &[1]);
    assert_eq!(p.num(&s, Arg(3, 1))?, 0);
    assert_eq!(p.num(&s, Arg(3, 262144))?, 0);
    assert_eq!(s.ints[&0], 42);
    assert_eq!(s.ints[&262145], 42);
    assert!(clear(&mut s, 9, 1, 8).is_err());
    assert_eq!(s.ints[&(LOCAL | 1)], 42);
    clear(&mut s, 9, 1, 7)?;
    assert_eq!(s.ints.len(), 2);
    Ok(())
}

// Independent of play. Compare the actual decoder boundaries against all
// three embedded tables before counting instructions in the retail corpus.
#[test]
#[ignore = "requires the retail S4IC415 installation in AGE_ZERO_ROOT"]
fn zero_retail_script_boundaries() -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let root =
        std::path::PathBuf::from(std::env::var_os("AGE_ZERO_ROOT").context("AGE_ZERO_ROOT")?);
    let ini = std::fs::read(root.join("sys4ini.bin"))?;
    ensure!(ini.starts_with(b"S4IC415"), "wrong catalog revision");
    let catalog = Catalog::parse(&ini)?;
    let mut archives = BTreeMap::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut modules = 0;
    let mut total = 0;
    for id in 0..catalog.count {
        let start = catalog.records + id as usize * 80;
        if matches!(&catalog.bytes[start..start + 2], [0, _] | [b'@', 0]) {
            continue;
        }
        let (archive, offset, size) = catalog.locate(id)?;
        let name = archive.to_ascii_uppercase();
        ensure!(
            (1..=9).any(|n| name == format!("DATA{n}.ALF")),
            "unexpected archive"
        );
        let file = match archives.entry(name) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let f = std::fs::File::open(root.join(entry.key()))?;
                entry.insert(f)
            }
        };
        file.seek(SeekFrom::Start(offset.into()))?;
        let mut magic = [0; 8];
        if size < 8 {
            continue;
        }
        file.read_exact(&mut magic)?;
        if !magic.starts_with(b"SYS4") {
            continue;
        }
        ensure!(
            magic.starts_with(b"SYS4415") && size <= 64 << 20,
            "bad module {id}"
        );
        let mut data = vec![0; size as usize];
        data[..8].copy_from_slice(&magic);
        file.read_exact(&mut data[8..])?;
        let script = Script::new(data)?;
        if id == 17823 {
            assert_eq!(catalog.member_name(id)?, "FIELD.BIN");
            exercise_field_exports(&script, &catalog)?;
        }
        let mut pc = 0;
        let mut end = script.end;
        let mut hits = [0; 3];
        while pc < end {
            let pos = 60 + pc as usize * 4;
            let op = word(&script.bytes, pos)?;
            let argc = Script::instruction_arity(op).with_context(|| format!("{id} at {pc}"))?;
            ids.insert(op);
            total += 1;
            for (j, marker) in [0x71, 3, 0x8f].into_iter().enumerate() {
                if op == marker {
                    let table = word(&script.bytes, 40 + 8 * j)? as usize;
                    assert_eq!(
                        word(&script.bytes, 60 + 4 * (table + hits[j]))?,
                        pc,
                        "module {id}"
                    );
                    hits[j] += 1;
                }
            }
            for i in 0..argc as usize {
                let at = pos + 4 + i * 8;
                if word(&script.bytes, at)? == 2 || (op == 0x64 && i == 1) {
                    end = end.min(word(&script.bytes, at + 4)?);
                }
            }
            pc += 1 + 2 * argc;
        }
        assert_eq!(pc, end, "module {id}");
        for (j, count) in hits.into_iter().enumerate() {
            assert_eq!(
                count,
                word(&script.bytes, 36 + 8 * j)? as usize,
                "module {id}"
            );
        }
        modules += 1;
    }
    assert_eq!((modules, total, ids.len()), (1251, 1_665_495, 245));
    Ok(())
}

// Execute the real 415 call sites with a controlled map in their argument
// banks. This checks the DLL boundary independently of reaching FIELD in play.
fn exercise_field_exports(script: &Script, catalog: &Catalog) -> Result<()> {
    let mut s = State::default();
    let Output::AgeModule(file) = script.step(&mut s)? else {
        panic!("missing module load")
    };
    s.age.agerc.load(&catalog.member_name(file)?)?;
    for _ in 0..17 {
        assert!(matches!(script.step(&mut s)?, Output::Continue));
    }
    assert_eq!(s.pc, 88);
    let args = LOCAL | 20665;
    let write = |s: &mut State, base: u32, values: &[i32]| -> Result<()> {
        for (i, &v) in values.iter().enumerate() {
            s.put(base + i as u32, v)?;
        }
        Ok(())
    };
    write(&mut s, args, &[1, 1, 2])?;
    write(&mut s, 809541, &[7, 7])?;
    write(&mut s, 829541, &[1, 18])?;
    s.put(809341, 2)?;
    s.put(849541, 1)?;
    for (x, y, n) in [(850141, 860141, 850041), (872141, 882141, 871942)] {
        write(&mut s, x, &[2, 15, 15, 2])?;
        write(&mut s, y, &[2, 2, 15, 15])?;
        s.put(n, 4)?;
    }
    s.put(849941, 37)?;
    s.pc = 3962;
    for _ in 0..13 {
        assert!(matches!(script.step(&mut s)?, Output::Continue));
    }
    assert_eq!(s.pc, 4131);
    write(&mut s, args, &[6, 9])?;
    for (pc, result, expected) in [(5884, 12662, 37), (5949, 808876, 1)] {
        s.pc = pc;
        script.step(&mut s)?;
        assert_eq!(s.ints[&result], expected);
    }
    for (set, find) in [(6835, 6868), (7941, 7974)] {
        s.pc = set;
        write(&mut s, args, &[3, 10, 12, 10, 1])?;
        script.step(&mut s)?;
        s.pc = find;
        write(&mut s, args, &[0, 0, 0, 0, 0, 0, 0, 99])?;
        script.step(&mut s)?;
        assert_eq!(s.ints[&(LOCAL | 622)], 1);
        let output: Vec<_> = (0..8).map(|i| s.ints[&(args + i)]).collect();
        assert_eq!(output, [0, 0, 7, 10, 7, 10, 0, 99]);
    }
    Ok(())
}

fn catalog(force: bool) -> Catalog {
    let mut bytes = vec![0; 160];
    let name = b"callback_window.bin";
    bytes[80..80 + name.len()].copy_from_slice(name);
    if force {
        let settings = b"FORCESCREEN\x001\x00";
        for n in [0, settings.len() as u32, 1] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(settings);
    }
    Catalog {
        save_header: vec![0; 0x12c],
        opened: Default::default(),
        appends: Default::default(),
        bytes,
        archives: 1,
        count: 2,
        records: 0,
    }
}

#[test]
fn mapped_minimap_batches_fills_and_overwrites_intervening_texture_writes() -> Result<()> {
    const SLOT: u32 = 0x4c;
    let script = script(
        b"SYS4485 ",
        &[
            0x262,
            0,
            SLOT,
            0x20b,
            0,
            SLOT,
            0,
            1,
            0,
            0,
            0,
            1,
            0,
            1,
            0,
            127,
            0,
            0x123456,
            0x20b,
            0,
            SLOT,
            0,
            0,
            0,
            0,
            0,
            1,
            0,
            1,
            0,
            u32::MAX,
            0,
            0x111213,
            0x263,
            0,
            SLOT,
        ],
    );
    let mut s = State::default();
    let mut image = Bitmap {
        size: [3, 1],
        rgba: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].into(),
    };
    assert!(matches!(script.step(&mut s)?, Output::AgeLock(SLOT, true)));
    let mut stage = Staging::default();
    assert!(stage.map_pixels(SLOT, true, Some(&image))?.is_none());
    let Output::Fill(slot, rect) = script.step(&mut s)? else {
        panic!()
    };
    for _ in 0..300 {
        assert!(stage.fill(slot, rect, None));
    }
    let Output::AgeKeepAlpha(slot, rect) = script.step(&mut s)? else {
        panic!()
    };
    assert!(stage.keep_alpha(slot, rect, None, Some(&image))?.is_none());
    assert_eq!(&*image.rgba, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    image.fill([0, 0, 3, 1, -1], None);
    assert!(matches!(script.step(&mut s)?, Output::AgeLock(SLOT, false)));
    let result = stage.map_pixels(SLOT, false, Some(&image))?.unwrap();
    assert_eq!(
        &*result.rgba,
        &[17, 18, 19, 4, 18, 52, 86, 127, 9, 10, 11, 12]
    );
    assert!(stage.is_empty());
    assert_eq!(s.pc, 36);
    Ok(())
}
#[test]
fn lock_empty_slots_and_keep_alpha_clipping() -> Result<()> {
    let mut stage = Staging::default();
    for lock in [true, false] {
        assert!(stage.map_pixels(33, lock, None)?.is_none());
    }
    let image = Bitmap {
        size: [2, 1],
        rgba: vec![1, 2, 3, 4, 5, 6, 7, 8].into(),
    };
    let result = stage
        .keep_alpha(
            33,
            [-1, -2, 6, 4, 0x556677],
            Some([1, 0, 1, 1]),
            Some(&image),
        )?
        .unwrap();
    assert_eq!(&*result.rgba, &[1, 2, 3, 4, 85, 102, 119, 8]);
    stage.map_pixels(33, true, Some(&image))?;
    stage.release(33);
    assert!(!stage.fill(33, [0, 0, 1, 1, -1], None));
    assert!(
        script(b"SYS4482 ", &[0x262, 0, 33])
            .step(&mut State::default())
            .is_err()
    );
    Ok(())
}
#[test]
fn screen_switch_enters_child_once_and_restores_local_frame() -> Result<()> {
    let mut s = State::default();
    s.ints.insert(LOCAL, 42);
    let dir = catalog(false);
    let p = script(b"SYS4422 ", &[0x2cf, 0, 0, 0x2cf, 0, 1, 0x2cf, 0, 9]);
    assert!(matches!(p.step(&mut s)?, Output::AgeScreen(true)));
    let mut requests = vec![];
    assert!(Display::switch_screen(
        &mut s,
        &dir,
        Some(false),
        true,
        || {
            requests.push(true);
            Ok(())
        }
    )?);
    assert_eq!((s.module, s.pc), (1, 0));
    assert!(!s.ints.contains_key(&LOCAL));
    assert!(s.age.effective_fullscreen(Some(false)));
    assert!(!Display::switch_screen(
        &mut s,
        &dir,
        Some(false),
        true,
        || panic!()
    )?);
    assert!(s.age.effective_fullscreen(Some(true)));
    script(b"SYS4422 ", &[2]).step(&mut s)?;
    assert_eq!((s.module, s.pc, s.ints[&LOCAL]), (0, 3, 42));
    assert!(matches!(p.step(&mut s)?, Output::AgeScreen(false)));
    assert!(Display::switch_screen(
        &mut s,
        &dir,
        Some(true),
        false,
        || {
            requests.push(false);
            Ok(())
        }
    )?);
    script(b"SYS4422 ", &[2]).step(&mut s)?;
    assert!(matches!(p.step(&mut s)?, Output::Continue));
    assert_eq!(requests, [true, false]);
    Ok(())
}
#[test]
fn forced_window_and_rejected_host_switch_do_not_run_callback() -> Result<()> {
    let mut s = State::default();
    assert!(!Display::switch_screen(
        &mut s,
        &catalog(true),
        Some(false),
        true,
        || panic!()
    )?);
    assert!(
        Display::switch_screen(&mut s, &catalog(false), Some(false), true, || bail!(
            "device refused"
        ))
        .is_err()
    );
    assert!(s.frames.is_empty());
    assert_eq!(s.age.screen_mode, None);
    Ok(())
}

#[test]
fn display_picture_survives_windowed_mode_without_becoming_a_game_layer() -> Result<()> {
    let p = script(
        b"SYS4446 ",
        &[0x25a, 0, 0xab123456, 0x25b, 0, 0x4a0c, 0x25a, 0, 0x010203],
    );
    let mut s = State::default();
    assert!(matches!(p.step(&mut s)?, Output::AgeBackground));
    let before = s.scene.layers([800, 600]);
    assert_eq!(
        before[&89999]["paint"]["color"],
        serde_json::json!([18, 52, 86, 255])
    );
    assert_eq!(before[&89999]["rect"], serde_json::json!([0, 0, 800, 600]));
    assert!(matches!(p.step(&mut s)?, Output::AgeBackground));
    assert_eq!(s.pc, 6);
    assert_eq!(s.scene.layers([800, 600]), before);
    assert!(s.age.sources.is_empty() && s.age.rasters.is_empty());
    let restored: Background = serde_json::from_slice(&serde_json::to_vec(&s.age.background)?)?;
    assert_eq!(restored.for_display(false), Background::Unset);
    assert_eq!(restored.for_display(true), Background::Picture(0x4a0c));
    assert!(matches!(p.step(&mut s)?, Output::AgeBackground));
    assert_eq!(s.pc, 9);
    assert_eq!(
        s.age.background.for_display(true),
        Background::Solid([1, 2, 3])
    );
    assert_eq!(s.scene.backdrop, Some([1, 2, 3, 255]));
    Ok(())
}

#[test]
fn restart_keeps_the_display_selection_separate_from_scene_resources() -> Result<()> {
    let p = script(b"SYS4433 ", &[0x25b, 0, 0x4a0c, 9]);
    let mut s = State::default();
    assert!(matches!(p.step(&mut s)?, Output::AgeBackground));
    assert!(matches!(p.step(&mut s)?, Output::Restart));
    assert_eq!(s.age.background, Background::Picture(0x4a0c));
    assert!(s.scene.layers([800, 600]).is_empty());
    Ok(())
}

#[test]
fn display_picture_bmp_and_agf_keep_row_order_padding_and_colour() -> Result<()> {
    use crysirror_image::bmp_encode::{BmpDepth, encode_bmp};
    let expected = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let bmp = encode_bmp(2, 2, &expected, BmpDepth::Bgr24)?;
    let mut agf = b"ACGF".to_vec();
    agf.extend(1u32.to_le_bytes());
    agf.extend(0u32.to_le_bytes());
    let mut info = [0u8; 56];
    info[20..24].copy_from_slice(&2u32.to_le_bytes());
    info[24..28].copy_from_slice(&2u32.to_le_bytes());
    info[28..32].copy_from_slice(&(24u32 << 16).to_le_bytes());
    let pixels = [255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0];
    for section in [&info[..], &pixels[..]] {
        let n = section.len() as u32;
        for field in [n, 0, n] {
            agf.extend(field.to_le_bytes());
        }
        agf.extend_from_slice(section);
    }
    for data in [&bmp, &agf] {
        let image = Background::decode(data)?;
        assert_eq!(image.size, [2, 2]);
        assert_eq!(&*image.rgba, &expected);
        assert!(Background::decode(&data[..12]).is_err());
    }
    // The non-BMP path looks at the type and reserved word, not the tag.
    agf[..4].copy_from_slice(b"TEST");
    assert_eq!(&*crate::agf::decode(&agf)?.rgba, &expected);
    agf[8] = 1;
    assert!(crate::agf::decode(&agf).is_err());
    agf[8] = 0;
    agf[4] = 2;
    assert!(crate::agf::decode(&agf).is_err());
    let mut bad_depth = bmp;
    bad_depth[28] = 16;
    assert!(crate::agf::decode(&bad_depth).is_err());
    assert!(Background::decode(b"no picture").is_err());
    Ok(())
}

#[test]
fn screen_control_ignores_other_operands_and_preserves_pending_request() -> Result<()> {
    let mut s = State::default();
    s.age.screen_mode = Some(true);
    let p = script(b"SYS4433 ", &[0x2cf, 0, 2, 0x2cf, 0, u32::MAX]);
    for pc in [3, 6] {
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        assert_eq!(s.pc, pc);
        assert!(s.frames.is_empty());
        assert_eq!(s.age.screen_mode, Some(true));
    }
    Ok(())
}
#[test]
fn window_callback_respects_446_selector_order_and_raw_names() -> Result<()> {
    let mut dir = catalog(false);
    dir.save_header[..7].copy_from_slice(b"S4IC446");
    dir.appends.insert(7, catalog(false));
    dir.appends.insert(3, catalog(false));
    let mut prefixed = catalog(false);
    let name = b"$1$CALLBACK_WINDOW.BIN";
    prefixed.bytes[80..80 + name.len()].copy_from_slice(name);
    dir.appends.insert(1, prefixed);
    assert_eq!(dir.screen_callback(), Some(1));
    dir.bytes[80] = 0;
    dir.save_header[6] = b'5';
    assert_eq!(dir.screen_callback(), None);
    dir.save_header[6] = b'6';
    let mut s = State::default();
    assert!(Display::switch_screen(
        &mut s,
        &dir,
        Some(false),
        true,
        || Ok(())
    )?);
    assert_eq!(s.module, 0x03000001);
    assert_eq!(dir.member_name(s.module)?, "callback_window.bin");
    assert_eq!(s.frames.len(), 1);
    Ok(())
}
