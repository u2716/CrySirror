// SPDX-License-Identifier: MPL-2.0
//! The later PCM route selects a resource first, then resolves the two
//! independent playback ranges once the worker has opened that resource.
use super::*;
use crysirror_core::service::EncodedAudio;
use crysirror_resource::PcmWave;
use std::ops::Range;

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(crate) struct Regions {
    first: [u32; 2],
    repeat: [u32; 2],
}

pub(crate) struct Track {
    pub source: EncodedAudio,
    pub intro: Option<EncodedAudio>,
    pub start_frame: u64,
    pub loop_start: u64,
    pub loop_end: Option<u64>,
}
impl Track {
    pub(crate) fn whole(bytes: Arc<[u8]>) -> Self {
        Self {
            source: EncodedAudio {
                bytes,
                frame_limit: None,
            },
            intro: None,
            start_frame: 0,
            loop_start: 0,
            loop_end: None,
        }
    }
}
impl Regions {
    // 53DBB0 uses millisecond offsets in PCM bytes. Stop at a
    // whole sample frame when that byte position is unaligned.
    fn span([start, length]: [u32; 2], wav: &PcmWave<'_>) -> Range<u64> {
        let frames = |ms| u64::from(ms) * u64::from(wav.sample_rate()) / 1000;
        let total = wav.frames();
        let start = frames(start);
        let start = if start < total { start } else { 0 };
        let len = frames(length);
        let end = if len == 0 || len > total - start {
            total
        } else {
            start + len
        };
        start..end
    }
    pub(crate) fn prepare(self, bytes: Arc<[u8]>, looping: bool) -> Result<Track> {
        if self == Self::default() {
            return Ok(Track::whole(bytes));
        }
        let Some(wav) = PcmWave::parse(&bytes)? else {
            return Ok(Track::whole(bytes));
        };
        let first = Self::span(self.first, &wav);
        let repeat = Self::span(self.repeat, &wav);
        // The ordinary case has a common endpoint, so the shared mixer
        // can play both passes from a single allocation and decoder.
        if looping && first.end == repeat.end {
            let mut track = Track::whole(bytes);
            track.start_frame = first.start;
            track.loop_start = repeat.start;
            track.loop_end = Some(repeat.end);
            return Ok(track);
        }
        let clip = |r: Range<u64>| -> Result<Arc<[u8]>> {
            if r == (0..wav.frames()) {
                Ok(bytes.clone())
            } else {
                Ok(wav.encode_frames(r)?.into())
            }
        };
        if !looping {
            return Ok(Track::whole(clip(first)?));
        }
        let mut track = Track::whole(clip(repeat)?);
        track.intro = Some(EncodedAudio {
            bytes: clip(first)?,
            frame_limit: None,
        });
        Ok(track)
    }
}

impl Catalog {
    // 443ED0 reads the two packed lists following the 80-byte records.
    // The second list starts at track two. Entries can be packed append IDs.
    pub(crate) fn track_resource(&self, track: u32) -> Result<u32> {
        let data = &self.bytes[self.records + self.count as usize * 80..];
        let len = word(data, 0)? as usize;
        let block = data
            .get(4..)
            .and_then(|b| b.get(..len))
            .context("short BGM table")?;
        let first = word(block, 0)?;
        ensure!(first == 0, "unsupported AGE primary music route");
        let count = word(block, 4)?;
        ensure!(
            8 + 4 * u64::from(count) == len as u64,
            "invalid AGE BGM track count"
        );
        let index = track
            .checked_sub(2)
            .filter(|i| *i < count)
            .context("AGE BGM track out of range")?;
        word(block, 8 + index as usize * 4)
    }
}

impl Music {
    pub(crate) fn packed_resource(&self, lists: &SoundLists, track: u32) -> Result<Option<u32>> {
        if !self.use_table || track >> 24 == 0 {
            return Ok(None);
        }
        let list = (track >> 24) as i32;
        let index = (track & 0xffffff)
            .checked_sub(1)
            .context("reserved AGE sound list entry")?;
        let file = lists
            .entries
            .get(&list)
            .and_then(|v| v.get(index as usize))
            .copied()
            .filter(|f| *f != 0)
            .context("unassigned AGE sound list entry")?;
        Ok(Some(file as u32))
    }
}

impl Script {
    pub(super) fn range_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        ensure!(
            self.xaudio_tracks(),
            "AGE PCM range unavailable on this revision"
        );
        let span = [self.num(s, a[0])? as u32, self.num(s, a[1])? as u32];
        match op {
            0x35c => s.age.music.next.first = span,
            0x35d => {
                // 465450 accepts -1..254. The play call itself always
                // replaces the count with its own loop flag.
                let count = self.num(s, a[2])?;
                if (-1..255).contains(&count) {
                    s.age.music.loop_count = count;
                }
                s.age.music.next.repeat = span;
            }
            _ => bail!("invalid AGE playback region"),
        }
        Ok(Output::Continue)
    }
    pub(crate) fn xaudio_tracks(&self) -> bool {
        matches!(
            &self.bytes[..7],
            b"SYS4472" | b"SYS4482" | b"SYS4485" | b"SYS5502"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pcm() -> Arc<[u8]> {
        crysirror_resource::WaveSpec {
            sample_rate: 1000,
            ..Default::default()
        }
        .encode(&(0..40).collect::<Vec<u8>>())
        .unwrap()
        .into()
    }
    #[test]
    fn regions_are_latched_by_play_and_keep_does_not_rearm() -> Result<()> {
        let code = [
            0x35c, 0, 2, 0, 12, 0x35d, 0, 8, 0, 6, 0, 25, 0xb7, 0, 3, 0x35c, 0, 4, 0, 1, 0xbf, 0,
            3, 0xb9, 0, 3,
        ];
        let n = code.len() as u32;
        let mut bytes = b"SYS4472 ".to_vec();
        for word in [8, 0, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(code)
        {
            bytes.extend(word.to_le_bytes());
        }
        let script = Script::new(bytes)?;
        let mut s = State::default();
        for _ in 0..2 {
            script.step(&mut s)?;
        }
        assert_eq!(s.age.music.loop_count, 25);
        assert!(matches!(script.step(&mut s)?, Output::Music(true)));
        assert_eq!(s.age.music.loop_count, -1);
        script.step(&mut s)?;
        assert!(matches!(script.step(&mut s)?, Output::Music(false)));
        let saved: Music = serde_json::from_slice(&serde_json::to_vec(&s.age.music)?)?;
        let bytes = pcm();
        let track = saved.current.prepare(bytes.clone(), true)?;
        assert!(Arc::ptr_eq(&bytes, &track.source.bytes));
        assert_eq!(
            (track.start_frame, track.loop_start, track.loop_end),
            (2, 8, Some(14))
        );
        assert!(matches!(script.step(&mut s)?, Output::Music(true)));
        let once = s.age.music.current.prepare(bytes, false)?;
        assert_eq!(s.age.music.loop_count, 0);
        assert!(once.intro.is_none());
        assert!(once.source.bytes.ends_with(&[8, 9]));
        assert_eq!(PcmWave::parse(&once.source.bytes)?.unwrap().frames(), 1);
        Ok(())
    }
    #[test]
    fn disjoint_loop_starts_after_intro_and_non_pcm_passes_through() -> Result<()> {
        let ranges = Regions {
            first: [5, 3],
            repeat: [10, 4],
        };
        let track = ranges.prepare(pcm(), true)?;
        assert!(
            track
                .intro
                .unwrap()
                .bytes
                .ends_with(&(10..16).collect::<Vec<u8>>())
        );
        assert!(track.source.bytes.ends_with(&(20..28).collect::<Vec<u8>>()));
        let compressed: Arc<[u8]> = Arc::from(&b"RIFF\x04\0\0\0XWMA"[..]);
        assert!(Arc::ptr_eq(
            &compressed,
            &ranges.prepare(compressed.clone(), true)?.source.bytes
        ));
        let full = Regions {
            first: [50, 0],
            repeat: [90, 30],
        }
        .prepare(pcm(), true)?;
        assert_eq!(
            (full.start_frame, full.loop_start, full.loop_end),
            (0, 0, Some(20))
        );
        Ok(())
    }
    #[test]
    fn second_catalog_table_and_sound_list_use_different_indices() -> Result<()> {
        let mut catalog = Catalog {
            count: 0,
            records: 0,
            bytes: vec![],
            archives: 0,
            appends: Default::default(),
            opened: Default::default(),
            save_header: vec![],
        };
        for v in [16u32, 0, 2, 198, 0x01000002] {
            catalog.bytes.extend(v.to_le_bytes());
        }
        assert_eq!(catalog.track_resource(2)?, 198);
        assert_eq!(catalog.track_resource(3)?, 0x01000002);
        assert!(catalog.track_resource(1).is_err());
        catalog.bytes.pop();
        assert!(catalog.track_resource(3).is_err());
        let mut lists = SoundLists::default();
        lists.reset(3);
        let key = lists.add(3, 89)? as u32;
        let music = Music {
            use_table: true,
            ..Default::default()
        };
        assert_eq!(music.packed_resource(&lists, key)?, Some(89));
        assert!(music.packed_resource(&lists, key + 1).is_err());
        Ok(())
    }
}
