use super::bonus::*;
use super::*;
use crate::gallery::{BACK, NEXT, PREV};
#[test]
fn partial_grants_skip_holes_and_never_collapse_equal_images() {
    let mut g = Gallery::default();
    let mut bank = progress::Bank::default();
    bank.cg.extend([6, 10, 52, 519]);
    g.cg(&bank, 0);
    assert_eq!(g.group, None);
    g.cg(&bank, 3);
    assert_eq!(g.group, Some(3));
    g.cg(&bank, 2);
    assert_eq!(g.image, None);
    g.cg(&bank, 0);
    assert_eq!(g.image, Some(6));
    g.browse(&bank, true);
    assert_eq!(g.image, Some(10));
    g.browse(&bank, true);
    assert_eq!((g.page, g.group, g.image), (1, Some(11), Some(52)));
    g.browse(&bank, false);
    assert_eq!((g.page, g.image), (0, Some(10)));
    g.browse(&bank, true);
    g.browse(&bank, true);
    g.browse(&bank, true);
    assert_eq!((g.page, g.group, g.image), (8, Some(79), None));
    assert_eq!(bank.cg.len(), 4);
}
#[test]
fn all_cells_reach_their_own_variant_and_are_bounded() {
    let mut bank = progress::Bank::default();
    bank.cg.extend(0..520);
    let mut results = vec![];
    for group in 0..spec::GROUP_ENDS.len() {
        let mut g = Gallery::default();
        g.cg(&bank, 0x200 + (group / PAGE) as u32);
        g.cg(&bank, (group % PAGE) as u32);
        assert_eq!(g.group, Some(group));
        let pages = range(group).len().div_ceil(PAGE);
        g.cg(&bank, PREV);
        assert_eq!(g.sheet, 0);
        for page in 0..pages {
            let a = cells(group, page);
            assert!(a.iter().any(|r| r.id == BACK));
            for r in a.iter().filter(|r| r.id < 9) {
                let [x, y, w, h] = r.rect;
                assert!(x + w <= 1280 && y + h <= 720);
                assert_eq!(
                    a.iter()
                        .filter(|b| b.hit((x + w / 2) as i32, (y + h / 2) as i32))
                        .count(),
                    1
                );
                g.cg(&bank, r.id);
                results.push(g.image.take().unwrap());
            }
            g.cg(&bank, NEXT);
        }
        assert_eq!(g.sheet, pages - 1);
    }
    assert_eq!(results, (0..520).collect::<Vec<_>>());
}
#[test]
fn previews_can_only_select_granted_rows_and_toggle_without_unlocking() {
    let mask = 1 << 20;
    let granted = |n| mask & (1u32 << (n - 1)) != 0;
    assert_eq!(crate::collection::track(15, 4, None, granted), None);
    assert_eq!(
        crate::collection::track(15, 5, None, granted),
        Some(Some(21))
    );
    assert_eq!(
        crate::collection::track(15, 5, Some(21), granted),
        Some(None)
    );
    assert_eq!(crate::collection::music_cell(23, 3, 908), [0, 3008]);
    assert!(spec::music_member(0).is_err() && spec::music_member(24).is_err());
}
