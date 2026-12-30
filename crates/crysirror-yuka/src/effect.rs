// SPDX-License-Identifier: MPL-2.0
//! Screen transitions and shakes. A wipe becomes a gray rule picture for the
//! shared mask transition; moving ones slide the frozen old scene over the new.
use serde_json::{Value as Json, json};

/// How the shared engine shows a native transition number.
pub(crate) enum Plan {
    /// At once.
    Cut,
    Fade,
    /// Bright parts of the rule change first, softened over `vague` levels.
    Rule { rgba: Vec<u8>, vague: u16 },
    /// The old scene leaves in pieces over the new one.
    Leave(Vec<Piece>),
}

/// A part of the old scene and how far it has moved at the end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Piece {
    /// Left, top, width and height; nothing is drawn outside.
    pub window: [i32; 4],
    pub travel: [i32; 2],
}

/// Cells of the 4×4 pattern in the order they change.
const DITHER: [[usize; 2]; 16] = [
    [0, 0],
    [2, 2],
    [0, 2],
    [2, 0],
    [1, 1],
    [3, 3],
    [1, 3],
    [3, 1],
    [1, 0],
    [1, 2],
    [3, 0],
    [3, 2],
    [0, 1],
    [2, 3],
    [2, 1],
    [0, 3],
];

/// Builds a rule from the time, 0 to 1, at which each pixel changes. Outside
/// `area` everything changes first.
fn rule(size: [usize; 2], area: [usize; 4], when: impl Fn(usize, usize) -> f32) -> Vec<u8> {
    let [left, top, right, bottom] = area;
    let mut rgba = vec![255; size[0] * size[1] * 4];
    for y in top..bottom {
        for x in left..right {
            let level = 255 - (when(x - left, y - top).clamp(0.0, 1.0) * 255.0) as u8;
            let at = (y * size[0] + x) * 4;
            rgba[at..at + 3].fill(level);
        }
    }
    rgba
}

pub(crate) fn plan(
    kind: i32,
    canvas: [u32; 2],
    area: Option<[i32; 4]>,
    random: &mut dyn FnMut() -> u32,
) -> Plan {
    let size = canvas.map(|n| n as usize);
    let area = area.map_or([0, 0, size[0], size[1]], |[l, t, r, b]| {
        let fit = |n: i32, limit: usize| (n.max(0) as usize).min(limit);
        let (left, top) = (fit(l, size[0]), fit(t, size[1]));
        [
            left,
            top,
            fit(r, size[0]).max(left),
            fit(b, size[1]).max(top),
        ]
    });
    let (w, h) = (area[2] - area[0], area[3] - area[1]);
    if w == 0 || h == 0 {
        return Plan::Cut;
    }
    let (fw, fh) = (w as f32, h as f32);
    let hard = |when: &dyn Fn(usize, usize) -> f32| Plan::Rule {
        rgba: rule(size, area, when),
        vague: 1,
    };
    // The native soft edge is 255 pixels long along the diagonal.
    let soft = |when: &dyn Fn(usize, usize) -> usize| Plan::Rule {
        rgba: rule(size, area, |x, y| when(x, y) as f32 / (fw + fh)),
        vague: (255.0 * 255.0 / (fw + fh)).clamp(1.0, 4096.0) as u16,
    };
    let stripes = |along: usize, length: usize| {
        let column = (16 - along % 16) % 16;
        (along + 17 * column) as f32 / (length + 256) as f32
    };
    let blocks = |edge: usize, random: &mut dyn FnMut() -> u32| {
        let across = w.div_ceil(edge);
        let mut order: Vec<usize> = (0..across * h.div_ceil(edge)).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, random() as usize % (i + 1));
        }
        let count = order.len() as f32;
        Plan::Rule {
            rgba: rule(size, area, |x, y| {
                order[y / edge * across + x / edge] as f32 / count
            }),
            vague: 1,
        }
    };
    let whole = [
        area[0] as i32,
        area[1] as i32,
        w as i32,
        h as i32,
    ];
    let leave = |travel: [i32; 2]| {
        Plan::Leave(vec![Piece {
            window: whole,
            travel,
        }])
    };
    let quarters = |travels: [[i32; 2]; 4]| {
        let half = [w as i32 / 2, h as i32 / 2];
        Plan::Leave(
            travels
                .iter()
                .enumerate()
                .map(|(i, travel)| {
                    let cell = [i as i32 % 2, i as i32 / 2];
                    let start = [cell[0] * half[0], cell[1] * half[1]];
                    let end = [
                        if cell[0] == 1 { w as i32 } else { half[0] },
                        if cell[1] == 1 { h as i32 } else { half[1] },
                    ];
                    let extent = [end[0] - start[0], end[1] - start[1]];
                    Piece {
                        window: [
                            whole[0] + start[0],
                            whole[1] + start[1],
                            extent[0],
                            extent[1],
                        ],
                        travel: [travel[0] * extent[0], travel[1] * extent[1]],
                    }
                })
                .collect(),
        )
    };
    match kind {
        1 => {
            let mut turn = [[0; 4]; 4];
            for (i, [x, y]) in DITHER.iter().enumerate() {
                turn[*y][*x] = i;
            }
            hard(&|x, y| turn[y % 4][x % 4] as f32 / 16.0)
        }
        2 => Plan::Fade,
        3 => hard(&|x, _| x as f32 / fw),
        4 => hard(&|x, _| 1.0 - (x + 1) as f32 / fw),
        5 => hard(&|_, y| y as f32 / fh),
        6 => hard(&|_, y| 1.0 - (y + 1) as f32 / fh),
        7 => hard(&|x, _| (x % 16) as f32 / 16.0),
        8 => hard(&|x, _| (15 - x % 16) as f32 / 16.0),
        9 => hard(&|_, y| (y % 16) as f32 / 16.0),
        10 => hard(&|_, y| (15 - y % 16) as f32 / 16.0),
        11 => hard(&|x, _| stripes(x, w)),
        12 => hard(&|x, _| stripes(w - 1 - x, w)),
        13 => hard(&|_, y| stripes(y, h)),
        14 => hard(&|_, y| stripes(h - 1 - y, h)),
        15 => soft(&|x, y| x + y),
        16 => soft(&|x, y| w + h - 2 - x - y),
        17 => soft(&|x, y| x + h - 1 - y),
        18 => soft(&|x, y| w - 1 - x + y),
        19 => blocks(64, random),
        20 => blocks(32, random),
        21 => quarters([[0, -1], [1, 0], [-1, 0], [0, 1]]),
        22 => quarters([[-1, 0], [0, -1], [0, 1], [1, 0]]),
        23 | 24 => hard(&|x, y| {
            let along = x as f32 / fw;
            if (y < h / 2) == (kind == 23) { along } else { 1.0 - along }
        }),
        25 | 26 => hard(&|x, y| {
            let along = y as f32 / fh;
            if (x < w / 2) == (kind == 25) { along } else { 1.0 - along }
        }),
        27 => hard(&|x, _| (x as f32 * 2.0 / fw - 1.0).abs()),
        28 => hard(&|_, y| (y as f32 * 2.0 / fh - 1.0).abs()),
        29 => leave([-(w as i32), 0]),
        30 => leave([w as i32, 0]),
        31 => leave([0, -(h as i32)]),
        32 => leave([0, h as i32]),
        _ => Plan::Cut,
    }
}

/// Engine layers of the pieces, `done` (0 to 1) of the way out.
pub(crate) fn pieces(first: u32, old: &Json, pieces: &[Piece], canvas: [u32; 2], done: f64) -> Vec<Json> {
    pieces
        .iter()
        .enumerate()
        .map(|(i, piece)| {
            let [dx, dy] = piece.travel.map(|n| (f64::from(n) * done).round());
            json!({
                "id": first + i as u32,
                "order": [i32::MAX - 8, i],
                "rect": [dx, dy, canvas[0], canvas[1]],
                "viewport_clip": piece.window,
                "paint": old,
            })
        })
        .collect()
}

/// Whether a scene can be frozen into one picture by the engine.
pub(crate) fn freezable(scene: &[Json]) -> bool {
    scene.iter().all(|layer| layer["paint"]["kind"] != "backdrop")
}

/// Offsets of a native shake, one per step, and the default step length.
pub(crate) fn shake(kind: i32, strength: i32) -> (Vec<[i32; 2]>, i32) {
    let s = strength;
    let steps = |a: [i32; 2]| vec![a, [-a[0], -a[1]], a, [-a[0], -a[1]]];
    match kind {
        1 => (steps([0, s]), 100),
        2 => (steps([s, 0]), 100),
        3 => (steps([s, -s]), 100),
        4 => (steps([-s, -s]), 100),
        5 | 6 => {
            let h = if kind == 5 { s / 2 } else { s };
            let q = h / 2;
            let table = [
                [-h, -h],
                [h, -h],
                [-h, h],
                [h, h],
                [-q, -q],
                [h, h],
                [h, -h],
                [-h, -h],
                [-h, q],
                [0, -h],
                [-q, h],
                [h, -h],
            ];
            (table.to_vec(), 50)
        }
        _ => (vec![], 0),
    }
}
