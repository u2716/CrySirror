// SPDX-License-Identifier: MPL-2.0
//! Unity DecompressOnLoad preserves the original channel count.
use super::*;

pub(super) fn read(
    decoder: &mut dyn crysirror_audio::decoder::AudioSource,
    channels: i64,
    rate: i64,
    cancel: &Cancellation,
) -> Result<super::super::clip::Resident> {
    ensure!(
        (1..=2).contains(&channels),
        "readback of {channels}-channel AudioClip requires unprojected decoder output"
    );

    ensure!(
        i64::from(decoder.sample_rate()) == rate,
        "AudioClip encoded sample rate differs"
    );
    if let Some(actual) = decoder.channel_count() {
        ensure!(
            i64::from(actual) == channels,
            "AudioClip encoded channel count differs"
        );
    }
    let channels = channels as usize;
    let mut samples = Vec::new();
    // Frame counts are hints. Never let a malformed header reserve a
    // whole clip or silently truncate a decoder's tail.
    if let Some(frames) = decoder.frame_count().filter(|&n| n <= 262_144) {
        samples.try_reserve_exact(frames as usize * channels)?;
    }
    let mut block = [[0.; 2]; 4096];
    let mut count = 0usize;
    loop {
        cancel.check()?;
        let n = decoder.read(&mut block)?;
        if n == 0 {
            break;
        }
        count = count.checked_add(n).context("AudioClip frame overflow")?;
        ensure!(
            count <= crysirror_core::service::MAX_PCM_FRAMES,
            "AudioClip readback exceeds PCM capacity"
        );
        samples.try_reserve(n * channels)?;
        if channels == 2 {
            samples.extend_from_slice(block[..n].as_flattened());
        } else {
            samples.extend(block[..n].iter().map(|pair| pair[0]));
        }
    }
    ensure!(count != 0, "empty AudioClip");
    // A clip can stay resident until the owning bundle unloads.
    // Release geometric vector growth slack before sharing the PCM.
    samples.shrink_to_fit();
    Ok(super::super::clip::Resident {
        frames: i32::try_from(count)?,
        channels: channels as i32,
        rate: i32::try_from(rate)?,
        samples: Arc::new(samples),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_audio::decoder::AudioSource;

    struct Samples(u64, usize);
    impl AudioSource for Samples {
        fn frame_count(&self) -> Option<u64> {
            Some(self.0)
        }
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn read(&mut self, data: &mut [[f32; 2]]) -> Result<usize> {
            let n = data.len().min(8193 - self.1);
            for pair in &mut data[..n] {
                let x = self.1 as f32 / 16384.;
                *pair = [x, -x];
                self.1 += 1;
            }
            Ok(n)
        }
        fn seek(&mut self, _: u64) -> Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn readback_retains_only_actual_pcm_in_original_channel_order() -> Result<()> {
        let token = Cancellation::default();
        for n in [0, 1, 8193, 80000, u64::MAX] {
            for channels in [1, 2] {
                let pcm = read(&mut Samples(n, 0), channels, 48000, &token)?;
                assert_eq!(pcm.frames, 8193);
                assert_eq!(pcm.samples.len(), 8193 * channels as usize);
                assert_eq!(pcm.samples.capacity(), pcm.samples.len());
                for (i, sample) in pcm.samples.chunks_exact(channels as usize).enumerate() {
                    let x = i as f32 / 16384.;
                    assert_eq!(sample, &[x, -x][..channels as usize]);
                }
            }
        }
        let mut decoder = Samples(0, 0);
        assert!(read(&mut decoder, 2, 44100, &token).is_err());
        assert!(read(&mut decoder, 3, 48000, &token).is_err());
        assert_eq!(decoder.1, 0);
        Ok(())
    }
}
