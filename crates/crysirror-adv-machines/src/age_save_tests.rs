// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{Error, Result as IoResult};
use std::sync::Mutex;

#[derive(Default)]
struct Memory(Mutex<BTreeMap<VfsPath, Vec<u8>>>);
impl ClientStorage for Memory {
    fn read(&self, path: &VfsPath) -> IoResult<Vec<u8>> {
        self.0
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or(Error::NotFound)
    }
    fn write_atomic(&self, path: &VfsPath, data: &[u8]) -> IoResult<()> {
        assert_eq!(path.mount(), Mount::Save);
        assert!(path.relative().starts_with("age-"));
        self.0.lock().unwrap().insert(path.clone(), data.to_owned());
        Ok(())
    }
    fn remove(&self, path: &VfsPath) -> IoResult<()> {
        assert_eq!(path.mount(), Mount::Save);
        self.0.lock().unwrap().remove(path).ok_or(Error::NotFound)?;
        Ok(())
    }
    fn list(&self, mount: Mount, _: &str) -> IoResult<Vec<String>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .keys()
            .filter(|p| p.mount() == mount)
            .map(|p| p.relative().to_owned())
            .collect())
    }
}
fn dir(version: u32) -> Catalog {
    let mut header = vec![0u8; 0x12c];
    header[..12].copy_from_slice(b"S4IC422Btest");
    for p in [0xf0, 0xf4, 0xf8] {
        header[p..p + 4].copy_from_slice(&16u32.to_le_bytes());
    }
    let mut bytes = vec![0u8; 80 * 4];
    for (i, name) in ["SYSTEM4.BIN", "CHILD.BIN", "CALLBACK_LOAD.BIN", "SLOT.DAT"]
        .iter()
        .enumerate()
    {
        let p = 80 * i;
        bytes[p..p + name.len()].copy_from_slice(name.as_bytes());
        bytes[p + 72..p + 76].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    let text = format!("SAVEVERSION\0{version}\0");
    bytes.extend(0u32.to_le_bytes());
    bytes.extend((text.len() as u32).to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(text.as_bytes());
    Catalog {
        bytes,
        save_header: header,
        opened: Default::default(),
        appends: Default::default(),
        archives: 1,
        count: 4,
        records: 0,
    }
}
fn script(code: &[u32], tables: [&[u32]; 3]) -> Script {
    let mut bytes = b"SYS4422B".to_vec();
    for v in [4u32, 1, 2, 0, 0, 0, 28] {
        bytes.extend(v.to_le_bytes());
    }
    let mut pc = code.len() as u32;
    for table in tables {
        bytes.extend((table.len() as u32).to_le_bytes());
        bytes.extend(pc.to_le_bytes());
        pc += table.len() as u32;
    }
    for v in code.iter().chain(tables.into_iter().flatten()) {
        bytes.extend(v.to_le_bytes());
    }
    Script::new(bytes).unwrap()
}
fn step(s: &mut State, code: &[u32]) -> Output {
    s.pc = 0;
    script(code, [&[]; 3]).step(s).unwrap()
}
fn io(
    s: &mut State,
    fs: &Memory,
    dir: &Catalog,
    code: &[u32],
    bitmap: Option<agf::Bitmap>,
) -> Completed {
    let Output::AgeSave(Request::Disk(job)) = step(s, code) else {
        panic!("expected disk operation")
    };
    let capture = job.capture(s, dir).unwrap();
    job.execute(fs, dir, capture, bitmap).unwrap()
}
fn path(name: &str) -> VfsPath {
    VfsPath::new(Mount::Save, name).unwrap()
}

#[test]
fn age_save_diagnostic_keeps_text_until_ack_and_formats_coordinates() {
    let mut s = State::default();
    s.strings.insert(3, "値=".into());
    for part in [
        [0x1b2, 5, 3],
        [0x1b2, 0, (-3i32) as u32],
        [0x1b2, 1, 1.25f32.to_bits()],
    ] {
        step(&mut s, &part);
    }
    step(&mut s, &[0x1b3]);
    let p = script(&[0x1a8, 0x1b4, 0x1b3], [&[]; 3]);
    assert!(matches!(
        p.step(&mut s),
        Ok(Output::AgeSave(Request::Diagnostic(1)))
    ));
    assert_eq!(
        s.age.saves.message("SYSTEM4.BIN", 1, 2),
        "値=-31.250000\r\n\n\nデバック情報：\nFILE=SYSTEM4.BIN ADDRESS=1 LINE=-1 COMMAND=-(436) DEPTH=2\n"
    );
    assert!(!s.age.saves.diagnostic.is_empty());
    s.age.saves.dismissed();
    p.step(&mut s).unwrap();
    assert_eq!(s.age.saves.diagnostic, "\r\n");
    step(&mut s, &[9]);
    assert_eq!(s.age.saves.diagnostic, "\r\n");
}
#[test]
fn age_save_seen_only_after_successful_open_and_version_gate() {
    let fs = Memory::default();
    let mut catalog = dir(310);
    let mut opened = BTreeSet::new();
    assert!(catalog.read_member(&fs, 0).is_err());
    assert!(!catalog.drain_opened(&mut opened).unwrap());
    fs.0.lock().unwrap().insert(
        VfsPath::new(Mount::Asset, "SYSTEM4.BIN").unwrap(),
        vec![0; 4],
    );
    catalog.read_member(&fs, 0).unwrap();
    assert!(catalog.drain_opened(&mut opened).unwrap());
    assert!(catalog.seen(&opened, 0).unwrap());
    assert!(!catalog.seen(&opened, 1).unwrap());
    catalog.appends.insert(1, dir(310));
    catalog.read_member(&fs, 1 << 24).unwrap();
    catalog.drain_opened(&mut opened).unwrap();
    assert!(catalog.seen(&opened, 1 << 24).unwrap());
    let mut old = dir(300);
    old.appends = catalog.appends;
    assert!(!old.seen(&opened, 1 << 24).unwrap());
    assert!(matches!(
        step(&mut State::default(), &[0x19d, 3, 6, 0, 1 << 24]),
        Output::AgeSave(Request::Seen(6, 0x1000000))
    ));
}
#[test]
fn age_save_thumbnail_pixels_padding_and_pair_error_precedence() {
    let fs = Memory::default();
    let dir = dir(310);
    let mut s = State::default();
    let mut disk = |code: &[u32], image| io(&mut s, &fs, &dir, code, image);
    let img = agf::Bitmap {
        size: [1, 2],
        rgba: vec![1, 2, 3, 7, 4, 5, 6, 8].into(),
    };
    let slot = u32::MAX;
    assert!(matches!(
        disk(&[0x1ae, 3, 3, 0, slot, 0, 9], Some(img)),
        Completed::Status(3, 0)
    ));
    let bmp = fs.read(&path("age-SAVE-01.STH")).unwrap();
    assert_eq!(word(&bmp, 2).unwrap(), 48);
    assert_eq!(&bmp[54..], &[6, 5, 4, 0, 3, 2, 1, 0]);
    let Completed::Thumbnail(3, 17, image) = disk(&[0x1af, 3, 3, 0, slot, 0, 17], None) else {
        panic!()
    };
    assert_eq!(&*image.rgba, &[1, 2, 3, 255, 4, 5, 6, 255]);
    let copy = [0x1ac, 3, 3, 0, slot, 0, 100];
    assert!(matches!(disk(&copy, None), Completed::Status(3, 1)));
    assert_eq!(fs.read(&path("age-SAVE100.STH")).unwrap(), bmp);
    fs.write_atomic(&path("age-SAVE-01.DAT"), b"packet")
        .unwrap();
    assert!(matches!(disk(&copy, None), Completed::Status(3, 0)));
    assert!(matches!(
        disk(&[0x1ab, 3, 3, 0, 100], None),
        Completed::Status(3, 0)
    ));
    assert!(matches!(
        disk(&[0x1ab, 3, 3, 0, 100], None),
        Completed::Status(3, 2)
    ));
    fs.remove(&path("age-SAVE-01.STH")).unwrap();
    assert!(matches!(disk(&copy, None), Completed::Status(3, 2)));
    assert_eq!(fs.read(&path("age-SAVE100.DAT")).unwrap(), b"packet");
    assert!(matches!(
        disk(&[0x1af, 3, 3, 0, 100, 0, u32::MAX], None),
        Completed::Status(3, 1)
    ));
    fs.write_atomic(&path("age-SAVE100.STH"), b"bad").unwrap();
    assert!(matches!(
        disk(&[0x1af, 3, 3, 0, 100, 0, 9], None),
        Completed::Status(3, 2)
    ));
}

#[test]
fn age_save_metadata_header_only_compatible_version_and_refusal() {
    let fs = Memory::default();
    let catalog = dir(310);
    let mut s = State::default();
    s.age.saves.tick(1999, Some(123));
    s.age.saves.tick(3000, None);
    let q = [0x1a0, 3, 9, 0, 6, 3, 1, 3, 2, 3, 3, 3, 4, 3, 5, 3, 6, 3, 7];
    assert!(matches!(
        io(&mut s, &fs, &catalog, &q, None),
        Completed::Status(9, 1)
    ));
    let save = [0x19e, 3, 9, 0, 6];
    assert!(matches!(
        io(&mut s, &fs, &catalog, &save, None),
        Completed::Saved(9)
    ));
    let file = path("age-SAVE06.DAT");
    let mut h = fs.read(&file).unwrap();
    h.truncate(0x124);
    h[4..8].copy_from_slice(b"424J");
    for (i, x) in [2019u16, 12, 4, 17, 23, 58, 41, 987].iter().enumerate() {
        h[0x108 + 2 * i..0x10a + 2 * i].copy_from_slice(&x.to_le_bytes());
    }
    fs.write_atomic(&file, &h).unwrap();
    assert!(matches!(
        io(&mut s, &fs, &catalog, &q, None),
        Completed::Metadata(9, [1, 2, 3, 4, 5, 6, 7], [2019, 12, 17, 23, 58, 41, 2])
    ));
    assert!(matches!(
        io(&mut s, &fs, &dir(320), &q, None),
        Completed::Status(9, 2)
    ));
    h[8] = 42;
    fs.write_atomic(&file, &h).unwrap();
    assert!(matches!(
        io(&mut s, &fs, &catalog, &save, None),
        Completed::Confirm(_)
    ));
    assert_eq!(fs.read(&file).unwrap(), h);
    assert!(matches!(
        io(&mut s, &fs, &catalog, &q, None),
        Completed::Status(9, 2)
    ));
}

#[test]
fn age_save_data_only_keeps_callers_and_clock_but_replaces_global_prefix() {
    let fs = Memory::default();
    let mut s = State::default();
    s.age.saves.tick(2000, None);
    s.age.saves.tick(18000, None);
    s.ints.extend([(1, 3), (27, 4)]);
    s.floats.insert(5, 3.5f32.to_bits());
    s.strings.insert(2, "文".into());
    s.age.page_sources.extend([(2, 12), (3, 13)]);
    step(&mut s, &[0xb2, 0, 2, 0, 1]);
    s.age.music.retained = 19;
    s.age.sounds.insert(2, 23);
    s.age.history.push(history::Record::Break).unwrap();
    let d = dir(310);
    assert!(matches!(
        io(&mut s, &fs, &d, &[0x19e, 3, 9, 0, 6], None),
        Completed::Saved(9)
    ));
    s.ints.extend([(1, 99), (LOCAL | 1, 20)]);
    s.strings.clear();
    s.age.history = Default::default();
    s.age.saves.tick(34000, None);
    s.age.music.retained = 1;
    s.age.sounds.clear();
    s.age.sources.extend([(2, 99), (3, 100)]);
    s.returns.push(7);
    let Completed::Load(load) = io(&mut s, &fs, &d, &[0x19f, 3, 9, 0, 6], None) else {
        panic!()
    };
    load.apply(&mut s).unwrap();
    assert_eq!(s.ints, BTreeMap::from([(1, 3), (9, 0), (LOCAL | 1, 20)]));
    assert_eq!(s.strings[&2], "文");
    assert!(s.floats.is_empty());
    assert_eq!(s.returns, [7]);
    assert_eq!(s.pc, 5);
    assert_eq!(s.age.saves.play_seconds(), 32);
    assert_eq!(s.age.music.retained, 19);
    assert_eq!(s.age.sounds[&2], 23);
    assert_eq!(s.age.sources, BTreeMap::from([(2, 12), (3, 100)]));
    assert_eq!(
        serde_json::to_value(&s.age.history).unwrap()["records"],
        serde_json::json!([])
    );
    step(&mut s, &[0xad]);
    s.age.saves.tick(35000, None);
    assert_eq!(s.age.saves.play_seconds(), 17);
    step(&mut s, &[0xb3]);
    assert!(s.age.persistence.is_empty());
}

#[test]
fn age_save_excludes_hotspot_continuations_but_validates_real_t3_entries() {
    use crysirror_core::service::buttons as b;
    let mut s = State::default();
    s.returns.push(6);
    s.age.callbacks.boundary = Some(0);
    step(&mut s, &[0x1ad]);
    s.menu.register(0, [0, 0, 8, 8], [-1, -1, 10]).unwrap();
    s.menu.arm();
    s.menu.text_wait(9);
    assert!(crate::hotspot::Menu::service(&mut s, &Default::default(), b::MOUSE_LEFT).unwrap());
    assert_eq!(s.returns, [6, 9]);
    Script::call_hotspot(&mut s, 20).unwrap();
    assert_eq!(s.returns, [6, 9, 10]);
    step(&mut s, &[3, 0, 3]);
    let mut coordinates = Coordinate::capture(&s).unwrap();
    assert_eq!(coordinates.len(), 1);
    let terminal = &mut coordinates[0];
    assert_eq!(terminal.returns, [6]);
    let p = script(&[0x71, 0, 1, 0x8f, 0, 0, 2], [&[0], &[], &[3]]);
    terminal.relativize(&p).unwrap();
    assert_eq!(terminal.returns, [0]);
    step(&mut s, &[2]);
    step(&mut s, &[5]);
    assert_eq!(s.pc, 10);
    assert_eq!(Coordinate::capture(&s).unwrap()[0].returns, [6]);
    step(&mut s, &[5]);
    assert_eq!(s.pc, 9);
    assert_eq!(s.age.callbacks.hotspot_depth, None);
    s.returns.push(9);
    assert!(Coordinate::capture(&s).unwrap()[0].relativize(&p).is_err());
}

#[test]
fn age_save_rebuilds_from_callback_through_relocated_parent_and_terminal_prologues() {
    let fs = Memory::default();
    let d = dir(320);
    let mut s = State::default();
    let root = script(
        &[0x55, 9, 0, 0, 40, 0xae, 3, 0, 1, 2, 0x8f, 0, 0, 2],
        [&[], &[6], &[10]],
    );
    fs.0.lock().unwrap().insert(
        VfsPath::new(Mount::Asset, "SYSTEM4.BIN").unwrap(),
        root.bytes.clone(),
    );
    s.returns.push(13);
    s.pc = 6;
    root.step(&mut s).unwrap();
    assert_eq!(s.module, 1);
    s.age.callbacks.boundary = Some(1);
    step(&mut s, &[0x1ad]);
    step(&mut s, &[3, 0, 3]);
    s.ints.insert(9, 177);
    s.floats.insert(3, 42.0f32.to_bits());
    s.age.history.push(history::Record::Break).unwrap();
    let save = [0x19e, 3, 9, 0, 7];
    assert!(matches!(
        io(&mut s, &fs, &d, &save, None),
        Completed::Saved(9)
    ));
    s.age.history = Default::default();
    s.floats.clear();
    let Completed::Load(load) = io(&mut s, &fs, &d, &[0x1a1, 3, 9, 0, 7], None) else {
        panic!()
    };
    load.apply(&mut s).unwrap();
    assert_eq!((s.module, s.pc), (2, 0));
    assert_eq!(s.ints[&9], 177);
    assert_eq!(s.floats[&3], 42.0f32.to_bits());
    assert_eq!(
        serde_json::to_value(&s.age.history).unwrap()["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(step(&mut s, &[2]), Output::Switch));
    assert_eq!((s.module, s.pc), (0, 0));
    let moved = script(
        &[0x55, 9, 0, 0, 40, 0xae, 0x1a8, 3, 0, 1, 2, 0x8f, 0, 0, 2],
        [&[], &[7], &[11]],
    );
    moved.step(&mut s).unwrap();
    assert!(matches!(moved.step(&mut s), Ok(Output::Switch)));
    assert_eq!((s.module, s.pc), (1, 0));
    let child = script(
        &[0x55, 9, 1, 0, 80, 0xae, 0x71, 0, 1, 2, 0x71, 0, 2],
        [&[10, 6], &[], &[]],
    );
    child.step(&mut s).unwrap();
    child.step(&mut s).unwrap();
    assert_eq!((s.module, s.pc, s.age.save_depth), (1, 6, Some(1)));
    assert_eq!(s.ints[&(LOCAL | 1)], 80);
    s.pc = 9;
    child.step(&mut s).unwrap();
    assert_eq!((s.module, s.pc), (0, 10));
    assert_eq!(s.returns, [14]);
    assert_eq!(s.ints[&LOCAL], 40);
    assert_eq!(s.age.save_depth, None);
}

#[test]
fn age_save_d3dx_and_late_thumbnail_dialects() {
    let fs = Memory::default();
    let mut s = State::default();
    for (catalog, physical, stored, ppm) in [(b"S4IC413", 60, 60, 2834), (b"S4IC482", 58, 44, 0)] {
        let mut d = dir(320);
        d.save_header[..7].copy_from_slice(catalog);
        let img = agf::Bitmap {
            size: [1, 1],
            rgba: vec![8, 7, 6, 0].into(),
        };
        assert!(matches!(
            io(&mut s, &fs, &d, &[0x1ae, 3, 2, 0, 5, 0, 4], Some(img)),
            Completed::Status(2, 0)
        ));
        let b = fs.read(&path("age-SAVE05.STH")).unwrap();
        assert_eq!(b.len(), physical);
        assert_eq!(word(&b, 2).unwrap(), stored);
        assert_eq!(word(&b, 38).unwrap(), ppm);
        assert_eq!(word(&b, 42).unwrap(), ppm);
        assert_eq!(&b[54..58], &[6, 7, 8, 255]);
    }
}

#[test]
fn age_save_named_legacy_banks_preserve_script_and_check_identity() {
    let fs = Memory::default();
    let mut d = dir(0);
    d.save_header[..8].copy_from_slice(b"S3IC087 ");
    for pos in [0x114, 0x118, 0x11c] {
        d.save_header[pos..pos + 4].copy_from_slice(&32u32.to_le_bytes());
    }
    let mut s = State::default();
    let read = [0xab, 9, 0, 0, 3];
    assert!(matches!(
        io(&mut s, &fs, &d, &read, None),
        Completed::Status(LOCAL, 1)
    ));
    s.ints.insert(31, 7);
    s.floats.insert(6, 0x7fc00011);
    s.strings.insert(30, "保存".to_owned());
    s.age.saves.tick(0, None);
    s.age.saves.tick(2000, None);
    assert!(matches!(
        io(&mut s, &fs, &d, &[0xaa, 9, 0, 0, 3], None),
        Completed::Saved(LOCAL)
    ));
    s.ints.clear();
    s.floats.clear();
    s.strings.clear();
    s.returns.push(99);
    let Completed::Load(load) = io(&mut s, &fs, &d, &read, None) else {
        panic!()
    };
    assert!(!load.full);
    load.apply(&mut s).unwrap();
    assert_eq!((s.ints[&31], s.ints[&LOCAL]), (7, 0));
    assert_eq!(s.floats[&6], 0x7fc00011);
    assert_eq!(s.strings[&30], "保存");
    assert_eq!(s.returns, [99]);
    let filename = path("age-named-SLOT.DAT");
    let mut packet = fs.read(&filename).unwrap();
    packet[0x11c] = 2;
    fs.write_atomic(&filename, &packet).unwrap();
    let query = [0xac, 3, 9, 0, 3, 3, 1, 3, 2, 3, 3, 3, 4, 3, 5, 3, 6, 3, 7];
    assert!(matches!(
        io(&mut s, &fs, &d, &query, None),
        Completed::Metadata(9, _, [_, _, _, _, _, _, 2])
    ));
    assert!(matches!(
        io(&mut s, &fs, &d, &read, None),
        Completed::Status(LOCAL, 6)
    ));
    packet[8] = 0;
    fs.write_atomic(&filename, &packet).unwrap();
    assert!(matches!(
        io(&mut s, &fs, &d, &query, None),
        Completed::Status(9, 2)
    ));
}

#[test]
fn age_save_clock_rebases_after_host_snapshot_and_ordinary_ae_is_inert() {
    let mut s = State::default();
    s.age.saves.tick(12000, Some(81));
    s.age.saves.tick(14000, None);
    let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    restored.age.saves.tick(7000, None);
    assert_eq!(restored.age.saves.play_seconds(), 2);
    assert!(matches!(step(&mut restored, &[0xae]), Output::Continue));
    assert_eq!(restored.pc, 1);
    step(&mut restored, &[0xad]);
    assert_eq!(restored.age.saves.play_seconds(), 81);
    step(&mut restored, &[9]);
    assert_eq!(restored.age.saves.play_seconds(), 0);
}

#[test]
fn age_save_existence_ignores_header_and_profile_range_edges() {
    let fs = Memory::default();
    let d = dir(320);
    let mut s = State::default();
    let test = [0x354, 3, 0, 0, 42];
    assert!(matches!(
        io(&mut s, &fs, &d, &test, None),
        Completed::Status(0, 0)
    ));
    fs.write_atomic(&path("age-SAVE42.DAT"), b"bad").unwrap();
    assert!(matches!(
        io(&mut s, &fs, &d, &test, None),
        Completed::Status(0, 1)
    ));
    assert!(matches!(
        step(&mut s, &[0x361, 3, 9, 0, u32::MAX]),
        Output::Continue
    ));
    let Output::AgeSave(Request::StoreRange(range)) = step(&mut s, &[0x361, 3, 9, 0, 10000]) else {
        panic!()
    };
    assert_eq!(range, 9..10009);
    s.pc = 0;
    assert!(
        script(&[0x361, 3, LOCAL - 1, 0, 2], [&[]; 3])
            .step(&mut s)
            .is_err()
    );
}

#[test]
fn age_save_sys3_non_picture_does_not_publish_a_surface() {
    let fs = Memory::default();
    let mut d = dir(210);
    d.save_header[..8].copy_from_slice(b"S3IC324 ");
    let mut s = State::default();
    fs.write_atomic(&path("age-SAVE12.STH"), b"bad").unwrap();
    let read = [0x1af, 3, 7, 0, 12, 0, 3];
    assert!(matches!(
        io(&mut s, &fs, &d, &read, None),
        Completed::Status(7, 0)
    ));
    assert!(matches!(
        io(&mut s, &fs, &d, &[0x1ae, 3, 7, 0, 12, 0, 3], None),
        Completed::Status(7, 2)
    ));
    assert!(fs.read(&path("age-SAVE12.STH")).unwrap().is_empty());
}

#[test]
fn age_save_picker_yields_without_overwriting_output_and_config_only_gates_system_actions() {
    let mut s = State::default();
    s.ints.insert(6, 71);
    s.strings
        .extend([(1, "BIN".into()), (2, "SC????.BIN".into())]);
    let ask = step(&mut s, &[0x140, 3, 6, 5, 1, 5, 2, 3, 6]);
    let Output::AgeSave(Request::Picker(6, kind, pattern, 71)) = ask else {
        panic!()
    };
    assert_eq!((kind.as_str(), pattern.as_str()), ("BIN", "SC????.BIN"));
    assert_eq!(s.ints[&6], 71);
    assert_eq!(s.pc, 9);
    assert!(s.age.saves.disabled_commands().is_empty());
    step(&mut s, &[0x142, 0, 0]);
    assert_eq!(
        s.age.saves.disabled_commands(),
        &[0x9c63, 0x9c64, 0x9c65, 0x9c68, 0x9c6c, 0x9c6e, 0x9c6f]
    );
    step(&mut s, &[0x142, 0, u32::MAX]);
    assert!(s.age.saves.disabled_commands().is_empty());
    step(&mut s, &[0x142, 0, 0]);
    step(&mut s, &[9]);
    assert!(s.age.saves.disabled_commands().is_empty());
}

#[test]
fn age_save_32_sfx_round_trip_uses_native_ordinals_not_host_voice_slots() {
    for (catalog, script_id) in [
        (b"S4IC472 ", b"SYS4472 "),
        (b"S4IC482J", b"SYS4482J"),
        (b"S4IC485Q", b"SYS4485Q"),
    ] {
        let fs = Memory::default();
        let mut d = dir(320);
        d.save_header[..8].copy_from_slice(catalog);
        let mut s = State::default();
        s.age.callbacks.boundary = Some(0);
        let op = |s: &mut State, code: &[u32]| {
            let mut bytes = script(code, [&[]; 3]).bytes;
            bytes[..8].copy_from_slice(script_id);
            s.pc = 0;
            Script::new(bytes).unwrap().step(s).unwrap()
        };
        // Actual scripts start 10, 11 and 30; include both ends and
        // packed append selectors. Raw 32 is not one of the 32 SFX.
        for (n, host) in [
            (0, 0),
            (9, 9),
            (10, 10),
            (11, 15),
            (12, 16),
            (30, 34),
            (31, 35),
        ] {
            assert!(matches!(
                op(&mut s, &[0xb4, 0, 0x01000001 + n, 0, n]),
                Output::ResetSfx(ch) if ch == host
            ));
        }
        s.age.sounds.extend([
            (1, 0),
            (2, u32::MAX),
            (11, 41),
            (12, 42),
            (13, 43),
            (14, 44),
            (36, 45),
        ]);
        let Output::AgeSave(Request::Disk(save)) = op(&mut s, &[0x19e, 3, 9, 0, 6]) else {
            panic!()
        };
        let capture = save.capture(&s, &d).unwrap();
        assert!(matches!(
            save.execute(&fs, &d, capture, None).unwrap(),
            Completed::Saved(9)
        ));
        let bytes = fs.read(&path("age-SAVE06.DAT")).unwrap();
        let start = br#"{"banks":{"#;
        let body = bytes.windows(start.len()).position(|w| w == start).unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes[body..]).unwrap();
        let ids = &payload["sounds"];
        assert_eq!(ids.as_object().unwrap().len(), 7);
        assert_eq!(ids["11"], 0x0100000c);
        assert_eq!(ids["31"], 0x01000020);
        assert!(ids.get("35").is_none());

        let mut live = State::default();
        live.age
            .sounds
            .extend((0..37).map(|slot| (slot, 1000 + slot)));
        let Output::AgeSave(Request::Disk(load)) = op(&mut live, &[0x1a1, 3, 9, 0, 6]) else {
            panic!()
        };
        let Completed::Load(load) = load.execute(&fs, &d, None, None).unwrap() else {
            panic!()
        };
        assert_eq!(
            load.reloaded_sfx().collect::<Vec<_>>(),
            (0..=10).chain(15..=35).collect::<Vec<_>>()
        );
        load.apply(&mut live).unwrap();
        for ch in [11, 12, 13, 14, 36] {
            assert_eq!(live.age.sounds[&ch], 1000 + ch);
        }
        for ch in [0, 9, 10, 15, 16, 34, 35] {
            assert_eq!(live.age.sounds[&ch], s.age.sounds[&ch]);
        }
        assert_eq!(live.age.sounds.len(), 12);

        // Data-only layout 3 uses the same selector table without
        // unwinding the caller. Cover every ordinal, including 13..29.
        for n in 0..32 {
            op(&mut s, &[0xb4, 0, 200 + n, 0, n]);
        }
        assert!(matches!(
            io(&mut s, &fs, &d, &[0x19e, 3, 9, 0, 7], None),
            Completed::Saved(9)
        ));
        let mut caller = State::default();
        caller.returns.push(15);
        let Completed::Load(load) = io(&mut caller, &fs, &d, &[0x19f, 3, 9, 0, 7], None) else {
            panic!()
        };
        load.apply(&mut caller).unwrap();
        assert_eq!(caller.returns, [15]);
        let expected: BTreeMap<u32, u32> = (0..=10).chain(15..=35).zip(200..232).collect();
        assert_eq!(caller.age.sounds, expected);
    }
}

#[test]
fn age_save_legacy_width_is_catalog_specific_and_rejects_foreign_channels() {
    let fs = Memory::default();
    let mut d = dir(320);
    d.save_header[..8].copy_from_slice(b"S4IC450B");
    let mut s = State::default();
    s.age.sounds.extend([(9, 222), (10, 333), (35, 444)]);
    assert!(matches!(
        io(&mut s, &fs, &d, &[0x19e, 3, 9, 0, 6], None),
        Completed::Saved(9)
    ));
    s.age.sounds.extend([(9, 999), (10, 888), (35, 777)]);
    let Completed::Load(load) = io(&mut s, &fs, &d, &[0x19f, 3, 9, 0, 6], None) else {
        panic!()
    };
    assert_eq!(load.reloaded_sfx().count(), 10);
    load.apply(&mut s).unwrap();
    assert_eq!(
        s.age.sounds,
        BTreeMap::from([(9, 222), (10, 888), (35, 777)])
    );
    // Same title and SAVEVERSION, different catalog layout. Reject a slot
    // with an out-of-layout key before replacing any live state.
    d.save_header[..8].copy_from_slice(b"S4IC472 ");
    assert!(matches!(
        io(&mut s, &fs, &d, &[0x19e, 3, 9, 0, 7], None),
        Completed::Saved(9)
    ));
    d.save_header[..8].copy_from_slice(b"S4IC450B");
    let job = Job::new(0x19f, 9, 7);
    assert!(job.execute(&fs, &d, None, None).is_err());
}
