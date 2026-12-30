// SPDX-License-Identifier: MPL-2.0
//! Transitions with names as DirectShow gave them (`SlideInLeft`, `IrisOutUp…`,
//! `ShutterDown`), as pieces of the two scenes laid over each other.

/// A part of a scene, both rectangles as `[left, top, right, bottom]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub new: bool,
    pub from: [f64; 4],
    pub to: [f64; 4],
    pub opacity: f64,
    /// Only what lies nearer to a top corner, the right one when true: where
    /// the way from the corner along both edges, as parts of them, is less.
    pub corner: Option<(bool, f64)>,
}

/// How far a transition is. `forth` goes from 0 to 1. `back` is what is left,
/// eased the other way round, and `mirrored` the same with the same easing.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub forth: f64,
    pub back: f64,
    pub mirrored: f64,
}

const STRIPS: i32 = 20;

/// Directions at the end of a name, as whether each counts.
#[derive(Clone, Copy, PartialEq)]
struct Way {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
}

fn way(name: &str) -> Option<Way> {
    let mut rest = name;
    let mut take = |word: &str| match rest.strip_prefix(word) {
        Some(more) => {
            rest = more;
            true
        }
        None => false,
    };
    let (left, right) = (take("Left"), take("Right"));
    let (up, down) = (take("Up"), take("Down"));
    let way = Way { left, right, up, down };
    (rest.is_empty() && (left || right || up || down)).then_some(way)
}

/// Whether there is a transition of this name.
pub fn exists(name: &str) -> bool {
    pieces(name, [1.0, 1.0], Progress { forth: 0.5, back: 0.5, mirrored: 0.5 }).is_some()
}

/// What to draw from the back to the front, or `None` for a name that is not
/// one of these.
pub fn pieces(name: &str, [w, h]: [f64; 2], at: Progress) -> Option<Vec<Piece>> {
    let all = [0.0, 0.0, w, h];
    let part = |new: bool, from: [f64; 4], to: [f64; 4]| Piece { new, from, to, opacity: 1.0, corner: None };
    let same = |new: bool, rect: [f64; 4]| part(new, rect, rect);
    let whole = |new: bool| same(new, all);
    let along = |total: f64, by: f64| (total * by).trunc();
    let (p, q, r) = (at.forth, at.back, at.mirrored);
    let split = |prefix: &str| name.strip_prefix(prefix).and_then(way);

    if let Some(way) = split("Direction") {
        let corner = match (way.left, way.right, way.up, way.down) {
            (true, false, true, false) => Some((false, (false, 2.0 * q))),
            (false, true, true, false) => Some((false, (true, 2.0 * q))),
            (true, false, false, true) => Some((true, (true, 2.0 * p))),
            (false, true, false, true) => Some((true, (false, 2.0 * p))),
            _ => None,
        };
        if let Some((new, corner)) = corner {
            return Some(vec![whole(!new), Piece { corner: Some(corner), ..whole(new) }]);
        }
        let rect = match (way.left, way.right, way.up, way.down) {
            (true, false, false, false) => [along(w, q), 0.0, w, h],
            (false, true, false, false) => [0.0, 0.0, along(w, p), h],
            (false, false, true, false) => [0.0, along(h, q), w, h],
            (false, false, false, true) => [0.0, 0.0, w, along(h, p)],
            _ => return None,
        };
        return Some(vec![whole(false), same(true, rect)]);
    }
    if let Some(way) = split("IrisIn").or_else(|| split("IrisOut")) {
        let inward = name.starts_with("IrisIn");
        let band = |total: f64, size: f64| [(total - size) / 2.0, (total + size) / 2.0];
        let rect = match (way.left || way.right, way.up || way.down) {
            (true, true) if way.left != way.right && way.up != way.down => {
                // The new scene grows out of a corner, or the old one
                // shrinks into it.
                let (toward, away) = if inward { (q, p) } else { (p, q) };
                let x = if way.left == inward { [along(w, toward), w] } else { [0.0, along(w, away)] };
                let y = if way.up == inward { [along(h, toward), h] } else { [0.0, along(h, away)] };
                return Some(vec![whole(!inward), same(inward, [x[0], y[0], x[1], y[1]])]);
            }
            (false, true) if way.up && way.down => {
                let [top, bottom] = band(h, along(h, if inward { r } else { p }));
                [0.0, top, w, bottom]
            }
            (true, false) if way.left && way.right => {
                let [left, right] = band(w, along(w, if inward { r } else { p }));
                [left, 0.0, right, h]
            }
            _ => return None,
        };
        return Some(vec![whole(inward), same(!inward, rect)]);
    }
    if let Some(way) = split("SlideIn").or_else(|| split("SlideOut")) {
        let inward = name.starts_with("SlideIn");
        if way.up && way.down || way.left && way.right {
            // Both halves on their own.
            if way.up && way.left {
                return None;
            }
            let long = if way.up { h } else { w };
            let half = (long / 2.0).trunc();
            let step = along(half, p);
            let spans = if inward {
                [[half - step, half, 0.0, step], [half, half + step, long - step, long]]
            } else {
                [[step, half, 0.0, half - step], [half, long - step, half + step, long]]
            };
            let rect = |a: f64, b: f64| if way.up { [0.0, a, w, b] } else { [a, 0.0, b, h] };
            let halves = spans.map(|[a, b, c, d]| part(inward, rect(a, b), rect(c, d)));
            return Some([whole(!inward)].into_iter().chain(halves).collect());
        }
        let slide = |total: f64, less: bool, more: bool| {
            let step = along(total, p);
            match (less, more, inward) {
                (true, _, true) => [0.0, step, total - step, total],
                (_, true, true) => [total - step, total, 0.0, step],
                (true, _, false) => [step, total, 0.0, total - step],
                (_, true, false) => [0.0, total - step, step, total],
                _ => [0.0, total, 0.0, total],
            }
        };
        let (x, y) = (slide(w, way.left, way.right), slide(h, way.up, way.down));
        let moved = part(inward, [x[0], y[0], x[1], y[1]], [x[2], y[2], x[3], y[3]]);
        return Some(vec![whole(!inward), moved]);
    }
    if let Some(way) = split("Scroll") {
        let (x, y) = (along(w, p), along(h, p));
        let shift = |new: bool, dx: f64, dy: f64| part(new, all, [dx, dy, w + dx, h + dy]);
        let (dx, dy, fx, fy) = match (way.left, way.right, way.up, way.down) {
            (true, false, false, false) => (-x, 0.0, w, 0.0),
            (false, true, false, false) => (x, 0.0, -w, 0.0),
            (false, false, true, false) => (0.0, -y, 0.0, h),
            (false, false, false, true) => (0.0, y, 0.0, -h),
            _ => return None,
        };
        return Some(vec![shift(false, dx, dy), shift(true, dx + fx, dy + fy)]);
    }
    if let Some(way) = split("Shutter").or_else(|| split("Curtain")) {
        let curtain = name.starts_with("Curtain");
        let upright = way.up != way.down && !way.left && !way.right;
        if !upright && !(way.left != way.right && !way.up && !way.down) {
            return None;
        }
        let long = if upright { h } else { w };
        let strip = (long / f64::from(STRIPS)).trunc();
        let mut all = vec![whole(false)];
        for i in 0..STRIPS {
            let n = f64::from(i);
            let size = if curtain {
                (along(2.0 * strip, p) - (n * strip * strip / long).trunc()).min(strip)
            } else {
                along(strip, p)
            };
            if size <= 0.0 {
                continue;
            }
            let (a, b) = match (way.up || way.left, curtain) {
                (true, true) => (long - n * strip - size, long - n * strip),
                (true, false) => ((n + 1.0) * strip - size, (n + 1.0) * strip),
                _ => (n * strip, n * strip + size),
            };
            all.push(same(true, if upright { [0.0, a, w, b] } else { [a, 0.0, b, h] }));
        }
        return Some(all);
    }
    if matches!(name, "SquareIn" | "SquareOut") {
        let inward = name == "SquareIn";
        let by = if inward { q } else { p };
        let (sw, sh) = (along(w, by), along(h, by));
        let (x, y) = (((w - sw) / 2.0).floor(), ((h - sh) / 2.0).floor());
        return Some(vec![whole(inward), same(!inward, [x, y, x + sw, y + sh])]);
    }
    let faded = |new: bool, dx: f64, dy: f64, opacity: f64| {
        let to = [dx, dy, w + dx, h + dy];
        Piece { opacity: opacity.clamp(0.0, 1.0), ..part(new, all, to) }
    };
    if let Some(way) = split("FadeSlideIn").or_else(|| split("FadeSlideOut")) {
        let inward = name.starts_with("FadeSlideIn");
        let step = |total: f64, less: bool, more: bool| match (less, more) {
            (true, false) => if inward { total * q } else { -total * p },
            (false, true) => if inward { -total * q } else { total * p },
            _ => 0.0,
        };
        let (dx, dy) = (step(w, way.left, way.right), step(h, way.up, way.down));
        return Some(vec![whole(!inward), faded(inward, dx, dy, if inward { p } else { q })]);
    }
    if let Some(way) = split("FadeScroll") {
        let (dx, dy) = match (way.left, way.right, way.up, way.down) {
            (true, false, false, false) => (-w, 0.0),
            (false, true, false, false) => (w, 0.0),
            (false, false, true, false) => (0.0, -h),
            (false, false, false, true) => (0.0, h),
            _ => return None,
        };
        return Some(vec![
            whole(false),
            faded(false, dx * p, dy * p, 1.0 - p),
            faded(true, dx * (p - 1.0), dy * (p - 1.0), p),
        ]);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f64; 2] = [200.0, 100.0];

    /// Which scene is on top in a point, when it is all there.
    fn seen(pieces: &[Piece], x: f64, y: f64) -> Option<bool> {
        let inside = |piece: &&Piece| {
            let [l, t, r, b] = piece.to;
            let corner = piece.corner.is_none_or(|(right, limit)| {
                (if right { 1.0 - x / SIZE[0] } else { x / SIZE[0] }) + y / SIZE[1] < limit
            });
            piece.opacity > 0.99 && l <= x && x < r && t <= y && y < b && corner
        };
        pieces.iter().rev().find(inside).map(|piece| piece.new)
    }

    #[test]
    fn every_transition_begins_with_the_old_scene_and_ends_with_the_new() {
        let mut names = vec!["SquareIn".to_owned(), "SquareOut".to_owned()];
        let (one, two) = (["Up", "Down", "Left", "Right"], ["LeftUp", "RightUp", "LeftDown", "RightDown"]);
        for (kind, ways) in [
            ("Direction", &[&one[..], &two[..]].concat()[..]),
            ("IrisIn", &[&two[..], &["UpDown", "LeftRight"]].concat()[..]),
            ("IrisOut", &[&two[..], &["UpDown", "LeftRight"]].concat()[..]),
            ("SlideIn", &[&one[..], &two[..], &["UpDown", "LeftRight"]].concat()[..]),
            ("SlideOut", &[&one[..], &two[..], &["UpDown", "LeftRight"]].concat()[..]),
            ("Scroll", &one[..]),
            ("Shutter", &one[..]),
            ("Curtain", &one[..]),
            ("FadeSlideIn", &[&one[..], &two[..]].concat()[..]),
            ("FadeSlideOut", &[&one[..], &two[..]].concat()[..]),
            ("FadeScroll", &one[..]),
        ] {
            names.extend(ways.iter().map(|way| format!("{kind}{way}")));
        }
        assert_eq!(names.len(), 74);
        for name in &names {
            for (forth, new) in [(0.0, false), (1.0, true)] {
                let left = 1.0 - forth;
                let at = Progress { forth, back: left, mirrored: left };
                let all = pieces(name, SIZE, at).unwrap_or_else(|| panic!("{name}"));
                for (x, y) in [(3.0, 3.0), (197.0, 97.0), (100.0, 50.0), (3.0, 97.0), (197.0, 3.0)] {
                    assert_eq!(seen(&all, x, y), Some(new), "{name} at {forth} in {x},{y}");
                }
            }
        }
        assert!(!exists("Dissolve") && !exists("SlideIn") && !exists("ScrollLeftUp"));
    }
}
