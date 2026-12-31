// SPDX-License-Identifier: MPL-2.0
//! SYS4482 4C0900 / SYS4485 4D4B30: a drawing has one start stamp but
//! separate delay, duration and from/to values for its affine channels.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
struct Target<T> {
    delay: u32,
    duration: u32,
    value: T,
}

#[derive(Clone, Serialize, Deserialize)]
struct Channel<T> {
    from: T,
    shown: T,
    target: Option<Target<T>>,
}

impl<const N: usize> Channel<[f32; N]> {
    fn new(value: [f32; N]) -> Self {
        Self {
            from: value,
            shown: value,
            target: None,
        }
    }

    fn set(&mut self, value: [f32; N], timing: Option<(u32, u32)>) {
        if let Some((delay, duration)) = timing {
            self.target = Some(Target {
                delay,
                duration,
                value,
            });
        } else {
            // The instant setters replace the matrix and its from-values.
            // They do not zero an already scheduled channel's timing words.
            self.from = value;
            self.shown = value;
        }
    }

    fn sample(&mut self, elapsed: u64, force: bool) {
        let Some(t) = &self.target else {
            return;
        };
        let delay = u64::from(t.delay);
        if force || elapsed >= delay + u64::from(t.duration) {
            self.from = t.value;
            self.shown = t.value;
            self.target = None;
        } else if elapsed > delay {
            // Keep the old matrix through the delay, including the first
            // frame after the other channel restarts the shared clock.
            let ms = (elapsed - delay) as u32;
            let remaining = (t.duration - ms) as f32;
            self.shown = std::array::from_fn(|i| {
                (self.from[i] * remaining + t.value[i] * ms as f32) / t.duration as f32
            });
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Motion {
    scale: Channel<[f32; 4]>, // centre X/Y, scale X/Y
    translation: Channel<[f32; 2]>,
    start: Option<u64>,
    control: i32,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            scale: Channel::new([0., 0., 1., 1.]),
            translation: Channel::new([0., 0.]),
            start: None,
            control: 0,
        }
    }
}

impl Motion {
    pub(super) fn detach(&mut self, flags: i32) {
        self.control = flags;
    }

    pub(super) fn running(&self) -> bool {
        self.control & 1 == 0 && self.animated()
    }

    pub(super) fn animated(&self) -> bool {
        self.scale.target.is_some() || self.translation.target.is_some()
    }

    pub(super) fn evaluate(&mut self, now: u64, complete: bool, service_flags: u32) -> [f32; 6] {
        if self.animated() {
            let elapsed = now.saturating_sub(*self.start.get_or_insert(now));
            // 43D220 gates the global request on bit 1; bit 2 overrides
            // the drawing's own completion exemption, not its wait mask.
            let force = complete
                && service_flags & 2 == 0
                && (self.control & 1 == 0 || service_flags & 4 != 0);
            self.scale.sample(elapsed, force);
            self.translation.sample(elapsed, force);
            if !self.animated() {
                self.control &= !1;
                self.start = None;
            }
        }
        // The centre moves independently of the scale. Interpolating the
        // matrices instead would produce a different path for their product.
        let [cx, cy, sx, sy] = self.scale.shown;
        let [dx, dy] = self.translation.shown;
        [sx, 0., 0., sy, cx - cx * sx + dx, cy - cy * sy + dy]
    }
}

pub(super) fn step(script: &Script, s: &mut State, op: u32, a: [Arg; 11]) -> Result<()> {
    let handle = script.num(s, a[0])?;
    let timing = match op {
        0x396 | 0x398 => None,
        0x399 | 0x39b => {
            let delay = script.num(s, a[1])?;
            let duration = script.num(s, a[2])?;
            ensure!(
                delay >= 0 && duration >= 0,
                "negative AGE D2D animation interval"
            );
            Some((delay as u32, duration as u32))
        }
        _ => bail!("unsupported AGE D2D motion {op:#x}"),
    };
    let first = if timing.is_some() { 3 } else { 1 };
    let coordinate = |i: usize| -> Result<f64> {
        let value = script.float(s, a[first + i])?;
        ensure!(value.is_finite(), "non-finite AGE D2D drawing parameter");
        Ok(value)
    };
    let [x, y] = [coordinate(0)? as f32, coordinate(1)? as f32];
    // 453ED0 / 4540F0 divide percentages before storing the float.
    let scale = if matches!(op, 0x396 | 0x399) {
        Some([
            x,
            y,
            (coordinate(2)? / 100.) as f32,
            (coordinate(3)? / 100.) as f32,
        ])
    } else {
        None
    };
    let drawing = s.age.d2d.record(handle)?;
    if timing.is_some() {
        // 4D8400 / 4EF390 allocate a missing record, but arm only a
        // previously attached drawing. Start is sampled on the NEXT draw.
        if drawing.kind.is_none() {
            return Ok(());
        }
        drawing.motion.start = None;
    }
    if let Some(value) = scale {
        drawing.motion.scale.set(value, timing);
    } else {
        drawing.motion.translation.set([x, y], timing);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [f32; 6] = [1., 0., 0., 1., 0., 0.];

    fn execute(s: &mut State, code: &[u32]) -> Result<()> {
        let n = code.len() as u32;
        let mut bytes = b"SYS4485 ".to_vec();
        for v in [3u32, 0, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n]
            .iter()
            .chain(code)
        {
            bytes.extend(v.to_le_bytes());
        }
        let script = Script::new(bytes)?;
        s.pc = 0;
        while s.pc < n {
            let pc = s.pc;
            script.step(s)?;
            assert!(s.pc > pc);
        }
        assert_eq!(s.pc, n);
        Ok(())
    }

    fn attach(s: &mut State) -> Result<()> {
        execute(s, &[0x390, 0, 17, 0, 0, 0, 20, 0, 40, 0, 15, 0, 25, 0, 0])
    }

    #[test]
    fn setters_create_records_but_tweens_require_attachment() -> Result<()> {
        let mut s = State::default();
        execute(
            &mut s,
            &[
                0x399, 0, 17, 0, 0, 0, 100, 0, 50, 0, 60, 0, 50, 0, 60, 0x39b, 0, 17, 0, 0, 0, 50,
                0, 65, 0, 70,
            ],
        )?;
        let drawing = s.age.d2d.record(17)?;
        assert!(drawing.kind.is_none());
        assert!(!drawing.motion.animated());
        assert_eq!(drawing.motion.evaluate(10, false, 0), IDENTITY);
        s.put(LOCAL, 104)?;
        execute(
            &mut s,
            &[
                0x396,
                0,
                17,
                0,
                10,
                0,
                15,
                0,
                200,
                0,
                0,
                0x398,
                0,
                17,
                1,
                (-3.5f32).to_bits(),
                9,
                0,
            ],
        )?;
        assert!(s.age.d2d.record(17)?.kind.is_none());
        attach(&mut s)?;
        assert_eq!(
            s.age.d2d.record(17)?.motion.evaluate(70, false, 0),
            [2., 0., 0., 0., -13.5, 119.]
        );
        Ok(())
    }

    #[test]
    fn scale_blends_moving_centre_not_matrix_and_starts_on_draw() -> Result<()> {
        let mut s = State::default();
        attach(&mut s)?;
        execute(
            &mut s,
            &[0x399, 0, 17, 0, 40, 0, 100, 0, 20, 0, 40, 0, 300, 0, 50],
        )?;
        let m = &mut s.age.d2d.record(17)?.motion;
        assert!(m.running());
        assert_eq!(m.evaluate(7000, false, 0), IDENTITY);
        assert_eq!(m.evaluate(7040, false, 0), IDENTITY);
        assert_eq!(m.evaluate(7090, false, 0), [2., 0., 0., 0.75, -10., 5.]);
        assert_eq!(m.evaluate(7140, false, 0), [3., 0., 0., 0.5, -40., 20.]);
        assert!(!m.animated());
        assert_eq!(m.evaluate(9000, false, 0), [3., 0., 0., 0.5, -40., 20.]);
        Ok(())
    }

    #[test]
    fn translation_rearms_shared_clock_and_finishes_before_scale() -> Result<()> {
        let mut s = State::default();
        attach(&mut s)?;
        execute(
            &mut s,
            &[0x399, 0, 17, 0, 0, 0, 100, 0, 0, 0, 0, 0, 300, 0, 100],
        )?;
        let m = &mut s.age.d2d.record(17)?.motion;
        assert_eq!(m.evaluate(0, false, 0), IDENTITY);
        assert_eq!(m.evaluate(50, false, 0)[0], 2.);
        execute(&mut s, &[0x39b, 0, 17, 0, 10, 0, 40, 0, 80, 0, 40])?;
        let m = &mut s.age.d2d.record(17)?.motion;
        assert_eq!(m.evaluate(60, false, 0)[0], 2.);
        assert_eq!(m.evaluate(90, false, 0), [1.6, 0., 0., 1., 40., 20.]);
        assert_eq!(m.evaluate(110, false, 0), [2., 0., 0., 1., 80., 40.]);
        assert!(m.running());
        assert_eq!(m.evaluate(160, false, 0), [3., 0., 0., 1., 80., 40.]);
        assert!(!m.running());
        Ok(())
    }

    #[test]
    fn detached_draws_survive_skip_until_override_and_release_the_mask() -> Result<()> {
        let mut s = State::default();
        attach(&mut s)?;
        let slide = [0x39b, 0, 17, 0, 0, 0, 100, 0, 50, 0, 100];
        execute(&mut s, &slide)?;
        let m = &mut s.age.d2d.record(17)?.motion;
        m.detach(1);
        assert!(m.animated() && !m.running());
        assert_eq!(m.evaluate(30, true, 0), IDENTITY);
        assert_eq!(m.evaluate(80, true, 6), [1., 0., 0., 1., 25., 50.]);
        assert_eq!(m.evaluate(80, true, 4), [1., 0., 0., 1., 50., 100.]);
        assert!(!m.animated());
        execute(&mut s, &[0x39b, 0, 17, 0, 20, 0, 0, 0, 70, 0, 120])?;
        let m = &mut s.age.d2d.record(17)?.motion;
        assert!(m.running());
        assert_eq!(m.evaluate(100, true, 2)[4], 50.);
        assert_eq!(m.evaluate(120, false, 0)[4], 70.);
        assert!(!m.animated());
        Ok(())
    }
}
