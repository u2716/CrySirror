// SPDX-License-Identifier: MPL-2.0
//! The mixer advances in game time. Only the live output runs in wall time.
//! These six rates are integer decimations or interpolations, with pitch change.
type Stereo = [f32; 2];

pub(super) struct Playback {
    quarters: u32,
    previous: Option<Stereo>,
    sum: Stereo,
    count: u32,
    output: Vec<Stereo>,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            quarters: 4,
            previous: None,
            sum: [0.; 2],
            count: 0,
            output: Vec::new(),
        }
    }
}

impl Playback {
    pub fn change(&mut self, quarters: u32) -> bool {
        if self.quarters == quarters {
            return false;
        }
        self.quarters = quarters;
        self.clear();
        true
    }

    pub fn clear(&mut self) {
        self.previous = None;
        self.sum = [0.; 2];
        self.count = 0;
    }

    pub fn device_frames<'a>(&'a mut self, input: &'a [Stereo]) -> &'a [Stereo] {
        if self.quarters == 4 {
            return input;
        }
        self.output.clear();
        if self.quarters < 4 {
            let factor = 4 / self.quarters;
            for &frame in input {
                let prev = self.previous.replace(frame).unwrap_or(frame);
                for i in 1..=factor {
                    let t = i as f32 / factor as f32;
                    self.output
                        .push(std::array::from_fn(|c| prev[c] + (frame[c] - prev[c]) * t));
                }
            }
        } else {
            // Average each group, carrying partial groups across mix jobs.
            let factor = self.quarters / 4;
            for &[left, right] in input {
                self.sum[0] += left;
                self.sum[1] += right;
                self.count += 1;
                if self.count == factor {
                    self.output.push(self.sum.map(|v| v / factor as f32));
                    self.sum = [0.; 2];
                    self.count = 0;
                }
            }
        }
        &self.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rate_delivers_one_second_of_audio_per_wall_second() {
        let mut playback = Playback::default();
        for speed in [1, 2, 4, 8, 16, 32] {
            playback.change(speed);
            let source = vec![[0.25, -0.5]; 12000 * speed as usize];
            let mut length = 0;
            for part in source.chunks(127) {
                let result = playback.device_frames(part);
                assert!(result.iter().all(|p| *p == [0.25, -0.5]));
                length += result.len();
            }
            assert_eq!(length, 48000);
        }
    }

    #[test]
    fn interpolation_spans_frames_but_not_restores_or_rate_changes() {
        let mut playback = Playback::default();
        playback.change(2);
        playback.device_frames(&[[0., 1.]]);
        assert_eq!(playback.device_frames(&[[1., 0.]]), [[0.5, 0.5], [1., 0.]]);
        playback.clear();
        assert_eq!(playback.device_frames(&[[0.; 2]]), [[0.; 2]; 2]);
        playback.change(8);
        assert!(playback.device_frames(&[[1.; 2]]).is_empty());
        playback.change(4);
        let data = [[0.25; 2]; 2];
        assert_eq!(playback.device_frames(&data).as_ptr(), data.as_ptr());
    }
}
