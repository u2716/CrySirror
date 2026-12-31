// SPDX-License-Identifier: MPL-2.0
use super::*;

fn script(rev: &[u8; 8], code: &[u32]) -> Result<Script> {
    let n = code.len() as u32;
    let mut bytes = rev.to_vec();
    for w in [8, 4, 2, 2, 1, 0, 28, 0, n, 0, n, 0, n].iter().chain(code) {
        bytes.extend(w.to_le_bytes());
    }
    Script::new(bytes)
}
fn run(s: &mut State, code: &[u32]) -> Result<Output> {
    let script = script(b"SYS4448 ", code)?;
    s.pc = 0;
    let result = script.step(s)?;
    assert_eq!(s.pc as usize, code.len());
    Ok(result)
}
fn window(s: &mut State, width: u32) -> Result<()> {
    run(s, &[0x70, 0, 1, 0, width, 0, 200, 0, 10, 0, 20])?;
    Ok(())
}

#[test]
fn age_text_number_as_string_publishes_wide_cells_and_preserves_ascii_conversion() -> Result<()> {
    let mut s = State::default();
    s.size = 16;
    s.age.bold = true; // Force positioned glyphs, including the widened digit.
    window(&mut s, 1024)?;
    s.put(4, 5)?;
    s.strings.insert(0, "素材".into());
    run(&mut s, &[0x193, 5, 1, 5, 0, 3, 4])?;
    assert_eq!(s.strings[&1], "素材５");
    run(&mut s, &[0x6e, 0, 0, 5, 1])?;
    s.put(LOCAL + 1, -42)?;
    s.age.refs.insert(0, (9, 1));
    run(&mut s, &[0x6e, 0, 1, 12, 0])?;
    run(&mut s, &[0x6e, 0, 1, 0, i32::MIN as u32])?;
    let layout = &s.scene.layouts[&1];
    assert_eq!(layout.runs[1].text, "－４２");
    assert_eq!(layout.runs[2].text, "－２１４７４８３６４８");
    assert_eq!(layout.cursor, [17 * 16, 0]);
    let layers = s.scene.layers([1200, 800]);
    assert!(
        layers
            .values()
            .any(|l| l["paint"]["glyphs"][2]["character"] == "５")
    );
    run(&mut s, &[0x1c8, 5, 2, 9, 1])?;
    assert_eq!(s.strings[&2], "-42");
    Ok(())
}

#[test]
fn age_text_float_decimal_is_question_mark_in_ordinary_string_context() -> Result<()> {
    let mut s = State::default();
    s.floats.insert(LOCAL, (-1.25f32).to_bits());
    s.floats.insert(1, 0.5f32.to_bits());
    run(&mut s, &[0x192, 5, 1, 10, 0])?;
    assert_eq!(s.strings[&1], "－１？２５００００");
    run(&mut s, &[0x193, 5, 2, 4, 1, 1, (-0.0f32).to_bits()])?;
    assert_eq!(s.strings[&2], "０？５０００００－０？００００００");
    run(&mut s, &[0x194, 3, 9, 1, (-1.25f32).to_bits(), 5, 1])?;
    assert_eq!(s.ints[&9], 1);
    assert!(run(&mut s, &[0x192, 5, 1, 10, 4]).is_err());
    assert!(run(&mut s, &[0x192, 5, 1, 1, f32::INFINITY.to_bits()]).is_err());
    assert_eq!(s.strings[&1], "－１？２５００００");
    Ok(())
}

fn catalog(text: &str, count: u32) -> Catalog {
    let (packed, _, errors) = encoding_rs::SHIFT_JIS.encode(text);
    assert!(!errors);
    let mut bytes = vec![0; 84];
    bytes.extend((packed.len() as u32).to_le_bytes());
    bytes.extend(count.to_le_bytes());
    bytes.extend_from_slice(&packed);
    Catalog {
        save_header: vec![0; 0x12c],
        opened: Default::default(),
        appends: Default::default(),
        bytes,
        archives: 1,
        count: 1,
        records: 0,
    }
}
#[test]
fn age_text_justify_entries_are_individual_cp932_values_without_a_default() -> Result<()> {
    let c = catalog(
        "JUSTIFYCHAR\0、\0OTHER\0Q\0justifychar\0）\0JUSTIFYCHAR\0AB\0",
        4,
    );
    assert_eq!(c.setting("justifychar")?, Some(&[0x81, 0x41][..]));
    let rows = |rev: &[u8; 8], c: &Catalog, t: &str| -> Result<Vec<String>> {
        let mut p = script(rev, &[0x6e, 0, 1, 5, 1])?;
        p.load_justify(c)?;
        let mut s = State::default();
        s.strings.insert(1, t.to_owned());
        s.size = 20;
        window(&mut s, 20)?;
        s.pc = 0;
        p.step(&mut s)?;
        Ok(s.scene.layouts[&1]
            .runs
            .iter()
            .map(|r| r.text.clone())
            .collect())
    };
    assert_eq!(rows(b"SYS4438 ", &c, "山、）")?, ["山、）"]);
    assert_eq!(rows(b"SYS4438 ", &c, "山。")?, ["山", "。"]);
    assert_eq!(rows(b"SYS4438 ", &c, "山A")?, ["山", "A"]);
    assert_eq!(rows(b"SYS4438 ", &catalog("", 0), "山、")?, ["山", "、"]);
    assert_eq!(rows(b"SYS4433 ", &c, "山。")?, ["山。"]);
    assert_eq!(rows(b"SYS4433 ", &c, "山）")?, ["山", "）"]);
    Ok(())
}

#[test]
fn age_text_line_ranges_check_allocated_layout_and_live_object_map() -> Result<()> {
    let mut s = State::default();
    run(&mut s, &[0x25d, 0, 1, 0, 707, 0, 2])?;
    run(&mut s, &[0x301, 0, 1])?;
    assert!(run(&mut s, &[0x301, 0, 10]).is_err());
    window(&mut s, 24)?;
    run(
        &mut s,
        &[0x25c, 0, 0, 0, 2, 0, 9, 0, 17, 0, 0, 0, 0, 0, 20, 0, 1],
    )?;
    s.strings.insert(1, "一".into());
    run(&mut s, &[0x6e, 0, 1, 5, 1])?;
    assert!(s.age.effect_rect(707).is_none());
    run(&mut s, &[0x25d, 0, 0, 0, 707, 0, 3])?;
    Display::publish_lines(&mut s, false)?;
    assert!(s.age.effect_rect(707).is_none());
    run(&mut s, &[0x25d, 0, 1, 0, 707, 0, 3])?;
    s.age
        .bind_text_line(707, 15, [0, 0, 4, 8], [80, 60], [0, 255, 0xffffff], [0; 4])?;
    Display::publish_lines(&mut s, false)?;
    assert_eq!(s.age.effect_rect(707), Some([80, 60, 4, 8]));
    s.age.clear_text_line(707);
    Display::publish_lines(&mut s, false)?;
    assert_eq!(s.age.effect_rect(707), Some([12, 29, 20, 1]));
    // A missing handle is rebound, even if a previous publication used it.
    s.age.clear_text_line(707);
    Display::publish_lines(&mut s, false)?;
    assert_eq!(s.age.effect_rect(707), Some([12, 29, 20, 1]));
    s.age
        .bind_text_line(709, 15, [0, 0, 4, 8], [80, 60], [0, 255, 0xffffff], [0; 4])?;
    run(&mut s, &[0x301, 0, 0])?;
    assert!(s.age.effect_rect(707).is_none());
    assert!(s.age.effect_rect(709).is_none());
    assert_eq!(s.scene.layouts[&1].runs[0].visible, 0);
    run(&mut s, &[0x20a, 0, 0])?;
    assert_eq!(s.age.effect_rect(707), Some([12, 29, 20, 1]));
    run(&mut s, &[0x71, 0, 1])?;
    assert!(s.age.effect_rect(707).is_none());
    Ok(())
}

#[test]
fn age_text_full_line_publish_rebinds_pitch_and_final_tint() -> Result<()> {
    let mut s = State::default();
    window(&mut s, 20)?;
    s.size = 20;
    run(
        &mut s,
        &[0x25c, 0, 1, 0, 3, 0, 7, 0, 13, 0, 0, 0, 0, 0, 10, 0, 1],
    )?;
    run(&mut s, &[0x25d, 0, 1, 0, 330, 0, 2])?;
    run(&mut s, &[0x25f, 0, 1, 0, 0, 0, 300, 0, 0x123456])?;
    run(
        &mut s,
        &[0x25e, 0, 1, 0, 0, 0, 100, 0, (-2i32) as u32, 0, 0x334455],
    )?;
    s.strings.insert(1, "山川".into());
    run(&mut s, &[0x6e, 0, 1, 5, 1])?;
    assert_eq!(s.age.effect_rect(331), Some([13, 47, 10, 1]));
    let mut layers = crate::scene::Layers::new();
    let sources = BTreeMap::from([(13, ("line".to_owned(), [64, 32]))]);
    s.age.draw_objects(&mut layers, &sources);
    assert_eq!(
        layers[&331]["paint"]["tint"],
        serde_json::json!([0x12, 0x34, 0x56, 255])
    );
    s.spacing = 9;
    run(&mut s, &[0x20a, 0, 1])?;
    assert_eq!(s.age.effect_rect(331), Some([13, 56, 10, 1]));
    layers.clear();
    s.age.draw_objects(&mut layers, &sources);
    assert_eq!(
        layers[&331]["paint"]["tint"],
        serde_json::json!([0x33, 0x44, 0x55, 254])
    );
    Ok(())
}

fn ruby_step(s: &mut State, rev: &[u8; 8], mode: u8, op: u32) -> Result<()> {
    let mut p = if op == 0x196 {
        script(rev, &[op, 0, 1, 5, 0, 5, 1])?
    } else {
        script(rev, &[op, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])?
    };
    p.ruby_shift = mode;
    s.pc = 0;
    p.step(s)?;
    Ok(())
}

fn baselines(s: &State) -> [i64; 2] {
    let layers = s.scene.layers([640, 400]);
    let layer = &layers[&2000];
    let glyphs = &layer["paint"]["glyphs"];
    assert_eq!(glyphs[0]["character"], "山");
    assert_eq!(glyphs[1]["character"], "や");
    [0usize, 1]
        .map(|i| layer["rect"][1].as_i64().unwrap() + glyphs[i]["baseline"][1].as_i64().unwrap())
}

#[test]
fn age_text_ruby_mode_two_uses_current_padding_for_live_redraw_and_history() -> Result<()> {
    let mut s = State::default();
    window(&mut s, 320)?;
    s.size = 30;
    s.age.mode = 3;
    s.age.offset = [1, 1];
    s.strings.insert(0, "山".into());
    s.strings.insert(1, "やま".into());
    run(&mut s, &[0x260, 0, 2, 0, 0, 0, 2, 0, 2])?;
    run(&mut s, &[0x261, 0, 1])?;
    ruby_step(&mut s, b"SYS4443 ", 2, 0x196)?;
    assert_eq!(baselines(&s), [50, 18]);
    run(&mut s, &[0x260, 0, 2, 0, 2, 0, 5, 0, 1])?;
    ruby_step(&mut s, b"SYS4443 ", 2, 0x82)?;
    assert_eq!(baselines(&s), [50, 15]);
    run(&mut s, &[0x260, 0, 2, 0, 0, 0, 3, 0, 2])?;
    ruby_step(&mut s, b"SYS4443 ", 2, 0x1d1)?;
    assert_eq!(baselines(&s), [50, 17]);
    assert_eq!(s.scene.layouts[&1].runs[0].ruby.as_ref().unwrap().shift, -2);
    assert_eq!(s.scene.layouts[&1].cursor, [30, 0]);
    Ok(())
}

#[test]
fn age_text_ruby_4433_history_drops_no_extra_pixel_or_padding() -> Result<()> {
    let mut s = State::default();
    window(&mut s, 320)?;
    s.size = 20;
    s.strings.insert(0, "山".into());
    s.strings.insert(1, "やま".into());
    s.age.mode = 3;
    s.age.offset = [1, 3];
    ruby_step(&mut s, b"SYS4433 ", 0, 0x196)?;
    assert_eq!(baselines(&s), [40, 18]);
    ruby_step(&mut s, b"SYS4433 ", 0, 0x1d1)?;
    assert_eq!(baselines(&s), [40, 17]);
    ruby_step(&mut s, b"SYS4433 ", 1, 0x1d1)?;
    assert_eq!(baselines(&s), [40, 20]);
    Ok(())
}

#[test]
fn age_text_live_and_retained_rows_have_separate_extents_and_marker_offsets() -> Result<()> {
    let mut s = State::default();
    window(&mut s, 200)?;
    s.size = 20;
    s.strings.insert(0, "山".into());
    run(&mut s, &[0x7a, 0, 1, 0, 80, 0, 0])?;
    run(&mut s, &[0x6e, 0, 1, 5, 0])?;
    run(&mut s, &[0x79, 0, 1, 0, 140, 0, 0])?;
    run(&mut s, &[0x1c1, 0, 1, 0, 65, 0, 200])?;
    run(&mut s, &[0x1c1, 0, 1, 0, 60, 0, 200])?;
    run(&mut s, &[0x303, 0, 1, 0, 1, 0, (-15i32) as u32])?;
    // Live bounds [60, 140]. The centered origin is 10 + 80 - 15 - 40.
    assert_eq!(s.scene.layers([640, 400])[&2000]["rect"][0], 35);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    run(&mut s, &[0x82, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])?;
    // History starts with width 200 and reset 0, measures [80,100],
    // and does not change the follow marker's live translation.
    assert_eq!(s.scene.layers([640, 400])[&2000]["rect"][0], 65);
    assert_eq!(s.age.messages.row_offset(1, 0), -55);
    run(&mut s, &[0x303, 0, 1, 0, 2, 0, (-10i32) as u32])?;
    assert_eq!(s.scene.layers([640, 400])[&2000]["rect"][0], 60);
    assert_eq!(s.age.messages.row_offset(1, 0), -90);
    run(&mut s, &[0x20a, 0, 1])?;
    assert_eq!(s.scene.layers([640, 400])[&2000]["rect"][0], 0);
    Ok(())
}

#[test]
fn age_text_vertical_slot_wrap_wait_and_restore() -> Result<()> {
    let mut s = State::default();
    s.size = 20;
    s.spacing = 4;
    window(&mut s, 200)?;
    run(&mut s, &[0x80, 0, 7])?;
    run(&mut s, &[0x70, 0, 0, 0, 150, 0, 50, 0, 10, 0, 20])?;
    s.put(4, 1)?;
    run(&mut s, &[0x1d9, 0, 0, 3, 4])?;
    run(&mut s, &[0x79, 0, 0, 0, 80, 0, 10])?;
    run(&mut s, &[0x71, 0, 0])?;
    s.strings.insert(0, "山川A".into());
    run(&mut s, &[0x6e, 0, 0, 5, 0])?;
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    let layout = &s.scene.layouts[&7];
    assert_eq!(layout.runs[0].text, "山川");
    assert_eq!(layout.runs[1].text, "A");
    assert_eq!(layout.cursor, [56, 20]);
    let layers = s.scene.layers([640, 400]);
    assert_eq!(layers[&2000]["rect"][0], 110);
    assert_eq!(layers[&2000]["rect"][1], 30);
    assert_eq!(layers[&2001]["rect"][0], 86);
    assert_eq!(layers[&2000]["paint"]["glyphs"][1]["baseline"][0], 20);
    assert_eq!(
        layers[&2000]["paint"]["glyphs"][0]["style"]["upright_in_clockwise_line"],
        true
    );
    assert_eq!(
        layers[&2001]["transform"]["rotate"],
        serde_json::json!(std::f32::consts::FRAC_PI_2)
    );
    run(&mut s, &[0x6f, 0, 0])?;
    assert_eq!(s.scene.layouts[&7].cursor, [32, 10]);
    run(&mut s, &[0x6e, 0, 1, 5, 0])?;
    assert_eq!(s.scene.layouts[&1].cursor, [50, 0]);
    assert!(s.scene.layers([640, 400])[&2000]["transform"].is_null());
    run(&mut s, &[0x1d9, 0, 7, 0, 0])?;
    run(&mut s, &[0x6e, 0, 0, 5, 0])?;
    assert_eq!(s.scene.layouts[&7].cursor, [82, 10]);
    assert!(s.scene.layouts[&7].runs[0].style.vertical);
    assert!(!s.scene.layouts[&7].runs[2].style.vertical);
    assert!(run(&mut s, &[0x1d9, 0, 10, 0, 1]).is_err());
    let old = script(b"SYS3309 ", &[0x1d9, 0, 1, 0, 1])?;
    s.pc = 0;
    assert!(old.step(&mut s).is_err());
    Ok(())
}

#[test]
fn age_text_vertical_history_uses_destination_direction_and_separate_alignment() -> Result<()> {
    let mut s = State::default();
    s.size = 20;
    window(&mut s, 200)?;
    s.strings.insert(0, "風雨".into());
    s.strings.insert(1, "ふうう".into());
    run(&mut s, &[0x196, 0, 1, 5, 0, 5, 1])?;
    run(&mut s, &[0x6f, 0, 1])?;
    run(&mut s, &[0x6e, 0, 1, 5, 0])?;
    run(&mut s, &[0x70, 0, 2, 0, 160, 0, 200, 0, 10, 0, 20])?;
    run(&mut s, &[0x1d9, 0, 2, 0, 1])?;
    run(&mut s, &[0x7a, 0, 2, 0, 100, 0, 0])?;
    run(&mut s, &[0x303, 0, 2, 0, 1, 0, 80])?;
    run(&mut s, &[0x1d1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0])?;
    let l = &s.scene.layouts[&2];
    assert_eq!(l.cursor, [100, 0]);
    let rows = l.published().collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].at, [100, 0]);
    assert_eq!(rows[1].at, [80, 0]);
    assert_eq!(rows[0].style.advance_offset, 60);
    assert_eq!(s.age.messages.row_offset(2, 100), 0);
    let layers = s.scene.layers([640, 400]);
    assert_eq!(layers[&2002]["rect"][1], 80);
    assert_eq!(
        layers[&2002]["paint"]["glyphs"][2]["style"]["upright_in_clockwise_line"],
        true
    );
    run(&mut s, &[0x6e, 0, 2, 5, 0])?;
    assert_eq!(s.age.messages.row_offset(2, 100), 60);
    run(&mut s, &[0x1b1, 0, 1])?;
    let mut marker = vec![0x73];
    for v in [2, 3, 4, 12, 0, 0, 10, 10, 3, 20] {
        marker.extend([0, v]);
    }
    run(&mut s, &marker)?;
    run(&mut s, &[0x72, 0, 2])?;
    let mut marked = crate::scene::Layers::new();
    s.age.decorate(
        &s.scene,
        &mut marked,
        &[(12, ("cursor.png".into(), [40, 10]))].into(),
    );
    assert_eq!(
        marked[&90001]["rect"],
        serde_json::json!([113, 124, 10, 10])
    );
    Ok(())
}

#[test]
fn age_text_empty_history_pair_skips_layout_access_before_redraw() -> Result<()> {
    let mut s = State::default();
    run(&mut s, &[0x83, 3, 0, 3, 1, 3, 2])?;
    assert_eq!((s.ints[&1], s.ints[&2]), (-1, -1));
    for op in [0x82, 0x1d1] {
        run(&mut s, &[op, 3, 1, 3, 2, 0, 0, 0, 0, 0, 0])?;
    }
    assert!(s.scene.layouts.is_empty());
    window(&mut s, 200)?;
    s.strings.insert(0, "水".into());
    run(&mut s, &[0x6e, 0, 1, 5, 0])?;
    for op in [0x82, 0x1d1] {
        run(&mut s, &[op, 0, 11, 0, 1, 0, 0, 0, 0, 0, 0])?;
        assert!(run(&mut s, &[op, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(s.scene.layouts[&1].redraw.is_none());
    }
    Ok(())
}

#[test]
fn age_sys3_wrap_and_break_records_follow_engine_generation() -> Result<()> {
    for (rev, height, records) in [
        (b"SYS3309 ", 21, 2),
        (b"SYS3321 ", 21, 2),
        (b"SYS3324 ", 20, 2),
        (b"SYS3335 ", 20, 6),
        (b"SYS3288 ", 20, 6),
    ] {
        let mut s = State::default();
        let execute = |s: &mut State, code: &[u32]| {
            s.pc = 0;
            script(rev, code)?.step(s)
        };
        execute(&mut s, &[0x70, 0, 1, 0, 21, 0, 180, 0, 0, 0, 0])?;
        execute(&mut s, &[0x75, 0, 20])?;
        assert_eq!(s.size, height);
        s.strings.insert(0, "山A川".into());
        execute(&mut s, &[0x6e, 0, 1, 5, 0])?;
        let rows = &s.scene.layouts[&1].runs;
        assert_eq!(rows[0].text, if records == 2 { "山A" } else { "山" });
        execute(&mut s, &[0x6f, 0, 1])?;
        execute(&mut s, &[0x71, 0, 1])?;
        execute(&mut s, &[0x83, 3, 0, 3, 1, 3, 2])?;
        assert_eq!(s.ints[&2], records, "{rev:?}");
    }
    Ok(())
}
