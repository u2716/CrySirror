// SPDX-License-Identifier: MPL-2.0
//! Picture and character commands select the same native transform tracks.
//! Their wait masks are relative to different receiver fields.
use super::*;
use crysirror_scene::animation::{ScalarOscillator, ScalarTween, SignalFade, Waveform};
use serde_json::Value;
use std::collections::VecDeque;

// Native interpolation kind 4 is a repeating signal. It continues behind
// input waits and does not keep a finite-track completion wait pending.
#[derive(serde::Serialize, serde::Deserialize)]
struct Cycle {
    start: u64,
    from: [f32; 2],
    to: [f32; 2],
    wave: ScalarOscillator,
}
impl Cycle {
    fn sample(&self, now: u64) -> Result<[f32; 2]> {
        let elapsed = now
            .saturating_sub(self.start)
            .saturating_add(self.wave.period_ms / 4);
        let amount = (1. - self.wave.sample(elapsed, 0)?) * 0.5;
        Ok(std::array::from_fn(|i| {
            self.from[i] + amount * (self.to[i] - self.from[i])
        }))
    }
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Track {
    value: [f32; 2],
    cycle: Option<Cycle>,
    curve: Option<[ScalarTween; 2]>,
    end: u64,
    queue: VecDeque<([f32; 2], u64)>,
}
impl Track {
    fn repeat(&mut self, now: u64, time: i32, from: [f32; 2], to: [f32; 2]) -> Result<()> {
        self.curve = None;
        self.queue.clear();
        self.cycle = None;
        let ms = duration(time);
        if ms == 0 {
            self.value = std::array::from_fn(|i| (from[i] + to[i]) * 0.5);
        } else {
            let wave = ScalarOscillator {
                waveform: Waveform::Sine,
                absolute: false,
                period_ms: ms * 2,
                duration_ms: 0,
                delay_ms: 0,
                sustained: true,
                fade: SignalFade::None,
                seed: 0,
            };
            wave.validate()?;
            self.cycle = Some(Cycle {
                start: now,
                from,
                to,
                wave,
            });
            self.value = from;
        }
        Ok(())
    }
    fn go(&mut self, now: u64, ms: u64, to: [f32; 2], queued: bool) -> Result<()> {
        self.cycle = None;
        if queued && self.curve.is_some() {
            ensure!(self.queue.len() < 4096, "NeXAS transform queue full");
            self.queue.push_back((to, ms));
        } else {
            self.queue.clear();
            self.start(now, ms, to)?;
        }
        Ok(())
    }
    fn start(&mut self, now: u64, ms: u64, to: [f32; 2]) -> Result<()> {
        self.end = now.saturating_add(ms);
        if ms == 0 {
            self.value = to;
            self.curve = None;
        } else {
            let axis =
                |i: usize| ScalarTween::new(self.value[i], to[i], now, ms, Default::default());
            self.curve = Some([axis(0)?, axis(1)?]);
        }
        Ok(())
    }
    fn tick(&mut self, now: u64) -> Result<()> {
        if let Some(cycle) = &self.cycle {
            self.value = cycle.sample(now)?;
            return Ok(());
        }
        loop {
            if let Some([x, y]) = &self.curve {
                self.value = [x.sample(now), y.sample(now)];
                if !x.complete(now) {
                    break;
                }
                self.curve = None;
            }
            let Some((to, ms)) = self.queue.pop_front() else {
                break;
            };
            self.start(self.end, ms, to)?;
        }
        Ok(())
    }
}
// 0x4277cf and 0x472ffc advance a 16-bit phase by rate << 6 each
// tick. The shared displacement programs approximate the spatial sampling.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Wave {
    pending: VecDeque<([i32; 4], bool)>,
    envelope: Track,
    last: u64,
    turn: f64,
    spacing: i32,
    vertical: bool,
}
impl Wave {
    fn enqueue(&mut self, now: u64, args: [i32; 4], vertical: bool, queue: bool) -> Result<()> {
        if queue && self.moving() {
            ensure!(self.pending.len() < 4096, "wave queue full");
            self.pending.push_back((args, vertical));
            return Ok(());
        }
        self.pending.clear();
        let [t, h, s, r] = args;
        self.command(now, t, h, s, r, vertical)
    }
    pub fn command(
        &mut self,
        now: u64,
        time: i32,
        height: i32,
        spacing: i32,
        rate: i32,
        vertical: bool,
    ) -> Result<()> {
        ensure!(
            (-4096..=4096).contains(&height)
                && (-4096..=4096).contains(&spacing)
                && (-4096..=4096).contains(&rate),
            "wave parameters out of bounds"
        );
        self.last = now;
        self.spacing = spacing;
        self.vertical = vertical;
        self.envelope
            .go(now, duration(time), [height as f32, rate as f32], false)
    }
    pub fn tick(&mut self, now: u64) -> Result<()> {
        while self.envelope.end <= now && !self.pending.is_empty() {
            let end = self.envelope.end;
            self.advance(end)?;
            let ([t, h, s, r], v) = self.pending.pop_front().unwrap();
            self.command(end, t, h, s, r, v)?;
        }
        self.advance(now)
    }
    fn advance(&mut self, now: u64) -> Result<()> {
        let elapsed = now.saturating_sub(self.last);
        let ramp = self.envelope.end.min(now).saturating_sub(self.last);
        let before = self.envelope.value[1] as f64;
        self.envelope.tick(now)?;
        let after = self.envelope.value[1] as f64;
        let travel = (before + after) * 0.5 * ramp as f64 + after * (elapsed - ramp) as f64;
        self.turn = (self.turn + travel * 60. / 1024000.).rem_euclid(1.);
        self.last = now;
        Ok(())
    }
    pub fn visible(&self) -> bool {
        self.envelope.value[0] != 0.
    }
    pub fn moving(&self) -> bool {
        self.envelope.curve.is_some()
    }
    pub fn animating(&self) -> bool {
        self.moving() || (self.envelope.value[0] != 0. && self.envelope.value[1] != 0.)
    }
    pub fn apply(&self, layer: &mut Value, [w, h]: [i32; 2]) {
        let height = self.envelope.value[0];
        if height == 0. || w <= 0 || h <= 0 {
            return;
        }
        let turn = self.turn as f32;
        let pitch = (self.spacing.unsigned_abs() as f32 / 4.).max(0.25);
        let (axis, span) = if self.vertical { (h, w) } else { (w, h) };
        let wave = crysirror_scene::layer::Distortion::Wave {
            vertical: self.vertical,
            amplitude: (height / axis as f32).clamp(-1., 1.),
            cycles: (span as f32 / (pitch * 4.)).min(4096.),
            phase: turn,
        };
        layer["filter"]["distortion"] = json!(wave);
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Motion {
    barriers: VecDeque<Barrier>,
    pub position_busy: bool,
    pub flags: i32,
    pub tile: [bool; 2],
    pub sync: Option<[i32; 4]>,
    pub frozen: Option<u64>,
    delay: u64,
    wave: [Wave; 3],
    drift: Track,
    polar: bool,
    distance: [f32; 2],
    uniform: Track,
    spin: Track,
    pub blur: Blur,
    trail: Trail,
    crop: [Track; 2],
    ratios: [f32; 2],
    flip: [bool; 2],
    spin_locked: bool,
    tilt_pivot: Option<[i32; 2]>,

    scale: Track,
    rotation: Track,
    velocity: Track,
    last_tick: Option<u64>,
    tilt: Track,
    pub anchor: [i32; 2],
    pub pivot: Option<[i32; 2]>,
    pub quake: Option<quake::Quake>,
    shakes: VecDeque<Option<quake::Quake>>,
    jitter: [i32; 2],
    blend: i32,
    opacity: Track,
}
#[derive(serde::Serialize, serde::Deserialize)]
enum Barrier {
    Track(u16),
    Command(u16, Vec<i32>),
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            barriers: Default::default(),
            position_busy: false,
            flags: 0,
            tile: [false; 2],
            sync: None,
            frozen: None,
            delay: 0,
            wave: Default::default(),
            drift: Default::default(),
            polar: false,
            distance: [0.; 2],
            spin: Default::default(),
            uniform: Track {
                value: [1.; 2],
                ..Default::default()
            },
            blur: Default::default(),
            trail: Default::default(),
            crop: Default::default(),
            ratios: [1.; 2],
            flip: [false; 2],
            spin_locked: false,
            tilt_pivot: None,
            scale: Track {
                value: [1.; 2],
                ..Default::default()
            },
            rotation: Track::default(),
            velocity: Track::default(),
            last_tick: None,
            tilt: Track::default(),
            anchor: [0; 2],
            pivot: None,
            quake: None,
            shakes: VecDeque::new(),
            jitter: [0; 2],
            blend: 3,
            opacity: Track {
                value: [1.; 2],
                ..Default::default()
            },
        }
    }
}
impl Motion {
    pub fn pause(&mut self, now: u64, enabled: bool) {
        if enabled {
            self.frozen.get_or_insert(now);
        } else if let Some(start) = self.frozen.take() {
            self.delay = self.delay.saturating_add(now.saturating_sub(start));
        }
    }
    pub fn clock(&self, now: u64) -> u64 {
        self.frozen.unwrap_or(now).saturating_sub(self.delay)
    }

    pub fn barrier(&mut self, kind: u16) -> Result<()> {
        ensure!(self.barriers.len() < 4096, "NeXAS barrier queue full");
        self.barriers.push_back(Barrier::Track(kind));
        Ok(())
    }
    pub fn active(&self, kind: u16) -> bool {
        self.running(kind)
            || self
                .barriers
                .iter()
                .any(|entry| matches!(entry,Barrier::Command(op,_) if Self::track(*op)==kind))
    }
    fn running(&self, kind: u16) -> bool {
        match kind {
            1 => self.position_busy,
            2 | 3 => self.polar == (kind == 3) && self.drift.curve.is_some(),
            4 => self.uniform.curve.is_some(),
            5 => self.scale.curve.is_some(),
            6 => self.rotation.curve.is_some(),
            7 => self.velocity.curve.is_some(),
            9 => self.spin.curve.is_some(),
            8 => self.tilt.curve.is_some(),
            10 => self.quake.is_some(),
            11..=13 => self.wave[usize::from(kind - 11)].moving(),
            14 => self.blur.busy(),
            15 => self.trail.amount.curve.is_some(),
            17 => self.crop.iter().any(|t| t.curve.is_some()),
            16 => self.opacity.curve.is_some(),
            _ => false,
        }
    }
    pub fn animating(&self) -> bool {
        self.busy()
            || self.quake.is_some()
            || self.wave.iter().any(Wave::animating)
            || self.drift.value != [0.; 2]
            || self.spin.value != [0.; 2]
            || self.trail.animating()
            || self.velocity.value[0] != 0.
            || [&self.scale, &self.opacity, &self.rotation, &self.tilt]
                .into_iter()
                .any(|t| t.cycle.is_some())
    }
    pub fn busy(&self) -> bool {
        !self.barriers.is_empty()
            || (2..=17).any(|id| id != 10 && self.running(id))
            || self.quake.as_ref().is_some_and(|q| !q.sustained())
    }
    pub fn tick(&mut self, now: u64, seed: &mut u32) -> Result<()> {
        self.update(now, seed)?;
        while let Some(entry) = self.barriers.front() {
            if let Barrier::Track(kind) = entry {
                if if *kind == 0 {
                    (1..=17).any(|n| self.running(n))
                } else {
                    self.running(*kind)
                } {
                    break;
                }
                self.barriers.pop_front();
            } else if let Some(Barrier::Command(op, args)) = self.barriers.pop_front() {
                let args: Vec<_> = args
                    .into_iter()
                    .map(|value| Argument { tag: 0, value })
                    .collect();
                self.issue(op, &args, now)?;
            }
        }
        Ok(())
    }
    fn update(&mut self, now: u64, seed: &mut u32) -> Result<()> {
        let now = self.clock(now);
        for w in &mut self.wave {
            w.tick(now)?;
        }
        self.blur.tick(now)?;
        self.trail.tick(now)?;
        for c in &mut self.crop {
            c.tick(now)?;
        }
        self.uniform.tick(now)?;
        let prev = self.last_tick.unwrap_or(now);
        let start = self.speed();
        let spin = self.spin.value;
        let dt = now.saturating_sub(prev) as f32 / 1000.;
        self.spin.tick(now)?;
        self.drift.tick(now)?;
        let end = self.speed();
        for i in 0..2 {
            self.distance[i] += (start[i] + end[i]) * 0.5 * dt;
            if !self.spin_locked && (spin[i] != 0. || self.spin.value[i] != 0.) {
                self.tilt.value[i] = (self.tilt.value[i]
                    + (spin[i] + self.spin.value[i]) * 0.5 * dt)
                    .rem_euclid(std::f32::consts::TAU);
            }
        }
        let old = self.velocity.value[0];
        let elapsed = now.saturating_sub(self.last_tick.replace(now).unwrap_or(now));
        self.velocity.tick(now)?;
        if old != 0. || self.velocity.value[0] != 0. {
            self.rotation.value[0] = (self.rotation.value[0]
                + (old + self.velocity.value[0]) * 0.5 * elapsed as f32 / 1000.)
                .rem_euclid(std::f32::consts::TAU);
        }
        for t in [
            &mut self.scale,
            &mut self.rotation,
            &mut self.tilt,
            &mut self.opacity,
        ] {
            t.tick(now)?;
        }
        while let Some(q) = &mut self.quake {
            if let Some(offset) = q.sample(now, seed) {
                self.jitter = offset;
                break;
            }
            let end = q.end();
            self.jitter = [0; 2];
            self.quake = self.shakes.pop_front().flatten();
            if let Some(next) = &mut self.quake {
                next.restart(end);
            } else {
                self.shakes.clear();
            }
        }
        Ok(())
    }
    pub fn stop_drift(&mut self) {
        self.drift = Track::default();
        self.distance = [0.; 2];
    }
    pub fn delta(&self, i: usize) -> i32 {
        self.distance[i].round() as i32
    }
    fn speed(&self) -> [f32; 2] {
        let [x, y] = self.drift.value;
        if self.polar {
            [x * y.cos(), x * y.sin()]
        } else {
            [x, y]
        }
    }
    pub fn history(&mut self, out: &mut Vec<Value>, start: usize) {
        self.trail.record(out, start);
    }
    // 0x447460 / 0x447580 store scale endpoints in 8.8 fixed point.
    fn track(op: u16) -> u16 {
        match op {
            80..=83 => op - 78,
            296 => 4,
            84 | 297 | 298 => 5,
            85 | 87 | 299 | 301 => 6,
            86 | 300 => 7,
            88 | 90 | 302 | 304 => 8,
            89 | 303 => 9,
            91 | 305 => 10,
            92..=97 => 11 + (op - 92) / 2,
            306..=311 => 11 + (op - 306) / 2,
            98 | 312 => 14,
            99 | 313 => 15,
            100 | 101 | 314 | 315 => 16,
            102 => 17,
            _ => 0,
        }
    }
    pub fn command(&mut self, op: u16, args: &[Argument], now: u64) -> Result<(u16, bool)> {
        let track = Self::track(op);
        let repeat = matches!(op, 84 | 87 | 90 | 101 | 298 | 301 | 304 | 315);
        if track > 0 {
            let pos = args
                .len()
                .checked_sub(if repeat { 1 } else { 2 })
                .context("short motion command")?;
            let queued = args[pos].value != 0;
            if queued && repeat && self.active(track) {
                self.barrier(track)?;
            }
            if queued && !self.barriers.is_empty() {
                ensure!(
                    self.barriers.len() < 4096 && args.iter().all(|arg| arg.tag == 0),
                    "invalid queued motion"
                );
                self.barriers
                    .push_back(Barrier::Command(op, args.iter().map(|a| a.value).collect()));
                return Ok((track, !repeat && args[pos + 1].value != 0));
            }
        }
        self.issue(op, args, now)
    }
    fn issue(&mut self, op: u16, args: &[Argument], now: u64) -> Result<(u16, bool)> {
        let now = self.clock(now);
        let percent = |v: i32| -> Result<f32> {
            ensure!(
                (-1600..=1600).contains(&v),
                "invalid NeXAS transform percentage"
            );
            Ok(((v * 256) / 100) as f32 / 256.)
        };
        let angle = |v: i32| (v as f32).to_radians();
        let (track, wait) = match op {
            80 | 81 => {
                let [time, x, y, queue, wait] = integer(args)?;
                self.last_tick.get_or_insert(now);
                self.polar = op == 81;
                let speed = |v: i32| (v as f32 * 2.56).trunc() * 60. / 256.;
                self.drift.go(
                    now,
                    duration(time),
                    [speed(x), if self.polar { angle(y) } else { speed(y) }],
                    queue != 0,
                )?;
                (op - 78, wait)
            }
            82 | 296 => {
                let [time, scale, queue, wait] = integer(args)?;
                ensure!(
                    op != 296 || (1..=1600).contains(&scale),
                    "invalid stand scale"
                );
                self.uniform
                    .go(now, duration(time), [percent(scale)?; 2], queue != 0)?;
                (4, wait)
            }
            83 | 297 => {
                let [time, x, y, queue, wait] = integer(args)?;
                self.scale
                    .go(now, duration(time), [percent(x)?, percent(y)?], queue != 0)?;
                (5, wait)
            }
            84 | 298 => {
                let [time, x, y, tx, ty, _] = integer(args)?;
                self.scale.repeat(
                    now,
                    time,
                    [percent(x)?, percent(y)?],
                    [percent(tx)?, percent(ty)?],
                )?;
                (5, 0)
            }
            85 | 299 => {
                let [time, degrees, queue, wait] = integer(args)?;
                self.velocity = Track::default();
                self.rotation
                    .go(now, duration(time), [angle(degrees), 0.], queue != 0)?;
                (6, wait)
            }
            86 | 300 => {
                // 0x4477f0 encodes hundredths of a degree per VM tick.
                let [time, speed, queue, wait] = integer(args)?;
                self.rotation.curve = None;
                self.rotation.queue.clear();
                self.rotation.cycle = None;
                self.last_tick = Some(now);
                self.velocity
                    .go(now, duration(time), [angle(speed) * 0.6, 0.], queue != 0)?;
                (7, wait)
            }
            87 | 301 => {
                let [time, from, to, _] = integer(args)?;
                self.velocity = Track::default();
                self.rotation
                    .repeat(now, time, [angle(from), 0.], [angle(to), 0.])?;
                (6, 0)
            }
            89 | 303 => {
                let [time, x, y, queue, wait] = integer(args)?;
                self.last_tick.get_or_insert(now);
                self.spin.go(
                    now,
                    duration(time),
                    [angle(x) * 0.6, angle(y) * 0.6],
                    queue != 0,
                )?;
                (9, wait)
            }
            90 | 304 => {
                self.spin = Default::default();
                let [time, x, y, tx, ty, _] = integer(args)?;
                self.tilt
                    .repeat(now, time, [angle(x), angle(y)], [angle(tx), angle(ty)])?;
                (8, 0)
            }
            88 | 302 => {
                self.spin = Default::default();
                let [time, x, y, queue, wait] = integer(args)?;
                self.tilt
                    .go(now, duration(time), [angle(x), angle(y)], queue != 0)?;
                (8, wait)
            }
            91 | 305 => {
                let [time, mode, amp, interval, queue, wait] = integer(args)?;
                // 0x44ccc0 chooses between a reset and the queue at 0x478f40.
                // A queued first shake starts immediately, including an indefinite one.
                let next = if amp == 0 {
                    None
                } else {
                    Some(quake::Quake::new(now, time, mode, amp, interval)?)
                };
                if queue != 0 && self.quake.is_some() {
                    ensure!(self.shakes.len() < 4096, "NeXAS shake queue full");
                    self.shakes.push_back(next);
                } else {
                    self.jitter = [0; 2];
                    self.shakes.clear();
                    self.quake = next;
                }
                (10, if time == 0 { 0 } else { wait })
            }
            92..=97 | 306..=311 => {
                let kind = if op >= 306 { op - 306 } else { op - 92 };
                let [time, amp, spacing, rate, queue, wait] = if kind < 4 {
                    integer(args)?
                } else {
                    let [t, h, r, q, w] = integer(args)?;
                    [t, h, 4, r, q, w]
                };
                let wave = &mut self.wave[usize::from(kind / 2)];
                wave.enqueue(
                    now,
                    [time, amp, spacing, rate],
                    (kind / 2 == 1) ^ (kind % 2 == 1),
                    queue != 0,
                )?;
                (11 + kind / 2, wait)
            }
            98 | 312 => {
                let [time, mode, alpha, radius, count, queue, wait] = integer(args)?;
                self.blur
                    .set(now, [time, mode, alpha, radius, count], queue != 0)?;
                (14, wait)
            }
            99 | 313 => {
                let [
                    time,
                    step,
                    offset,
                    life,
                    mode,
                    alpha,
                    scale,
                    end,
                    queue,
                    wait,
                ] = integer(args)?;
                self.trail.set(
                    now,
                    [time, step, offset, life, mode, alpha, scale, end],
                    queue != 0,
                )?;
                (15, wait)
            }
            102 => {
                let [time, x, y, w, h, q, wait] = integer(args)?;
                for (track, pair) in self.crop.iter_mut().zip([[x, y], [w, h]]) {
                    track.go(now, duration(time), pair.map(|v| v as f32), q != 0)?;
                }
                (17, wait)
            }
            103 => {
                let [x, y, w, h] = integer(args)?;
                self.ratios = std::array::from_fn(|i| {
                    if [w, h][i] == 0 {
                        1.
                    } else {
                        [x, y][i] as f32 / [w, h][i] as f32
                    }
                });
                (0, 0)
            }
            105 => {
                let [lock] = integer(args)?;
                self.spin_locked = lock != 0;
                (0, 0)
            }
            106 => {
                self.flip = integer::<2>(args)?.map(|v| v != 0);
                (0, 0)
            }
            129..=131 => {
                let pair = integer(args)?;
                match op {
                    129 => self.anchor = pair,
                    130 => self.pivot = Some(pair),
                    _ => self.tilt_pivot = Some(pair),
                }
                (0, 0)
            }
            101 | 315 => {
                let [time, from, to, _] = integer(args)?;
                self.opacity
                    .repeat(now, time, [percent(from)?; 2], [percent(to)?; 2])?;
                (16, 0)
            }
            100 | 314 => {
                let [time, mode, alpha, queue, wait] = integer(args)?;
                ensure!(
                    (0..=6).contains(&mode) && (0..=100).contains(&alpha),
                    "unsupported NeXAS stand blend {mode}"
                );
                self.blend = mode;
                self.opacity
                    .go(now, duration(time), [percent(alpha)?; 2], queue != 0)?;
                (16, wait)
            }
            _ => bail!("unsupported NeXAS transform {op}"),
        };
        Ok((track, wait != 0 && self.active(track)))
    }
    pub fn initial_scale(&mut self, scale: i32) {
        self.uniform.value = [scale as f32 / 100.; 2];
    }
    pub fn initial_alpha(&mut self, opacity: u8) {
        self.opacity.value = [f32::from(opacity) / 255.; 2];
    }
    // The tables at 0x448940 and 0x44d970 translate native modes into
    // raster flags. 0x51e26b issues the normal pass then an additive pass.
    pub fn emit(&self, mut layer: Value, out: &mut Vec<Value>) {
        let level = self.opacity.value[0].clamp(0., 1.);
        match self.blend {
            0 => {}
            1 => layer["filter"]["dark"] = json!(1. - level),
            2 => layer["filter"]["bright"] = json!(level),
            _ => {
                layer["opacity"] = json!(
                    (layer["opacity"].as_f64().unwrap_or(255.) * f64::from(level)).round() as u8
                );
                if self.blend == 6 {
                    out.push(layer.clone());
                }
                if matches!(self.blend, 4 | 6) {
                    layer["blend"] = json!("add");
                }
                if self.blend == 5 {
                    layer["blend"] = json!("subtract");
                }
            }
        }
        out.push(layer);
    }
    pub fn apply(&self, layer: &mut Value, relative: [i32; 2], size: [i32; 2]) {
        for w in &self.wave {
            w.apply(layer, size);
        }
        self.blur.apply(layer, size);
        let [w, h] = self.crop[1].value;
        if w > 0. && h > 0. {
            let [x, y] = self.crop[0].value;
            layer["clip"] = json!([x, y, w, h]);
        }
        let [dx, dy] = std::array::from_fn(|i| self.jitter[i].saturating_add(self.delta(i)));
        if self.anchor != [0; 2] || [dx, dy] != [0; 2] {
            for (i, d) in [dx, dy].into_iter().enumerate() {
                let v = layer["rect"][i].as_i64().unwrap_or(0);
                layer["rect"][i] = json!(v + i64::from(d) + i64::from(self.anchor[i]));
            }
        }
        let [sx, sy] = std::array::from_fn(|i| {
            self.scale.value[i]
                * self.uniform.value[0]
                * self.ratios[i]
                * if self.flip[i] { -1. } else { 1. }
        });
        let [rx, ry] = self.tilt.value;
        let angle = self.rotation.value[0];
        if [sx, sy, rx, ry, angle] == [1., 1., 0., 0., 0.] {
            return;
        }
        let center = if rx != 0. || ry != 0. {
            self.tilt_pivot.or(self.pivot)
        } else {
            self.pivot
        };
        let pivot = |i: usize| match center.map(|p| p[i]) {
            None | Some(-999999) => size[i] / 2,
            Some(p) => p.saturating_sub(relative[i]),
        };
        layer["transform"] = json!({"scale_x":sx,"scale_y":sy,"rotate":angle,"rotate_x":rx,"rotate_y":ry,"pivot_x":pivot(0),"pivot_y":pivot(1)});
    }
}

#[test]
fn scale_and_rotation_complete_independently() -> Result<()> {
    let mut m = Motion::default();
    let word = |value| Argument { value, tag: 0 };
    assert_eq!(m.command(83, &[100, 50, 50, 0, 1].map(word), 0)?, (5, true));
    m.command(85, &[50, 90, 0, 1].map(word), 0)?;
    m.tick(500, &mut 1)?;
    assert_eq!(m.scale.value, [0.75; 2]);
    assert!(m.active(5) && !m.active(6));
    let mut layer = json!({"rect":[0,0,10,20]});
    m.apply(&mut layer, [0; 2], [10, 20]);
    assert_eq!(layer["transform"]["pivot_y"], 10);
    Ok(())
}

#[test]
fn repeating_tracks_animate_without_blocking_and_can_be_replaced() -> Result<()> {
    let mut m = Motion::default();
    let word = |value| Argument { tag: 0, value };
    m.command(84, &[100, 100, 100, 150, 150, 0].map(word), 0)?;
    assert!(m.animating() && !m.busy());
    m.tick(1000, &mut 1)?;
    assert_eq!(m.scale.value, [1.5; 2]);
    m.tick(2000, &mut 1)?;
    assert_eq!(m.scale.value, [1.; 2]);
    m.command(83, &[0, 100, 100, 0, 0].map(word), 2000)?;
    assert!(!m.animating());
    Ok(())
}

#[test]
fn wave_ramp_completes_while_phase_continues() -> Result<()> {
    let mut wave = Wave::default();
    wave.command(20, 100, 8, 8, 8, true)?;
    assert!(wave.moving());
    wave.tick(1020)?;
    assert!(wave.animating() && !wave.moving());
    assert!((wave.turn - 240. / 1024.).abs() < 1e-6);
    wave.tick(2020)?;
    assert!((wave.turn - 720. / 1024.).abs() < 1e-6);
    wave.command(2020, 0, 0, 0, 0, false)?;
    assert!(!wave.animating());
    Ok(())
}

#[test]
fn composite_blend_preserves_source_alpha_on_both_passes() -> Result<()> {
    let mut motion = Motion::default();
    let args = [100, 6, 0, 0, 1].map(|value| Argument { value, tag: 0 });
    assert_eq!(motion.command(314, &args, 0)?, (16, true));
    motion.tick(500, &mut 1)?;
    let mut layers = Vec::new();
    motion.emit(json!({"opacity":200}), &mut layers);
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0]["opacity"], 100);
    assert_eq!(layers[1]["opacity"], 100);
    assert_eq!(layers[1]["blend"], "add");
    Ok(())
}

#[test]
fn queued_picture_opacity_waits_for_the_last_target() -> Result<()> {
    let mut motion = Motion::default();
    let word = |value| Argument { value, tag: 0 };
    motion.initial_alpha(0);
    motion.command(100, &[100, 3, 100, 0, 0].map(word), 0)?;
    assert_eq!(
        motion.command(100, &[100, 3, 0, 1, 1].map(word), 0)?,
        (16, true)
    );
    motion.tick(1500, &mut 0)?;
    assert!(motion.active(16));
    assert_eq!(motion.opacity.value, [0.5; 2]);
    motion.tick(2000, &mut 0)?;
    assert!(!motion.active(16));
    assert_eq!(motion.opacity.value, [0.; 2]);
    Ok(())
}

#[test]
fn queued_shake_keeps_elapsed_ticks_and_accepts_explicit_stop() -> Result<()> {
    let mut m = Motion::default();
    let word = |value| Argument { value, tag: 0 };
    m.command(305, &[50, 1, 8, 1, 1, 0].map(word), 0)?;
    m.command(305, &[50, 1, 8, 1, 2, 1].map(word), 0)?;
    let mut seed = 1;
    m.tick(700, &mut seed)?;
    assert!(m.active(10));
    m.tick(1000, &mut seed)?;
    assert!(!m.active(10));
    m.command(305, &[0, 1, 8, 1, 1, 0].map(word), 1100)?;
    m.tick(1200, &mut seed)?;
    assert!(m.animating() && !m.busy());
    m.command(305, &[0, 1, 0, 0, 0, 0].map(word), 1300)?;
    assert!(!m.animating());
    Ok(())
}

// The 0x4780c0 receiver is shared by pictures, stands and the visual.
// Approximate its tap patterns with the shared nine-tap filter.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Blur {
    amount: Track,
    taps: Track,
    mode: i32,
}
impl Blur {
    pub fn set(
        &mut self,
        now: u64,
        [time, mode, alpha, radius, count]: [i32; 5],
        queue: bool,
    ) -> Result<()> {
        ensure!((0..=4).contains(&mode), "invalid blur pattern");
        self.mode = mode;
        self.amount.go(
            now,
            duration(time),
            [alpha as f32 / 100., radius as f32],
            queue,
        )?;
        self.taps
            .go(now, duration(time), [count.max(1) as f32, 0.], queue)
    }
    pub fn busy(&self) -> bool {
        self.amount.curve.is_some()
    }
    pub fn tick(&mut self, now: u64) -> Result<()> {
        self.amount.tick(now)?;
        self.taps.tick(now)
    }
    pub fn apply(&self, layer: &mut Value, size: [i32; 2]) {
        let [alpha, radius] = self.amount.value;
        let sigma = (radius.abs() * alpha / self.taps.value[0].max(1.).sqrt()).min(12.);
        if sigma > 0. && size.iter().all(|n| *n > 0) {
            let mut offset = size.map(|n| (sigma / n as f32).min(1.));
            if self.mode == 0 || self.mode == 1 {
                offset[1 - self.mode as usize] = 0.;
            }
            let blur = crysirror_scene::layer::Distortion::NineTap {
                offset,
                center_weight: 0.2,
                neighbor_weight: 0.1,
            };
            layer["filter"]["distortion"] = json!(blur);
        }
    }
}

// 0x473179 samples the current drawable at a tick interval. Copies keep
// their own geometry while the source continues to move.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Trail {
    amount: Track,
    scale: Track,
    interval: u64,
    lifetime: u64,
    now: u64,
    next: u64,
    mode: i32,
    samples: VecDeque<(u64, Vec<Value>)>,
}
impl Trail {
    fn set(
        &mut self,
        now: u64,
        [time, step, offset, life, mode, alpha, scale, end]: [i32; 8],
        queue: bool,
    ) -> Result<()> {
        ensure!((0..=6).contains(&mode), "invalid trail blend");
        self.interval = duration(step);
        self.lifetime = duration(life);
        self.mode = mode;
        self.now = now;
        self.next = now.saturating_add(self.interval);
        self.amount.go(
            now,
            duration(time),
            [alpha as f32 / 100., offset as f32],
            queue,
        )?;
        self.scale.go(
            now,
            duration(time),
            [scale as f32 / 100., end as f32 / 100.],
            queue,
        )
    }
    fn animating(&self) -> bool {
        !self.samples.is_empty()
            || self.interval != 0 && self.lifetime != 0 && self.amount.value[0] > 0.
    }
    fn tick(&mut self, now: u64) -> Result<()> {
        self.now = now;
        self.amount.tick(now)?;
        self.scale.tick(now)?;
        while self
            .samples
            .front()
            .is_some_and(|(start, _)| now.saturating_sub(*start) >= self.lifetime)
        {
            self.samples.pop_front();
        }
        Ok(())
    }
    fn record(&mut self, out: &mut Vec<Value>, start: usize) {
        if !self.animating() {
            return;
        }
        let current = out.split_off(start);
        if self.interval != 0
            && self.now >= self.next
            && self.amount.value[0] > 0.
            && !current.is_empty()
        {
            if self.samples.len() >= 64 {
                self.samples.pop_front();
            }
            self.samples.push_back((self.now, current.clone()));
            self.next = self.now.saturating_add(self.interval);
        }
        for (time, layers) in &self.samples {
            let age = self.now.saturating_sub(*time) as f32 / self.lifetime.max(1) as f32;
            let [from, to] = self.scale.value;
            let scale = from + (to - from) * age;
            for base in layers {
                let mut layer = base.clone();
                let alpha = base["opacity"].as_f64().unwrap_or(255.) as f32;
                layer["opacity"] = json!((alpha * self.amount.value[0] * (1. - age)).round() as u8);
                for key in ["scale_x", "scale_y"] {
                    layer["transform"][key] =
                        json!(base["transform"][key].as_f64().unwrap_or(1.) * f64::from(scale));
                }
                layer["rect"][1] = json!(
                    base["rect"][1].as_f64().unwrap_or(0.) + f64::from(self.amount.value[1] * age)
                );
                if matches!(self.mode, 4 | 6) {
                    layer["blend"] = json!("add");
                }
                if self.mode == 5 {
                    layer["blend"] = json!("subtract");
                }
                out.push(layer);
            }
        }
        out.extend(current);
    }
}

#[test]
fn barrier_defers_an_independent_queued_track_until_rotation_finishes() -> Result<()> {
    let mut m = Motion::default();
    let arg = |value| Argument { value, tag: 0 };
    m.command(85, &[100, 90, 0, 0].map(arg), 0)?;
    m.barrier(6)?;
    assert_eq!(m.command(83, &[100, 50, 50, 1, 1].map(arg), 0)?, (5, true));
    m.tick(500, &mut 0)?;
    assert_eq!(m.scale.value, [1.; 2]);
    assert!(m.active(5));
    m.tick(1000, &mut 0)?;
    assert!(!m.active(6));
    m.tick(1500, &mut 0)?;
    assert_eq!(m.scale.value, [0.75; 2]);
    m.tick(2000, &mut 0)?;
    assert!(!m.busy());
    Ok(())
}

#[test]
fn stand_zoom_participates_in_barriers() -> Result<()> {
    let mut m = Motion::default();
    let arg = |value| Argument { value, tag: 0 };
    m.initial_scale(50);
    m.command(296, &[100, 100, 0, 0].map(arg), 0)?;
    m.barrier(4)?;
    m.command(299, &[100, 90, 1, 1].map(arg), 0)?;
    m.tick(500, &mut 0)?;
    assert_eq!(m.uniform.value, [0.75; 2]);
    assert_eq!(m.rotation.value, [0.; 2]);
    assert!(m.active(6));
    m.tick(1000, &mut 0)?;
    m.tick(2000, &mut 0)?;
    assert_eq!(m.rotation.value[0], std::f32::consts::FRAC_PI_2);
    assert!(!m.busy());
    Ok(())
}
