// SPDX-License-Identifier: MPL-2.0
//! Changes from one picture of a screen to the next, by their native names.
use crate::memory::float_prefix;
use anyhow::{Result, bail};
use crysirror_scene::layer::filters::ScreenFilter;
use serde_json::{Value as Json, json};

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Cross,
    /// Dark parts of a plane change first; the plane is a surface handle.
    Rule { plane: i32, soft: i32 },
    Scroll { way: u8, moves: u8 },
    /// Draws the new picture with a growing weight in a blend mode, or the
    /// old way round.
    Blend { mode: u8, back: bool },
    AddSub { kind: u8 },
    Tone { colour: [u8; 3], back: bool },
    ZoomFlip { kind: u8 },
    RotateCentre { kind: u8 },
    RotateAxis { kind: u8 },
    Mosaic { anchor: u8, cell: i32, square: bool },
    /// Rows blur more and more, then less and less; the new picture comes in
    /// halfway or all the time.
    Blur { mixed: bool, reach: u8 },
    Wave { sway: i32, reach: i32, turns: i32, colours: [i32; 2] },
    Shake { reach: [f64; 2], fill: bool, keep: f64 },
}

#[derive(Clone, Debug)]
pub(crate) struct Transition {
    pub kind: Kind,
    duration: i32,
    start: Option<u64>,
    /// 1 exchanges the views at the end, 2 the backgrounds, 0 nothing.
    pub how: i32,
    pub finish: bool,
    turn: u32,
    last: [f64; 2],
}

/// One picture of a frame: which of the two, where, and how it is mixed.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub new: bool,
    pub json: Json,
}
fn part(new: bool, json: Json) -> Part {
    Part { new, json }
}

impl Transition {
    /// `None` for a name no factory has.
    pub fn new(name: &str, a: &[i32], how: i32, finish: bool, text: impl Fn(i32) -> Result<String>) -> Result<Option<Self>> {
        let byte = |i: usize| a[i] as u8;
        let kind = match name {
            "cross" => Kind::Cross,
            "rule" => Kind::Rule { plane: a[1], soft: a[2] },
            "scroll" => Kind::Scroll { way: byte(1), moves: byte(2) },
            "trans" => Kind::Blend { mode: byte(1), back: a[2] != 0 },
            "addsub" => Kind::AddSub { kind: byte(1) },
            "tone" => {
                let [r, g, b, _] = crate::surface::rgba(a[1]);
                Kind::Tone { colour: [r, g, b], back: a[2] != 0 }
            }
            "zoomflip" => Kind::ZoomFlip { kind: byte(1) },
            "rotcenter" => Kind::RotateCentre { kind: byte(1) },
            "rotaxis" => Kind::RotateAxis { kind: byte(1) },
            "mosaic" => Kind::Mosaic { anchor: byte(1), cell: a[2].max(1), square: a[3] != 0 },
            "hblur" => Kind::Blur { mixed: byte(1) != 0, reach: byte(2).clamp(1, 127) },
            "wave" => Kind::Wave { sway: a[1], reach: a[2], turns: a[3], colours: [a[4], a[5]] },
            "quake" => Kind::Shake {
                reach: [f64::from(a[1]), f64::from(a[2])],
                fill: a[3] != 0,
                keep: float_prefix(&text(a[4])?),
            },
            _ => {
                log::error!("Lucifen: no transition {name}");
                return Ok(None);
            }
        };
        let duration = if name == "wave" { a[0].max(2) } else { a[0] };
        Ok(Some(Self { kind, duration, start: None, how, finish, turn: 0, last: [0.0; 2] }))
    }

    /// How far it has come, from 0 to 1; time starts with the first frame.
    pub fn progress(&mut self, now: u64) -> f64 {
        let start = *self.start.get_or_insert(now);
        if self.duration < 0 {
            return 0.0;
        }
        ((now - start) as f64 / f64::from(self.duration.max(1))).min(1.0)
    }

    /// The parts of one frame, bottom to top, on a screen of a size.
    pub fn frame(&mut self, t: f64, [w, h]: [i32; 2], random: &mut dyn FnMut() -> f64, asset: impl Fn(i32) -> Option<String>) -> Result<Vec<Part>> {
        let whole = json!({"rect": [0, 0, w, h]});
        let placed = |x: i32, y: i32| json!({"rect": [x, y, w, h]});
        let (old, new) = (|j: Json| part(false, j), |j: Json| part(true, j));
        let weight = (t * 255.0) as i32;
        Ok(match &self.kind {
            Kind::Cross => vec![old(whole), new(json!({"rect": [0, 0, w, h], "opacity": weight}))],
            Kind::Rule { plane, soft } => {
                let soft = f64::from((*soft).max(1));
                let phase = t * (255.0 + soft);
                let Some(mask) = asset(*plane) else { bail!("Lucifen rule plane is gone") };
                let filter = json!({"mask": {
                    "asset": mask, "channel": "red",
                    "scale": -255.0 / soft, "offset": phase * 255.0 / soft,
                }});
                vec![old(whole), new(json!({"rect": [0, 0, w, h], "filter": filter}))]
            }
            Kind::Scroll { way, moves } => {
                let side = way % 2 == 0;
                let full = if side { w } else { h };
                let gone = (t * f64::from(full)) as i32;
                let (mut from, mut to) = if *way < 2 { (gone, gone - full) } else { (-gone, full - gone) };
                match moves {
                    0 => from = 0,
                    1 => to = 0,
                    _ => {}
                }
                let at = |n: i32| if side { placed(n, 0) } else { placed(0, n) };
                let (a, b) = (old(at(from)), new(at(to)));
                if *moves == 1 { vec![b, a] } else { vec![a, b] }
            }
            Kind::Blend { mode, back } => {
                let t = if *back { 1.0 - t } else { t };
                let (blend, _) = crate::compose::blend(*mode);
                let over = json!({"rect": [0, 0, w, h], "opacity": (t * 255.0) as i32, "blend": blend});
                vec![old(whole), new(over)]
            }
            Kind::AddSub { kind } => {
                // Every channel gains or loses the same amount until it is
                // white or black, from one picture or toward the other.
                let base = kind & 1 != 0;
                let level = if base { 255 - weight } else { weight };
                let level = if weight == 255 { 0 } else { level };
                let shown = whole.clone();
                let blend = if *kind < 2 { "add" } else { "subtract" };
                let cover = json!({
                    "rect": [0, 0, w, h],
                    "paint": {"kind": "solid", "color": [level, level, level, 255]},
                    "blend": blend,
                });
                vec![part(base || weight == 255, shown), part(false, cover)]
            }
            Kind::Tone { colour: [r, g, b], back } => {
                let level = if *back { 255 - weight } else { weight };
                let cover = json!({
                    "rect": [0, 0, w, h],
                    "paint": {"kind": "solid", "color": [r, g, b, level]},
                });
                vec![old(whole), part(false, cover)]
            }
            Kind::ZoomFlip { kind } => {
                let shape = |flip: bool, size: f64| {
                    json!({"rect": [0, 0, w, h], "transform": {
                        "scale_x": if flip { size } else { 1.0 }, "scale_y": if flip { 1.0 } else { size },
                        "pivot_x": f64::from(w) / 2.0, "pivot_y": f64::from(h) / 2.0,
                    }})
                };
                let both = |size: f64| {
                    json!({"rect": [0, 0, w, h], "transform": {
                        "scale_x": size, "scale_y": size,
                        "pivot_x": f64::from(w) / 2.0, "pivot_y": f64::from(h) / 2.0,
                    }})
                };
                let sized = |x: f64, y: f64, ww: f64, hh: f64| json!({"rect": [x, y, ww, hh]});
                let (fw, fh) = (f64::from(w), f64::from(h));
                let (gw, gh) = ((fw * t).floor(), (fh * t).floor());
                match kind {
                    0 => vec![old(sized(gw, 0.0, fw - gw, fh)), new(sized(0.0, 0.0, gw, fh))],
                    1 => vec![old(sized(0.0, gh, fw, fh - gh)), new(sized(0.0, 0.0, fw, gh))],
                    2 => vec![old(sized(0.0, 0.0, fw - gw, fh)), new(sized(fw - gw, 0.0, gw, fh))],
                    3 => vec![old(sized(0.0, 0.0, fw, fh - gh)), new(sized(0.0, fh - gh, fw, gh))],
                    4 | 5 => {
                        let _ = shape;
                        let phase = (t * 512.0) as i32;
                        if phase > 256 {
                            vec![new(both(f64::from(phase - 256) / 256.0))]
                        } else {
                            vec![old(both(f64::from((256 - phase).max(1)) / 256.0))]
                        }
                    }
                    _ => {
                        let mut over = both(t);
                        over["opacity"] = json!(weight);
                        vec![old(whole), new(over)]
                    }
                }
            }
            Kind::RotateCentre { kind } => {
                let back = *kind == 1;
                let phase = (if back { 1.0 - t } else { t }) * 512.0;
                let over = json!({"rect": [0, 0, w, h], "transform": {
                    "scale_x": phase / 512.0, "scale_y": phase / 512.0,
                    "rotate": phase / 512.0 * std::f64::consts::TAU,
                    "pivot_x": f64::from(w) / 2.0, "pivot_y": f64::from(h) / 2.0,
                }});
                vec![part(back, whole), part(!back, over)]
            }
            Kind::Mosaic { anchor, cell, square } => {
                let step = (t * f64::from(cell * 2)) as i32;
                let (new, size) = if step >= *cell { (true, 2 * cell - step) } else { (false, step) };
                if size < 2 {
                    return Ok(vec![part(new, whole)]);
                }
                let size = f64::from(size);
                let [cw, ch] = if !*square {
                    [size; 2]
                } else if w < h {
                    [(size * f64::from(w) / f64::from(h)).floor().max(2.0), size]
                } else {
                    [size, (size * f64::from(h) / f64::from(w)).floor().max(2.0)]
                };
                let steps = [f64::from(w) / cw, f64::from(h) / ch];
                // The first cells are cut so that the grid sits in the middle,
                // or ends at the right (2), the bottom (3) or both (4).
                let first = |full: i32, cell: f64, end: bool| {
                    let (full, cell) = (full, cell as i32);
                    let cut = match anchor {
                        1..=4 if !end => 0,
                        1..=4 => full % cell,
                        _ if cell < full => ((full - cell) >> 1) % cell,
                        _ => 0,
                    };
                    if cut > 0 { 1.0 - f64::from(cut) / f64::from(cell) } else { 0.0 }
                };
                let phase = [first(w, cw, matches!(anchor, 2 | 4)), first(h, ch, matches!(anchor, 3 | 4))];
                vec![part(new, json!({"rect": [0, 0, w, h], "filter": {"distortion": {
                    "kind": "quantized", "steps": steps, "phase": phase,
                }}}))]
            }
            Kind::Shake { reach, fill, keep } => {
                if t >= 1.0 {
                    return Ok(vec![old(whole)]);
                }
                let fade = 1.0 - (1.0 - keep) * t;
                let side = if self.turn & 1 == 1 { 1.0 } else { -1.0 };
                self.turn += 1;
                let mut move_ = |main: bool, reach: f64| {
                    let n = random();
                    (if main { side * n * reach } else { (n - 0.5) * reach }) * fade
                };
                let x = move_(reach[0] > reach[1], reach[0]).trunc();
                let y = move_(reach[1] > reach[0], reach[1]).trunc();
                self.last = [x, y];
                let mut parts = vec![];
                if *fill {
                    parts.push(part(false, json!({
                        "rect": [0, 0, w, h], "paint": {"kind": "solid", "color": [0, 0, 0, 255]},
                    })));
                }
                parts.push(old(json!({"rect": [x, y, w, h]})));
                parts
            }
            Kind::Wave { sway, reach, turns, colours } => {
                let total = f64::from(self.duration);
                let time = (t * total).floor();
                let half = f64::from(self.duration >> 1);
                let near = if time >= half { if time >= total { 0.0 } else { total - time } } else { time };
                let sine = (near / half * std::f64::consts::FRAC_PI_2).sin();
                let reach_now = (sine * f64::from(*reach)).floor();
                let turns = f64::from(*turns);
                let step = match sway {
                    0 => sine * turns,
                    1 => turns * (1.0 - t),
                    2 => turns * t,
                    _ => turns,
                };
                // A step of 512 lines' worth of 16.7 fixed point is a turn.
                let line = step / 65536.0;
                let first = if *sway > 2 { turns * t * f64::from(*reach) } else { -step * f64::from(h / 2) };
                let filter = json!({"distortion": {
                    "kind": "wave", "vertical": false, "amplitude": -reach_now / f64::from(w),
                    "cycles": line * f64::from(h) / 4.0, "phase": first / 262144.0,
                }});
                let [a, b] = colours.map(crate::surface::rgba);
                let mix = |i: usize| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t) as i32;
                let behind = json!({
                    "rect": [0, 0, w, h],
                    "paint": {"kind": "solid", "color": [mix(0), mix(1), mix(2), 255]},
                });
                vec![
                    part(false, behind),
                    old(json!({"rect": [0, 0, w, h], "filter": filter})),
                    new(json!({"rect": [0, 0, w, h], "filter": filter, "opacity": weight})),
                ]
            }
            Kind::Blur { mixed, reach } => {
                let reach = i32::from(*reach);
                let blurred = |radius: i32, opacity: i32| {
                    let mut json = json!({"rect": [0, 0, w, h], "opacity": opacity});
                    if radius > 0 {
                        let filter = ScreenFilter::Box { vertical: false, radius: radius as u8 };
                        json["filter"] = json!({"program": filter.layer_program([w as f32, h as f32])});
                    }
                    json
                };
                if *mixed {
                    let radius = weight.min(255 - weight) * reach / 127;
                    vec![old(whole), new(blurred(radius, weight))]
                } else {
                    let last = 2 * reach + 1;
                    let step = (t * f64::from(last)) as i32;
                    let next = step > reach;
                    vec![part(next, blurred(if next { last - step } else { step }, 255))]
                }
            }
            Kind::RotateAxis { kind } => {
                // A quarter turn away, then the new picture turns in from the
                // other side, over black. The eye is as far as the turned
                // side is long.
                let step = (t * 256.0) as i32;
                let next = step > 128;
                let turn = f64::from(if next { step - 256 } else { step }) / 512.0 * std::f64::consts::TAU;
                let turn = if matches!(kind, 0 | 3..) { turn } else { -turn };
                let upright = *kind < 2;
                let eye = f64::from(if upright { w } else { h });
                let ground = json!({
                    "rect": [0, 0, w, h], "paint": {"kind": "solid", "color": [0, 0, 0, 255]},
                });
                let side = if upright { "rotate_y" } else { "rotate_x" };
                vec![part(false, ground), part(next, json!({"rect": [0, 0, w, h], "transform": {
                    side: turn, "z": eye,
                    "pivot_x": f64::from(w) / 2.0, "pivot_y": f64::from(h) / 2.0,
                    "canvas_projection": {"plane": eye, "near": eye / 4.0, "far": eye * 2.0, "affine_uv": true},
                }}))]
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(name: &str, kind: i32, t: f64) -> Vec<Part> {
        let mut a = [0; 24];
        (a[0], a[1], a[2]) = (1000, kind, 32);
        let made = Transition::new(name, &a, 1, true, |_| Ok(String::new())).unwrap();
        made.unwrap().frame(t, [800, 600], &mut || 0.5, |_| None).unwrap()
    }

    #[test]
    fn a_turned_picture_changes_halfway() {
        let parts = |t| frame("rotaxis", 0, t);
        assert!(!parts(0.4)[1].new && parts(0.6)[1].new);
        assert_eq!(parts(1.0)[1].json["transform"]["rotate_y"], 0.0);
        let turn = |kind, side: &str| frame("rotaxis", kind, 0.25)[1].json["transform"][side].as_f64().unwrap();
        assert!(turn(0, "rotate_y") > 0.0 && turn(1, "rotate_y") < 0.0);
        assert!(turn(2, "rotate_x") < 0.0 && turn(3, "rotate_x") > 0.0);
    }

    #[test]
    fn rows_blur_most_halfway() {
        let mut a = [0; 24];
        (a[0], a[1], a[2]) = (1000, 0, 20);
        let shown = |a: &[i32], t| {
            let made = Transition::new("hblur", a, 1, true, |_| Ok(String::new())).unwrap();
            let parts = made.unwrap().frame(t, [800, 600], &mut || 0.5, |_| None).unwrap();
            let last = parts.last().unwrap();
            let reach = last.json["filter"]["program"]["params"][6].as_u64().map(|bits| f32::from_bits(bits as u32));
            (parts.len(), last.new, reach)
        };
        assert_eq!(shown(&a, 0.0), (1, false, None));
        assert_eq!(shown(&a, 0.49), (1, false, Some(20.0)));
        assert_eq!(shown(&a, 0.52), (1, true, Some(20.0)));
        assert_eq!(shown(&a, 1.0), (1, true, None));
        a[1] = 1;
        assert_eq!(shown(&a, 0.5), (2, true, Some(20.0)));
        assert_eq!(shown(&a, 1.0), (2, true, None));
    }

    #[test]
    fn mosaic_cells_start_where_they_are_told() {
        // Cells of 32: 800 is a whole number of them, 600 leaves 24.
        let phase = |kind| frame("mosaic", kind, 0.5)[0].json["filter"]["distortion"]["phase"].clone();
        assert_eq!(phase(1), json!([0.0, 0.0]));
        assert_eq!(phase(4), json!([0.0, 0.25]));
    }
}
