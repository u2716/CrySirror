// SPDX-License-Identifier: MPL-2.0
//! Seekable ASF audio for the ordinary channel worker. The shared codec owns
//! stream selection, packet reassembly, bit reservoir and EOF flushing.
use super::{AudioSource, MAX_PACKET_FRAMES, MediaSource, StereoFrame};
use anyhow::{Context, Result, ensure};
use crysirror_core::service::AssetReader;
use crysirror_io::AssetIo;
use std::{
    io::{BufReader, Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};
use wmv_decoder::{
    AsfWmaDecoder,
    asf::{AsfFile, GUID_ASF_HEADER, ObjectHeader},
};

pub(super) fn is_asf(header: &[u8]) -> bool {
    header.starts_with(&GUID_ASF_HEADER.0)
}

// A generic seekable source can start inside a larger file. Supply independent
// zero-based cursors when reopening after a backwards seek. VFS assets and
// memory already provide read_at and never need this adapter.
struct Seekable {
    input: Mutex<Box<dyn MediaSource>>,
    start: u64,
    len: u64,
}

impl AssetReader for Seekable {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.len)
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        if offset >= self.len {
            return Ok(0);
        }
        let n = (self.len - offset).min(out.len() as u64) as usize;
        let mut input = self
            .input
            .lock()
            .map_err(|_| crysirror_core::Error::Invalid("WMA reader poisoned"))?;
        input
            .seek(SeekFrom::Start(self.start + offset))
            .and_then(|_| input.read(&mut out[..n]))
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
}

pub(super) fn open_reader(mut input: Box<dyn MediaSource>) -> Result<Box<dyn AudioSource>> {
    let start = input.stream_position()?;
    let len = input
        .seek(SeekFrom::End(0))?
        .checked_sub(start)
        .context("invalid ASF source position")?;
    open(Arc::new(Seekable {
        input: Mutex::new(input),
        start,
        len,
    }))
}

type Decoder = AsfWmaDecoder<BufReader<AssetIo>>;

fn decoder(source: Arc<dyn AssetReader>) -> Result<Decoder> {
    let cursor = AssetIo::new(source)?;
    let len = cursor.len();
    ensure!(len <= 512 * 1024 * 1024, "encoded WMA stream size limit");
    let mut input = BufReader::new(cursor);
    let header = ObjectHeader::read(&mut input).context("ASF header")?;
    ensure!(
        header.guid == GUID_ASF_HEADER && header.size <= len.min(1024 * 1024),
        "invalid or oversized ASF audio header"
    );
    input.rewind()?;
    // Validate the same stream AsfWmaDecoder selects before codec allocation.
    let meta = AsfFile::open(&mut input).context("ASF audio metadata")?;
    let stream = meta
        .audio_streams
        .iter()
        .find(|s| matches!(s.format_tag, 0x0160..=0x0163))
        .context("no supported WMA stream")?;
    ensure!(
        (1..=2).contains(&stream.channels)
            && (8000..=192000).contains(&stream.sample_rate)
            && stream.block_align != 0,
        "unsupported WMA channel count, sample rate or block alignment"
    );
    let packet_bytes = u64::from(meta.packet_size);
    ensure!(
        (1..=512 * 1024).contains(&packet_bytes) && meta.data_offset < len,
        "invalid ASF audio packet extent"
    );
    // The demuxer treats a partial final packet as EOF. A declared packet
    // count lets us distinguish truncation from a normal decoder flush.
    let packets = (len - meta.data_offset) / packet_bytes;
    ensure!(
        packets > 0 && meta.packet_count <= packets,
        "truncated ASF audio packets"
    );
    let format = (stream.channels, stream.sample_rate);
    drop(meta);
    input.rewind()?;
    let decoder = AsfWmaDecoder::open(input).context("open ASF audio stream")?;
    ensure!(
        (decoder.channels(), decoder.sample_rate()) == format,
        "WMA stream format changed"
    );
    Ok(decoder)
}

pub(super) fn open(source: Arc<dyn AssetReader>) -> Result<Box<dyn AudioSource>> {
    let decoder = decoder(source.clone())?;
    Ok(Box::new(Source {
        source,
        decoder,
        samples: Vec::new(),
        at: 0,
        position: 0,
        end: None,
    }))
}

struct Source {
    source: Arc<dyn AssetReader>,
    decoder: Decoder,
    samples: Vec<f32>,
    at: usize,
    position: u64,
    end: Option<u64>,
}

impl Source {
    fn refill(&mut self) -> Result<bool> {
        if self.at < self.samples.len() {
            return Ok(true);
        }
        if self.end == Some(self.position) {
            return Ok(false);
        }
        let Some(frame) = self
            .decoder
            .next_frame()
            .context("decode ASF audio packet")?
        else {
            ensure!(self.position > 0, "empty WMA stream");
            self.end = Some(self.position);
            return Ok(false);
        };
        let pcm = frame.frame;
        let channels = usize::from(self.decoder.channels());
        ensure!(
            pcm.channels == self.decoder.channels()
                && pcm.sample_rate == self.decoder.sample_rate()
                && !pcm.samples.is_empty()
                && pcm.samples.len().is_multiple_of(channels)
                && pcm.samples.len() / channels <= MAX_PACKET_FRAMES,
            "invalid WMA packet format or frame count"
        );
        ensure!(
            pcm.samples.iter().all(|x| x.is_finite() && x.abs() <= 16.),
            "invalid WMA sample"
        );
        self.samples = pcm.samples;
        self.at = 0;
        Ok(true)
    }

    fn advance(&mut self, count: usize) {
        self.at += count * usize::from(self.decoder.channels());
        self.position += count as u64;
    }
}

impl AudioSource for Source {
    fn channel_count(&self) -> Option<u16> {
        Some(self.decoder.channels())
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn frame_count(&self) -> Option<u64> {
        // ASF duration is rounded and includes encoder delay. Only EOF gives
        // an exact count of the decoded frames used by the mixer.
        self.end
    }

    fn read_position(&self) -> Option<u64> {
        Some(self.position)
    }

    fn read(&mut self, out: &mut [StereoFrame]) -> Result<usize> {
        let n = usize::from(self.decoder.channels());
        let mut written = 0;
        while written < out.len() && self.refill()? {
            let samples = &self.samples[self.at..];
            let count = (samples.len() / n).min(out.len() - written);
            for (dst, frame) in out[written..written + count]
                .iter_mut()
                .zip(samples.chunks_exact(n))
            {
                *dst = [frame[0], frame[n - 1]];
            }
            self.advance(count);
            written += count;
        }
        Ok(written)
    }

    fn seek(&mut self, frame: u64) -> Result<()> {
        ensure!(
            self.end.is_none_or(|end| frame <= end),
            "WMA seek beyond end"
        );
        if frame < self.position {
            // Packet-local seeks lose overlap and bit-reservoir history.
            // Restart the decoder and discard decoded frames up to the target.
            let fresh = decoder(self.source.clone())?;
            ensure!(
                fresh.channels() == self.decoder.channels()
                    && fresh.sample_rate() == self.sample_rate(),
                "WMA stream format changed"
            );
            self.decoder = fresh;
            self.samples.clear();
            self.at = 0;
            self.position = 0;
        }
        while self.position < frame {
            ensure!(self.refill()?, "WMA seek beyond end");
            let available = (self.samples.len() - self.at) / usize::from(self.decoder.channels());
            self.advance((frame - self.position).min(available as u64) as usize);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::{open_asset, open_memory};
    use std::io::Cursor;

    // The video crate's synthetic red frames and mono test signal.
    const SIGNAL: &[u8] = include_bytes!("../../../crysirror-video/tests/fixtures/wmv_wma.asf");

    #[test]
    fn numeric_asset_decodes_packet_tails_and_rewinds_sample_exactly() -> Result<()> {
        let mut stream = open_memory(Arc::from(SIGNAL), Some("dat"))?;
        assert_eq!(
            (stream.sample_rate(), stream.channel_count()),
            (44100, Some(1))
        );
        assert_eq!(stream.frame_count(), None);
        let mut all = Vec::new();
        let mut block = [[0.; 2]; 137];
        loop {
            let n = stream.read(&mut block)?;
            if n == 0 {
                break;
            }
            all.extend_from_slice(&block[..n]);
        }
        assert!(all.len() > 4096 && all.iter().any(|f| f[0].abs() > 0.01));
        assert!(all.iter().all(|f| f[0] == f[1]));
        assert_eq!(stream.frame_count(), Some(all.len() as u64));
        assert_eq!(stream.read(&mut block)?, 0);
        assert!(stream.seek(all.len() as u64 + 1).is_err());
        for pos in [0, 2041, 409, all.len() - block.len()] {
            stream.seek(pos as u64)?;
            assert_eq!(stream.read_position(), Some(pos as u64));
            assert_eq!(stream.read(&mut block)?, block.len());
            assert_eq!(&block[..], &all[pos..pos + block.len()]);
        }
        Ok(())
    }

    #[test]
    fn seekable_input_begins_at_the_callers_cursor() -> Result<()> {
        let mut cursor = Cursor::new([b"test".as_slice(), SIGNAL].concat());
        cursor.set_position(4);
        let mut stream = crate::decoder::open_reader(Box::new(cursor), Some("bgm"))?;
        stream.seek(17)?;
        let mut first = [[0.; 2]; 53];
        assert_eq!(stream.read(&mut first)?, first.len());
        stream.seek(17)?;
        let mut second = [[0.; 2]; 53];
        assert_eq!(stream.read(&mut second)?, second.len());
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn partial_reads_and_encoded_limits() -> Result<()> {
        struct Partial(u64);
        impl AssetReader for Partial {
            fn len(&self) -> crysirror_core::Result<u64> {
                Ok(self.0)
            }
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> crysirror_core::Result<usize> {
                let src = SIGNAL.get(offset as usize..).unwrap_or_default();
                let n = buf.len().min(src.len()).min(13);
                buf[..n].copy_from_slice(&src[..n]);
                Ok(n)
            }
        }
        let mut stream = open_asset(Arc::new(Partial(SIGNAL.len() as u64)), None)?;
        assert_eq!(stream.read(&mut [[0.; 2]; 113])?, 113);
        let error = open_asset(Arc::new(Partial(512 * 1024 * 1024 + 1)), None)
            .err()
            .unwrap();
        assert!(error.to_string().contains("size limit"));
        let mut malformed = SIGNAL.to_vec();
        malformed[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(open_memory(malformed.into(), None).is_err());
        assert!(open_memory(Arc::from(&SIGNAL[..32]), Some("wma")).is_err());
        let short = open_memory(Arc::from(&SIGNAL[..SIGNAL.len() / 2]), None)
            .err()
            .unwrap();
        assert!(short.to_string().contains("truncated ASF audio packets"));
        let no_audio = include_bytes!("../../../crysirror-video/tests/fixtures/red_blue.wmv");
        assert!(open_memory(Arc::from(no_audio.as_slice()), Some("wma")).is_err());
        Ok(())
    }
}
