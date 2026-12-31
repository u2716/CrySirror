// SPDX-License-Identifier: MPL-2.0
use super::*;
fn script(version: &[u8; 8], code: &[u32]) -> Script {
    let n = code.len() as u32;
    let mut bytes = version.to_vec();
    for v in [8, 0, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n]
        .into_iter()
        .chain(code.iter().copied())
    {
        bytes.extend(v.to_le_bytes());
    }
    Script::new(bytes).unwrap()
}
fn dialog(version: &[u8; 8], s: &mut State) -> Dialog {
    s.pc = 0;
    let p = script(version, &[0x144, 11, 0, 11, 1, 2]);
    let Output::AgeEdit(mut d) = p.step(s).unwrap() else {
        panic!()
    };
    assert_eq!(s.pc, 5);
    d.canvas = [800, 600];
    d
}
fn press(d: &mut Dialog, s: &mut State, key: u64, typed: &str, ime: &str) -> Step {
    d.handle(s, InputFrame::default(), key, typed, ime).unwrap()
}
fn has(d: &Dialog, text: &str) -> bool {
    d.layers().values().any(|v| v["paint"]["text"] == text)
}

#[test]
fn age_edit_keeps_invalid_cp932_modal_and_only_accepts_operand_one() {
    let mut s = State::default();
    s.strings.insert(LOCAL, "元".into());
    s.strings.insert(LOCAL | 1, "初期値".into());
    let mut d = dialog(b"SYS4422 ", &mut s);
    assert!(has(&d, "初期値"));
    assert_eq!(press(&mut d, &mut s, 0, "ｶ", ""), Step::Redraw);
    assert_eq!(press(&mut d, &mut s, b::ENTER, "", ""), Step::Redraw);
    assert!(has(&d, HALF));
    assert_eq!(s.strings[&LOCAL], "元");
    press(&mut d, &mut s, b::BACKSPACE, "", "");
    press(&mut d, &mut s, 0, "一二三四五六七八九", "");
    assert_eq!(press(&mut d, &mut s, b::ENTER, "", ""), Step::Redraw);
    assert!(has(&d, LONG));
    press(&mut d, &mut s, b::BACKSPACE, "", "");
    assert_eq!(press(&mut d, &mut s, b::ENTER, "", ""), Step::Done);
    assert_eq!(s.strings[&LOCAL], "一二三四五六七八");
    assert_eq!(s.strings[&(LOCAL | 1)], "初期値");
    assert_eq!(Rule::Full.validate("名🙂"), Err(HALF));
}
#[test]
fn age_edit_preedit_does_not_accept_or_leak_and_click_cancel_preserves_banks() {
    let mut s = State::default();
    let mut d = dialog(b"SYS4422 ", &mut s);
    press(&mut d, &mut s, b::ENTER, "", "な");
    assert!(has(&d, "な"));
    assert!(d.input.is_empty());
    assert_eq!(press(&mut d, &mut s, b::ENTER, "名", ""), Step::Redraw);
    assert!(has(&d, "名"));
    assert_eq!(press(&mut d, &mut s, 0, "", ""), Step::Idle);
    let [x, y, _, _] = d.geometry()[3];
    let f = InputFrame {
        pointer_x: x,
        pointer_y: y,
        ..Default::default()
    };
    assert_eq!(
        d.handle(&mut s, f, b::MOUSE_LEFT, "", "").unwrap(),
        Step::Done
    );
    assert!(s.strings.is_empty());
    assert_eq!(s.pc, 5);
}
#[test]
fn age_edit_split_keeps_multibyte_characters_and_deck_allows_half_width() {
    let mut s = State::default();
    s.strings.insert(LOCAL, "前".into());
    s.strings.insert(LOCAL | 1, "後".into());
    let mut d = dialog(b"SYS3324 ", &mut s);
    assert_eq!(d.input, "前後");
    let t = format!("{}終", "a".repeat(29));
    press(&mut d, &mut s, 0, &t, "");
    let [x, y, _, _] = d.geometry()[2];
    let f = InputFrame {
        pointer_x: x,
        pointer_y: y,
        ..Default::default()
    };
    assert_eq!(
        d.handle(&mut s, f, b::MOUSE_LEFT, "", "").unwrap(),
        Step::Done
    );
    assert_eq!(s.strings[&LOCAL], "a".repeat(29));
    assert_eq!(s.strings[&(LOCAL | 1)], "終");
    assert_eq!(Rule::Split.validate(&"あ".repeat(31)), Err(LONG));
    assert!(Rule::Deck.validate(&"X".repeat(24)).is_ok());
    assert_eq!(Rule::Deck.validate(&"X".repeat(25)), Err(LONG));
}
#[test]
fn age_edit_comment_width_and_safe_export_lifecycle() {
    let mut s = State::default();
    let d = dialog(b"SYS4443 ", &mut s);
    let text = "漢".repeat(38);
    assert_eq!(d.rule.validate(&text).unwrap().0.chars().count(), 37);
    s.strings.insert(4, "_SetNameLenMax@20".into());
    s.ints.insert(2, 2);
    let p = script(
        b"SYS4450 ",
        &[
            0x14b, 0, 8, 0x14c, 0, 1, 5, 4, 0x14d, 0, 1, 3, 1, 3, 2, 0, 1, 3, 3, 0, 0,
        ],
    );
    s.pc = 0;
    assert!(matches!(p.step(&mut s).unwrap(), Output::AgeModule(8)));
    assert!(s.age.agerc.load("other.dll").is_err());
    s.age.agerc.load("AGERC.DLL").unwrap();
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&1], 0);
    s.age.agerc.load("agerc.dll").unwrap();
    assert!(s.age.agerc.length_slots.is_empty());
    let d = dialog(b"SYS4450 ", &mut s);
    assert_eq!(d.rule.validate("あ12い").unwrap().0, "あ12");
    assert!(d.rule.prompt().contains("2文字"));
    s.age.agerc = s.age.agerc.scene_reset();
    assert!(!s.age.agerc.loaded);
    assert_eq!(s.age.agerc.maximum, Some(2));
    // The Unicode dialog's counting rule in isolation. Script::new
    // currently accepts only the SYS3 and SYS4 headers.
    let rule = Rule::Comment {
        wide: 18,
        narrow: 9,
        limit: 36,
        unicode: true,
    };
    assert_eq!(rule.validate("🙂🙂a").unwrap().0, "🙂🙂");
}

#[test]
fn age_edit_cursor_preserves_multibyte_boundaries_and_escape_is_not_accept() {
    let mut s = State::default();
    s.strings.insert(LOCAL, "戻り値".into());
    s.strings.insert(LOCAL | 1, "あう".into());
    let mut d = dialog(b"SYS4422 ", &mut s);
    press(&mut d, &mut s, b::END, "", "");
    press(&mut d, &mut s, b::LEFT, "", "");
    press(&mut d, &mut s, 0, "い", "");
    assert_eq!(d.input, "あいう");
    press(&mut d, &mut s, b::DELETE, "", "");
    assert_eq!(d.input, "あい");
    assert_eq!(press(&mut d, &mut s, b::ESCAPE, "", ""), Step::Done);
    assert_eq!(s.strings[&LOCAL], "戻り値");
    assert_eq!(s.strings[&(LOCAL | 1)], "あう");
}

#[test]
fn field_bindings_copy_fixed_strides_and_rebuild_geometry_at_init_rect() -> Result<()> {
    for version in [b"SYS4415 ", b"SYS4422 ", b"SYS4424 "] {
        exercise_geometry(version)?;
    }
    Ok(())
}

fn exercise_geometry(version: &[u8; 8]) -> Result<()> {
    let mut s = State::default();
    s.age.agerc.load("AGERC.DLL")?;
    let call = |s: &mut State, slot: u32, name: &str, start: u32, n: u32| -> Result<i32> {
        s.strings.insert(4, name.to_owned());
        let p = script(
            version,
            &[
                0x14c, 0, slot, 5, 4, 0x14d, 0, slot, 3, 1, 3, start, 0, n, 3, 3, 0, 0,
            ],
        );
        s.pc = 0;
        p.step(s)?;
        p.step(s)?;
        Ok(s.ints[&1])
    };
    s.put(101, 2)?;
    assert_eq!(call(&mut s, 9, "_SetMapParams@20", 100, 3)?, 0);
    for (i, x) in [10, 20, 20, 10].into_iter().enumerate() {
        s.put(1100 + i as u32, x)?;
    }
    for (i, y) in [10, 10, 20, 20].into_iter().enumerate() {
        s.put(11100 + i as u32, y)?;
    }
    s.put(21001, 4)?;
    s.put(21101, 91)?;
    call(&mut s, 5, "_SetMapLandPX@20", 1000, 20000)?;
    call(&mut s, 6, "_SetMapLandPY@20", 11000, 10000)?;
    call(&mut s, 7, "_SetMapLandPN@20", 21000, 100)?;
    call(&mut s, 8, "_SetMapLandIdx@20", 21100, 100)?;
    s.put(300, 13)?;
    s.put(301, 14)?;
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 0);
    call(&mut s, 2, "_InitRect@20", 300, 0)?;
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 91);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    let query = script(version, &[0x14d, 0, 1, 3, 1, 3, 300, 0, 2, 3, 3, 0, 0]);
    s.age.agerc.load("AGERC.DLL")?;
    s.pc = 0;
    assert!(query.step(&mut s).is_err());
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 91);
    s.pc = 0;
    assert!(matches!(
        script(version, &[9]).step(&mut s)?,
        Output::Restart
    ));
    assert!(!s.age.agerc.loaded);
    s.age.agerc.load("AGERC.DLL")?;
    s.put(300, 13)?;
    s.put(301, 14)?;
    s.pc = 0;
    assert!(query.step(&mut s).is_err());
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 91);
    for i in 1100..1104 {
        s.put(i, 5)?;
    }
    call(&mut s, 5, "_SetMapLandPX@20", 1000, 10000)?;
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 91);
    call(&mut s, 2, "_InitRect@20", 300, 0)?;
    assert_eq!(call(&mut s, 1, "_GetLand@20", 300, 2)?, 0);
    assert!(call(&mut s, 5, "_SetMapWallPX@20", 1000, 9999).is_err());
    assert!(call(&mut s, 5, "_SetMapWallPX@20", LOCAL - 5, 10000).is_err());
    assert!(call(&mut s, 5, "_Unknown@20", 300, 0).is_err());
    Ok(())
}

#[test]
fn field_map_is_unavailable_on_the_shell_only_module() -> Result<()> {
    let mut s = State::default();
    s.age.agerc.load("AGERC.DLL")?;
    s.strings.insert(4, "_GetLand@20".into());
    assert!(
        script(b"SYS4438 ", &[0x14c, 0, 1, 5, 4])
            .step(&mut s)
            .is_err()
    );
    Ok(())
}

#[test]
fn sys4415_dialog_ten_checks_both_halves_before_publishing() {
    let mut s = State::default();
    s.strings.insert(LOCAL, "前".into());
    s.strings.insert(LOCAL | 1, "後".into());
    let mut d = dialog(b"SYS4415 ", &mut s);
    assert_eq!(d.input, "前後");
    let overflow = format!("{}字{}", "a".repeat(29), "b".repeat(29));
    press(&mut d, &mut s, 0, &overflow, "");
    assert_eq!(press(&mut d, &mut s, b::ENTER, "", ""), Step::Redraw);
    assert!(has(&d, LONG));
    assert_eq!(s.strings[&LOCAL], "前");
    assert_eq!(s.strings[&(LOCAL | 1)], "後");
    press(&mut d, &mut s, b::BACKSPACE, "", "");
    assert_eq!(press(&mut d, &mut s, b::ENTER, "", ""), Step::Done);
    assert_eq!(s.strings[&LOCAL], "a".repeat(29));
    assert_eq!(s.strings[&(LOCAL | 1)], format!("字{}", "b".repeat(28)));
}
