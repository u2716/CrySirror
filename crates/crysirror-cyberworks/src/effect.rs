// SPDX-License-Identifier: MPL-2.0
//! Native timer and frame order from 438D40. The shared layer tree applies
//! the parent's transform to scene contents. Pulses never allocate a canvas.
use super::*;

#[derive(Clone, Copy)]
enum Effect {
    Flash([u8; 4]),
    Shake,
    Zoom(f32),
}

#[derive(Clone, Copy)]
pub(super) struct Pulse {
    effect: Effect,
    single_frame: bool,
    step: u32,
    end: u32,
    period: u64,
    pub deadline: u64,
}

fn rgb(value: i32) -> [u8; 4] {
    let [r, g, b, _] = value.to_le_bytes();
    [r, g, b, 255]
}

impl Pulse {
    pub fn start(op: i32, row: &Record, now: u64) -> Result<Self> {
        let (effect, end, period) = match op {
            66 | 67 => {
                row.expect::<0>()?;
                if op == 66 {
                    (Effect::Flash([255; 4]), 8, 70)
                } else {
                    (Effect::Shake, 8, 50)
                }
            }
            110 | 111 => {
                let [count, ms, parameter] = row.numbers()?;
                ensure!(count > 0 && ms >= 0, "invalid pulse timing");
                let effect = if op == 110 {
                    Effect::Flash(rgb(parameter))
                } else {
                    ensure!(parameter > 0, "nonpositive pulse zoom");
                    Effect::Zoom(parameter as f32 / 1000.)
                };
                (effect, (count as u32) * 2, (ms / count) as u64)
            }
            _ => bail!("invalid pulse operation"),
        };
        Ok(Self {
            effect,
            single_frame: op == 66,
            step: 0,
            end,
            period,
            deadline: now,
        })
    }

    fn frame(self, color: i32) -> ([u8; 4], i32, f32) {
        let mut out = (rgb(color), 0, 1.);
        if self.step < self.end {
            match self.effect {
                Effect::Flash(c) if self.step.is_multiple_of(2) => out.0 = c,
                Effect::Shake => out.1 = [-10, 20, -20, 20, -20, 20, -10, 0][self.step as usize],
                Effect::Zoom(z) if self.step % 2 == 1 => out.2 = z,
                _ => {}
            }
        }
        out
    }

    // A flash covers the composed layers. Changing the backdrop alone is
    // invisible behind an opaque f0. Shake and zoom retain its image paint.
    fn legacy_frame(
        self,
        [w, h]: [u32; 2],
        (color, y, z): ([u8; 4], i32, f32),
    ) -> serde_json::Value {
        const FLASH: u32 = 0x301000;
        match self.effect {
            Effect::Flash(_) if self.step == self.end => json!({"op":"remove","id":FLASH}),
            Effect::Flash(_) => json!({"op":"put","layer":{"id":FLASH,"order":[21,0],
                "visible":self.step.is_multiple_of(2),"rect":[0,0,w,h],"paint":{"kind":"solid","color":color}}}),
            _ => json!({"op":"set_transform","id":0,"transform":{"scale_x":z,"scale_y":z,
                "pivot_x":w/2,"pivot_y":h/2,"local_matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,y,0,1]}}),
        }
    }

    pub fn advance(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        size: [u32; 2],
        color: i32,
        legacy: bool,
    ) -> Result<bool> {
        if h.now_ms() < self.deadline {
            return Ok(false);
        }
        let frame = self.frame(color);
        if legacy {
            stage::submit(h, id, vec![self.legacy_frame(size, frame)])?;
        } else {
            publish(h, id, size, frame)?;
        }
        if self.step == self.end {
            return Ok(true);
        }
        let delay = match self.effect {
            Effect::Flash(_) if self.single_frame && self.step.is_multiple_of(2) => 0,
            _ => self.period,
        };
        self.step += 1;
        self.deadline = h.now_ms().saturating_add(delay + 1);
        Ok(false)
    }
}

pub fn backdrop(h: &mut dyn HostServices, id: ClientId, size: [u32; 2], color: i32) -> Result<()> {
    publish(h, id, size, (rgb(color), 0, 1.))
}

fn publish(
    h: &mut dyn HostServices,
    id: ClientId,
    [w, height]: [u32; 2],
    (color, y, zoom): ([u8; 4], i32, f32),
) -> Result<()> {
    let dx = (1. - zoom) * w as f32 * 0.5;
    let dy = (1. - zoom) * height as f32 * 0.5 + y as f32;
    h.submit_engine(
        id,
        1,
        &serde_json::to_vec(&json!({"layers":[{"op":"put","layer":{
            "id":0,"order":[0,0],"rect":[dx,dy,w,height],
            "transform":{"scale_x":zoom,"scale_y":zoom},
            "paint":{"kind":"solid","color":color}
        }}]}))?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::Arg::Number;
    fn pulse(op: i32, args: &[i32]) -> Result<Pulse> {
        Pulse::start(
            op,
            &Record {
                op: Instruction::Command(op),
                args: args.iter().copied().map(Number).collect(),
                string: None,
            },
            40,
        )
    }

    #[test]
    fn old_flash_covers_the_scene_and_shake_preserves_its_image() -> Result<()> {
        let mut flash = pulse(66, &[])?;
        let op = flash.legacy_frame([800, 600], flash.frame(0));
        assert_eq!(op["layer"]["visible"], true);
        assert!(op["layer"]["order"][0].as_i64().unwrap() > 1);
        flash.step = 1;
        assert_eq!(
            flash.legacy_frame([800, 600], flash.frame(0))["layer"]["visible"],
            false
        );
        flash.step = flash.end;
        assert_eq!(
            flash.legacy_frame([800, 600], flash.frame(0))["op"],
            "remove"
        );
        let shake = pulse(67, &[])?;
        let op = shake.legacy_frame([800, 600], shake.frame(0));
        assert_eq!(op["op"], "set_transform");
        assert_eq!(op["transform"]["local_matrix"][13], -10);
        Ok(())
    }

    #[test]
    fn native_pulse_sequence_and_terminal_restoration() -> Result<()> {
        let mut p = pulse(66, &[])?;
        assert_eq!(p.frame(0).0, [255; 4]);
        p.step = 1;
        assert_eq!(p.frame(0x996633).0, [51, 102, 153, 255]);
        let mut p = pulse(67, &[])?;
        for (i, y) in [-10, 20, -20, 20, -20, 20, -10, 0, 0]
            .into_iter()
            .enumerate()
        {
            p.step = i as u32;
            assert_eq!(p.frame(0).1, y);
        }
        let p = pulse(110, &[3, 180, 0xff0000])?;
        assert_eq!((p.period, p.end, p.frame(0).0), (60, 6, [0, 0, 255, 255]));
        let mut p = pulse(111, &[5, 500, 1090])?;
        p.step = 1;
        assert_eq!(p.frame(0).2, 1.09);
        p.step = 10;
        assert_eq!(p.frame(0).2, 1.);
        assert!(pulse(110, &[0, 5, 0]).is_err());
        assert!(pulse(111, &[1, 10, 0]).is_err());
        Ok(())
    }
}

// 45F1A0 stores the timer as a float in milliseconds. 9999 means to
// stage the change without a timed effect. Portable crossfades preserve
// the timing of the title's unbound transition presets.
fn duration(effect: i32) -> u64 {
    match effect {
        2 => 500,
        3 | 100..=199 | 3000..=9998 => 1000,
        4 | 8 => 2000,
        5..=7 => 1500,
        2000 => 60,
        _ => 0,
    }
}

pub(super) fn transition(
    h: &mut dyn HostServices,
    id: ClientId,
    effect: i32,
    rule: Option<&str>,
) -> Result<State> {
    let ms = duration(effect);
    if ms == 0 {
        return Ok(State::Running);
    }
    let kind = match rule {
        Some(asset) => json!({"kind":"mask","asset":asset,"fade":1}),
        None => json!({"kind":"crossfade"}),
    };
    stage::submit(
        h,
        id,
        vec![json!({"op":"transition","transition":{"effect":kind,"duration_ms":ms}})],
    )?;
    Ok(State::Waiting(Wait::Fixed(h.now_ms().saturating_add(ms))))
}

#[cfg(test)]
#[test]
fn transition_delays_preserve_cuts_and_native_timer_classes() {
    assert_eq!(
        [0, 2, 3, 4, 5, 6, 7, 8, 101, 2000, 3003, 9999].map(duration),
        [
            0, 500, 1000, 2000, 1500, 1500, 1500, 2000, 1000, 60, 1000, 0
        ]
    );
}
