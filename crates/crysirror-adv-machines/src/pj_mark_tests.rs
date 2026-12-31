// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::player::{Output, State};
fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn program(v: &[u32]) -> Vec<u8> {
    [
        b"ANM1".to_vec(),
        words(&[0, 16, 16 + 4 * v.len() as u32]),
        words(v),
    ]
    .concat()
}
fn bound(v: &[u32]) -> Mark {
    bound_layer(v, 0)
}
fn bound_layer(v: &[u32], layer: u32) -> Mark {
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"MARK".to_vec()].concat();
    names.resize(48, 0);
    let code = [PJ_HEADER.to_vec(), vec![0; 20], words(&[0x80020302, 1])].concat();
    let mut data = [b"PJGraphicDef".to_vec(), words(&[1]), vec![0; 5752]].concat();
    let r = &mut data[16..];
    r[4..8].copy_from_slice(&layer.to_le_bytes());
    r[68..72].copy_from_slice(b"mark");
    r[100..109].copy_from_slice(b"sheet.epa");
    r[164] = 1;
    r[197..205].copy_from_slice(b"turn.anm");
    r[5620..5636].copy_from_slice(&words(&[
        20f32.to_bits(),
        12f32.to_bits(),
        4f32.to_bits(),
        5f32.to_bits(),
    ]));
    r[5704..5720].copy_from_slice(&words(&[8, 0, 8, 10]));
    let script = pajamas::Script::new(code, vec![], names)
        .unwrap()
        .definitions(&data)
        .unwrap();
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    assert!(matches!(script.step(&mut s).unwrap(), Output::Continue));
    assert!(script.wait_mark(&s).unwrap().is_none());
    s.scene.waiting = true;
    let Some(Output::WaitMark(0, name, origin, atlas)) = script.wait_mark(&s).unwrap() else {
        panic!()
    };
    assert_eq!(name, "turn.anm");
    let mut mark = Mark::read_bound(&program(v), origin, atlas).unwrap();
    assert_eq!(mark.images()[0].0, "sheet.epa");
    mark.images()[0].1 = [32, 32];
    mark
}
fn draw(mark: &Mark) -> serde_json::Value {
    let mut layers = Layers::new();
    mark.draw(&mut layers);
    layers.remove(&159999).unwrap()
}
#[test]
fn pj_mark_sheet_pivot_flip_and_restore() {
    let mut m = bound(&[25, 0, 180, 0, 68, 5, 34, 2, 0]);
    assert!(m.valid());
    let initial = draw(&m);
    assert_eq!(initial["rect"], serde_json::json!([20, 12, 8, 10]));
    assert_eq!(initial["uv"][0], 0.25);
    assert_eq!(initial["transform"]["pivot_x"], 4.);
    m.tick(16);
    m.tick(16);
    assert!(draw(&m)["transform"]["scale_x"].as_f64().unwrap().abs() < 1e-5);
    let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    m.tick(16);
    m.tick(16);
    assert_eq!(draw(&m)["transform"]["scale_x"], -1.);
    m.reset();
    assert_eq!(draw(&m), initial);
}
#[test]
fn pj_mark_sheet_uv_delay_bounds_and_rotation() {
    let mut m = bound(&[26, 16, 0, 5, 34, 26, 24, 0, 2, 0]);
    assert!(m.valid());
    m.tick(16);
    assert_eq!(draw(&m)["uv"][0], 0.5);
    for _ in 0..2 {
        assert!(!m.tick(16));
    }
    assert!(m.tick(16));
    assert_eq!(draw(&m)["uv"][0], 0.75);
    assert!(!bound(&[26, 25, 0, 2, 0]).valid());
    assert!(Mark::read(&program(&[26, 16, 0, 2, 0]), [0; 2]).is_err());
    let mut m = bound(&[9, (-360i32) as u32, 68, 2, 0]);
    m.tick(16);

    assert!(
        (draw(&m)["transform"]["rotate"].as_f64().unwrap() + std::f64::consts::FRAC_PI_2).abs()
            < 1e-5
    );
}

#[test]
fn pj_mark_auto_definition_requested_only_at_selected_wait_and_clear_falls_back() {
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[2]), b"manual".to_vec()].concat();
    names.resize(48, 0);
    names.extend_from_slice(b"autowait");
    names.resize(80, 0);
    let code = [
        PJ_HEADER.to_vec(),
        vec![0; 20],
        words(&[
            0x80020302,
            1,
            0x80020e02,
            2,
            0x80020e02,
            0x0fff_ffff,
            0x80020e02,
            3,
        ]),
    ]
    .concat();
    let script = pajamas::Script::new(code, vec![], names)
        .unwrap()
        .definitions(b"[manual]\nanime=local.anm\nxpos=20\nypos=50\n")
        .unwrap();
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    for _ in 0..2 {
        assert!(matches!(script.step(&mut s).unwrap(), Output::Continue));
    }
    assert!(script.wait_mark(&s).unwrap().is_none());
    s.scene.waiting = true;
    assert!(
        matches!(script.wait_mark(&s).unwrap(),Some(Output::WaitMark(0,name,[20,50],None)) if name=="local.anm")
    );
    s.pj.skip |= 0x800;
    s.scene.choosing = true;
    assert!(script.wait_mark(&s).unwrap().is_none());
    s.scene.choosing = false;
    s.pj.typing = Some((0, 0, 1));
    assert!(script.wait_mark(&s).unwrap().is_none());
    s.pj.typing = None;
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert!(
        matches!(script.wait_mark(&s).unwrap(),Some(Output::WaitMark(1,name,_,None)) if name=="autowait.def")
    );
    assert!(matches!(script.step(&mut s).unwrap(), Output::Continue));
    assert!(
        matches!(script.wait_mark(&s).unwrap(),Some(Output::WaitMark(0,name,_,None)) if name=="local.anm")
    );
    // An invalid FL index is diagnosed when it is selected, not at registration.
    assert!(matches!(script.step(&mut s).unwrap(), Output::Continue));
    assert!(script.wait_mark(&s).is_err());
}

#[test]
fn pj_mark_sidecar_additive_visibility_keeps_tile_and_advances_while_hidden() {
    let Output::WaitMark(1,name,xy,atlas)=definition(1,b"layer=l_trueadd\r\nsrc=test.epa\r\nxpos=30\r\nypos=17\r\nfilepos=1,1,10,8\r\nanime=blink.anm\r\n").unwrap() else {panic!()};
    assert_eq!(name, "blink.anm");
    let mut m =
        Mark::read_bound(&program(&[26, 16, 0, 23, 0, 5, 34, 23, 1, 2, 0]), xy, atlas).unwrap();
    assert_eq!(m.images()[0].0, "test.epa");
    m.images()[0].1 = [32, 32];
    assert!(m.valid());
    assert!(m.tick(17));
    let first = draw(&m);
    assert_eq!(first["rect"], serde_json::json!([30, 17, 10, 8]));
    assert_eq!(first["blend"], "add");
    assert_eq!(first["uv"][0], 0.5);
    assert!(m.tick(17));
    let mut layers = Layers::new();
    m.draw(&mut layers);
    assert!(layers.is_empty());
    assert!(!m.tick(17));
    assert!(!m.tick(17));
    assert!(m.tick(17));
    assert_eq!(first, draw(&m));
    assert!(definition(1, b"src=test.epa").is_err());
    assert!(definition(1, b"anime=recursive.def").is_err());
}

#[test]
fn pj_compiled_layer_selects_additive_without_asset_name_matching() {
    let code = [25, 0, 180, 0, 68, 5, 34, 2, 0];
    let a = bound_layer(&code, 7);
    let b = bound_layer(&code, 0);
    assert_eq!(draw(&a)["blend"], "add");
    assert!(draw(&b)["blend"].is_null());
}
