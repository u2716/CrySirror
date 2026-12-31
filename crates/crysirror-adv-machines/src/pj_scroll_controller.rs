// SPDX-License-Identifier: MPL-2.0
//! SF0001 short-form scroll controls and LYRSADV pointer idle graphic.
use super::*;
use crate::scene::Scene;
use crysirror_core::service::{InputFrame, buttons};

const IDLE_SLOT: i32 = 60536;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Idle {
    file: u32,
    delay: u32,
    flags: i32,
    count: u32,
    fired: bool,
    pointer: Option<[i32; 2]>,
    held: bool,
}

impl Settings {
    // LYRSADV 425a80. The position selector tests axis != 0, unlike the
    // four-way thumb placement. The other coordinate must remain untouched.
    pub(crate) fn scroll_target(
        &mut self,
        scene: &mut Scene,
        mode: i32,
        target: i32,
        axis: i32,
        n: i32,
    ) -> Result<Option<usize>> {
        match mode {
            2 | 3 => {
                let slot = self.planes.slot(target);
                if let Some(sp) = scene.sprites.get_mut(&slot) {
                    let mut pose = sp.pose;
                    if mode == 2 {
                        pose[usize::from(axis == 0)] = n.saturating_neg();
                    } else {
                        pose[4] = n.clamp(0, 255);
                        self.alpha.insert(slot, n);
                    }
                    sp.animate(pose, 0)?;
                    scene.dirty = true;
                }
                Ok(None)
            }
            4..=8 => {
                // Same globals and notifications as 001004/06/05/1c/19.
                let bus = [0, 2, 1, 4, 3][(mode - 4) as usize];
                if bus < 3 {
                    self.levels[bus] = Some(n);
                } else {
                    self.secondary[bus - 3] = Some(n);
                }
                Ok(Some(bus))
            }
            _ => bail!("invalid scrollbar target {mode}"),
        }
    }
}

impl Script {
    pub(super) fn reset_pointer_controller(&self, s: &mut State) {
        if s.pj.controller.is_some() {
            Self::remove_idle(s);
        }
        s.pj.controller = Some(Controller::default());
    }

    fn remove_idle(s: &mut State) {
        if s.scene.sprites.contains_key(&IDLE_SLOT) || s.scene.pictures.contains_key(&IDLE_SLOT) {
            s.scene.remove(IDLE_SLOT);
            s.pj.transforms.remove(&IDLE_SLOT);
            s.pj.channels.remove(IDLE_SLOT);
            s.pj.picture_ops.remove(IDLE_SLOT);
            s.pj.alpha.remove(&IDLE_SLOT);
        }
    }

    fn idle_picture(&self, s: &mut State) -> Result<Option<Output>> {
        let idle = &s
            .pj
            .controller
            .as_ref()
            .context("pointer controller missing")?
            .idle;
        let (file, flags, xy) = (idle.file, idle.flags, idle.pointer.unwrap_or_default());
        Self::remove_idle(s);
        if file == 0 {
            return Ok(None);
        }
        let name = self.file(file)?;
        if name.is_empty() {
            return Ok(None);
        }
        let out = self.place(s, IDLE_SLOT, name, false)?;
        ensure!(
            matches!(out, Output::Picture(..)),
            "unsupported pointer idle graphic"
        );
        // 428a9f calls relative translation (432d90), preserving DEF offsets.
        if flags & 1 != 0 {
            if !s.scene.sprites.contains_key(&IDLE_SLOT) {
                s.scene.set_sprite(IDLE_SLOT, 0, 0);
            }
            let sp = s.scene.sprites.get_mut(&IDLE_SLOT).unwrap();
            let mut pose = sp.pose;
            for k in 0..2 {
                pose[k] = pose[k].saturating_add(xy[k]);
            }
            sp.animate(pose, 0)?;
        }
        Ok(Some(out))
    }

    // 428b10 is called by the frame pump, independently of SF progress.
    pub(crate) fn controller_tick(&self, s: &mut State, f: &InputFrame) -> Result<Option<Output>> {
        let Some(c) = s.pj.controller.as_mut() else {
            return Ok(None);
        };
        let idle = &mut c.idle;
        let xy = [f.pointer_x, f.pointer_y];
        let moved = idle.pointer.replace(xy).is_some_and(|old| old != xy);
        let mask = buttons::MOUSE_LEFT | buttons::MOUSE_RIGHT;
        let released = std::mem::replace(&mut idle.held, f.buttons_down & mask != 0)
            || f.buttons_pressed & mask != 0;
        if idle.held || idle.delay == 0 {
            return Ok(None);
        }
        if moved || released {
            idle.count = 0;
            idle.fired = false;
            Self::remove_idle(s);
        } else if !idle.fired {
            idle.count = idle.count.wrapping_add(1);
            if idle.count == idle.delay {
                idle.fired = true;
                return self.idle_picture(s);
            }
        }
        Ok(None)
    }

    pub(super) fn scroll_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + 4 * i);
        let arg = |i| value(s, raw(i)?);
        if op == 0x01050504 {
            // 40d0d4 reads a literal FL index, then two SF values. Rebinding
            // replaces an already shown graphic without restarting the timer.
            let (file, delay, flags) = (raw(1)?, arg(2)? as u32, arg(3)?);
            if let Some(c) = s.pj.controller.as_mut() {
                if file != 0 {
                    self.file(file)?;
                }
                c.idle.file = file;
                c.idle.delay = delay;
                c.idle.flags = flags;
                if s.scene.pictures.contains_key(&IDLE_SLOT) {
                    return Ok(self.idle_picture(s)?.unwrap_or(Output::Continue));
                }
            }
            return Ok(Output::Continue);
        }

        let (id, file, third) = (arg(1)?, arg(2)?, arg(3)?);
        let extended = self.voice_capacity == 64;
        if op == 0x01040204 {
            if s.pj.scrolls.accepts_button(id, extended) {
                self.file(file as u32)?;
                s.pj.scrolls.button(id, [file, 0, 0, 0, 0, 0, 0, third])?;
                s.pj.scrolls.intrinsic(id, true);
            }
            return Ok(Output::Continue);
        }
        let (axis, mode) = (arg(4)?, arg(5)?);
        let target = if mode == 1 { raw(6)? as i32 } else { arg(6)? };
        if id as u32 >= if extended { 16 } else { 10 } {
            return Ok(Output::Continue);
        }
        self.file(file as u32)?;
        self.file(third as u32)?;
        ensure!(
            (0..4).contains(&axis),
            "unsupported scrollbar orientation {axis}"
        );
        // 4155fc (2004), 41e1e8 (2011), 424a20 (2019). Selector 1
        // bypasses initialization; only the long form supplies an explicit span.
        let (range, steps) = match mode {
            0 => ([0, 255], [1, 5]),
            1 => (s.pj.scrolls.range(id), [0, 0]),
            2 => {
                let slot = s.pj.planes.slot(target);
                let sp = s
                    .scene
                    .sprites
                    .get(&slot)
                    .context("missing scrollbar layer")?;
                let [w, _] = sp
                    .crop
                    .map(|[_, _, w, h]| [w, h])
                    .or(sp.size)
                    .context("scrollbar layer size unavailable")?;
                let span = w.saturating_sub(if extended { 1280 } else { 800 });
                s.pj.scroll_target(&mut s.scene, mode, target, axis, 0)?;
                ([0, span], [(span / 100).max(1), (span / 10).max(1)])
            }
            3 => ([0, 255], [1, 32]),
            4..=6 => ([0, 10000], [100, 2000]),
            7 | 8 if extended => ([0, 10000], [100, 2000]),
            _ => bail!("unsupported short scrollbar selector {mode}"),
        };
        let mut a = [0; 23];
        a[1] = file;
        a[2] = third;
        a[16..].copy_from_slice(&[range[0], range[1], steps[0], steps[1], axis, mode, target]);
        s.pj.scrolls.rail(id, a, &mut s.scene)?;
        s.pj.scrolls.intrinsic(id, false);
        Ok(Output::Continue)
    }
}

#[cfg(test)]
#[path = "pj_scroll_tests.rs"]
mod tests;
