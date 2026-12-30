// SPDX-License-Identifier: MPL-2.0
//! Lazily collect the output suffix of a resident, primary AudioSource.
//! Use the immutable PCM published to the mixer, never a later SetData edit.
//! During AudioRenderer capture, the listener can directly observe the
//! completed main mix, including compressed voices and one-shots.
use super::{Controls, PcmAudio, Voice};
use crysirror_core::service::AudioPlaybackInfo;
use std::{collections::VecDeque, sync::Arc};

const LIMIT: usize = 2 * 8192;

#[derive(Clone, Debug, Default)]
pub(in crate::native::bind::audio) struct History {
    requested: [usize; 2],
    available: [usize; 2],
    samples: VecDeque<[f32; 2]>,
    next: Option<f64>,
    valid: bool,
}

impl History {
    pub(super) fn request_output(&mut self, fft: bool, channel: usize, out: &mut [f32]) -> bool {
        if !(1..=LIMIT).contains(&out.len()) {
            return false;
        }
        let i = usize::from(fft);
        self.requested[i] = self.requested[i].max(out.len());
        self.add_suffix(i, channel, out);
        true
    }

    pub(super) fn completed_output(&mut self, block: &[[f32; 2]]) {
        let limit = self.requested[0].max(self.requested[1]);
        if limit == 0 {
            return;
        }
        let tail = &block[block.len().saturating_sub(limit)..];
        let trim = (self.samples.len() + tail.len()).saturating_sub(limit);
        self.samples.drain(..trim);
        self.samples.extend(tail.iter().copied());
        for (used, requested) in self.available.iter_mut().zip(self.requested) {
            *used = (*used + tail.len()).min(requested);
        }
    }

    fn add_suffix(&self, slot: usize, channel: usize, out: &mut [f32]) {
        let n = self.available[slot].min(out.len());
        for (dst, src) in out.iter_mut().rev().zip(self.samples.iter().rev()).take(n) {
            *dst += src[channel];
        }
    }

    pub(in crate::native::bind::audio) fn reset(&mut self) {
        self.available = [0; 2];
        self.samples.clear();
        self.next = None;
        self.valid = false;
    }

    fn append(&mut self, pcm: &PcmAudio, controls: Controls, start: f64, count: u64, info: &AudioPlaybackInfo) {
        let samples = pcm.frames();
        let len = samples.len();
        // An echo depends on pre-window input. The dry clip alone cannot
        // reconstruct its delay lines; only capture has the post-DSP bus.
        if controls.echo.is_some() || len == 0 || info.output_rate == 0 || info.source_rate != pcm.sample_rate()
            || info.source_frames != Some(len as u64) || info.swap_channels
        {
            self.reset();
            return;
        }
        let step = f64::from(info.source_rate) / f64::from(info.output_rate)
            * f64::from(controls.rate);
        let limit = self.requested[0].max(self.requested[1]);
        let skip = count.saturating_sub(limit as u64);
        let mut pos = self.next.unwrap_or(start) + skip as f64 * step;
        let gains = if controls.pan == 0.5 {
            [controls.gain; 2]
        } else {
            [(1. - controls.pan).sqrt(), controls.pan.sqrt()]
                .map(|p| p * std::f32::consts::SQRT_2 * controls.gain)
        };
        for _ in skip..count {
            if info.looping && pos >= len as f64 {
                pos %= len as f64;
            }
            let i = pos as usize;
            let Some(&a) = samples.get(i) else {
                self.reset();
                return;
            };
            let b = samples.get(i + 1).copied().unwrap_or_else(|| {
                if info.looping { samples[0] } else { a }
            });
            let t = (pos - i as f64) as f32;
            let frame = std::array::from_fn(|c| (a[c] + (b[c] - a[c]) * t) * gains[c]);
            if self.samples.len() == limit {
                self.samples.pop_front();
            }
            self.samples.push_back(frame);
            pos += step;
        }
        // A skipped update, worker hold or different host clock can put
        // this reconstruction out of sync. Never publish a mismatched block.
        if pos.floor() as u64 != info.position_frames {
            self.reset();
            self.next = Some(info.position_frames as f64);
            return;
        }
        self.next = Some(pos);
        self.valid = true;
        for (used, requested) in self.available.iter_mut().zip(self.requested) {
            *used = (*used + (count - skip) as usize).min(requested);
        }
    }
}

impl Voice {
    pub(in crate::native::bind::audio) fn request_history(&mut self, fft: bool, frames: usize) {
        if !(1..=LIMIT).contains(&frames) {
            return;
        }
        let slot = usize::from(fft);
        let next = self.observed_source_frame.map(|(frame, _)| frame as f64);
        let history = self.history.get_or_insert_with(|| Arc::new(History {
            next,
            ..History::default()
        }));
        if history.requested[slot] < frames {
            Arc::make_mut(history).requested[slot] = frames;
        }
    }

    pub(in crate::native::bind::audio) fn read_history(&self, fft: bool, channel: usize, out: &mut [f32]) -> bool {
        let Some(h) = &self.history else { return false };
        if !h.valid || self.observed_source_frame.is_none() || out.len() > LIMIT {
            return false;
        }
        h.add_suffix(usize::from(fft), channel, out);
        true
    }

    pub(super) fn observe_pcm(&mut self, info: &AudioPlaybackInfo, pcm: &PcmAudio, controls: Controls) {
        let last = self.observed_transport_frames;
        self.observed_transport_frames = info.transport_frames;
        let Some(history) = self.history.as_mut() else { return };
        let history = Arc::make_mut(history);
        let Some(n) = info.transport_frames.checked_sub(last) else {
            history.reset();
            return;
        };
        let start = self.observed_source_frame.map_or_else(
            || (self.tap_origin * f64::from(info.source_rate)).round(),
            |(pos, _)| pos as f64,
        );
        history.append(pcm, controls, start, n, info);
    }
}
