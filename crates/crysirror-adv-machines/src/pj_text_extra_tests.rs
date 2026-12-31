// SPDX-License-Identifier: MPL-2.0
use super::*;
fn run(words: &[u32]) -> Result<Output> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words.iter().flat_map(|v| v.to_le_bytes()));
    let script = Script::new(code, vec![], vec![])?;
    let mut s = State::default();
    s.pc = 32;
    s.pj.weather.enabled = true;
    script.step(&mut s)
}
#[test]
fn pair_reveals_both_sides_before_center() {
    let Output::Transition(k, 500) = run(&[0x80010906, 2, 3, 500, 0, 0]).unwrap() else {
        panic!()
    };
    let mut out = Layers::new();
    out.insert(
        100001,
        json!({"rect":[0,0,1280,720],"paint":{"kind":"image","asset":"new.epa"}}),
    );
    assert!(draw(k, &Layers::new(), &mut out, [1280, 720], 500, 375));
    let p = &out[&100001]["paint"]["frame"]["parts"][0];
    assert_eq!(p["texture"], "new.epa");
    let alpha = |i: usize| p["vertices"][i]["color"][3].as_f64().unwrap();
    assert!(alpha(0) > 0.5);
    assert_eq!(alpha(5), 0.);
    assert!(alpha(17) > 0.5);
    assert!(run(&[0x80010906, 2, 6, 500, 0, 0]).is_err());
}
#[test]
fn star_wipe_travels_and_requires_real_art() {
    let Output::Transition(k, 1000) = run(&[0x80010804, 0xffffff, 1000, 0]).unwrap() else {
        panic!()
    };
    let mut out = Layers::new();
    assert!(draw(k, &Layers::new(), &mut out, [1280, 720], 1000, 900));
    assert_eq!(out[&813022]["rect"][0], 286.);
    assert_eq!(out[&813020]["rect"][0], 1024.);
    assert!(Stars::default().bind(&mut out).is_err());
}
#[test]
fn opposite_color_envelopes() {
    for (op, alpha) in [(0x80010404, 191), (0x80010504, 64)] {
        let Output::Transition(k, 400) = run(&[op, 1, 400, 0x112233]).unwrap() else {
            panic!()
        };
        let mut out = Layers::new();
        assert!(draw(k, &Layers::new(), &mut out, [800, 600], 400, 300));
        assert_eq!(out[&813000]["paint"]["color"], json!([17, 34, 51, alpha]));
    }
}

#[test]
fn absolute_upper_plane_moves_to_anchor_without_moving_background() -> Result<()> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    for word in [0x80010705u32, 12, 1, 16, 24, 0x80010304, 0, 3, 200] {
        code.extend(word.to_le_bytes());
    }
    let mut fl = b"PJADV_FL0001\x01\x00\x00\x00test.epa".to_vec();
    fl.resize(48, 0);
    let mut script = Script::new(code, vec![], fl)?;
    script.screen_size = [1280, 720];
    let mut s = State::default();
    s.pc = 32;
    s.pj.weather.enabled = true;
    s.pj.planes.assign(&mut s.scene, 8, false, 1)?;
    s.scene.set_sprite(8, 11, 19);
    assert!(matches!(script.step(&mut s)?, Output::Picture(12, _)));
    assert_eq!(
        s.pj.planes.sized(12, [100, 120], None, script.screen_size),
        None
    );
    s.scene.sprites.get_mut(&12).unwrap().size = Some([100, 120]);
    assert_eq!(&s.scene.sprites[&12].pose[..2], &[16, 24]);
    script.step(&mut s)?;
    s.scene.animate(100);
    assert_eq!(&s.scene.sprites[&12].pose[..2], &[303, 162]);
    s.scene.animate(100);
    assert_eq!(&s.scene.sprites[&12].pose[..2], &[590, 300]);
    assert_eq!(&s.scene.sprites[&8].pose[..2], &[11, 19]);
    Ok(())
}
