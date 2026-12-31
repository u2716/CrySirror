// SPDX-License-Identifier: MPL-2.0
use super::*;

pub(in super::super) fn fixture() -> Menu {
    let mut images = (0..12)
        .map(|i| Image {
            path: format!("obj/{i}.bmp"),
            size: [240, 120],
        })
        .collect::<Vec<_>>();
    images[9].size = [1440, 120];
    images[11].size = [200, 96];
    Menu {
        images,
        sounds: [
            "sys/ok.ogg".into(),
            "sys/over.ogg".into(),
            "sys/back.ogg".into(),
        ],
        unlocked: [false; 5],
        can_choose: false,
        expanded: false,
        age: 0,
        hover: None,
        dialog: Dialog::Closed,
        answer: None,
        next: None,
        pending: vec![],
        sections: Default::default(),
        music: Default::default(),
    }
}
fn point(x: i32, y: i32) -> InputFrame {
    InputFrame {
        pointer_x: x,
        pointer_y: y,
        ..InputFrame::default()
    }
}
fn render(menu: &Menu) -> Layers {
    let mut out = Layers::new();
    menu.draw(&mut out, [800, 600]);
    out
}
fn drain(menu: &mut Menu) -> Result<Vec<Output>> {
    let mut result = Vec::new();
    loop {
        let command = menu.finish()?;
        if matches!(command, Output::Frame) {
            return Ok(result);
        }
        result.push(command);
    }
}

#[test]
fn title_reveal_hit_edges_disabled_and_new_game() -> Result<()> {
    let mut m = fixture();
    let mut s = Scene::default();
    m.unlock([true, false, false, false, false], false);
    assert!(m.valid());
    assert!(render(&m).contains_key(&92701));
    assert!(!render(&m).contains_key(&92702));
    for _ in 0..30 {
        assert!(!m.tick(&mut s, &point(112, 272), buttons::MOUSE_LEFT));
    }
    assert_eq!(render(&m)[&92708]["rect"], json!([24, 48, 240, 120]));
    m.tick(&mut s, &point(112, 272), 0);
    assert_eq!(render(&m)[&92710]["rect"], json!([96, 272, 160, 24]));
    assert!(!render(&m).contains_key(&92711));
    for _ in 31..READY {
        assert!(!m.tick(&mut s, &point(112, 272), buttons::MOUSE_LEFT));
    }
    assert!(!m.tick(&mut s, &point(272, 272), buttons::MOUSE_LEFT));
    assert!(!m.tick(&mut s, &point(120, 296), buttons::MOUSE_LEFT));
    assert!(m.tick(&mut s, &point(112, 272), 0));
    assert!(
        matches!(drain(&mut m)?.as_slice(),[Output::Sound(_,name,false,50,0,0)] if name=="sys/over.ogg")
    );
    assert_eq!(render(&m)[&92710]["uv"][1], json!(0.2f32));
    assert!(!m.tick(&mut s, &point(112, 272), 0));
    assert!(m.tick(&mut s, &point(112, 272), buttons::SPACE));
    assert!(
        matches!(drain(&mut m)?.as_slice(),[Output::Sound(_,name,false,50,0,0),Output::Stop(0,2000)] if name=="sys/ok.ogg")
    );
    for _ in 0..60 {
        assert!(!m.tick(&mut s, &InputFrame::default(), 0));
    }
    assert_eq!(render(&m)[&91010]["paint"]["color"][3], 127);
    let mut saved: Menu = serde_json::from_slice(&serde_json::to_vec(&m)?)?;
    for _ in 60..119 {
        assert!(!saved.tick(&mut s, &InputFrame::default(), 0));
    }
    assert!(saved.tick(&mut s, &InputFrame::default(), 0));
    assert_eq!(saved.start_case(), Some(0));
    Ok(())
}

#[test]
fn title_replay_cancel_and_chapter_entry() -> Result<()> {
    let mut m = fixture();
    m.age = READY;
    m.unlock([true; 5], true);
    let mut s = Scene::default();
    for cancel in [true, false] {
        assert!(m.tick(&mut s, &point(112, 272), buttons::MOUSE_LEFT));
        drain(&mut m)?;
        assert!(m.expanded);
        assert_eq!(render(&m)[&92713]["uv"][1], json!(0.8f32));
        if cancel {
            assert!(m.tick(&mut s, &point(0, 0), buttons::ESCAPE));
            assert!(
                matches!(drain(&mut m)?.as_slice(),[Output::Sound(_,name,..)] if name=="sys/back.ogg")
            );
            assert!(!m.expanded);
        }
    }
    assert!(m.tick(&mut s, &point(128, 320), buttons::MOUSE_LEFT));
    drain(&mut m)?;
    for _ in 0..120 {
        m.tick(&mut s, &InputFrame::default(), 0);
    }
    assert_eq!(m.start_case(), Some(2));
    Ok(())
}

#[test]
fn title_exit_dialog_does_not_pass_clicks_through() -> Result<()> {
    let mut m = fixture();
    let mut s = Scene::default();
    m.age = READY;
    for cancel in [true, false] {
        assert!(m.tick(&mut s, &point(128, 464), buttons::MOUSE_LEFT));
        drain(&mut m)?;
        for _ in 0..10 {
            assert!(!m.tick(&mut s, &point(160, 216), buttons::MOUSE_LEFT));
        }
        assert_eq!(render(&m)[&92721]["rect"], json!([96, 80, 240, 120]));
        assert!(!m.tick(&mut s, &point(112, 272), buttons::MOUSE_LEFT));
        if cancel {
            assert!(m.tick(&mut s, &point(0, 0), buttons::MOUSE_RIGHT));
            drain(&mut m)?;
            for _ in 0..10 {
                m.tick(&mut s, &InputFrame::default(), 0);
            }
            assert!(!render(&m).contains_key(&92721));
        }
    }
    assert!(m.tick(&mut s, &point(160, 216), buttons::MOUSE_LEFT));
    assert!(matches!(drain(&mut m)?.last(), Some(Output::Stop(0, 500))));
    for _ in 0..29 {
        assert!(!m.tick(&mut s, &InputFrame::default(), 0));
    }
    assert!(!m.quit());
    assert!(m.tick(&mut s, &InputFrame::default(), 0));
    assert!(m.quit());
    Ok(())
}
