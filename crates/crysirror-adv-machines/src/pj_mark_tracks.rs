// SPDX-License-Identifier: MPL-2.0
//! ANM1 10 and 29 start additional cursors on the same sprite and code.
// Keep cursor state flat. A child never owns a cloned program or a Mark.
use super::*;
use std::collections::VecDeque;

// A safety bound for malformed programs. 41646E has 512 slots, whereas
// 41D9F0 allocates a new context per cursor without a script-visible limit.
const MAX_TRACKS: usize = 512;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Tracks {
    active: VecDeque<Cursor>,
    settled: Option<Box<Motion>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    entry: usize,
    next: usize,
    wait_ms: u32,
    motion: Option<Motion>,
}

impl Motion {
    fn accumulate(&mut self, other: &Self) {
        for i in 0..2 {
            self.offset[i] += other.offset[i];
            self.scale[i] += other.scale[i] - 100.;
        }
        for i in 0..3 {
            self.ripple[i] += other.ripple[i];
            self.degrees[i] = (self.degrees[i] + other.degrees[i]) % 360.;
            self.tint[i] = self.tint[i].wrapping_add(other.tint[i]);
        }
        self.alpha_delta = self.alpha_delta.wrapping_add(other.alpha_delta);
        for i in 0..4 {
            self.clip_delta[i] = self.clip_delta[i].wrapping_add(other.clip_delta[i]);
        }
    }
    fn valid_track(&self) -> bool {
        self.degrees
            .iter()
            .chain(&self.ripple)
            .chain(&self.offset)
            .chain(&self.scale)
            .chain(&self.start)
            .all(|v| v.is_finite())
    }
}
impl Tracks {
    pub(super) fn valid(&self, len: usize, bound: bool) -> bool {
        self.active.len() < MAX_TRACKS
            && self.active.iter().all(|c| {
                c.entry >= usize::from(bound)
                    && c.entry < len
                    && c.next <= len
                    && c.motion.is_some() == bound
                    && c.motion.as_ref().is_none_or(Motion::valid_track)
            })
            && self
                .settled
                .as_ref()
                .is_none_or(|m| bound && m.valid_track())
    }
    pub(super) fn start(&mut self, entry: usize, bound: bool) -> Result<()> {
        ensure!(
            self.active.len() < MAX_TRACKS,
            "too many ANM1 child animations"
        );
        self.active.push_back(Cursor {
            entry,
            next: entry,
            wait_ms: 0,
            motion: bound.then(Motion::default),
        });
        Ok(())
    }
    pub(super) fn compose(&self, root: &Motion) -> Motion {
        let mut result = root.clone();
        if let Some(m) = &self.settled {
            result.accumulate(m);
        }
        for c in &self.active {
            if let Some(m) = &c.motion {
                result.accumulate(m);
            }
        }
        result
    }
}
impl Mark {
    fn advance_ripple(&mut self) -> bool {
        let Some(root) = &mut self.bound else {
            return false;
        };
        let [amplitude, frequency, speed] = self.tracks.compose(root).ripple;
        if amplitude.abs() < 0.01 || speed == 0. || frequency == 0. {
            return false;
        }
        root.phase = (root.phase + f64::from(speed) * f64::from(frequency) / 33.29999923706055)
            .rem_euclid(std::f64::consts::TAU);
        true
    }
    pub(crate) fn advance_checked(
        &mut self,
        dt: u32,
        rng: &mut (u32, u32),
        clock: u32,
    ) -> Result<bool> {
        // 40E927 and 4164A4 initialize new slots with status 2. The
        // activation pass (416C60) has already run. LYRSADV instead
        // appends unvisited nodes via 41DDD0 in the live 420320 walk.
        let modern = self.bound.is_some();
        let ready = self.tracks.active.len();
        let mut dirty = self.tick_track(dt, rng, clock, None)?;
        if self.tracks.active.is_empty() {
            return Ok(dirty | self.advance_ripple());
        }
        let mut remaining = VecDeque::new();
        let mut count = 0;
        while !self.tracks.active.is_empty() && (modern || count < ready) {
            ensure!(count < MAX_TRACKS, "recursive ANM1 child dispatch");
            count += 1;
            let mut c = self.tracks.active.pop_front().unwrap();
            // 41EDC0 has distinct entry, PC and wait/track state, but
            // the image selection and visibility mask belong to the sprite.
            if let (Some(m), Some(root)) = (&mut c.motion, &self.bound) {
                m.hidden = root.hidden;
            }
            std::mem::swap(&mut self.next, &mut c.next);
            std::mem::swap(&mut self.wait_ms, &mut c.wait_ms);
            std::mem::swap(&mut self.bound, &mut c.motion);
            let changed = self.tick_track(dt, rng, clock, Some(c.entry));
            std::mem::swap(&mut self.next, &mut c.next);
            std::mem::swap(&mut self.wait_ms, &mut c.wait_ms);
            std::mem::swap(&mut self.bound, &mut c.motion);
            dirty |= changed?;
            if let (Some(m), Some(root)) = (&c.motion, &mut self.bound) {
                root.hidden = m.hidden;
            }
            if c.next >= self.code.len() && c.wait_ms == 0 {
                // 420374 unlinks only this cursor. Applied sprite deltas
                // remain until the wait indicator itself is reset.
                if let Some(m) = c.motion {
                    self.tracks
                        .settled
                        .get_or_insert_with(Box::default)
                        .accumulate(&m);
                }
            } else {
                remaining.push_back(c);
            }
        }
        remaining.append(&mut self.tracks.active);
        ensure!(
            remaining.len() < MAX_TRACKS,
            "ANM1 concurrent animation limit"
        );
        self.tracks.active = remaining;
        Ok(dirty | self.advance_ripple())
    }
}
