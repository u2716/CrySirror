// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{service::FontMetrics, state::Command};

fn string(data: &mut Vec<u8>, s: &str) {
    let bytes = encoding_rs::SHIFT_JIS.encode(s).0;
    data.extend((bytes.len() as u32).to_le_bytes());
    data.extend_from_slice(&bytes);
}
fn work(version: u8) -> Vec<u8> {
    let mut d = vec![0u8; 2487 + usize::from(version >= 8)];
    d[..20].copy_from_slice(b"\x13YuukiNovel WorkFile");
    d[33] = version;
    d[45..49].copy_from_slice(b"\x03one");
    d[2376] = 20;
    d[2385..2388].fill(255);
    d.extend(1i32.to_le_bytes());
    string(&mut d, "count");
    for v in [0i32, -2, 5] {
        d.extend(v.to_le_bytes());
    }
    d.push(1);
    if version == 9 {
        d.extend([0; 8]);
    }
    d.extend(3i32.to_le_bytes());
    for (name, mode) in [("one", 1), ("two", 0), ("end", 2)] {
        string(&mut d, name);
        d.extend([0; 8]);
        string(
            &mut d,
            if name == "one" {
                ".CounterPlus count 1\r\n前;\r\n.FontColor 1 2 3\r\n後@続き@"
            } else {
                ""
            },
        );
        d.push(mode);
        for i in 0..8 {
            d.push(u8::from(i < 2));
            string(&mut d, if i == 0 { "A" } else { "B" });
            string(&mut d, if i == 0 { "two" } else { "end" });
            d.push(u8::from(i == 1));
            string(&mut d, if i == 1 { "count" } else { "" });
            d.extend(2i32.to_le_bytes());
        }
    }
    d
}
#[test]
fn versions_use_distinct_headers_and_reject_short_tables() {
    for v in [7, 8, 9] {
        let d = work(v);
        let b = Book::parse(&d).unwrap();
        assert_eq!((b.version, b.nodes.len(), b.counters.len()), (v, 3, 1));
        for n in [0, 19, 45, 2400, 2487, d.len() - 1] {
            assert!(Book::parse(&d[..n]).is_err());
        }
    }
    assert!(Book::parse(&work(10)).is_err());
}
#[test]
fn link_precedence_thresholds_and_menu_order() -> Result<()> {
    let b = Book::parse(&work(7))?;
    let mut s = State::new(&b);
    s.start(&b)?;
    s.change(&b, "count", false, 1, None)?;
    s.branch(&b)?;
    assert_eq!(s.node, "two");
    s.branch(&b)?;
    assert_eq!(view::options(&b, &s, None, false), ["A"]);
    s.change(&b, "count", true, 1, None)?;
    assert_eq!(view::options(&b, &s, None, false), ["A", "B"]);
    s.start(&b)?;
    s.branch(&b)?;
    assert_eq!(s.node, "end");
    s.branch(&b)?;
    assert_eq!(s.mode, Mode::End);
    Ok(())
}
#[test]
fn bounded_inclusive_counters_and_saved_rng() -> Result<()> {
    let b = Book::parse(&work(8))?;
    let mut s = State::new(&b);
    s.change(&b, "count", false, 99, None)?;
    assert_eq!(s.counters["count"], 5);
    s.change(&b, "count", true, -10, None)?;
    assert_eq!(s.counters["count"], -2);
    let mut copy: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    let mut seen = vec![];
    for _ in 0..64 {
        s.change(&b, "count", false, 2, Some(1))?;
        copy.change(&b, "count", false, 1, Some(2))?;
        assert_eq!(s.counters, copy.counters);
        seen.push(s.counters["count"]);
    }
    assert!(seen.contains(&1) && seen.contains(&2));
    Ok(())
}
#[test]
fn quoted_path_and_bad_commands() {
    let ops = script::compile(
        ".CharSet \"Alice\" \"CG\\a test.PNG\" bottom left\r\n.BGMPlay snd.ogg 500",
        8,
    )
    .unwrap();
    assert!(matches!(&ops[0],Op::Character(key,path,2,0) if key=="alice"&&path=="cg/a test.png"));
    assert!(matches!(&ops[1], Op::Music(2, _, 500)));
    for cmd in [
        ".graphload ../outside.png",
        ".Wait -1",
        ".CharSet x \"bad",
        ".FontType UNKNOWN",
        ".NotReal",
        ".GraphLoad f.png Unknown 1",
    ] {
        assert!(script::compile(cmd, 8).is_err(), "{cmd}");
    }
    assert!(script::compile(".BGMStop", 7).is_err());
}
#[test]
fn rejects_stale_and_forged_bookmarks() -> Result<()> {
    let b = Book::parse(&work(8))?;
    let mut s = State::new(&b);
    s.validate(&b)?;
    s.pc = 1;
    s.offset = 1;
    assert!(s.validate(&b).is_err());
    s.offset = 0;
    s.bg = "../file".into();
    assert!(s.validate(&b).is_err());
    s.bg.clear();
    s.revision.clear();
    assert!(s.validate(&b).is_err());
    Ok(())
}
struct Host(Vec<Value>);
impl HostServices for Host {
    fn submit(&mut self, _: ClientId, _: &[Command]) -> crysirror_core::Result<()> {
        unreachable!()
    }
    fn image_metadata(
        &mut self,
        _: ClientId,
    ) -> crysirror_core::Result<Arc<dyn crysirror_core::service::ImageMetadata>> {
        Ok(Arc::new(PendingImage::default()))
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn font_metrics(&self, _: &str, size: f32, _: char) -> crysirror_core::Result<FontMetrics> {
        Ok(FontMetrics {
            ascent: size,
            descent: 0.,
            advance: size,
        })
    }
    fn submit_engine(&mut self, _: ClientId, _: u32, data: &[u8]) -> crysirror_core::Result<()> {
        self.0.push(serde_json::from_slice(data).unwrap());
        Ok(())
    }
}
#[test]
fn original_text_markers_stop_and_publish_two_font_runs() -> Result<()> {
    let mut b = Book::parse(&work(7))?;
    b.counters.get_mut("count").unwrap().shared = false;
    let mut s = State::new(&b);
    s.start(&b)?;
    let mut h = Host(vec![]);
    let mut a = PreparedAudioChannels::new(ClientId(1));
    let mut v = view::Display::default();
    player::execute(
        &b,
        &mut s,
        &mut a,
        &mut v,
        &mut h,
        ClientId(1),
        100,
        0,
        false,
        false,
    )?;
    assert_eq!(s.mode, Mode::Click);
    assert_eq!(s.runs.len(), 2);
    assert_eq!(s.runs[0].y, s.runs[1].y);
    v.publish(&mut h, ClientId(1), &b, &s, None, false)?;
    let layers = h.0[0]["layers"].as_array().unwrap();
    assert!(layers.iter().any(|l| l["layer"]["paint"]["text"] == "後"
        && l["layer"]["paint"]["color"] == json!([1, 2, 3, 255])));
    assert!(!layers.iter().any(|l| l["layer"]["paint"]["text"] == "続き"));
    Ok(())
}

impl crysirror_core::service::FileSystem for Host {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::ReadOnly)
    }
}

#[test]
fn reveal_stops_at_click_and_picture_clears_old_page() -> Result<()> {
    for version in [7, 8] {
        let mut b = Book::parse(&work(version))?;
        b.speed = 40;
        b.nodes.get_mut("one").unwrap().ops =
            script::compile("Read me@\r\n.GraphFill 0 0 0 100 NONE\r\nNext@", version)?;
        let mut s = State::new(&b);
        s.start(&b)?;
        let mut h = Host(vec![]);
        let mut a = PreparedAudioChannels::new(ClientId(1));
        let mut v = view::Display::default();
        let mut tick = |s: &mut State| {
            player::execute(
                &b,
                s,
                &mut a,
                &mut v,
                &mut h,
                ClientId(1),
                100,
                0,
                false,
                true,
            )
        };
        tick(&mut s)?;
        assert_eq!(s.mode, Mode::Click);
        assert_eq!(s.runs[0].text, "Read me");
        s.mode = Mode::Read;
        tick(&mut s)?;
        assert!(s.runs.is_empty());
        assert_eq!(s.fills, [[0, 0, 0, 255]]);
        tick(&mut s)?;
        assert_eq!(s.runs[0].text, "Next");
    }
    Ok(())
}
#[test]
fn character_alignment_and_project_transition() -> Result<()> {
    assert_eq!(player::origin(640, 81, 1), 280);
    assert_eq!(player::origin(480, 501, 2), -21);
    let mut b = Book::parse(&work(8))?;
    b.character_fade = Fade::new("BLEND", 1, 250)?;
    b.nodes.get_mut("one").unwrap().ops = script::compile(".CharClear", 8)?;
    let mut s = State::new(&b);
    s.start(&b)?;
    s.sprites.push(state::Character {
        key: "a".into(),
        file: "a.png".into(),
        rect: [0, 0, 1, 1],
    });
    let mut h = Host(vec![]);
    let mut a = PreparedAudioChannels::new(ClientId(1));
    let mut v = view::Display::default();
    player::execute(
        &b,
        &mut s,
        &mut a,
        &mut v,
        &mut h,
        ClientId(1),
        100,
        0,
        false,
        false,
    )?;
    assert!(s.sprites.is_empty());
    assert_eq!((s.mode, s.remaining), (Mode::Delay, 250));
    v.publish(&mut h, ClientId(1), &b, &s, None, false)?;
    assert_eq!(
        h.0[0]["layers"][0]["transition"]["effect"]["kind"],
        "crossfade"
    );
    Ok(())
}

#[derive(Default)]
struct PendingImage(std::sync::atomic::AtomicBool);
impl crysirror_core::service::ImageMetadata for PendingImage {
    fn prepare_metadata(&self, asset: &str) -> crysirror_core::Result<bool> {
        assert_eq!(asset, "a.png");
        Ok(self.0.swap(true, std::sync::atomic::Ordering::Relaxed))
    }
    fn size(&self, _: &str) -> crysirror_core::Result<[u32; 2]> {
        assert!(self.0.load(std::sync::atomic::Ordering::Relaxed));
        Ok([81, 45])
    }
}
#[test]
fn character_poll_retains_metadata_job_and_reuses_sprite_slot() -> Result<()> {
    let mut b = Book::parse(&work(8))?;
    b.nodes.get_mut("one").unwrap().ops = script::compile(
        ".CharSet A a.png BOTTOM RIGHT\r\n.CharSet a a.png MIDDLE CENTER\r\n.CharDelete a",
        8,
    )?;
    let mut s = State::new(&b);
    s.start(&b)?;
    let mut h = Host(vec![]);
    let mut a = PreparedAudioChannels::new(ClientId(1));
    let mut v = view::Display::default();
    let mut tick = |s: &mut State| {
        player::execute(
            &b,
            s,
            &mut a,
            &mut v,
            &mut h,
            ClientId(1),
            100,
            0,
            false,
            false,
        )
    };
    assert!(tick(&mut s)?);
    assert_eq!(s.pc, 0);
    assert!(s.sprites.is_empty());
    assert!(!tick(&mut s)?);
    assert_eq!(s.pc, 1);
    assert_eq!(s.sprites[0].rect, [559, 435, 81, 45]);
    assert!(!tick(&mut s)?);
    assert_eq!(s.sprites.len(), 1);
    assert_eq!(s.sprites[0].rect, [280, 218, 81, 45]);
    assert!(!tick(&mut s)?);
    assert!(s.sprites.is_empty());
    Ok(())
}

#[test]
fn background_and_character_transitions_have_distinct_defaults() -> Result<()> {
    for version in [7, 8] {
        let mut data = work(version);
        data[2401..2407].copy_from_slice(b"\x05BLEND");
        data[2366..2370].copy_from_slice(&750u32.to_le_bytes());
        data[2434..2439].copy_from_slice(b"\x04NONE");
        let mut b = Book::parse(&data)?;
        assert_eq!(b.character_fade.ms, 0);
        b.nodes.get_mut("one").unwrap().ops =
            script::compile(".GraphFill 1 2 3\r\n.GraphLoad b.png 4 0 123", version)?;
        let mut s = State::new(&b);
        s.start(&b)?;
        let mut h = Host(vec![]);
        let mut a = PreparedAudioChannels::new(ClientId(1));
        let mut v = view::Display::default();
        player::execute(
            &b,
            &mut s,
            &mut a,
            &mut v,
            &mut h,
            ClientId(1),
            100,
            0,
            false,
            false,
        )?;
        assert_eq!(s.fills, [[1, 2, 3, 255]]);
        assert_eq!((s.remaining, s.mode), (750, Mode::Delay));
        assert_eq!(v.transition.take().unwrap().kind, "BLEND");
        s.mode = Mode::Read;
        player::execute(
            &b,
            &mut s,
            &mut a,
            &mut v,
            &mut h,
            ClientId(1),
            100,
            0,
            false,
            false,
        )?;
        assert_eq!(s.remaining, 123);
        assert_eq!(v.transition.take().unwrap().kind, "BLEND");
        assert!(s.fills.is_empty());
    }
    Ok(())
}

#[test]
fn custom_rules_resolve_windows_paths_and_drive_both_graph_commands() -> Result<()> {
    for version in [7, 8] {
        let mut data = work(version);
        data[2401..2406].copy_from_slice(b"\x04NONE");
        data[2366..2370].copy_from_slice(&500u32.to_le_bytes());
        let mut b = Book::parse(&data)?;
        b.nodes.get_mut("one").unwrap().ops = script::compile(
            ".GraphLoad bg.png \"@Folder\\a B.PNG\" 0\r\n.GraphFill 0 0 0 100 @door 32 750",
            version,
        )?;
        let ops = &b.nodes["one"].ops;
        assert_eq!(ops[0].mask(), Some("trans/folder/a b.png"));
        assert_eq!(ops[1].mask(), Some("trans/door"));
        b.assets
            .insert("trans/folder/a b.png".into(), "Trans/Folder/A B.PNG".into());
        let mut s = State::new(&b);
        s.start(&b)?;
        let mut h = Host(vec![]);
        let mut a = PreparedAudioChannels::new(ClientId(1));
        let mut v = view::Display::default();
        for (i, (path, feather, ms)) in
            [("Trans/Folder/A B.PNG", 1, 500u32), ("trans/door", 32, 750)]
                .into_iter()
                .enumerate()
        {
            s.mode = Mode::Read;
            player::execute(
                &b,
                &mut s,
                &mut a,
                &mut v,
                &mut h,
                ClientId(1),
                100,
                0,
                false,
                false,
            )?;
            assert_eq!(
                s.remaining,
                if version == 7 {
                    ms
                } else {
                    ms + ms.div_ceil(100)
                }
            );
            v.publish(&mut h, ClientId(1), &b, &s, None, false)?;
            let t = &h.0[i]["layers"][0]["transition"];
            assert_eq!(t["duration_ms"], ms);
            assert_eq!(
                t["effect"],
                json!({"kind":"percent_rule","asset":path,"feather":feather,"per_channel":version==7})
            );
        }
    }
    Ok(())
}

#[test]
fn mask_fallback_order_and_invalid_names() {
    let mut entries = Map::from([
        ("rule.png".into(), "Rule.PNG".to_string()),
        ("rule.bmp".into(), "RULE.bmp".into()),
    ]);
    assert_eq!(work::rule_file(&entries, "rule.bmp"), "RULE.bmp");
    assert_eq!(work::rule_file(&entries, "rule"), "Rule.PNG");
    entries.remove("rule.png");
    assert_eq!(work::rule_file(&entries, "rule.jpg"), "RULE.bmp");
    for bad in ["@", "@../x", "@\\x", "@dir/../file", "@/outside"] {
        assert!(
            script::compile(&format!(".GraphFill 0 0 0 100 {bad}"), 7).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn named_panels_wait_for_images_and_keep_independent_bounds() -> Result<()> {
    for cmd in [
        ".WindowSet Text",
        ".WindowHide",
        ".LinkWindowSet Text",
        ".LinkWindowDefault",
    ] {
        assert!(script::compile(cmd, 8).is_err());
    }
    let mut bytes = work(9);
    // One counter. The first window uses a duplicate name, the last wins.
    let off = 2488 + 4 + 4 + "count".len() + 13 + 4;
    let mut table = 3i32.to_le_bytes().to_vec();
    for (key, rect) in [
        ("Text", [1i32, 2, 3, 4]),
        ("Text", [32, 310, 600, 470]),
        ("Links", [50, 40, 250, 88]),
    ] {
        for arg in [key, "A.png", "BOTTOM", "RIGHT"] {
            string(&mut table, arg);
        }
        for edge in rect {
            table.extend(edge.to_le_bytes())
        }
    }
    bytes.splice(off..off + 4, table);
    let mut b = Book::parse(&bytes)?;
    assert!(state::Panel::new(&b, "text").is_err());
    b.nodes.get_mut("two").unwrap().ops = script::compile(
        ".WindowSet Text\r\n.LinkWindowSet Links\r\n.CharClear\r\n文字;",
        9,
    )?;
    let mut s = State::new(&b);
    s.enter(&b, "two")?;
    s.counters.insert("count".into(), 2);
    let mut h = Host(vec![]);
    let mut a = PreparedAudioChannels::new(ClientId(1));
    let mut v = view::Display::default();
    let mut step = |s: &mut State| {
        player::execute(
            &b,
            s,
            &mut a,
            &mut v,
            &mut h,
            ClientId(1),
            100,
            0,
            false,
            false,
        )
    };
    assert!(step(&mut s)?);
    assert!(s.window.is_none() && s.pc == 0);
    assert!(!step(&mut s)?);
    assert_eq!(s.window.as_ref().unwrap().image, Some([559, 435, 81, 45]));
    step(&mut s)?;
    assert!(s.link_window.as_ref().unwrap().image.is_none());
    step(&mut s)?;
    assert_eq!(s.mode, Mode::Choice);
    assert_eq!((s.runs[0].x, s.runs[0].y), (32., 310.));
    assert_eq!(s.links(&b).len(), 1);
    assert_eq!(view::row(s.choice_rows(&b), 1, 0), [50, 40, 200, 28]);
    let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    restored.validate(&b)?;
    restored.window.as_mut().unwrap().bounds[0] = 0;
    assert!(restored.validate(&b).is_err());
    Ok(())
}

#[test]
fn package_ranges_are_bounded_and_names_are_canonical() -> Result<()> {
    use crysirror_core::{service::MemoryAssetReader, vfs::VfsProvider};
    let mut data = vec![0; 1024];
    data[..2].copy_from_slice(b"MZ");
    data[60] = 128;
    data[128..132].copy_from_slice(b"PE\0\0");
    data[134] = 1;
    data[148] = 224;
    data[152..154].copy_from_slice(&0x10bu16.to_le_bytes());
    data[392..400].copy_from_slice(&[0, 2, 0, 0, 0, 2, 0, 0]);
    data.extend(b"\x0cPackageFile2\x02\0");
    let project = work(9);
    let entry = |name: &str, offset: u32, size: u32| {
        let mut record = [0; 264];
        record[0] = name.len() as u8;
        record[1..1 + name.len()].copy_from_slice(name.as_bytes());
        record[256..260].copy_from_slice(&offset.to_le_bytes());
        record[260..].copy_from_slice(&size.to_le_bytes());
        record
    };
    data.extend(entry("AUTORUN.YNE", 3, project.len() as u32));
    let pos = data.len();
    data.extend(entry("Dir\\Pic.bmp", 0, 3));
    data.extend([1, 2, 3]);
    data.extend(&project);
    let index = |bytes: &[u8]| Package::index(Arc::new(MemoryAssetReader(Arc::from(bytes))));
    let p = index(&data)?;
    assert_eq!(p.read("dir/PIC.bmp")?, [1, 2, 3]);
    assert_eq!(p.read("autorun.yne")?, project);
    assert!(index(&data[..data.len() - 1]).is_err());
    for name in ["../pic", "C:/pic", "/pic", "Autorun.yne"] {
        data[pos..pos + 264].copy_from_slice(&entry(name, 0, 3));
        assert!(index(&data).is_err(), "{name}");
    }
    data[pos..pos + 264].copy_from_slice(&entry("pic", 0, 3));
    data[pos + 267] = 0;
    assert!(index(&data).is_err());
    Ok(())
}

#[test]
fn panel_default_restores_original_line_and_link_geometry() -> Result<()> {
    let mut b = Book::parse(&work(9))?;
    b.windows.insert(
        "Box".into(),
        work::Window {
            file: String::new(),
            vert: 0,
            horiz: 0,
            bounds: [30, 100, 260, 146],
        },
    );
    b.nodes.get_mut("two").unwrap().ops = script::compile(
        ".WindowSet Box\r\n.LinkWindowSet Box\r\nA\r\nB;\r\n.WindowHide\r\n.LinkWindowDefault\r\nC\r\nD;",
        9,
    )?;
    let mut s = State::new(&b);
    s.enter(&b, "two")?;
    s.counters.insert("count".into(), 2);
    let mut h = Host(vec![]);
    let mut a = PreparedAudioChannels::new(ClientId(1));
    let mut v = view::Display::default();
    let mut step = |s: &mut State| {
        player::execute(
            &b,
            s,
            &mut a,
            &mut v,
            &mut h,
            ClientId(1),
            100,
            0,
            false,
            false,
        )
    };
    step(&mut s)?;
    step(&mut s)?;
    assert_eq!(s.mode, Mode::Page);
    assert_eq!(s.runs[0].text, "A");
    s.page();
    s.mode = Mode::Read;
    step(&mut s)?;
    assert_eq!(s.bounds(), state::PAGE);
    step(&mut s)?;
    assert_eq!(s.mode, Mode::Choice);
    assert_eq!(s.links(&b).len(), 2);
    assert_eq!(view::row(s.choice_rows(&b), 2, 1), [26, 54, 564, 28]);
    assert_eq!(s.runs[1].text, "D");
    assert_eq!((s.runs[1].x, s.runs[1].y), (26., 54.));
    Ok(())
}

// Assemble the early formats in serialization order, independent of the
// reader's absolute offsets. The second node sorts before the entry point.
fn early(version: u8) -> Vec<u8> {
    fn fixed(v: &mut Vec<u8>, s: &str, capacity: usize) {
        v.push(s.len() as u8);
        v.extend(s.as_bytes());
        v.resize(v.len() + capacity - s.len(), 0);
    }
    let mut d = Vec::new();
    if version > 0 {
        fixed(&mut d, "YuukiNovel WorkFile", 32);
        d.extend(u32::from(version).to_le_bytes());
    }
    d.extend([0x55; 8]);
    if version > 0 {
        for name in ["z", "Logo.bmp", "Title.bmp", "Cover.mid", ""] {
            fixed(&mut d, name, 255);
        }
        d.extend([0; 4]);
        fixed(&mut d, "", 255);
        d.push(0);
    }
    if version >= 2 {
        for name in ["Title", "", "click.wav"] {
            fixed(&mut d, name, 255);
        }
        for value in [15u32, 3, 7, 400] {
            d.extend(value.to_le_bytes());
        }
        d.extend([0, 0]);
        for value in [0u32, 22, 1] {
            d.extend(value.to_le_bytes());
        }
        d.push(1);
        for value in [0x123456u32, 0, 255, 0x345678] {
            d.extend(value.to_le_bytes());
        }
    }
    if version >= 4 {
        fixed(&mut d, "SHUTTER", 32);
        fixed(&mut d, "BLEND", 32);
        d.extend(3u32.to_le_bytes());
        d.extend(300u32.to_le_bytes());
        d.extend([0; 6]);
    }
    if version >= 6 {
        d.push(2);
    }
    if version >= 5 {
        d.extend([0x88; 4]);
    }
    if version >= 3 {
        d.extend(2i32.to_le_bytes());
        for key in ["選択", "other"] {
            string(&mut d, key);
            for v in [2i32, -8, 8] {
                d.extend(v.to_le_bytes());
            }
            if version >= 5 {
                d.push(u8::from(key == "選択"));
            }
        }
    }
    d.extend(2i32.to_le_bytes());
    for name in ["z", "a"] {
        string(&mut d, name);
        d.extend([0; 8]);
        string(&mut d, ".GraphFill 1 2 3\r\n本文@");
        d.push(1);
        for i in 0..8 {
            d.push(u8::from(i == 7));
            string(&mut d, "");
            string(&mut d, "a");
            d.push(u8::from(version >= 3));
            string(&mut d, if version >= 3 { "選択" } else { "" });
            d.extend(2i32.to_le_bytes());
        }
    }
    d
}

#[test]
fn early_chart_offsets_counter_gates_and_defaults() -> Result<()> {
    for v in 1..=6 {
        let bytes = early(v);
        let b = Book::parse(&bytes)?;
        assert_eq!(b.version, v);
        assert_eq!(b.first, "z");
        assert_eq!(
            (&b.logo, &b.cover, &b.music),
            (&"logo.bmp".into(), &"title.bmp".into(), &"cover.mid".into())
        );
        assert_eq!(b.counters.len(), if v < 3 { 0 } else { 2 });
        let mut state = State::new(&b);
        state.start(&b)?;
        if v >= 3 {
            assert_eq!(b.counters["選択"].shared, v >= 5);
            assert!(!b.counters["other"].shared);
            assert_eq!(state.links(&b).len(), 1);
            state.change(&b, "選択", true, -1, None)?;
            assert!(state.links(&b).is_empty());
            state.start(&b)?;
            assert_eq!(state.counters["選択"], if v >= 5 { 1 } else { 2 });
            state.change(&b, "選択", false, 2, None)?;
        }
        state.branch(&b)?;
        assert_eq!(state.node, "a");
        if v == 1 {
            assert_eq!(
                (b.speed, b.font.size, b.highlight),
                (30, 28, [0, 255, 255, 255])
            );
            assert_eq!(b.background_fade.kind, "BLIND");
            assert_eq!(b.background_ms, 500);
            assert!(b.title.is_empty() && b.click.is_empty());
        } else {
            assert_eq!(
                (b.speed, b.font.size, b.highlight),
                (15, 22, [120, 86, 52, 255])
            );
            assert_eq!(
                b.background_fade.kind,
                if v <= 3 { "BLEND" } else { "SHUTTER" }
            );
            assert_eq!((b.background_fade.variant, b.background_ms), (7, 400));
            assert_eq!((b.title.as_str(), b.click.as_str()), ("Title", "click.wav"));
        }
        assert_eq!(b.character_fade.kind, if v < 4 { "NONE" } else { "BLEND" });
        for end in [0, 20, 36, 1585, bytes.len() - 1] {
            assert!(Book::parse(&bytes[..end]).is_err())
        }
    }
    Ok(())
}

#[test]
fn old_transition_ordinals_and_invalid_sources() -> Result<()> {
    for v in [2, 3] {
        let mut d = early(v);
        for (ix, kind) in [
            "BLIND",
            "SHUTTER",
            "BLEND",
            "PUZZLE",
            "NONE",
            "R-SUTTER",
            "CAMERA",
            "WIND",
            "CROSSLINE",
        ]
        .iter()
        .enumerate()
        {
            d[2358] = ix as u8 + 1;
            assert_eq!(&Book::parse(&d)?.background_fade.kind, kind);
        }
        d[2358] = 10;
        assert!(Book::parse(&d).is_err());
        d[33] = 0;
        assert!(Book::parse(&d).is_err());
    }
    Ok(())
}

#[test]
fn alpha_chart_has_no_header_and_preserves_ordinal_zero() -> Result<()> {
    use crysirror_core::service::MemoryAssetReader;
    let mut data = early(0);
    let probe = |bytes: &[u8]| recognizes_alpha(&MemoryAssetReader(Arc::from(bytes)));
    assert!(probe(&data)?);
    assert!(Book::parse(&data).is_err());
    let b = Book::parse_alpha(&data)?;
    assert_eq!((b.first.as_str(), b.font.size), ("z", 28));
    assert!(b.counters.is_empty() && b.cover.is_empty());
    assert!(!probe(&data[..30])?);
    assert!(Book::parse_alpha(&data[..data.len() - 1]).is_err());
    data[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(!probe(&data)?);
    assert!(!probe(&[0; 1024])?);
    Ok(())
}
