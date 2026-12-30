// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_scene::animation::sample_integer_line;

// The selector at 0x443f70 converts the envelope and the interval separately.
// The 60 Hz update at 0x42738a picks another heading at each interval,
// even when the host presents only the last frame of a batch.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Quake {
    start: u64,
    length: u64,
    interval: u64,
    amplitude: i32,
    heading: Option<u16>,
    segment: u64,
    from: [i64; 2],
    to: [i64; 2],
}

impl Quake {
    pub fn new(now: u64, time: i32, mode: i32, amplitude: i32, interval: i32) -> Result<Self> {
        let heading = match mode {
            1 => None,
            4 => Some(0),
            20 => Some(0x2000),
            16 => Some(0x4000),
            18 => Some(0x6000),
            2 => Some(0x8000),
            10 => Some(0xa000),
            8 => Some(0xc000),
            12 => Some(0xe000),
            _ => bail!("unsupported NeXAS shake mode {mode}"),
        };
        let length = ticks(time);

        Ok(Self {
            start: now,
            length,
            interval: ticks(interval).max(1),
            amplitude,
            heading,
            segment: 0,
            from: [0; 2],
            to: [0; 2],
        })
    }

    pub fn end(&self) -> u64 {
        self.start.saturating_add((self.length * 1000).div_ceil(60))
    }
    pub fn restart(&mut self, start: u64) {
        self.start = start;
    }
    pub fn sustained(&self) -> bool {
        self.length == 0
    }
    pub fn sample(&mut self, now: u64, seed: &mut u32) -> Option<[i32; 2]> {
        let frame = now.saturating_sub(self.start).saturating_mul(60) / 1000;
        let target = if self.sustained() {
            frame
        } else {
            frame.min(self.length - 1)
        } / self.interval
            + 1;
        // A very large host-clock discontinuity must not starve the VM.
        if target.saturating_sub(self.segment) > 65536 {
            self.segment = target - 2;
        }
        while self.segment < target {
            let angle = self.heading.unwrap_or_else(|| random(seed) as u16);
            // Native sine and cosine tables use one turn per 65536 units.
            let (sin, cos) = (f64::from(angle) * std::f64::consts::TAU / 65536.).sin_cos();
            let axis = [cos, sin].map(|x| (x * 256.).round() as i64);
            self.from = if self.segment == 0 { axis } else { self.to };
            self.to = if self.segment % 2 == 0 {
                axis.map(|v| -v)
            } else {
                axis
            };
            self.segment += 1;
        }
        if !self.sustained() && frame >= self.length {
            return None;
        }
        let level = if self.sustained() {
            i64::from(self.amplitude)
        } else {
            sample_integer_line(
                frame as i64,
                0,
                i64::from(self.amplitude),
                self.length as i64,
                0,
            )
        };
        let phase = (frame % self.interval) as f64 / self.interval as f64;
        let weight = ((1. - (std::f64::consts::PI * phase).cos()) * 128.).round() as i64;
        Some(std::array::from_fn(|i| {
            let axis = sample_integer_line(weight, 0, self.from[i], 256, self.to[i]);
            (-axis * level / 256) as i32
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_frames_preserve_native_random_stream() -> Result<()> {
        let mut a = Quake::new(100, 50, 1, 8, 1)?;
        let mut b = Quake::new(100, 50, 1, 8, 1)?;
        let (mut x, mut y) = (1, 1);
        for i in 0..15 {
            a.sample(100 + (i * 1000u64).div_ceil(60), &mut x);
        }
        assert_eq!(a.sample(350, &mut x), b.sample(350, &mut y));
        assert_eq!(x, y);
        assert_eq!(a.sample(600, &mut x), None);
        let mut expected = 1;
        for _ in 0..30 {
            random(&mut expected);
        }
        assert_eq!(x, expected);
        Ok(())
    }

    #[test]
    fn vertical_shake_returns_to_rest_without_random_draws() -> Result<()> {
        let mut q = Quake::new(0, 50, 8, 8, 1)?;
        let mut seed = 1;
        assert_eq!(q.sample(0, &mut seed), Some([0, 8]));
        assert_eq!(q.sample(17, &mut seed), Some([0, -8]));
        assert_eq!(q.sample(500, &mut seed), None);
        assert_eq!(seed, 1);
        Ok(())
    }
}
