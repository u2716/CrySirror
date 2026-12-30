//! CStaff (498590..49922c) uses an elapsed clock and a horizontal strip.
//! Its timing tables at 558d68/78/98 differ from Kimaten's vertical roll.
use super::{View, json};
pub(super) const END: u64 = 183000;
const FULL: [u32; 4] = [0, 0, 1280, 720];
fn fade(ms: u64, start: u64, end: u64) -> u8 {
    (255 * (ms.clamp(start, end) - start) / (end - start)) as u8
}
pub(super) fn draw(v: &mut View, ms: u64) {
    let card = |v: &mut View, id: u32, path: &str, opacity: u8| {
        v.pic(id, FULL, path);
        v.0.get_mut(&id).unwrap()["layer"]["opacity"] = json!(opacity);
    };
    if ms < 8033 {
        let opacity = fade(ms, 0, 4033) - fade(ms, 6033, 8033);
        card(v, 24, "silky/layer/STAFF_T.AKB", opacity);
    } else if ms < 38033 {
        card(v, 24, "silky/layer/STAFF01.AKB", fade(ms, 29033, 33033));
        let opacity = fade(ms, 33700, 37033);
        if opacity > 0 {
            card(v, 25, "silky/layer/BG17.AKB", opacity);
            card(v, 26, "silky/layer/STAFF02.AKB", opacity);
        }
    } else {
        // The native blit starts at the right edge of a 6684x720
        // surface, then traverses 5404 pixels over 140 seconds.
        let offset = 5404 - 5404 * (ms.min(178033) - 38033) / 140000;
        v.atlas(24, "STAFF", [6684, 720], FULL, [offset as u32, 0]);
        let opacity = fade(ms, 178700, 180700);
        if opacity > 0 {
            card(v, 25, "silky/layer/BG17.AKB", opacity);
            card(v, 26, "silky/layer/LOGO.AKB", opacity);
        }
    }
}
#[test]
fn staff_strip_samples_from_right_to_left_without_scaling_or_wrapping() {
    for (ms, x) in [(38033, 5404.), (108033, 2702.), (178033, 0.), (END, 0.)] {
        let mut v = View::default();
        draw(&mut v, ms);
        let strip = &v.0[&24]["layer"];
        assert_eq!(strip["rect"], json!(FULL));
        let uv = &strip["uv"];
        assert_eq!(uv[1], 0.);
        assert_eq!(uv[3], 1.);
        for (edge, pixel) in [(0, x), (2, x + 1280.)] {
            let position = uv[edge].as_f64().unwrap() * 6684.;
            assert!((position - pixel).abs() < 0.001);
        }
    }
}

#[test]
fn elapsed_credits_cover_both_ends_of_the_strip() {
    for (ms, asset) in [
        (4033, "STAFF_T"),
        (33033, "STAFF01"),
        (37033, "STAFF02"),
        (38033, "STAFF.AKB"),
        (178033, "STAFF.AKB"),
        (180700, "LOGO"),
    ] {
        let mut v = View::default();
        draw(&mut v, ms);
        assert!(
            v.0.last_key_value().unwrap().1["layer"]
                .to_string()
                .contains(asset)
        );
    }
    assert_eq!(fade(0, 1, 10), 0);
    assert_eq!(fade(200, 1, 10), 255);
}
