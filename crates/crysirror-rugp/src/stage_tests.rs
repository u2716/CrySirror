// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_runtime::classic::sheet::Picture;

fn board(style: u32, place: Rect) -> Board {
    Board {
        style,
        enabled: true,
        place,
        body: [0, 0, place[2], place[3]],
        sheet: Sheet { size: [place[2], place[3]], arts: vec![] },
        level: 255,
        light: 255,
        ..Board::default()
    }
}
fn image(name: &str, size: [i32; 2]) -> Image {
    let picture = Picture {
        asset: name.into(),
        size,
        opaque: true,
        pixels: vec![].into(),
        bin: Default::default(),
    };
    Image { size, at: [0; 2], picture: Arc::new(picture), facts: crate::files::Facts::flat(size) }
}
/// The screen, a hidden box, a wall and a sprite before it.
fn stage() -> Stage {
    let all = [0, 0, 640, 480];
    let mut out = Stage {
        size: [640, 480],
        boards: vec![board(0, all), board(HIDDEN, all), board(0, all), board(SPRITE, [100, 50, 200, 300])],
        ..Stage::default()
    };
    out.boards[0].sheet = Sheet::filled([640, 480], [0; 3]);
    out
}
fn names(stage: &Stage) -> Vec<(String, Rect)> {
    let arts = stage.boards[0].sheet.arts.iter();
    let named = arts.filter_map(|art| Some((art.paint["asset"].as_str()?.to_owned(), art.clip.unwrap_or(art.rect))));
    named.collect()
}
fn fade(kind: &str, places: [Rect; 2]) -> Arc<Shape> {
    let places = [places[0], places[1], [0; 4]];
    Arc::new(Shape { kind: kind.into(), flags: 17, places, curve: vec![[0, 0], [256, 8192]], more: vec![] })
}

#[test]
fn boxes_are_drawn_in_their_order() {
    let mut stage = stage();
    stage.load(3, Some(&image("girl", [200, 300])), [0; 2], false, false);
    assert!(names(&stage).is_empty());
    stage.load(2, Some(&image("wall", [640, 480])), [0; 2], true, false);
    let girl = ("girl".into(), [100, 50, 200, 300]);
    assert_eq!(names(&stage), [("wall".into(), [0, 0, 640, 480]), girl]);
    stage.restyle(3, HIDDEN, 0);
    // The wall that is left and what was drawn anew where the sprite was.
    let left = names(&stage);
    assert!(left.iter().all(|(name, _)| name == "wall"));
    // A box behind the wall changes nothing on the screen.
    stage.load(1, Some(&image("other", [640, 480])), [0; 2], true, false);
    assert!(names(&stage).iter().all(|(name, _)| name == "wall"));
}

#[test]
fn a_change_between_two_ends_with_the_first() {
    let mut stage = stage();
    stage.load(1, Some(&image("new", [640, 480])), [0; 2], false, false);
    stage.load(2, Some(&image("old", [640, 480])), [0; 2], true, false);
    let shape = fade("SdtRatio", [[0, 0, 640, 480], [0; 4]]);
    let mut job = stage.start(("s".into(), 0), shape, [1, 2, 0], Period::Time(1000), false);
    stage.show(&mut job, 4096);
    let arts = &stage.boards[0].sheet.arts;
    assert_eq!(arts.last().unwrap().more, [("opacity", json!(128))]);
    stage.show(&mut job, ONE);
    assert_eq!(names(&stage), [("new".into(), [0, 0, 640, 480])]);
}

#[test]
fn a_part_of_the_screen_goes_into_a_box_and_back() {
    let mut stage = stage();
    stage.load(2, Some(&image("wall", [640, 480])), [0; 2], true, false);
    let shape = fade("Normal", [[100, 50, 200, 300], [0; 4]]);
    let mut job = stage.start(("s".into(), 0), shape, [0, 3, 3], Period::Time(0), false);
    stage.show(&mut job, ONE);
    let own = stage.boards[3].sheet.arts.last().unwrap();
    assert_eq!((own.rect, own.clip), ([-100, -50, 640, 480], Some([0, 0, 200, 300])));
}

#[test]
fn a_fade_to_black_lays_black_over() {
    let mut stage = stage();
    stage.load(2, Some(&image("wall", [640, 480])), [0; 2], true, false);
    let shape = fade("MergeBlack", [[0, 0, 640, 480], [0; 4]]);
    let mut job = stage.start(("s".into(), 0), shape, [2, 0, 0], Period::Time(100), false);
    stage.show(&mut job, 6144);
    assert_eq!(stage.scene().arts.last().unwrap().paint["color"], json!([0, 0, 0, 64]));
}

#[test]
fn only_the_seen_part_of_a_large_picture_is_made_large() {
    let picture = image("a", [800, 600]);
    let art = Art::picture(&picture.picture, [0; 2]);
    let whole = [0, 0, 800, 600];
    let own = stretched(art, [800, 600], [400., 300., 12., 9.], [0., 0., 800., 600.], [0; 2], whole).unwrap();
    let json = own.json();
    let inner = &json["paint"]["layers"][1];
    let rect: [f32; 4] = serde_json::from_value(inner["rect"].clone()).unwrap();
    assert!(rect[0] <= 0.0 && rect[2] < 1200.0 && rect[0] + rect[2] >= 800.0, "{rect:?}");
    assert!((inner["uv"][0].as_f64().unwrap() - 398.0 / 800.0).abs() < 1e-5);
}
