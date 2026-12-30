// SPDX-License-Identifier: MPL-2.0
//! The native screen transitions, 1 to 22, drawn by the GPU from the old and
//! the new scene.
use crate::stage::{CANVAS, snapshot};
use serde_json::{Value as Json, json};

const W: i32 = CANVAS[0];
const H: i32 = CANVAS[1];

/// A growing ring of transition 22.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ring {
    pub centre: [i32; 2],
    pub thick: i32,
    pub speed: i32,
    /// Levels it loses each step.
    pub fade: i32,
    pub begin: i32,
}

impl Ring {
    fn end(&self) -> i32 {
        let fade = self.fade.max(1);
        self.begin + (fade + 254) / fade
    }
}

/// How to start one, as the native calls pass it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Request {
    pub kind: i32,
    pub interval: i32,
    pub effect: i32,
    pub speed: i32,
    pub rate: i32,
    /// A picture some kinds show on the way.
    pub picture: Option<Json>,
    pub rings: Vec<Ring>,
    /// The wipe mask, when the kind has one.
    pub mask: Option<String>,
}

impl Request {
    pub fn new(kind: i32, values: [i32; 4]) -> Self {
        let [interval, effect, speed, rate] = values;
        Self { kind, interval, effect, speed, rate, ..Self::default() }
    }
    pub fn wants_mask(&self) -> bool {
        (19..=21).contains(&self.kind)
    }
    /// ASB 45, transition 18. Win32 1.00 at 0x410a56 doubles the second
    /// operand (flash count) and 0x410a69 loads the third as a picture ID.
    pub fn flash_picture(&self) -> Option<i32> {
        (self.kind == 18).then_some(self.speed)
    }
}

/// A gray picture whose levels say at which step a pixel changes.
pub(crate) type Rule = Vec<u8>;

pub(crate) struct Transition {
    request: Request,
    old: Vec<Json>,
    new: Vec<Json>,
    step: i32,
    steps: i32,
    next: u64,
    /// The asset of `rule` once it is uploaded.
    pub asset: String,
    noise: [i32; 2],
}

fn whole(paint: Json) -> Json {
    json!({"rect": [0, 0, W, H], "paint": paint})
}
fn moved(paint: Json, [x, y]: [i32; 2]) -> Json {
    json!({"rect": [x, y, W, H], "paint": paint})
}
fn gray(level: i32) -> Json {
    let level = level.clamp(0, 255);
    whole(json!({"kind": "solid", "color": [level, level, level, 255]}))
}
fn mixed(mut layer: Json, blend: &str) -> Json {
    layer["blend"] = json!(blend);
    layer
}
/// Opacity of each pixel from a mask: `scale * level + offset`.
fn masked(mut layer: Json, asset: &str, scale: f64, offset: f64) -> Json {
    layer["filter"] = json!({"mask": {
        "asset": asset, "channel": "red", "scale": scale, "offset": offset,
    }});
    layer
}

/// Order in which the rows of sixteen change.
const ROWS: [usize; 16] = [15, 10, 7, 12, 6, 1, 14, 8, 2, 3, 11, 9, 4, 0, 13, 5];

fn drawn(level: impl Fn(i32, i32) -> i32) -> Rule {
    let pixels = (0..W * H).map(|i| level(i % W, i / W).clamp(0, 255) as u8);
    pixels.flat_map(|level| [level, level, level, 255]).collect()
}

impl Transition {
    /// `None` when the change shows at once.
    pub fn new(mut request: Request, old: Vec<Json>, new: Vec<Json>, now: u64) -> Option<Self> {
        let up = |n: i32| (n + 254) / n.max(1);
        if request.wants_mask() && request.mask.is_none() {
            return None;
        }
        request.speed = request.speed.max(1);
        request.rate = request.rate.max(1);
        let steps = match request.kind {
            2 | 4..=9 | 16 | 17 => request.effect,
            3 => up(request.effect.max(1)),
            10..=13 => W / 16 + 16,
            14 => 16,
            15 => 9,
            18 => request.effect.wrapping_mul(2),
            19..=21 => 254 / request.speed + 1 + 254 / request.rate + 1,
            22 => request.rings.iter().map(Ring::end).max().unwrap_or(0),
            _ => return None,
        };
        (steps > 0).then(|| Self {
            next: now + request.interval.max(0) as u64,
            request,
            old,
            new,
            step: 0,
            steps,
            asset: String::new(),
            noise: [0; 2],
        })
    }

    /// The mask this kind needs besides those of the game.
    pub fn rule(&self) -> Option<Rule> {
        let slats = |along: i32| along / 16 + along % 16;
        Some(match self.request.kind {
            10 => drawn(|x, _| slats(x)),
            11 => drawn(|x, _| slats(W - 1 - x)),
            12 => drawn(|_, y| slats(y)),
            13 => drawn(|_, y| slats(H - 1 - y)),
            14 => {
                let mut turn = [0; 16];
                for (step, row) in ROWS.iter().enumerate() {
                    turn[*row] = step as i32;
                }
                drawn(|_, y| turn[y as usize % 16])
            }
            15 => drawn(|x, y| (y * W + x) / 8 % 9),
            16 => drawn(|_, y| y % 2 * 255),
            _ => return None,
        })
    }

    /// Goes to the last step at once.
    pub fn finish(&mut self) {
        (self.step, self.next) = (self.end(), 0);
    }
    /// The step at which only the new scene is left. The counted kinds show
    /// their last step first, the timed ones do not.
    fn end(&self) -> i32 {
        self.steps + i32::from(!matches!(self.request.kind, 2..=4 | 19..=22))
    }
    /// Moves on by the clock. False once the new scene is all there is.
    pub fn advance(&mut self, now: u64, random: &mut dyn FnMut() -> i32) -> bool {
        let interval = self.request.interval.max(0) as u64;
        while self.next <= now && self.step < self.end() {
            self.step += 1;
            // The flash timer at 0x411dc1 rearms from the actual update time.
            if self.request.kind == 18 {
                self.next = now + interval;
                break;
            }
            self.next += interval;
            if interval == 0 || !(2..=4).contains(&self.request.kind) {
                break;
            }
        }
        if self.next <= now {
            self.next = now + interval;
        }
        let reach = W / 32;
        self.noise = [0; 2].map(|_: i32| random() % reach - reach / 2);
        self.step < self.end()
    }

    /// The mask of the rings at the present step.
    pub fn rings(&self) -> Option<Rule> {
        if self.request.kind != 22 {
            return None;
        }
        let mut levels = vec![0u8; (W * H) as usize];
        for ring in &self.request.rings {
            if !(ring.begin..ring.end()).contains(&self.step) {
                continue;
            }
            let level = (255 * (ring.end() - self.step) / (ring.end() - ring.begin)) as u8;
            let radius = f64::from(ring.speed * (self.step - ring.begin));
            let half = f64::from(ring.thick.max(1)) / 2.0;
            for (i, pixel) in levels.iter_mut().enumerate() {
                let dx = f64::from(i as i32 % W - ring.centre[0]);
                let dy = f64::from(i as i32 / W - ring.centre[1]);
                if (dx.hypot(dy) - radius).abs() <= half {
                    *pixel |= level;
                }
            }
        }
        Some(levels.into_iter().flat_map(|level| [level, level, level, 255]).collect())
    }

    /// The scene of the present step, bottom to top.
    pub fn frame(&self) -> Vec<Json> {
        let (step, steps) = (self.step, self.steps.max(1));
        let (old, new) = (|| snapshot(&self.old), || snapshot(&self.new));
        let mut scene = self.old.clone();
        let request = &self.request;
        let (speed, rate) = (f64::from(request.speed), f64::from(request.rate));
        let phase = f64::from(step) * speed;
        let mask = request.mask.as_deref().unwrap_or_default();
        match request.kind {
            2 => {
                let mut over = whole(new());
                over["opacity"] = json!(255 * step / steps);
                scene.push(over);
            }
            3 => {
                // Every channel walks toward the new scene by the same amount
                // a step: old + min(new - old, n) - min(old - new, n).
                let reach = step * request.effect;
                let more = snapshot(&[whole(new()), mixed(whole(old()), "subtract")]);
                let less = snapshot(&[whole(old()), mixed(whole(new()), "subtract")]);
                let over = |rest: &Json| {
                    whole(snapshot(&[whole(rest.clone()), mixed(gray(reach), "subtract")]))
                };
                scene.push(mixed(whole(more.clone()), "add"));
                scene.push(mixed(over(&more), "subtract"));
                scene.push(mixed(whole(less.clone()), "subtract"));
                scene.push(mixed(over(&less), "add"));
            }
            4 => {
                scene = self.new.clone();
                let mut over = mixed(whole(old()), "add");
                over["opacity"] = json!(255 - 255 * step / steps);
                scene.push(over);
            }
            5..=9 => {
                let reach = W / 32;
                let left = reach - reach * step / steps;
                let sway = if step & 1 == 0 { left } else { -left };
                let [x, y] = match request.kind {
                    5 => self.noise,
                    6 => [0, self.noise[1]],
                    7 => [self.noise[0], 0],
                    8 => [0, sway],
                    _ => [sway, 0],
                };
                if step > 1 {
                    scene = self.new.clone();
                }
                scene.push(moved(new(), [-x, -y]));
            }
            10..=15 => scene.push(masked(
                whole(new()),
                &self.asset,
                -255.0,
                255.0 * f64::from(step),
            )),
            16 => {
                // Odd rows leave to the right and even ones to the left.
                let gone = step * (W / steps);
                for (way, scale, offset) in [(1, 1.0, 0.0), (-1, -1.0, 255.0)] {
                    let pair = [
                        moved(old(), [way * gone, 0]),
                        moved(new(), [way * (gone - W), 0]),
                    ];
                    scene.push(masked(whole(snapshot(&pair)), &self.asset, scale, offset));
                }
            }
            17 => {
                let half = steps / 2;
                let (paint, cell) = if step > half {
                    (new(), request.speed * (steps - step) / steps)
                } else {
                    (old(), step * request.speed / half.max(1))
                };
                let mut over = whole(paint);
                if cell >= 2 {
                    let cells = CANVAS.map(|n| f64::from(n) / f64::from(cell));
                    over["filter"] = json!({"distortion": {"kind": "quantized", "steps": cells, "phase": [0.0, 0.0]}});
                }
                scene.push(over);
            }
            // The old screen stays visible until the first timer tick.
            18 if step == 0 => {}
            18 => {
                if step & 1 == 0 {
                    scene = self.new.clone();
                } else {
                    scene = vec![gray(0)];
                    scene.extend(request.picture.clone());
                }
            }
            19 => scene.push(masked(whole(new()), mask, -rate / speed, rate * f64::from(step + 1))),
            20 => scene.push(masked(whole(new()), mask, -rate, rate * (phase + 1.0))),
            21 => {
                // A band of the picture runs over the mask before the new
                // scene; its strength falls off on both sides.
                let edge = 255.0 / rate;
                scene.push(masked(whole(new()), mask, -255.0, 255.0 * (phase + edge + 1.0)));
                if let Some(picture) = &request.picture {
                    let ahead = masked(picture.clone(), mask, -rate, 255.0 + rate * phase);
                    let behind = masked(
                        whole(json!({"kind": "snapshot", "size": CANVAS, "layers":
                            crate::stage::numbered(vec![ahead])})),
                        mask,
                        rate,
                        255.0 - rate * phase,
                    );
                    scene.push(behind);
                }
            }
            22 => {
                scene = self.new.clone();
                if let Some(picture) = &request.picture {
                    scene.push(masked(picture.clone(), &self.asset, 1.0, 0.0));
                }
            }
            _ => scene = self.new.clone(),
        }
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_uses_the_count_and_alternates_with_the_named_picture() {
        let mut request = Request::new(18, [40, 2, 4956, 0]);
        assert_eq!(request.flash_picture(), Some(4956));
        let picture = json!({"picture": 4956});
        request.picture = Some(picture.clone());
        let old = vec![json!("old")];
        let new = vec![json!("new")];
        let mut turn = Transition::new(request, old.clone(), new.clone(), 0).unwrap();
        let mut random = || 0;
        assert!(turn.advance(39, &mut random));
        assert_eq!(turn.frame(), old);
        for (time, flash) in [(48, true), (80, true), (88, false), (128, true), (168, false)] {
            assert!(turn.advance(time, &mut random));
            if flash {
                assert_eq!(turn.frame(), vec![gray(0), picture.clone()]);
            } else {
                assert_eq!(turn.frame(), new);
            }
        }
        assert!(!turn.advance(208, &mut random));
    }

    #[test]
    fn single_flash_uses_black_for_a_missing_picture_and_can_be_skipped() {
        let request = Request::new(18, [33, 1, 4951, 0]);
        let mut turn = Transition::new(request, vec![], vec![json!("new")], 0).unwrap();
        assert!(turn.advance(33, &mut || 0));
        assert_eq!(turn.frame(), vec![gray(0)]);
        turn.finish();
        assert!(!turn.advance(34, &mut || 0));
        assert!(Request::new(2, [40, 2, 4956, 0]).flash_picture().is_none());
    }
}
