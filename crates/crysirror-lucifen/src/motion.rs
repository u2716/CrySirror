// SPDX-License-Identifier: MPL-2.0
//! Timed changes of layers: along a path, of the size, and of the turn.
use crate::layers::{Body, Home, Stage};
use std::collections::BTreeMap;

/// What the waypoints of a path hold in their first two numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Track {
    /// Only the opacity changes.
    Fade,
    Place,
    /// Moves the shown part over the source.
    Shift,
    Size {
        /// 1 keeps the middle in place, 2 the far edge.
        anchor: [u8; 2],
        opacity: bool,
        /// Anchors count from where the layer stood at the start.
        fixed: bool,
        from: [i32; 2],
    },
    /// Angle and zoom.
    Turn { zoom: bool, opacity: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct Motion {
    pub layer: i32,
    pub track: Track,
    /// Two coordinates and the opacity; the first is filled in at the start.
    pub points: Vec<[f64; 3]>,
    /// Time of one segment, in milliseconds.
    pub duration: u32,
    pub delay: u32,
    /// Shows the layer after the delay and hides it at the end.
    pub show: bool,
    pub ease: f64,
    pub looped: bool,
    pub spline: bool,
    /// Its layer stood in an overlay list at the start.
    overlay: bool,
    curve: [Vec<f64>; 2],
    clock: Clock,
}

/// Start time and pauses, shared by everything the manager runs.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Clock {
    start: Option<u64>,
    pauses: u32,
    paused_at: u64,
}
impl Clock {
    pub fn pause(&mut self, now: u64) {
        self.pauses += 1;
        if self.pauses == 1 {
            self.paused_at = now;
        }
    }
    pub fn resume(&mut self, now: u64) {
        if self.pauses == 0 {
            return;
        }
        self.pauses -= 1;
        if self.pauses == 0
            && let Some(start) = &mut self.start
        {
            *start += now.saturating_sub(self.paused_at);
        }
    }
    pub fn running(&self) -> bool {
        self.pauses == 0
    }
    /// Time since the first call.
    pub fn elapsed(&mut self, now: u64) -> u64 {
        now.saturating_sub(*self.start.get_or_insert(now))
    }
    pub fn restart(&mut self, now: u64) {
        self.start = Some(now);
    }
}

/// Bends the time of a whole motion; positive starts slowly, negative ends so.
pub(crate) fn ease(time: f64, total: f64, power: f64) -> f64 {
    if power == 0.0 || total <= 0.0 {
        time
    } else if power > 0.0 {
        (time / total).powf(power) * total
    } else {
        (1.0 - (1.0 - time / total).powf(-power)) * total
    }
}

/// Second-derivative terms of a natural cubic spline through the values.
fn natural(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    let mut out = vec![0.0; n];
    if n < 3 {
        return out;
    }
    let mut upper = vec![0.0; n];
    for i in 1..n - 1 {
        let pivot = 4.0 - upper[i - 1];
        upper[i] = 1.0 / pivot;
        out[i] = (values[i + 1] - 2.0 * values[i] + values[i - 1] - out[i - 1]) / pivot;
    }
    for i in (1..n - 1).rev() {
        out[i] -= upper[i] * out[i + 1];
    }
    out
}

/// A natural spline through values, `t` of the way after value `n`.
pub(crate) fn spline_at(values: &[f64], n: usize, t: f64) -> f64 {
    let curve = natural(values);
    let (a, b, m, k) = (values[n], values[n + 1], curve[n], curve[n + 1]);
    (((k - m) * t + 3.0 * m) * t + (b - a - 2.0 * m - k)) * t + a
}

/// Reads "(1,2,3)(4,5,6)"; anything else between the groups is skipped.
pub(crate) fn waypoints(text: &str) -> Option<Vec<[f64; 3]>> {
    let mut out = vec![];
    for group in text.split('(').skip(1) {
        let group = group.split_once(')')?.0;
        let mut point = [0.0; 3];
        let mut count = 0;
        for (slot, word) in point.iter_mut().zip(group.split(',')) {
            *slot = crate::memory::float_prefix(word.trim().trim_matches('"'));
            count += 1;
        }
        if count < 3 {
            return None;
        }
        out.push(point);
    }
    (!out.is_empty()).then_some(out)
}

impl Motion {
    pub fn new(layer: i32, track: Track, duration: i32, points: Vec<[f64; 3]>, delay: i32, show: bool) -> Self {
        Self {
            layer,
            track,
            points,
            duration: duration.max(0) as u32,
            delay: delay.max(0) as u32,
            show,
            ease: 0.0,
            looped: false,
            spline: false,
            overlay: false,
            curve: [vec![], vec![]],
            clock: Clock::default(),
        }
    }
    /// Number scripts use to name every motion of this sort.
    pub fn sort(&self) -> i32 {
        let base = match self.track {
            Track::Size { .. } => 12005,
            Track::Turn { .. } => 12007,
            _ => 12003,
        };
        base + i32::from(self.overlay)
    }
    /// Puts the present state in front of the waypoints. False when the layer
    /// is gone or cannot do this.
    fn begin(&mut self, stage: &mut Stage) -> bool {
        if let Some(pane) = stage.panes.all.get(&self.layer) {
            let place = pane.at.map(f64::from);
            self.points.insert(0, [place[0], place[1], pane.opacity().unwrap_or(255).into()]);
            self.bend();
            return true;
        }
        let Some(layer) = stage.layers.get(&self.layer) else { return false };
        self.overlay = matches!(layer.home, Some(Home::Overlay(_)));
        let place = layer.at.map(f64::from);
        let size = layer.size().map(f64::from);
        let picture = match &layer.body {
            Body::Picture(p) => Some(p),
            _ => None,
        };
        let first = match &mut self.track {
            Track::Fade | Track::Place => place,
            Track::Shift => match picture {
                Some(p) => p.shift.map(f64::from),
                None => return false,
            },
            Track::Size { from, .. } => {
                *from = layer.at;
                size
            }
            Track::Turn { .. } => match picture {
                Some(p) => [f64::from(p.angle), p.zoom],
                None => return false,
            },
        };
        self.points.insert(0, [first[0], first[1], f64::from(layer.opacity)]);
        self.bend();
        true
    }
    fn bend(&mut self) {
        if self.spline {
            self.curve = [0, 1].map(|i| natural(&self.points.iter().map(|p| p[i]).collect::<Vec<_>>()));
        }
    }
    fn total(&self) -> u64 {
        u64::from(self.duration) * (self.points.len() as u64 - 1)
    }
    fn put(&self, stage: &mut Stage, point: [f64; 3]) {
        if stage.panes.all.contains_key(&self.layer) {
            if self.track == Track::Place {
                stage.move_pane(self.layer, [point[0] as i32, point[1] as i32]);
            }
            if let Some(pane) = stage.panes.all.get_mut(&self.layer) {
                pane.fade(point[2] as i32);
            }
            return;
        }
        let Some(layer) = stage.layers.get_mut(&self.layer) else { return };
        let whole = [point[0] as i32, point[1] as i32];
        let mut opacity = true;
        match self.track {
            Track::Fade => {}
            Track::Place => layer.at = whole,
            Track::Shift => {
                if let Body::Picture(p) = &mut layer.body {
                    p.part = p.part.moved(whole[0] - p.shift[0], whole[1] - p.shift[1]);
                    p.shift = whole;
                }
            }
            Track::Size { anchor, opacity: fades, fixed, from } => {
                opacity = fades;
                let base = if fixed { from } else { layer.at };
                for i in 0..2 {
                    let spare = self.points[0][i] as i32 - whole[i];
                    layer.at[i] = base[i]
                        + match anchor[i] {
                            1 => spare >> 1,
                            2 => spare,
                            _ => 0,
                        };
                }
                match &mut layer.body {
                    Body::Picture(p) => p.size = whole,
                    Body::Solid { size, .. } => *size = whole,
                }
            }
            Track::Turn { zoom, opacity: fades } => {
                opacity = fades;
                if let Body::Picture(p) = &mut layer.body {
                    p.angle = whole[0];
                    if zoom {
                        p.zoom = point[1];
                    }
                }
            }
        }
        if opacity {
            layer.opacity = (point[2] as i32).clamp(0, 255) as u8;
        }
    }
    fn finish(&self, stage: &mut Stage) {
        if let Some(last) = self.points.last() {
            self.put(stage, *last);
        }
        self.reveal(stage, false);
    }
    fn reveal(&self, stage: &mut Stage, visible: bool) {
        if self.show
            && let Some(pane) = stage.panes.all.get_mut(&self.layer)
        {
            pane.visible = visible;
        }
        if self.show
            && let Some(layer) = stage.layers.get_mut(&self.layer)
        {
            layer.visible = visible;
            }
    }
    fn at(&self, time: f64) -> [f64; 3] {
        let step = f64::from(self.duration);
        let segment = ((time / step) as usize).min(self.points.len() - 2);
        let t = (time - segment as f64 * step) / step;
        let (a, b) = (self.points[segment], self.points[segment + 1]);
        let mut out = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
        if self.spline {
            for (i, curve) in self.curve.iter().enumerate() {
                let (m, n) = (curve[segment], curve[segment + 1]);
                out[i] = (((n - m) * t + 3.0 * m) * t + (b[i] - a[i] - 2.0 * m - n)) * t + a[i];
            }
        }
        out
    }
    /// Advances; true when it is over.
    fn tick(&mut self, now: u64, stage: &mut Stage) -> bool {
        if !stage.layers.contains_key(&self.layer) && !stage.panes.all.contains_key(&self.layer) {
            return true;
        }
        let mut time = self.clock.elapsed(now);
        if self.delay > 0 {
            if time < u64::from(self.delay) {
                return false;
            }
            self.delay = 0;
            self.clock.restart(now);
            self.reveal(stage, true);
            time = 0;
        }
        let total = self.total();
        if time >= total {
            if !self.looped {
                self.finish(stage);
                return true;
            }
            self.clock.restart(now);
            time = 0;
        }
        self.put(stage, self.at(ease(time as f64, total as f64, self.ease)));
        false
    }
}

#[derive(Default)]
pub(crate) struct Motions {
    pub list: BTreeMap<i32, Motion>,
}

impl Motions {
    /// Starts a motion under a handle. Zero duration applies at once and
    /// leaves nothing running, as a failure does.
    pub fn start(&mut self, id: i32, mut motion: Motion, stage: &mut Stage) -> i32 {
        if motion.points.is_empty() || !motion.begin(stage) {
            return 0;
        }
        if motion.duration == 0 {
            motion.finish(stage);
            return 0;
        }
        self.list.insert(id, motion);
        id
    }
    pub fn tick(&mut self, now: u64, stage: &mut Stage) {
        self.list.retain(|_, motion| !(motion.clock.running() && motion.tick(now, stage)));
    }
    pub fn finish(&mut self, id: i32, stage: &mut Stage) -> bool {
        self.list.remove(&id).map(|motion| motion.finish(stage)).is_some()
    }
    /// Ends every motion of a sort, or all with -1.
    pub fn finish_sort(&mut self, sort: i32, stage: &mut Stage) {
        self.list.retain(|_, motion| {
            let keep = sort != -1 && motion.sort() != sort;
            if !keep {
                motion.finish(stage);
            }
            keep
        });
    }
    /// Pauses or resumes one motion, or all with -1.
    pub fn hold(&mut self, id: i32, pause: bool, now: u64) -> bool {
        let mut any = false;
        for (_, motion) in self.list.iter_mut().filter(|(n, _)| id == -1 || **n == id) {
            any = true;
            if pause { motion.clock.pause(now) } else { motion.clock.resume(now) }
        }
        any
    }
    pub fn hold_sort(&mut self, sort: i32, pause: bool, now: u64) {
        for motion in self.list.values_mut().filter(|m| sort == -1 || m.sort() == sort) {
            if pause { motion.clock.pause(now) } else { motion.clock.resume(now) }
        }
    }
}
