// SPDX-License-Identifier: MPL-2.0
//! MSC 3.0 / 3.1: presentation switches at 403560 (compact), 45DA00
//! (standard), 467CB0 (wide). All motion and sampling run in the shared scene.
use serde_json::{Value, json};

#[derive(Debug)]
pub(super) struct Transition {
    pub end: u64,
    duration: u64,
    effect: Value,
    pub rule: Option<(String, i32)>,
    pub flash: Option<[u8; 4]>,
    pub pending: bool,
}

impl Transition {
    pub fn new(
        now: u64,
        duration: u64,
        compact: bool,
        group: u8,
        id: i32,
        rule: Option<String>,
    ) -> Self {
        let mut flash = None;
        let rule = rule
            .filter(|_| group == 0 && matches!(id, 2 | 46))
            .map(|name| (name, 1));
        let effect = if group == 1 {
            match id {
                0..=2 => {
                    json!({"kind":"camera_hold","amplitude":([5,10,20][id as usize]),"overscan":25*(id+1)})
                }
                3 => json!({"kind":"camera_hold","amplitude":0,"overscan":0,"negative":true}),
                4 | 5 => {
                    flash = Some(if id == 4 { [255, 0, 0, 255] } else { [255; 4] });
                    Value::Null
                }
                _ => Value::Null,
            }
        } else {
            match id {
                0 => json!({"kind":"crossfade"}),
                1 => Value::Null,
                // 459310 returns null on a missing rule and the renderer selects 0.
                2 | 46 if rule.is_none() => json!({"kind":"crossfade"}),
                2 | 46 => json!({"kind":"mask","vague":if id==2 {96} else {8}}),
                3..=18 => json!({"kind":"band_reveal","direction":(id-3)%4,
                    "width":if id>=15 {25} else {40},"stagger":matches!(id,7..=10|15..=18),
                    "sequential":matches!(id,11..=14)}),
                19 | 20 if !compact => {
                    json!({"kind":"band_reveal","direction":(id-19)*2,"width":1,"comb":true})
                }
                21 | 22 if !compact => {
                    json!({"kind":"scene_motion","incoming":true,"outgoing":id==22,"fade":true,"zoom_percent":100})
                }
                23 | 24 => {
                    json!({"kind":"scene_motion","incoming":id==23,"outgoing":id==24,"fade":true,"degrees":150})
                }
                25..=27 => {
                    json!({"kind":"scene_motion","incoming":id!=26,"outgoing":id!=25,"fade":true,"mosaic":if id==27 {6} else {4}})
                }
                28 if !compact => {
                    json!({"kind":"scene_motion","incoming":true,"outgoing":true,"fade":true,"jitter":20})
                }
                30..=45 if !compact => {
                    let direction = [[0, 1], [0, -1], [1, 0], [-1, 0]][((id - 30) % 4) as usize];
                    json!({"kind":"scene_motion","incoming":id<42,"outgoing":matches!(id,34..=37|42..=45),
                        "direction":direction,"fade":id>=38})
                }
                // The native default leaves the outgoing capture visible for
                // the wait (including 50). Fixed NEXT is the retained old frame.
                _ => json!({"kind":"siglus","code":2}),
            }
        };
        Self {
            end: now.saturating_add(duration),
            duration,
            effect,
            rule,
            flash,
            pending: true,
        }
    }
    pub fn command(&self, path: Option<&str>) -> Option<Value> {
        if self.effect.is_null() {
            return None;
        }
        let mut effect = self.effect.clone();
        if let Some(path) = path {
            effect["asset"] = json!(path)
        }
        Some(json!({"op":"transition","transition":{"duration_ms":self.duration,"effect":effect}}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_effect_ranges_select_distinct_operations() {
        for compact in [true, false] {
            for id in 0..=46 {
                let t = Transition::new(50, 400, compact, 0, id, Some("rules/a.mgr".into()));
                let expected = match id {
                    0 => "crossfade",
                    1 => {
                        assert!(t.command(None).is_none());
                        continue;
                    }
                    2 | 46 => "mask",
                    3..=18 => "band_reveal",
                    19 | 20 if !compact => "band_reveal",
                    23..=27 => "scene_motion",
                    21 | 22 | 28 | 30..=45 if !compact => "scene_motion",
                    _ => "siglus",
                };
                assert_eq!(t.end, 450);
                let cmd = t
                    .command(t.rule.as_ref().map(|_| "published/test"))
                    .unwrap();
                let effect = &cmd["transition"]["effect"];
                assert_eq!(effect["kind"], expected, "{compact} {id}");
                if expected == "mask" {
                    assert_eq!(effect["asset"], "published/test");
                    assert_eq!(effect["vague"], if id == 2 { 96 } else { 8 });
                } else {
                    assert!(t.rule.is_none());
                }
                if expected == "siglus" {
                    assert_eq!(effect["code"], 2);
                }
            }
        }
        assert_eq!(
            Transition::new(0, 100, false, 0, 2, None).effect["kind"],
            "crossfade"
        );
    }

    #[test]
    fn camera_shake_negative_and_solid_flashes_are_independent() {
        for id in 0..6 {
            let t = Transition::new(0, 100, false, 1, id, None);
            match id {
                0..=2 => assert_eq!(t.effect["amplitude"], [5, 10, 20][id as usize]),
                3 => assert_eq!(t.effect["negative"], true),
                4 => assert_eq!(t.flash, Some([255, 0, 0, 255])),
                _ => assert_eq!(t.flash, Some([255; 4])),
            }
        }
    }
}
