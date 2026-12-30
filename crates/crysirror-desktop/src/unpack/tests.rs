// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::vfs::MemoryProvider;
use crysirror_runtime::{storage::RuntimeStorage, vfs::DiskVfs};
use std::fs;

struct Bank(&'static str, MemoryProvider);
impl VfsProvider for Bank {
    fn kind(&self) -> &'static str {
        "archive"
    }
    fn container_source(&self) -> Option<&str> {
        Some(self.0)
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        self.1.list()
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        self.1.read(path)
    }
}
fn bank(name: &'static str, data: &[(&str, &[u8])]) -> Result<Arc<dyn VfsProvider>> {
    let mut store = MemoryProvider::new();
    for (path, bytes) in data {
        store.insert(path, bytes.to_vec())?;
    }
    Ok(Arc::new(Bank(name, store)))
}
fn storage(root: &Path) -> Result<RuntimeStorage> {
    let mut disk = DiskVfs::new(root, &root.join("state"))?;
    disk.register(ClientId(1), "unit", "first")?;
    disk.register(ClientId(2), "unit", "second")?;
    Ok(RuntimeStorage::from(disk))
}
fn source(fs: &RuntimeStorage, engine: &str) -> Result<Source> {
    let client = ClientId(1);
    Ok(Source {
        client,
        engine: engine.into(),
        storage: fs.storage(client)?,
        providers: fs.archive_providers(client),
        images: DecoderRegistry::default(),
        config: Value::Null,
        installation: fs.installation(client)?,
        warnings: Vec::new(),
        unity: Default::default(),
    })
}
fn request(root: &Path) -> Request {
    Request {
        output: root.join("out"),
        archive: None,
        scope: "all".into(),
        format: Format::Original,
    }
}

#[test]
fn separate_patches_and_fallback_from_loose_files_and_other_clients() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut storage = storage(temp.path())?;
    fs::write(temp.path().join("a.txt"), "loose")?;
    storage.mount_fallback_provider(ClientId(1), "", bank("base.pac", &[("a.txt", b"base")])?)?;
    storage.mount_provider(ClientId(1), "", bank("patch.pac", &[("a.txt", b"patch")])?)?;
    storage.mount_provider(ClientId(2), "", bank("other.pac", &[("a.txt", b"other")])?)?;
    let cancel = Cancellation::default();
    let cat = source(&storage, "nexas")?.scan(&cancel)?;
    let req = request(temp.path());
    let report = cat.export(&req, &cancel, |_, _, _| {})?;
    assert_eq!((report.written, report.failed), (2, 0));
    assert_eq!(fs::read(req.output.join("001-base.pac/a.txt"))?, b"base");
    assert_eq!(fs::read(req.output.join("002-patch.pac/a.txt"))?, b"patch");
    assert_eq!(fs::read(temp.path().join("a.txt"))?, b"loose");
    assert!(cat.export(&req, &cancel, |_, _, _| {}).is_err());
    Ok(())
}
#[test]
fn scoped_png_conversion_and_failed_member_cleanup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut storage = storage(temp.path())?;
    let mut bmp = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 2).write_to(&mut bmp, image::ImageFormat::Bmp)?;
    storage.mount_provider(
        ClientId(1),
        "",
        bank(
            "one.pac",
            &[
                ("sub/a.BMP", bmp.get_ref()),
                ("broken.bmp", b"!"),
                ("x.txt", b"x"),
            ],
        )?,
    )?;
    storage.mount_provider(ClientId(1), "", bank("two.pac", &[("sub/a.bmp", b"!")])?)?;
    let cancel = Cancellation::default();
    let cat = source(&storage, "nexas")?.scan(&cancel)?;
    let mut req = request(temp.path());
    req.archive = Some("one.pac".into());
    req.scope = ".BMP".into();
    req.format = Format::Png;
    let report = cat.export(&req, &cancel, |_, n, _| assert_eq!(n, 2))?;
    assert_eq!((report.written, report.failed), (1, 1));
    let folder = req.output.join("001-one.pac");
    assert_eq!(
        image::image_dimensions(folder.join("sub/a.BMP.png"))?,
        (4, 2)
    );
    assert!(!folder.join("broken.bmp.png").exists());
    assert!(!folder.join("x.txt").exists() && !req.output.join("002-two.pac").exists());
    Ok(())
}
#[test]
fn invalid_paths_and_interruption_never_publish_partial_files() -> Result<()> {
    for path in ["../x", "a/./b", "a//c", "/x", "a\\b", "C:x", ""] {
        assert!(canonical(path).is_err())
    }
    let temp = tempfile::tempdir()?;
    let mut storage = storage(temp.path())?;
    storage.mount_provider(
        ClientId(1),
        "",
        bank("one.pac", &[("a.txt", b"a"), ("b.txt", b"b")])?,
    )?;
    let cancel = Cancellation::default();
    let cat = source(&storage, "nexas")?.scan(&cancel)?;
    let mut req = request(temp.path());
    req.scope = "images".into();
    assert!(cat.export(&req, &cancel, |_, _, _| {}).is_err());
    assert!(!req.output.exists());
    req.scope = "all".into();
    assert!(
        cat.export(&req, &cancel, |n, _, _| if n == 1 {
            cancel.cancel()
        })
        .is_err()
    );
    let folder = req.output.join("001-one.pac");
    assert_eq!(fs::read(folder.join("a.txt"))?, b"a");
    assert!(!folder.join("b.txt").exists());
    Ok(())
}
#[test]
fn engine_profiles_use_their_own_archive_roles() -> Result<()> {
    assert_eq!(category("nexas", "Script.pac", "", "bin"), "scripts");
    assert_eq!(category("nexas", "Config.pac", "", "bin"), "other");
    assert_eq!(category("azsystem", "graphic1.arc", "", "cpb"), "images");
    assert_eq!(category("luca", "files/SCRIPT.PAK", "", ""), "scripts");
    assert_eq!(category("propeller", "V.mpk", "", "ogv"), "audio");
    assert_eq!(category("propeller", "loose-files", "", "mpk"), "video");
    assert_eq!(category("krkr", "data.xp3", "", "ogv"), "video");
    let temp = tempfile::tempdir()?;
    let mut storage = storage(temp.path())?;
    storage.mount_provider(
        ClientId(1),
        "cyber-audio",
        bank("a.dat", &[("0.dat", b"a")])?,
    )?;
    storage.mount_provider(
        ClientId(1),
        "cyber-movies",
        bank("b.dat", &[("0.dat", b"b")])?,
    )?;
    let cat = source(&storage, "cyberworks")?.scan(&Cancellation::default())?;
    assert_eq!(cat.packs[0].scopes["audio"], 1);
    assert_eq!(cat.packs[1].scopes["video"], 1);
    Ok(())
}
#[test]
fn kid_native_bank_without_player_mounts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let storage = storage(temp.path())?;
    let mut data = b"LNK\0".to_vec();
    data.extend(2u32.to_le_bytes());
    data.extend([0; 12]);
    data.extend(6u32.to_le_bytes());
    data.extend(b"op00.scr");
    data.resize(48, 0);
    data.extend(3u32.to_le_bytes());
    data.extend((20u32 * 2 + 1).to_le_bytes());
    data.extend(b"op01.scr");
    data.resize(80, 0);
    data.extend(b"abc");
    data.extend(b"lnd\0\0\0\0\0");
    data.extend(3u32.to_le_bytes());
    data.extend([0; 4]);
    data.extend(b"\x02def");
    fs::write(temp.path().join("Script.dat"), data)?;
    let cancel = Cancellation::default();
    let cat = source(&storage, "kid")?.scan(&cancel)?;
    let req = request(temp.path());
    let report = cat.export(&req, &cancel, |_, _, _| {})?;
    assert_eq!(report.written, 2);
    assert_eq!(
        fs::read(req.output.join("001-Script.dat/op01.scr"))?,
        b"def"
    );
    assert_eq!(
        fs::read(req.output.join("001-Script.dat/op00.scr"))?,
        b"abc"
    );
    Ok(())
}

#[test]
fn loose_assets_are_scoped_and_independent_of_patches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut storage = storage(temp.path())?;
    for path in [
        "www/data/Map001.json",
        "www/img/title.png",
        "www/save/slot1.png",
        "www/logs/fail.json",
        "www/plugin.dll",
        "www/fonts/test.ttf",
        "www/userdata/my.png",
        "other/title.png",
        ".private.png",
        "launcher.exe",
    ] {
        let name = temp.path().join(path);
        fs::create_dir_all(name.parent().unwrap())?;
        fs::write(name, b"original")?;
    }
    storage.mount_provider(
        ClientId(1),
        "",
        bank("patch.pac", &[("www/img/title.png", b"patch")])?,
    )?;
    let cancel = Cancellation::default();
    let cat = source(&storage, "rmmv")?.scan(&cancel)?;
    assert_eq!(cat.packs.len(), 2);
    let p = &cat.packs[1];
    assert_eq!(p.name, "loose-files");
    assert_eq!(p.files, ["www/data/Map001.json", "www/img/title.png"]);
    assert_eq!(p.scopes["scripts"], 1);
    assert!(p.provider.open("www/save/slot1.png").is_err());
    let mut req = request(temp.path());
    req.archive = Some("loose-files".into());
    assert_eq!(cat.export(&req, &cancel, |_, _, _| {})?.written, 2);
    assert_eq!(
        fs::read(req.output.join("002-loose-files/www/img/title.png"))?,
        b"original"
    );
    Ok(())
}

#[test]
fn reallive_scene_ranges_and_patch_files_stay_separate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = storage(dir.path())?;
    let seen = crysirror_reallive::vm::archive::build(&[(17, b"scene".to_vec())]);
    fs::write(dir.path().join("Seen.txt"), seen)?;
    fs::write(dir.path().join("SEEN0017.TXT"), b"loose")?;
    let cat = source(&storage, "reallive")?.scan(&Cancellation::default())?;
    assert_eq!(cat.packs.len(), 2);
    assert_eq!(cat.packs[0].provider.read("SEEN0017.TXT")?, b"scene");
    assert_eq!(cat.packs[1].provider.read("SEEN0017.TXT")?, b"loose");
    Ok(())
}

#[test]
fn malformed_volume_is_reported_without_hiding_loose_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = storage(dir.path())?;
    fs::write(dir.path().join("seen.txt"), [0; 4])?;
    fs::write(dir.path().join("opening.avi"), b"movie")?;
    let cat = source(&storage, "reallive")?.scan(&Cancellation::default())?;
    assert_eq!(cat.packs.len(), 1);
    assert_eq!(cat.warnings.len(), 1);
    assert!(cat.warnings[0].contains("seen.txt"));
    assert_eq!(cat.packs[0].scopes["video"], 1);
    Ok(())
}

#[test]
fn native_range_checks_and_cancel_before_discovery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = storage(dir.path())?;
    let mut bytes = vec![0; 80_000];
    bytes[..4].copy_from_slice(&80001u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&100u32.to_le_bytes());
    fs::write(dir.path().join("seen.txt"), bytes)?;
    let cancel = Cancellation::default();
    assert!(source(&storage, "reallive")?.scan(&cancel).is_err());
    cancel.cancel();
    fs::write(dir.path().join("opening.avi"), b"movie")?;
    assert!(source(&storage, "reallive")?.scan(&cancel).is_err());
    Ok(())
}

#[test]
fn private_engine_tables_expose_only_the_indexed_range() -> Result<()> {
    let mut rfvp = Vec::new();
    for v in [1u32, 6, 0, 26, 3] {
        rfvp.extend(v.to_le_bytes());
    }
    rfvp.extend(b"a.hcb\0abc");
    let mut pal = vec![0; 12 + 255 * 8 + 40];
    let base = 12 + 255 * 8;
    pal[16..20].copy_from_slice(&1u32.to_le_bytes());
    pal[base..base + 5].copy_from_slice(b"a.src");
    pal[base + 32..base + 36].copy_from_slice(&3u32.to_le_bytes());
    pal[base + 36..base + 40].copy_from_slice(&((base + 40) as u32).to_le_bytes());
    pal.extend(b"abc");
    let mut scene = vec![0; 100];
    for (i, v) in [(0, 92u32), (17, 92), (18, 1), (19, 100), (20, 1), (24, 3)] {
        scene[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    scene.extend(b"abc");
    for (engine, volume, member, bytes) in [
        ("rfvp", "data.bin", "a.hcb", rfvp),
        ("softpal", "data.pac", "a.src", pal),
        ("siglus", "Scene.pck", "00000.scn", scene),
    ] {
        let dir = tempfile::tempdir()?;
        let fs = storage(dir.path())?;
        fs::write(dir.path().join(volume), bytes)?;
        let cat = source(&fs, engine)?.scan(&Cancellation::default())?;
        assert_eq!(cat.packs[0].provider.read(member)?, b"abc", "{engine}");
        assert_eq!(cat.packs[0].scopes["scripts"], 1);
    }
    Ok(())
}

#[test]
fn flash_tag_stream_is_bounded_by_the_movie() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fs = storage(dir.path())?;
    let mut movie = b"FWS\x09\0\0\0\0\x08\0\0\x0c\x01\0".to_vec();
    movie.extend(((87u16 << 6) | 9).to_le_bytes());
    movie.extend([1, 0, 0, 0, 0, 0]);
    movie.extend(b"abc\0\0");
    let len = movie.len() as u32;
    movie[4..8].copy_from_slice(&len.to_le_bytes());
    fs::write(dir.path().join("movie.swf"), movie)?;
    let cat = source(&fs, "flash")?.scan(&Cancellation::default())?;
    assert_eq!(cat.packs[0].files.len(), 1);
    assert_eq!(cat.packs[0].provider.read(&cat.packs[0].files[0])?, b"abc");
    Ok(())
}

#[test]
fn unity_bundle_streams_are_reopened_for_export() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fs = storage(dir.path())?;
    let mut info = vec![0; 16];
    info.extend(1u32.to_be_bytes());
    info.extend(3u32.to_be_bytes());
    info.extend(3u32.to_be_bytes());
    info.extend(0u16.to_be_bytes());
    info.extend(1u32.to_be_bytes());
    info.extend(0u64.to_be_bytes());
    info.extend(3u64.to_be_bytes());
    info.extend(0u32.to_be_bytes());
    info.extend(b"test.resS\0");
    let mut data = b"UnityFS\0".to_vec();
    data.extend(6u32.to_be_bytes());
    data.extend(b"5.x.x\0test\0");
    let size = data.len() + 20 + info.len() + 3;
    data.extend((size as u64).to_be_bytes());
    data.extend((info.len() as u32).to_be_bytes());
    data.extend((info.len() as u32).to_be_bytes());
    data.extend(0x40u32.to_be_bytes());
    data.extend(info);
    data.extend(b"abc");
    fs::create_dir(dir.path().join("abdata"))?;
    fs::write(dir.path().join("abdata/title.unity3d"), data)?;
    let cancel = Cancellation::default();
    let cat = source(&fs, "unity")?.scan(&cancel)?;
    assert!(cat.packs[0].files.is_empty());
    assert_eq!(cat.packs[0].count, 1);
    let req = request(dir.path());
    assert_eq!(cat.export(&req, &cancel, |_, _, _| {})?.written, 1);
    assert_eq!(
        fs::read(req.output.join("001-title.unity3d/test.resS"))?,
        b"abc"
    );
    Ok(())
}

#[test]
fn xp3_launch_and_direct_read_keep_patch_and_base_bytes() -> Result<()> {
    // Self-authored uncompressed XP3 with a single script.
    fn chunk(tag: &[u8], body: &[u8]) -> Vec<u8> {
        [tag, &(body.len() as u64).to_le_bytes(), body].concat()
    }
    fn archive(name: &str, bytes: &[u8]) -> Vec<u8> {
        let mut data = b"XP3\r\n \n\x1a\x8bg\x01".to_vec();
        let len = bytes.len() as u64;
        data.extend((19 + len).to_le_bytes());
        data.extend(bytes);
        let mut info = vec![0; 4];
        let mut segment = vec![0; 4];
        segment.extend(19u64.to_le_bytes());
        for table in [&mut info, &mut segment] {
            table.extend(len.to_le_bytes());
            table.extend(len.to_le_bytes());
        }
        info.extend((name.encode_utf16().count() as u16).to_le_bytes());
        info.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        let index = chunk(
            b"File",
            &[
                chunk(b"info", &info),
                chunk(b"segm", &segment),
                chunk(b"adlr", &[0; 4]),
            ]
            .concat(),
        );
        data.push(0);
        data.extend((index.len() as u64).to_le_bytes());
        data.extend(index);
        data
    }
    let temp = tempfile::tempdir()?;
    let game = temp.path().join("game");
    fs::create_dir(&game)?;
    fs::write(game.join("game.exe"), b"MZfixture")?;
    for (name, payload) in [
        ("data.xp3", b"var scWidth=640; var scHeight=480; var a=1;"),
        ("patch.xp3", b"var scWidth=640; var scHeight=480; var a=2;"),
    ] {
        fs::write(game.join(name), archive("startup.tjs", payload))?;
    }
    let output = temp.path().join("scripts");
    let args = |game: PathBuf, output: PathBuf, archive_format: Option<String>| Options {
        game,
        output: Some(output),
        archive_format,
        list: false,
        archive: None,
        scope: "scripts".into(),
        format: Format::Original,
    };
    run(args(game.clone(), output.clone(), None))?;
    assert_eq!(
        fs::read(output.join("001-data.xp3/startup.tjs"))?,
        b"var scWidth=640; var scHeight=480; var a=1;"
    );
    assert_eq!(
        fs::read(output.join("002-patch.xp3/startup.tjs"))?,
        b"var scWidth=640; var scHeight=480; var a=2;"
    );
    let standalone = temp.path().join("single");
    run(args(
        game.join("patch.xp3"),
        standalone.clone(),
        Some("kirikiri/xp3".into()),
    ))?;
    assert_eq!(
        fs::read(standalone.join("001-patch.xp3/startup.tjs"))?,
        b"var scWidth=640; var scHeight=480; var a=2;"
    );
    let volumes = temp.path().join("volumes");
    fs::create_dir(&volumes)?;
    fs::write(volumes.join("a.xp3"), archive("scene.ks", b"base"))?;
    fs::write(volumes.join("b.xp3"), archive("scene.ks", b"patch"))?;
    let out = temp.path().join("batch");
    run(args(volumes, out.clone(), None))?;
    assert_eq!(fs::read(out.join("001-a.xp3/scene.ks"))?, b"base");
    assert_eq!(fs::read(out.join("002-b.xp3/scene.ks"))?, b"patch");
    Ok(())
}

#[test]
fn leaf_old_and_new_kcap_tables_use_their_own_record_sizes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fs = storage(dir.path())?;
    for (name, head, width) in [("sdt.pak", 8, 36), ("script.pak", 16, 44)] {
        let mut data = vec![0; head + width];
        data[..4].copy_from_slice(b"KCAP");
        data[head - 4..head].copy_from_slice(&1u32.to_le_bytes());
        data[head + 4..head + 12].copy_from_slice(b"test.bnr");
        let end = head + width;
        data[end - 8..end - 4].copy_from_slice(&(end as u32).to_le_bytes());
        data[end - 4..end].copy_from_slice(&3u32.to_le_bytes());
        data.extend(b"abc");
        fs::write(dir.path().join(name), data)?;
    }
    let cat = source(&fs, "leaf")?.scan(&Cancellation::default())?;
    assert_eq!(cat.packs.len(), 2);
    for pack in cat.packs {
        assert_eq!(pack.provider.read("test.bnr")?, b"abc");
    }
    Ok(())
}

#[test]
fn scripts_outside_standard_folders_follow_the_selected_engine() -> Result<()> {
    use crysirror_resource::zip::{Method, Writer};
    let temp = tempfile::tempdir()?;
    let storage = storage(temp.path())?;
    for path in [
        "0.a0",
        "story/script/UserScript/intro.txt",
        "story/save/private.yst",
        "ysbin/yst_list.ybn",
        "package.nw/data/scenario/intro.ks",
    ] {
        let file = temp.path().join(path);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, b"scene")?;
    }
    let mut zip = Writer::new();
    zip.add(
        b"framework.init",
        b"lua",
        Method::Deflate(None),
        (0, 0),
        true,
    )?;
    fs::create_dir(temp.path().join("res"))?;
    fs::write(
        temp.path().join("res/framework_precompiled.zip"),
        zip.finish()?,
    )?;
    for (engine, path) in [
        ("cyberworks", "0.a0"),
        ("yuris", "story/script/UserScript/intro.txt"),
        ("yuris-yst", "ysbin/yst_list.ybn"),
        ("tyrano", "package.nw/data/scenario/intro.ks"),
        ("cocos2d", "framework.init"),
    ] {
        let mut s = source(&storage, engine)?;
        if engine == "yuris" {
            s.config = json!({"root":"story"});
        }
        let cat = s.scan(&Cancellation::default())?;
        assert_eq!(cat.packs.len(), 1, "{engine}");
        assert_eq!(cat.packs[0].files, [path], "{engine}");
        assert_eq!(cat.packs[0].scopes["scripts"], 1, "{engine}");
        let data = cat.packs[0].provider.read(path)?;
        assert_eq!(
            data,
            if engine == "cocos2d" {
                &b"lua"[..]
            } else {
                &b"scene"[..]
            }
        );
    }
    Ok(())
}

#[test]
fn native_pixel_layouts_survive_png_export() -> Result<()> {
    let mut prt = b"PRT\0".to_vec();
    for value in [0x65u16, 24, 0, 20, 1, 1] {
        prt.extend(value.to_le_bytes());
    }
    prt.extend([0, 0, 0, 0, 3, 2, 1, 0]);
    let mut tga = vec![0; 18];
    tga[2] = 2;
    tga[12] = 1;
    tga[14] = 1;
    tga.extend([3, 2, 1]);
    for (engine, path, bytes) in [("kid", "a.prt", prt), ("leaf", "b.tga", tga)] {
        let temp = tempfile::tempdir()?;
        let mut storage = storage(temp.path())?;
        storage.mount_provider(ClientId(1), "", bank("pic", &[(path, &bytes)])?)?;
        let cancel = Cancellation::default();
        let cat = source(&storage, engine)?.scan(&cancel)?;
        let mut req = request(temp.path());
        req.scope = "images".into();
        req.format = Format::Png;
        let report = cat.export(&req, &cancel, |_, _, _| {})?;
        assert_eq!(report.written, 1, "{:?}", report.first_error);
        let png = image::open(req.output.join(format!("001-pic/{path}.png")))?.to_rgba8();
        assert_eq!(png.as_raw(), &[1, 2, 3, 255]);
    }
    Ok(())
}
