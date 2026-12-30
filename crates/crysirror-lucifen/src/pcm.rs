// SPDX-License-Identifier: MPL-2.0
//! Decoded samples of whole sounds, for scripts that look into them.
use crate::{
    player::{Answer, Halt, Player},
    sound::asset,
};
use anyhow::Context;
use crysirror_core::service::{
    AudioAsset, AudioPreparePhase, AudioResourceHandle, AudioSampleQuery, AudioSampleRequest, AudioSampleState,
    HostServices,
};
use std::{collections::BTreeMap, sync::Arc};

/// The most one query may return.
const CHUNK: u32 = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pcm {
    pub channels: i32,
    pub rate: i32,
    pub bits: i32,
    pub bytes: Vec<u8>,
    peak: u32,
}

enum Read {
    Asked(u64),
    Reading { resource: AudioResourceHandle, query: Box<dyn AudioSampleQuery>, frames: u64, pcm: Pcm },
    Ready(Arc<Pcm>),
}
#[derive(Default)]
pub(crate) struct Samples(BTreeMap<String, Read>);

impl Pcm {
    /// The raw sample at a byte: 0 to 255, or signed with 16 bits.
    pub fn sample(&self, at: usize) -> i32 {
        let low = self.bytes.get(at).copied().unwrap_or(0);
        if self.bits == 8 {
            return low.into();
        }
        let high = self.bytes.get(at + 1).copied().unwrap_or(0);
        i16::from_le_bytes([low, high]).into()
    }
    fn strength(&self, at: usize) -> u32 {
        if at >= self.bytes.len() {
            return 0;
        }
        let middle = if self.bits == 8 { 128 } else { 0 };
        (self.sample(at) - middle).unsigned_abs()
    }
    /// Loudness at a byte: 0 to 255, or below `scale` with the loudest sample
    /// of the sound at its top.
    pub fn level(&self, at: usize, scale: u32) -> u32 {
        let strength = self.strength(at);
        if scale == 0 {
            return if self.bits == 8 { 2 * strength } else { strength >> 7 }.min(255);
        }
        if self.peak == 0 {
            return 0;
        }
        let level = u64::from(scale) * u64::from(strength) / u64::from(self.peak);
        level.min(u64::from(scale - 1)) as u32
    }
    fn measure(&mut self) {
        let step = if self.bits == 8 { 1 } else { 2 };
        self.peak = (0..self.bytes.len()).step_by(step).map(|at| self.strength(at)).max().unwrap_or(0);
    }
    pub fn wave(&self) -> Vec<u8> {
        let size = self.bytes.len() as u32;
        let frame = self.channels * self.bits / 8;
        let mut out = b"RIFF".to_vec();
        out.extend((size + 38).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(18u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend((self.channels as u16).to_le_bytes());
        out.extend(self.rate.to_le_bytes());
        out.extend((self.rate * frame).to_le_bytes());
        out.extend((frame as u16).to_le_bytes());
        out.extend((self.bits as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        out.extend(&self.bytes);
        out
    }
}

impl Player {
    /// All samples of a sound file; waits while the host decodes it.
    pub fn pcm(&mut self, h: &mut dyn HostServices, name: &str) -> Answer<Arc<Pcm>> {
        let client = self.client;
        let request = |start_frame| AudioSampleRequest { start_frame, max_bytes: CHUNK };
        let next = match self.sounds.samples.0.remove(name) {
            Some(Read::Ready(pcm)) => {
                self.sounds.samples.0.insert(name.into(), Read::Ready(pcm.clone()));
                return Ok(pcm);
            }
            None => {
                let source = AudioAsset { path: asset(&self.sounds.names, name)?, frame_limit: None };
                Read::Asked(h.begin_audio_resource(client, source, false)?)
            }
            Some(Read::Asked(ticket)) => {
                let done = h.audio_resource_preparation(client, ticket)?;
                if done.phase == AudioPreparePhase::Pending {
                    Read::Asked(ticket)
                } else {
                    h.release_audio_resource_preparation(client, ticket)?;
                    let resource = done.resource.with_context(|| format!("samples of {name}: {:?}", done.error))?;
                    let query = h.begin_audio_samples(client, resource, request(0))?;
                    Read::Reading { resource, query, frames: 0, pcm: Pcm::default() }
                }
            }
            Some(Read::Reading { resource, mut query, mut frames, mut pcm }) => {
                match query.poll()? {
                    AudioSampleState::Pending => {}
                    AudioSampleState::Ready(part) => {
                        let format = part.format;
                        pcm.channels = format.channels.into();
                        (pcm.rate, pcm.bits) = (format.sample_rate as i32, format.bits_per_sample.into());
                        pcm.bytes.extend_from_slice(&part.bytes);
                        frames += u64::from(part.frames);
                        if part.frames == 0 || (part.bytes.len() as u32) < CHUNK - 3 {
                            h.release_audio_resource(client, resource)?;
                            pcm.measure();
                            let pcm = Arc::new(pcm);
                            // One sound at a time is looked into.
                            self.sounds.samples.0.retain(|_, read| !matches!(read, Read::Ready(_)));
                            self.sounds.samples.0.insert(name.into(), Read::Ready(pcm.clone()));
                            return Ok(pcm);
                        }
                        query = h.begin_audio_samples(client, resource, request(frames))?;
                    }
                }
                Read::Reading { resource, query, frames, pcm }
            }
        };
        self.sounds.samples.0.insert(name.into(), next);
        Err(Halt::Wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_loudest_sample() {
        let mut pcm = Pcm { channels: 1, rate: 8000, bits: 8, bytes: vec![128, 192, 96, 0], peak: 0 };
        pcm.measure();
        assert_eq!([pcm.level(0, 0), pcm.level(1, 0), pcm.level(3, 0), pcm.level(9, 0)], [0, 128, 255, 0]);
        assert_eq!([pcm.level(1, 10), pcm.level(3, 10)], [5, 9]);
        let wave = pcm.wave();
        assert_eq!(wave.len(), 50);
        assert_eq!(&wave[4..8], &42u32.to_le_bytes());
    }
}
