// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::{AssetReader, MemoryAssetReader};
use crysirror_resource::{DecodeContext, io::read_all};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::Mutex,
};

fn pack(rows: &[&[u8]]) -> Vec<u8> {
    let mut b = (rows.len() as u32).to_le_bytes().to_vec();
    for row in rows {
        b.extend(row.iter().map(|v| v.rotate_right(4) ^ 10));
        b.push(10)
    }
    b
}

#[test]
fn line_boundaries_and_branch_destinations() -> Result<()> {
    let b = pack(&[b"\xa01", b"\x21abc", b"\x14hello", b"\x20"]);
    validate_start(&b)?;
    let program = Script::parse("start".into(), &b)?;
    assert_eq!(program.target(b"abc")?, 2);
    assert_eq!(program.lines[2], b"\x14hello");
    assert!(program.target(b"bad").is_err());
    for i in 0..b.len() {
        assert!(validate_start(&b[..i]).is_err());
    }
    assert!(validate_start(&pack(&[b"\x20"])).is_err());
    Ok(())
}
#[test]
fn variable_banks_and_signed_operations() -> Result<()> {
    let mut vars = Vars::default();
    vars.assign(b"\x01\x02$GLO001 254")?;
    vars.assign(b"\x02\x02$glo001 10")?;
    vars.assign(b"\x01\x01$tmp255 $GLO001")?;
    vars.reset(false);
    assert_eq!(vars.read(b"$tmp255")?, 0);
    assert_eq!(vars.read(b"$glo001")?, 255);
    assert_eq!(
        vars.branch(b"\x05\x02\x01$glo001 255 OK")?,
        Some((1, b"OK".as_slice()))
    );
    vars.assign(b"\x03\x02$glo001 300")?;
    assert_eq!(vars.read(b"$glo001")?, 0);
    assert!(vars.assign(b"\x01\x02$glo256 1").is_err());
    Ok(())
}
#[test]
fn title_hover_click_and_keyboard_use_native_labels() -> Result<()> {
    let b = b"\x02\x01,normal,hover 000000040020GO 000020040040END";
    let mut m = Menu::parse(0x25, b)?;
    let click = |y| InputFrame {
        pointer_x: 1,
        pointer_y: y,
        buttons_pressed: buttons::MOUSE_LEFT,
        ..Default::default()
    };
    assert_eq!(m.input(click(64)), None);
    assert_eq!(m.input(click(32)), Some(b"END".to_vec()));
    let mut m = Menu::parse(0x23, b"\x14\x02 \x14\x01A,ok \x14\x01B,back")?;
    let press = |b| InputFrame {
        buttons_pressed: b,
        ..Default::default()
    };
    assert_eq!(m.input(press(buttons::DOWN)), None);
    assert_eq!(m.input(press(buttons::ENTER)), Some(b"back".to_vec()));
    assert!(Menu::parse(0x25, &b[..14]).is_err());
    Ok(())
}
#[test]
fn indexed_pac_variants_preserve_slices() -> Result<()> {
    let fmt = crysirror_formats_arc::legacy_archive("tmrhiro/pac").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    for wide in [false, true] {
        let mut b = vec![
            1,
            0,
            3,
            if wide { 22 } else { 18 },
            0,
            0,
            0,
            b'F',
            b'o',
            b'o',
        ];
        b.extend(1u32.to_le_bytes());
        if wide {
            b.extend([0; 4]);
        }
        b.extend(3u32.to_le_bytes());
        b.extend(b"!abc");
        let open = |b: Vec<u8>| fmt.open(Arc::new(MemoryAssetReader(b.into())), &cx);
        let arc = open(b.clone())?;
        let entry = &arc.entries()[0];
        assert_eq!(entry.path, "Foo");
        assert_eq!(read_all(arc.open(entry.id, &cx)?.as_ref(), 3)?, b"abc");
        b.pop();
        assert!(open(b).is_err());
    }
    Ok(())
}
#[test]
fn grd_crop_alpha_and_bottom_up_scanlines() -> Result<()> {
    let mut b = vec![];
    for v in [0x102u16, 2, 2, 32, 1, 2, 0, 2] {
        b.extend(v.to_le_bytes())
    }
    for v in [3u32, 3, 2, 2] {
        b.extend(v.to_le_bytes())
    }
    b.extend([2, 125, 230, 2, 10, 20, 130, 40, 130, 60]);
    let mut registry = crysirror_image::DecoderRegistry::default();
    crysirror_formats_arc::register_images(&mut registry)?;
    let decode = |bytes: &[u8]| registry.decode_with("sprite.grd", bytes, None, None, None);
    let image = decode(&b)?;
    assert_eq!(
        image.rgba,
        [0, 0, 0, 0, 20, 40, 60, 230, 0, 0, 0, 0, 10, 40, 60, 125]
    );
    b[32] = 127;
    assert!(decode(&b).is_err());
    Ok(())
}

struct Volume(Mutex<File>, u64);
impl AssetReader for Volume {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.1)
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let mut f = self.0.lock().unwrap();
        f.seek(SeekFrom::Start(at))
            .and_then(|_| f.read(out))
            .map_err(|e| Error::Io(e.to_string()))
    }
}
#[test]
#[ignore = "requires a local TMRHIRO_GAME installation"]
fn native_volumes() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("TMRHIRO_GAME").context("TMRHIRO_GAME")?);
    let mut images = crysirror_image::DecoderRegistry::default();
    crysirror_formats_arc::register_images(&mut images)?;
    let cx = DecodeContext::new(ClientId(1));
    let mut ops = std::collections::BTreeSet::new();
    let mut count = 0;
    let mut silent = 0;
    let mut errors = vec![];
    for stem in ["srp", "grd", "se", "sse", "vic", "mus"] {
        let file = File::open(dir.join(format!("{stem}.pac")))?;
        let len = file.metadata()?.len();
        let fmt = crysirror_formats_arc::legacy_archive(if stem == "mus" {
            "tmrhiro/mus"
        } else {
            "tmrhiro/pac"
        })
        .unwrap();
        let arc = fmt.open(Arc::new(Volume(Mutex::new(file), len)), &cx)?;
        for entry in arc.entries() {
            let reader = arc.open(entry.id, &cx)?;
            let mut inspect = || -> Result<()> {
                match stem {
                    "srp" => {
                        let bytes = read_all(reader.as_ref(), 8 << 20)?;
                        if entry.path.eq_ignore_ascii_case("var") {
                            ensure!(bytes.starts_with(b"[CG]"), "unexpected VAR");
                        } else {
                            let s = Script::parse(entry.path.clone(), &bytes)?;
                            for row in s.lines {
                                if let Some(&op) = row.first() {
                                    ops.insert(op);
                                }
                            }
                        }
                    }
                    "grd" => {
                        let b = read_all(reader.as_ref(), 64 << 20)?;
                        images
                            .decode_with(&entry.path, &b, None, None, None)?
                            .validate()?;
                    }
                    _ => {
                        let mut source =
                            crysirror_audio::decoder::open_asset(reader.clone(), None)?;
                        let mut frames = [[0.; 2]; 256];
                        let n = source.read(&mut frames)?;
                        if n == 0 {
                            // Independently check the terminal Ogg page and its granule
                            // position before accepting an intentionally empty stream.
                            let mut end = [0; 29];
                            let offset = reader.len()?.checked_sub(29).context("missing EOS")?;
                            ensure!(
                                stem == "vic"
                                    && reader.read_at(offset, &mut end)? == 29
                                    && &end[..6] == b"OggS\0\x04"
                                    && end[6..14] == [0; 8]
                                    && end[26..] == [1, 1, 0],
                                "unexpected empty audio"
                            );
                            silent += 1;
                        }
                        ensure!(
                            frames[..n].iter().flatten().all(|f| f.is_finite()),
                            "invalid audio"
                        );
                    }
                }
                Ok(())
            };
            if let Err(e) = inspect() {
                errors.push(format!("{stem}/{}: {e:#}", entry.path));
            }
        }
        eprintln!("{stem}: {}", arc.entries().len());
        count += arc.entries().len();
    }
    eprintln!("entries {count}, empty voices {silent}, opcodes {:x?}", ops);
    ensure!(
        errors.is_empty(),
        "{} bad entries: {}",
        errors.len(),
        errors.join("; ")
    );
    Ok(())
}

#[test]
fn map_flags_keep_record_order_and_hit_regions() -> Result<()> {
    let mut vars = Vars::default();
    vars.enable_map();
    vars.conditional_assign(b"\x04\x02,$glo001,2 \x01\x02,$map000,0")?;
    vars.conditional_assign(b"\x03\x02,$glo001,2 \x01\x02,$map001,0")?;
    let lines = vec![
        b"\x31002\x15\x15040040,OFF".to_vec(),
        b"\x31002\x16\x160c00a0,ON".to_vec(),
    ];
    let (mut menu, n) = Menu::panel(0x2e, b"\x02\x16,base,day", &lines, &vars)?;
    assert_eq!((n, menu.len()), (2, 1));
    let click = |x, y| InputFrame {
        buttons_pressed: buttons::MOUSE_LEFT,
        pointer_x: x,
        pointer_y: y,
        ..Default::default()
    };
    assert_eq!(menu.input(click(64, 44)), None);
    assert_eq!(menu.input(click(190, 150)), Some(b"ON".to_vec()));
    assert!(Menu::panel(0x2e, b"\x02\x17,base,day", &lines, &vars).is_err());
    Ok(())
}
#[test]
fn tree_focus_expands_then_returns_a_leaf() -> Result<()> {
    let mut vars = Vars::default();
    vars.enable_map();
    vars.assign(b"\x01\x02$glo000 1")?;
    let lines = vec![
        b"\x31001\x15\x14\x14\x17,$glo000,Root,END".to_vec(),
        b"\x31001\x15\x15\x14\x14,$glo000,Leaf,GO".to_vec(),
    ];
    let (mut menu, _) = Menu::panel(0x2d, b"\x16,base", &lines, &vars)?;
    let button = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    assert_eq!(menu.input(button(buttons::ENTER)), None);
    assert_eq!(menu.input(button(buttons::ESCAPE)), None);
    assert_eq!(menu.input(button(buttons::ENTER)), None);
    assert_eq!(menu.input(button(buttons::ENTER)), Some(b"GO".to_vec()));
    Ok(())
}
#[test]
fn zoom_fade_and_quake_have_bounded_lifetimes() -> Result<()> {
    let m = effects::Motion::parse(0x4c, b"\x02\x04\x02\x0101f43e83e83e83e80c80c8064064logo")?;
    assert_eq!(m.sample(0), [-400, -300, 1600, 1200, 0]);
    assert_eq!(m.sample(250)[2], 1200);
    assert_eq!(m.sample(500), [0, 0, 800, 600, 255]);
    let quake = effects::Effect::parse(0x5c, &[2], 0)?;
    assert_eq!(quake.sample(0).unwrap().0, [0, -30]);
    assert!(quake.sample(600).is_none());
    let flash = effects::Effect::parse(0x5b, b"ffffff\x0200050001000a", 0)?;
    assert_eq!(flash.sample(50).unwrap().1, [255; 4]);
    assert!(flash.sample(160).is_none());
    Ok(())
}
#[test]
fn regular_slot_controls_wrap_and_cancel() {
    let mut p = slots::Picker::new(true, true);
    let press = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    assert_eq!(p.handle(press(buttons::UP)), None);
    assert_eq!(p.selected, 200);
    assert_eq!(p.handle(press(buttons::PAGE_DOWN)), None);
    assert_eq!(p.selected, 10);
    assert_eq!(p.handle(press(buttons::ENTER)), Some(true));
    assert_eq!(p.handle(press(buttons::ESCAPE)), Some(false));
}

#[test]
fn speaker_substitutions_and_image_choice_gates() -> Result<()> {
    let names = ["A＄β".into(), "B".into(), "C".into()];
    assert_eq!(dialog::substitute("＄α!＄γ-＄β", &names), "A＄β!C-B");
    let mut v = Vars::default();
    v.enable_map();
    v.assign(b"\x01\x02$map000 0")?;
    let mut m = Menu::parse(0x25, b"\x02\x01,base,hover 000000040020GO 000020040040END")?;
    m.apply_flags(&v)?;
    assert_eq!(m.len(), 1);
    assert_eq!(
        m.input(InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        }),
        Some(b"END".to_vec())
    );
    Ok(())
}

#[test]
fn reserved_yields_and_atlas_records_require_complete_fields() -> Result<()> {
    script::reserved(0xd4, b"\x01000000100100")?;
    assert!(script::reserved(0xd4, b"\x0100000010010").is_err());
    script::reserved(0x29, b"\x01\x01\x01,a,b,c,d,e,f,g,h")?;
    script::reserved(0x2b, b"\x01\x01\x01a,b,c 000000100100,go")?;
    let row = b"\x01\x01,normal,atlas 000000080040020040GO";
    let mut m = Menu::parse(0x26, row)?;
    assert_eq!(
        m.input(InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        }),
        Some(b"GO".to_vec())
    );
    assert!(Menu::parse(0x26, &row[..row.len() - 3]).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a local TMRHIRO_GAME installation"]
fn installed_menu_and_picture_operands() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("TMRHIRO_GAME").context("TMRHIRO_GAME")?);
    let file = File::open(dir.join("srp.pac"))?;
    let len = file.metadata()?.len();
    let cx = DecodeContext::new(ClientId(1));
    let arc = crysirror_formats_arc::legacy_archive("tmrhiro/pac")
        .unwrap()
        .open(Arc::new(Volume(Mutex::new(file), len)), &cx)?;
    let mut vars = Vars::default();
    vars.enable_map();
    let mut checked = 0;
    let mut failures = vec![];
    for entry in arc.entries() {
        if entry.path.eq_ignore_ascii_case("var") {
            continue;
        }
        let bytes = read_all(arc.open(entry.id, &cx)?.as_ref(), 8 << 20)?;
        let s = Script::parse(entry.path.clone(), &bytes)?;
        for (pc, row) in s.lines.iter().enumerate() {
            let Some((&op, b)) = row.split_first() else {
                continue;
            };
            let result = match op {
                0xc8 => Gallery::pictures(b, &Default::default(), &Default::default()).map(|_| ()),
                0xc9 => Gallery::scenes(b, &s.lines[pc + 1..], &Default::default()).map(|_| ()),
                0x23..=0x26 => Menu::parse(op, b).map(|_| ()),
                0x2e => Menu::panel(op, b, &s.lines[pc + 1..], &vars).map(|_| ()),
                0x32..=0x39 | 0x46 | 0x47 | 0x50 | 0x51 | 0x55 => {
                    Stage::new("test".into()).picture(op, b).map(|_| ())
                }
                0x3a..=0x3f | 0x48..=0x4c => effects::Motion::parse(op, b).map(|_| ()),
                0x5b | 0x5c => effects::Effect::parse(op, b, 0).map(|_| ()),
                _ => continue,
            };
            checked += 1;
            if let Err(e) = result {
                failures.push(format!("{}:{pc} {op:02x} {e}", entry.path));
            }
        }
    }
    ensure!(
        failures.is_empty(),
        "{} bad operands among {checked}: {:?}",
        failures.len(),
        &failures[..failures.len().min(6)]
    );
    eprintln!("checked {checked} menu, plane and effect operands");
    Ok(())
}

#[test]
fn gallery_respects_session_progress_and_page_labels() -> Result<()> {
    let b=b"\x03\x01\x02\x05,normal,focus,cover \x01000000040040,imgA,imgB \x02040000080040,NEXT \x03000000000000,EXIT";
    let mut g = Gallery::pictures(b, &Default::default(), &Default::default())?;
    let press = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    assert_eq!(g.len(), 1);
    assert!(
        matches!(g.input(press(buttons::ENTER),&mut Default::default(),0),Some(Action::Label(v)) if v==b"NEXT")
    );
    let seen = ["imga".to_string()].into_iter().collect();
    let mut g = Gallery::pictures(b, &seen, &Default::default())?;
    assert_eq!(g.len(), 2);
    assert!(
        g.input(press(buttons::ENTER), &mut Default::default(), 0)
            .is_none()
    );
    assert!(
        g.input(press(buttons::ESCAPE), &mut Default::default(), 0)
            .is_none()
    );
    assert!(
        matches!(g.input(press(buttons::ESCAPE),&mut Default::default(),0),Some(Action::Label(v)) if v==b"EXIT")
    );
    let rows = vec![
        b"\xca\x15\x15\x16 Scene chapter".to_vec(),
        b"\xca\x16020020030030 BACK".to_vec(),
        b"\x76".to_vec(),
    ];
    let (mut g, n) = Gallery::scenes(
        b"\x02003 a b c",
        &rows,
        &["chapter".to_string()].into_iter().collect(),
    )?;
    assert_eq!(n, 2);
    assert!(
        matches!(g.input(press(buttons::ENTER),&mut Default::default(),0),Some(Action::Replay(v)) if v=="chapter")
    );
    Ok(())
}

#[test]
fn glo_weight_and_stable_rank_follow_native_argument_order() -> Result<()> {
    let mut v = Vars::default();
    let weights = b"001002003";
    v.choose_global(0xd3, weights, 1)?;
    assert_eq!(v.read(b"$glo000")?, 0);
    v.assign(b"\x01\x02$glo002 40")?;
    v.choose_global(0xd3, weights, 1)?;
    assert_eq!(v.read(b"$glo000")?, 2);
    v.assign(b"\x01\x02$glo003 40")?;
    let mut seen = [false; 4];
    for seed in 0..100 {
        v.choose_global(0xd3, weights, seed)?;
        seen[v.read(b"$glo000")? as usize] = true;
    }
    assert_eq!(seen, [false, false, true, true]);
    v.assign(b"\x01\x02$glo001 100")?;
    for (rank, expected) in [0, 4, 1, 2, 3, 0].into_iter().enumerate() {
        v.assign(format!("\x01\x02$glo005 {rank}").as_bytes())?;
        v.choose_global(0xd5, b"005001002003004", 0)?;
        assert_eq!(v.read(b"$glo000")?, expected);
    }
    assert!(v.choose_global(0xd3, b"001002100", 1).is_err());
    Ok(())
}

#[test]
fn map_tiles_keep_flag_indices_and_atlas_source() -> Result<()> {
    let mut v = Vars::default();
    v.assign(b"\x01\x02$map001 1")?;
    let mut menu = Menu::buttons(
        b"\x02\x01,base,off,frame,hot \x01000000020020,first,A \x03020000040020,second,B",
        &v,
    )?;
    let mut stage = Stage::new("root".into());
    stage.menu(&menu)?;
    assert_eq!(stage.layers[&67]["paint"]["asset"], "root/grd/off");
    assert_eq!(stage.layers[&68]["paint"]["asset"], "root/grd/second");
    assert!((stage.layers[&65]["uv"][0].as_f64().unwrap() - 0.08).abs() < 1e-6);
    let click = |x| InputFrame {
        buttons_pressed: buttons::MOUSE_LEFT,
        pointer_x: x,
        pointer_y: 1,
        ..Default::default()
    };
    assert!(menu.input(click(10)).is_none());
    assert_eq!(menu.input(click(32)), Some(b"B".to_vec()));
    menu.consume_flag(&mut v);
    assert_eq!(v.read(b"$map001")?, 0);
    Ok(())
}

#[test]
fn alternate_background_switches_only_its_sys_slot() -> Result<()> {
    let mut stage = Stage::new("root".into());
    let mut v = Vars::default();
    stage.image(2, "sprite", [0, 0, 800, 600]);
    stage.variant(b"002\x02\x01 day night", &v)?;
    assert!(!stage.layers.contains_key(&2));
    assert_eq!(stage.layers[&1]["paint"]["asset"], "root/grd/day");
    stage.switch_variant(&mut v, 1);
    assert_eq!(stage.layers[&1]["paint"]["asset"], "root/grd/day");
    stage.switch_variant(&mut v, 2);
    assert_eq!(v.read(b"$sys121")?, 1);
    assert_eq!(stage.layers[&1]["paint"]["asset"], "root/grd/night");
    stage.variant(b"002\x02\x01 null null", &v)?;
    stage.switch_variant(&mut v, 2);
    assert_eq!(stage.layers[&1]["paint"]["asset"], "root/grd/night");
    Ok(())
}

#[test]
fn capture_and_sequence_sample_native_times_and_geometry() -> Result<()> {
    let mut stage = Stage::new("root".into());
    let region = Region::parse(b"\x02006444c4b000a0140640320c8")?;
    region.show(&mut stage, "capture", 0);
    assert!(!stage.layers.contains_key(&11));
    region.show(&mut stage, "capture", 50);
    assert_eq!(stage.layers[&11]["rect"], json!([30, 97, 150, 75]));
    assert!((127..=128).contains(&stage.layers[&11]["opacity"].as_u64().unwrap()));
    region.show(&mut stage, "capture", 100);
    assert_eq!(stage.layers[&11]["rect"], json!([50, 175, 200, 100]));
    assert_eq!(stage.layers[&11]["opacity"], 255);
    assert!(Region::parse(b"\x0100103e83e831f001064064064").is_err());
    let seq = Sequence::parse(b"003028014Run%03d")?;
    assert_eq!(seq.frames, ["run001", "run002", "run003"]);
    assert!(!seq.show(&mut stage, 0, 10));
    assert_eq!(stage.layers[&62]["rect"], json!([0, 580, 40, 20]));
    assert!(!seq.show(&mut stage, 29, 10));
    assert_eq!(stage.layers[&62]["paint"]["asset"], "root/grd/run003");
    assert!(seq.show(&mut stage, 30, 10));
    assert!(!stage.layers.contains_key(&62));
    assert!(Sequence::parse(b"001010010bad%s").is_err());
    Ok(())
}

#[test]
fn scene_controls_edit_save_reload_and_play_independent_lists() -> Result<()> {
    let mut rows = vec![
        b"\xca\x15\x15\x15 Intro chapter".to_vec(),
        b"\xca\x19\x1e\x19\x161f401401401401e00000001e".to_vec(),
    ];
    for (i, id) in [1, 2, 10, 11, 12].into_iter().enumerate() {
        let x = 20 + 100 * i;
        let mut row = vec![0xca, 24, id + 20];
        row.extend_from_slice(format!("{x:03x}1c2{:03x}1e0", x + 80).as_bytes());
        rows.push(row);
    }
    let seen = ["chapter".to_owned()].into_iter().collect();
    let (mut page, n) = Gallery::scenes(b"\x01007 a b c", &rows, &seen)?;
    assert_eq!(n, 7);
    let mut lists = playlist::Lists::default();
    let click = |x, y| InputFrame {
        buttons_pressed: buttons::MOUSE_LEFT,
        pointer_x: x,
        pointer_y: y,
        ..Default::default()
    };
    page.input(click(505, 55), &mut lists, 0);
    assert_eq!(lists.selected, 5);
    page.input(click(146, 135), &mut lists, 0);
    assert!(
        matches!(page.input(click(25,460),&mut lists,0),Some(Action::Replay(name)) if name=="chapter")
    );
    for _ in 0..26 {
        page.input(click(125, 460), &mut lists, 0);
    }
    assert_eq!(lists.current().len(), 25);
    page.input(click(620, 130), &mut lists, 0);
    page.input(click(325, 460), &mut lists, 0);
    assert_eq!(lists.current().len(), 24);
    let raw = lists.encode()?;
    assert_eq!(&raw[9000..9006], b"Intro\0");
    assert_eq!(&raw[9040..9048], b"chapter\0");
    let loaded = playlist::Lists::read(&raw)?;
    assert_eq!(loaded.entries, lists.entries);
    assert!(playlist::Lists::read(&raw[..17999]).is_err());
    assert!(matches!(
        page.input(click(225, 460), &mut lists, 0),
        Some(Action::PlayList)
    ));
    page.input(click(425, 460), &mut lists, 0);
    assert!(lists.current().is_empty());
    assert!(page.input(click(225, 460), &mut lists, 0).is_none());
    Ok(())
}

#[test]
fn scene_group_is_a_caption_and_double_click_appends_once() -> Result<()> {
    let lines = vec![
        b"\xca\x1a\x15\x15\x16 Group locked chapter".to_vec(),
        b"\xca\x15\x15\x16 Scene chapter".to_vec(),
        b"\xca\x18\x16014064050085".to_vec(),
    ];
    let seen = ["chapter".to_owned()].into_iter().collect();
    let (mut page, _) = Gallery::scenes(b"\x01003 a b c", &lines, &seen)?;
    let mut lists = playlist::Lists::default();
    let mut stage = Stage::new("root".into());
    stage.gallery(&page)?;
    assert_eq!(page.len(), 2);
    assert!(stage.layers.values().any(|l| l["paint"]["text"] == "Group"));
    for (time, y) in [(100, 130), (200, 130), (300, 150), (475, 150)] {
        assert!(
            page.input(
                InputFrame {
                    buttons_pressed: buttons::MOUSE_LEFT,
                    pointer_x: 145,
                    pointer_y: y,
                    ..Default::default()
                },
                &mut lists,
                time
            )
            .is_none()
        );
    }
    assert_eq!(
        lists.current(),
        &[("Scene".to_owned(), "chapter".to_owned())]
    );
    Ok(())
}

#[test]
fn movie_filenames_stay_in_the_asset_mount() -> Result<()> {
    use stage::media::movie_path;
    assert_eq!(
        movie_path(br".\movie\next.avi")?.relative(),
        "movie/next.avi"
    );
    for invalid in [
        br"..\escape.avi".as_slice(),
        br"C:\intro.avi",
        br"\\host\movie",
    ] {
        assert!(movie_path(invalid).is_err());
    }
    Ok(())
}

#[test]
fn c8_script_and_music_buttons_use_different_progress_rules() -> Result<()> {
    let mut b =
        b"\x02\x02\x02\x05,normal,focus,cover \x01000000040040,chapter \x03000000000000,EXIT"
            .to_vec();
    let played = ["chapter".to_owned()].into_iter().collect();
    let mut lists = playlist::Lists::default();
    let enter = InputFrame {
        buttons_pressed: buttons::ENTER,
        ..Default::default()
    };
    let mut g = Gallery::pictures(&b, &played, &Default::default())?;
    assert_eq!(g.len(), 0);
    assert!(g.input(enter, &mut lists, 0).is_none());
    let mut g = Gallery::pictures(&b, &Default::default(), &played)?;
    assert!(matches!(g.input(enter,&mut lists,0),Some(Action::Scene(s)) if s=="chapter"));
    b[1] = 3;
    let mut g = Gallery::pictures(&b, &Default::default(), &Default::default())?;
    assert!(matches!(g.input(enter,&mut lists,0),Some(Action::Music(n)) if n==b"chapter"));
    Ok(())
}
