// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::{FontMetrics, MediaInfo};

fn run(s: &mut State, op: u32, args: &[i32], data: &[u8]) -> Result<Output> {
    run_fps(s, op, args, data, None)
}
fn run_fps(s: &mut State, op: u32, args: &[i32], data: &[u8], fps: Option<u32>) -> Result<Output> {
    let mut record = crate::tests::node(7, 420, op, b"");
    for (arg, field) in args.iter().zip(record[16..144].chunks_exact_mut(4)) {
        field.copy_from_slice(&arg.to_le_bytes());
    }
    record.truncate(216);
    record.extend_from_slice(&(data.len() as u32).to_le_bytes());
    record.extend_from_slice(data);
    record.resize(record.len() + 31 * 4, 0);
    let mut script = Script::new([NEKO_HEADER, &1u32.to_le_bytes(), &record].concat())?;
    script.fps = fps;
    s.pc = 7;
    s.neko.canvas = [1280, 720];
    script.step(s)
}

struct Probe(MediaPhase, Vec<MediaRequest>);
impl crysirror_core::service::FileSystem for Probe {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
        panic!()
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
        panic!()
    }
}
impl HostServices for Probe {
    fn submit(
        &mut self,
        _: ClientId,
        _: &[crysirror_core::state::Command],
    ) -> crysirror_core::Result<()> {
        panic!()
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn font_metrics(&self, font: &str, size: f32, c: char) -> crysirror_core::Result<FontMetrics> {
        assert_eq!((font, size), ("default", 20.));
        Ok(FontMetrics {
            advance: if c.is_ascii() { 10. } else { 20. },
            ascent: 16.,
            descent: -4.,
        })
    }
    fn media_request(&mut self, _: ClientId, r: MediaRequest) -> crysirror_core::Result<VfsPath> {
        self.1.push(r);
        VfsPath::new(Mount::Asset, "__surface/42")
    }
    fn media_info(&self, _: ClientId, _: u32) -> crysirror_core::Result<MediaInfo> {
        Ok(MediaInfo {
            phase: self.0,
            position_ms: 33,
            published_frames: 1,
            paused: false,
            frame_ms: 33,
            size: Some([640, 480]),
            duration_ms: None,
        })
    }
}
fn draw(s: &State) -> Layers {
    let mut layers = Layers::new();
    s.neko.draw_media(&s.scene, &mut layers, s.neko.canvas);
    layers
}

#[test]
fn load_text_measures_cp932_anchors_draws_shadow_and_rekeys() {
    let mut s = State::default();
    let h = Probe(MediaPhase::Stopped, vec![]);
    for (anchor, x, y) in [(0, 4, -2), (1, 628, 347), (2, 458, 347), (3, 798, 347)] {
        let args = [anchor, 4, -2, 12, 0, 0, 0, 257, -1, 3, 50, 60, 70, 1, 1, 20];
        assert!(matches!(
            run(&mut s, 93, &args, b"A\x82\xa0"),
            Ok(Output::NekoText(12))
        ));
        s.neko.measure_text(&h, 12, &mut s.scene).unwrap();
        let layers = draw(&s);
        assert_eq!(layers[&100014]["rect"], json!([x, y, 32, 22]));
        assert_eq!(layers.len(), 1);
        let bitmap = &layers[&100014]["paint"];
        assert_eq!(bitmap["kind"], "snapshot");
        assert_eq!(bitmap["size"], json!([32, 22]));
        let ink = &bitmap["layers"];
        assert_eq!(ink[2]["paint"]["text"], "Aあ");
        assert_eq!(ink[2]["paint"]["color"], json!([1, 255, 3, 255]));
        assert_eq!(ink[2]["rect"], json!([0, 0, 30, 20]));
        assert_eq!(ink[1]["rect"], json!([2, 2, 30, 20]));
        assert_eq!(ink[1]["paint"]["color"], json!([50, 60, 70, 255]));
    }
    assert_eq!(s.lines, 0);
    run(&mut s, 120, &[12, 24], b"").unwrap();
    s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko).unwrap()).unwrap();
    assert!(s.neko.scene_valid());
    assert_eq!(
        draw(&s)[&100026]["paint"]["layers"][2]["paint"]["text"],
        "Aあ"
    );
    assert!(!draw(&s).contains_key(&100014));
    run(&mut s, 17, &[24], b"").unwrap();
    assert!(draw(&s).is_empty());
}

#[test]
fn load_text_rejects_unknown_raster_mode_without_destroying_previous_label() {
    let mut s = State::default();
    let mut args = [0, 5, 6, 12, 0, 0, 0, 1, 2, 3, 4, 5, 6, 1, 0, 20];
    run(&mut s, 93, &args, b"AB").unwrap();
    s.neko
        .measure_text(&Probe(MediaPhase::Stopped, vec![]), 12, &mut s.scene)
        .unwrap();
    args[14] = 13;
    assert!(run(&mut s, 93, &args, b"CD").is_err());
    let layers = draw(&s);
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[&100014]["rect"], json!([5, 6, 20, 20]));
    assert_eq!(layers[&100014]["paint"]["text"], "AB");
}

#[test]
fn movie_starts_with_sound_and_loop_uses_width_scale_then_ends_by_slot() {
    let mut s = State::default();
    let mut h = Probe(MediaPhase::Loading, vec![]);
    let client = ClientId(5);
    assert!(
        matches!(run(&mut s,100,&[0,0,0,4096,0,0,0,0,0,2],b"loop.wmv"),Ok(Output::NekoMovie(4096,n)) if n=="loop.wmv")
    );
    s.neko
        .begin_movie(&mut h, client, 4096, "movie/loop.wmv".into())
        .unwrap();
    assert!(
        matches!(&h.1[0],MediaRequest::Play{looping:true,audio:true,asset,..} if asset=="movie/loop.wmv")
    );
    assert!(s.neko.movies_busy());
    s.neko.poll_movies(&mut h, client, &mut s.scene).unwrap();
    assert!(draw(&s).is_empty());
    h.0 = MediaPhase::Playing;
    s.neko.poll_movies(&mut h, client, &mut s.scene).unwrap();
    assert_eq!(draw(&s)[&104098]["rect"], json!([0, 0, 1280, 960]));
    assert_eq!(draw(&s)[&104098]["paint"]["asset"], "__surface/42");
    run(&mut s, 120, &[4096, 33], b"").unwrap();
    assert!(draw(&s).contains_key(&100035));
    run(&mut s, 101, &[33], b"").unwrap();
    assert!(draw(&s).is_empty());
    s.neko.poll_movies(&mut h, client, &mut s.scene).unwrap();
    assert!(!s.neko.movies_busy());
    assert!(matches!(&h.1[1],MediaRequest::Remove{id} if *id==h.1[0].id()));
}

#[test]
fn movie_empty_name_ignored_and_decode_failure_propagated() {
    let mut s = State::default();
    let mut h = Probe(MediaPhase::Failed, vec![]);
    let client = ClientId(4);
    assert!(matches!(run(&mut s, 100, &[], b""), Ok(Output::Continue)));
    assert!(!s.neko.movies_busy());
    run(&mut s, 100, &[0, 0, 0, 1], b"intro.wmv").unwrap();
    s.neko
        .begin_movie(&mut h, client, 1, "intro.wmv".into())
        .unwrap();
    assert!(matches!(&h.1[0], MediaRequest::Play { looping: false, .. }));
    assert!(s.neko.poll_movies(&mut h, client, &mut s.scene).is_err());
    h.0 = MediaPhase::Ended;
    s.neko.poll_movies(&mut h, client, &mut s.scene).unwrap();
    assert!(!s.neko.movies_busy());
    assert!(matches!(&h.1[1], MediaRequest::Remove { .. }));
}

#[test]
fn label_bitmap_styles_have_native_edges_ink_order_and_anchor() -> Result<()> {
    let h = Probe(MediaPhase::Stopped, vec![]);
    let mut s = State::default();
    // Base "AB" is 20x20. Width -1 in modes 4 and 7 is intentional.
    for (style, (w, hgt, count, x, y)) in [
        (22, 22, 2, 0, 0),
        (22, 22, 5, 1, 1),
        (21, 22, 5, 0, 1),
        (19, 22, 5, 2, 1),
        (22, 21, 5, 1, 0),
        (22, 21, 5, 1, 1),
        (19, 22, 5, 0, 1),
        (22, 20, 5, 1, 0),
        (25, 25, 6, 1, 1),
        (20, 25, 6, 0, 1),
        (21, 25, 5, 1, 1),
        (20, 25, 4, 0, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let args = [
            1,
            0,
            0,
            8,
            0,
            0,
            0,
            1,
            2,
            3,
            4,
            5,
            6,
            1,
            style as i32 + 1,
            20,
        ];
        run(&mut s, 93, &args, b"AB")?;
        s.neko.measure_text(&h, 8, &mut s.scene)?;
        let layers = draw(&s);
        assert_eq!(
            layers[&100010]["rect"],
            json!([(1280 - w) / 2, (720 - hgt) / 2, w, hgt])
        );
        let paint = &layers[&100010]["paint"];
        serde_json::from_value::<crysirror_scene::layer::Paint>(paint.clone())?.validate()?;
        assert_eq!(paint["size"], json!([w, hgt]));
        let ink = paint["layers"].as_array().unwrap();
        assert_eq!(ink.len(), count + 1);
        for layer in &ink[1..count] {
            assert_eq!(layer["paint"]["color"], json!([4, 5, 6, 255]));
        }
        assert_eq!(ink[count]["rect"], json!([x, y, 20, 20]));
        assert_eq!(ink[count]["paint"]["color"], json!([1, 2, 3, 255]));
        match args[14] {
            3 | 7 => assert_eq!(ink[1]["rect"][0], -1),
            5 | 8 => assert_eq!(ink[2]["rect"][1], -1),
            9 | 10 => assert_eq!(ink[5]["rect"], json!([3, 3, 20, 20])),
            _ => {}
        }
    }
    Ok(())
}

#[test]
fn load_text_fallthrough_preserves_label_and_skips_unknown_anchor() -> Result<()> {
    let h = Probe(MediaPhase::Stopped, vec![]);
    let mut s = State::default();
    run(
        &mut s,
        93,
        &[4, 123, 456, 8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 1, 0, 20],
        b"AB",
    )?;
    s.neko.measure_text(&h, 8, &mut s.scene)?;
    assert_eq!(draw(&s)[&100010]["rect"], json!([0, 0, 20, 20]));
    // a4=2 does not load a bitmap. It still writes the position and opacity.
    s.scene.sprites.get_mut(&8).unwrap().pose[4] = 40;
    assert!(matches!(
        run(&mut s, 93, &[3, 1, -1, 8, 2], b"CD")?,
        Output::Continue
    ));
    assert_eq!(draw(&s)[&100010]["rect"], json!([801, 349, 20, 20]));
    run(&mut s, 93, &[-1, 7, 8, 8, 2], b"EF")?;
    let layers = draw(&s);
    assert_eq!(layers[&100010]["rect"], json!([801, 349, 20, 20]));
    assert_eq!(layers[&100010]["paint"]["text"], "AB");
    assert_eq!(layers[&100010]["paint"]["color"], json!([1, 2, 3, 255]));
    Ok(())
}

#[test]
fn media_queues_keep_incoming_slots_out_of_the_outgoing_capture() -> Result<()> {
    let mut h = Probe(MediaPhase::Playing, vec![]);
    let client = ClientId(5);
    for stage in [0, 1, 2] {
        let mut s = State::default();
        // 101's exclusion concerns the removed object, not the next
        // active insertion in the same numerical slot.
        run(&mut s, 101, &[17, 1], b"")?;
        let args = [0, 0, 0, 17, stage, 29, 240, 0, 0, 1];
        assert!(matches!(
            run(&mut s, 100, &args, b"loop.wmv")?,
            Output::NekoMovie(17, _)
        ));
        s.neko
            .begin_movie(&mut h, client, 17, "movie/loop.wmv".into())?;
        s.neko.poll_movies(&mut h, client, &mut s.scene)?;
        if stage < 2 {
            run(
                &mut s,
                93,
                &[0, 4, 7, 8, stage, 0, 0, 1, 2, 3, 4, 5, 6, 1, 2, 20],
                b"AB",
            )?;
            s.neko.measure_text(&h, 8, &mut s.scene)?;
        }
        s.neko
            .media_transition(&mut s.scene, 1, 100, &Layers::new());
        let mut composite = s.scene.layers([1280, 720]);
        s.neko.draw_media(&s.scene, &mut composite, [1280, 720]);
        assert_eq!(composite.contains_key(&100019), stage == 1);
        assert_eq!(composite[&400019]["paint"]["asset"], "__surface/42");
        if stage < 2 {
            assert_eq!(composite.contains_key(&100010), stage == 1);
            assert_eq!(composite[&400010]["paint"]["kind"], "snapshot");
        }
        assert!(!s.neko.actions.has_active());
        s.scene.animate(101);
        assert!(draw(&s).contains_key(&100019));
        assert!(matches!(
            run(&mut s, 100, &args, b"other.wmv")?,
            Output::Continue
        ));
        assert!(s.neko.movie_slot.is_none());
        assert_eq!(draw(&s)[&100019]["paint"]["asset"], "__surface/42");
    }
    Ok(())
}

#[test]
fn active_label_fades_the_composed_surface_once_and_rejects_unknown_effect_before_replacement()
-> Result<()> {
    let h = Probe(MediaPhase::Stopped, vec![]);
    let mut s = State::default();
    let mut args = [0, 4, 7, 8, 1, 1, 100, 1, 2, 3, 4, 5, 6, 1, 9, 20];
    run_fps(&mut s, 93, &args, b"AB", Some(20))?;
    s.neko.measure_text(&h, 8, &mut s.scene)?;
    assert_eq!(draw(&s)[&100010]["opacity"], 0);
    s.neko.actions.advance(&mut s.scene);
    let layers = draw(&s);
    assert_eq!(layers[&100010]["opacity"], 127);
    assert_eq!(
        layers[&100010]["paint"]["layers"][1]["paint"]["color"][3],
        255
    );
    args[5] = 3;
    assert!(run_fps(&mut s, 93, &args, b"replacement", Some(20)).is_err());
    assert_eq!(draw(&s), layers);
    s.neko.actions.advance(&mut s.scene);
    assert_eq!(draw(&s)[&100010]["opacity"], 255);
    Ok(())
}
