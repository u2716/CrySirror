// SPDX-License-Identifier: MPL-2.0
//! PJADV display instructions (LYRSADV 415DB4). These use the same two
//! retained screen buffers as the ordinary background transitions.
use super::*;
use crate::scene::Layers;
use serde_json::json;

#[path = "pj_text_wipes.rs"]
mod wipes;
pub(crate) use wipes::Stars;

// SF immediates are signed 28-bit values. Reserve a disjoint range for
// the serialized effect plus its colour or paired direction and delay.
const STARS: u32 = 0x81000000;
const REVERSE: u32 = 0x82000000;
const PAIR: u32 = 0x83000000;
const FROM: u32 = 0x84000000;
const TO: u32 = 0x85000000;
const MASK: u32 = 0xff000000;
pub(crate) fn supports(kind: i32) -> bool {
    let k = kind as u32;
    match k & MASK {
        STARS | REVERSE | FROM | TO => true,
        PAIR => (1..=5).contains(&(k & 7)) && (1..=5).contains(&(k >> 3 & 7)),
        _ => false,
    }
}

impl Script {
    pub(super) fn screen_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + 4 * i);
        let arg = |i| value(s, raw(i)?);
        let a = arg(1)?;
        if op == 0x80010705 {
            // 416183: operand 2 is an FL index, not an expression. 437D80
            // places this group-4 object absolutely, bypassing 437970.
            let xy = [arg(3)?, arg(4)?];
            let name = self.used_file(s, raw(2)?)?;
            let (slot, handle) = s.pj.planes.assign(&mut s.scene, a, true, i32::MIN)?;
            s.pj.thumbnails.0.remove(&slot);
            let out = self.layer(s, slot, name)?;
            if !s.scene.sprites.contains_key(&slot) {
                s.scene.set_sprite(slot, 0, 0);
            }
            let sprite = s.scene.sprites.get_mut(&slot).unwrap();
            let mut pose = sprite.pose;
            pose[..2].copy_from_slice(&xy);
            sprite.animate(pose, 0)?;
            s.put(0x40000000, handle)?;
            return Ok(out);
        }
        let b = arg(2)?;
        let c = arg(3)?;
        let enabled = s.pj.weather.enabled;
        if op == 0x80010304 {
            // 415F35 enumerates group 4 for handle 0. 43DC6A samples the
            // destination using the anchor routine, then restores the start.
            let slots = if a == 0 {
                s.pj.planes.upper_slots()
            } else {
                vec![s.pj.planes.slot(a)]
            };
            let ms = if enabled { c.max(0) as u32 } else { 0 };
            for slot in slots {
                let Some(sp) = s.scene.sprites.get_mut(&slot) else {
                    continue;
                };
                let dims = sp
                    .crop
                    .map(|[_, _, w, h]| [w, h])
                    .or(sp.size)
                    .context("unsized PJADV plane")?;
                let xy = crate::pj_planes::Planes::origin(b, dims, self.screen_size);
                let mut pose = sp.pose;
                pose[..2].copy_from_slice(&xy);
                sp.animate(pose, ms)?;
            }
            s.scene.dirty = true;
            s.scene.delay = ms;
            s.scene.skippable = false;
            return Ok(Output::Continue);
        }
        let flags = if op == 0x80010906 { arg(5)? } else { c };
        // 416444 tests the third operand's bit 2, not the fifth. The latter
        // independently selects input skipping and timer restart.
        let fade = matches!(op, 0x80010404 | 0x80010504);
        let fast = s.pj.skip & 15 != 0 && (fade || flags & 1 == 0);
        let (kind, ms) = match op {
            0x80010404 | 0x80010504 => {
                ensure!(
                    a == 0 || a == 1 || !enabled || fast,
                    "unsupported PJADV solid transition mode {a}"
                );
                let tag = if op == 0x80010404 { FROM } else { TO };
                (
                    (tag | (c as u32 & !MASK)) as i32,
                    if a == 0 { 0 } else { b.max(0) as u32 },
                )
            }
            0x80010804 | 0x80010a04 => {
                let tag = if op == 0x80010804 { STARS } else { REVERSE };
                ((tag | (a as u32 & !MASK)) as i32, b.max(0) as u32)
            }
            0x80010906 => {
                let delay = arg(4)?;
                ensure!(
                    (1..=5).contains(&a)
                        && (1..=5).contains(&b)
                        && (0..=0x3ffff).contains(&delay)
                        && c > 0,
                    "unsupported dual wipe {a}/{b} {c}+{delay}"
                );
                (
                    (PAIR | a as u32 | ((b as u32) << 3) | ((delay as u32) << 6)) as i32,
                    c as u32 + delay as u32,
                )
            }
            // 4182B1: a duration can stand alone instead of an effect ID.
            0x80010b04 => {
                let (k, d) = if a as u32 >= 100 { (1, a) } else { (a, b) };
                ensure!(
                    k <= 1 || crate::pj_transition::supports(k) || !enabled || fast,
                    "unsupported PJADV transition {k}"
                );
                (k, d.max(0) as u32)
            }
            _ => anyhow::bail!("unexpected PJADV screen opcode {op:#x}"),
        };
        s.pj.planes.presented(if fade { 0 } else { c });
        if !enabled || fast || ms == 0 || kind == 0 {
            s.scene.reveal(0);
            if s.pj.groups.active() {
                s.pj.groups.polling = true;
                return Ok(Output::Frame);
            }
            return Ok(Output::Continue);
        }
        Ok(Output::Transition(kind, ms))
    }
}

fn picture(id: u32) -> bool {
    (100001..=165537).contains(&id) && !(133000..=160001).contains(&id)
}
pub(crate) fn draw(
    kind: i32,
    old: &Layers,
    out: &mut Layers,
    canvas: [u32; 2],
    duration: u32,
    remaining: u32,
) -> bool {
    if !supports(kind) {
        return false;
    }
    let k = kind as u32;
    let [_, r, g, b] = k.to_be_bytes();
    let elapsed = duration.saturating_sub(remaining);
    let t = elapsed as f64 / duration.max(1) as f64;
    match k & MASK {
        FROM | TO => {
            let opacity = (t * 255.).round() as u32;
            let opacity = if k & MASK == FROM {
                255 - opacity
            } else {
                opacity
            };
            out.insert(813000,json!({"id":813000,"order":[60000,0],"rect":[0,0,canvas[0],canvas[1]],"paint":{"kind":"solid","color":[r,g,b,opacity]}}));
        }
        STARS | REVERSE => wipes::star(
            old,
            out,
            canvas,
            duration,
            t,
            [r, g, b],
            k & MASK == REVERSE,
        ),
        PAIR => wipes::pair(
            old,
            out,
            canvas,
            duration,
            elapsed,
            k & 7,
            k >> 3 & 7,
            (k & !MASK) >> 6,
        ),
        _ => unreachable!(),
    }
    true
}
#[cfg(test)]
#[path = "pj_text_extra_tests.rs"]
mod tests;
