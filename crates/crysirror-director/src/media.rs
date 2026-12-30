// SPDX-License-Identifier: MPL-2.0
//! Decode Sound Manager buffers during preparation; the host owns playback.
use super::*;
use crysirror_core::service::{AudioRequest, MediaRequest, PcmAudio};
use movie::{long, slice, word};

pub struct Sound {
    pub pcm: PcmAudio,
    pub looping: bool,
}

pub fn sound(b: &[u8], budget: &mut usize) -> Result<Sound> {
    let start = match word(b, 0)? {
        1 => 4 + 6 * usize::from(word(b, 2)?),
        2 => 4,
        format => bail!("unsupported Sound Manager format {format}"),
    };
    let commands = slice(b, start + 2, 8 * usize::from(word(b, start)?))?;
    let mut header = None;
    for cmd in commands.chunks_exact(8) {
        match word(cmd, 0)? {
            0x8050 | 0x8051 => {
                ensure!(header.is_none(), "multiple sound buffers");
                header = Some(long(cmd, 4)?)
            }
            0 => {}
            code => bail!("unsupported sound command {code:#06x}"),
        }
    }
    let pos = header.context("missing Sound Manager buffer")?;
    ensure!(
        pos >= start + 2 + commands.len(),
        "sound header overlaps commands"
    );
    let hdr = slice(b, pos, 22)?;
    let rate = long(hdr, 8)?.div_ceil(65536) as u32;
    let (channels, count, bits, offset) = match hdr[20] {
        0 => (1, long(hdr, 4)?, 8, 22),
        0xff => (long(hdr, 4)?, long(b, pos + 22)?, word(b, pos + 48)?, 64),
        code => bail!("unsupported compressed snd encoding {code:#x}"),
    };
    ensure!(
        matches!(channels, 1 | 2) && matches!(bits, 8 | 16) && count > 0 && count <= *budget / 8,
        "invalid snd layout or PCM budget"
    );
    let start = long(hdr, 12)?;
    let end = long(hdr, 16)?;
    let looping = end > start.saturating_add(1);
    ensure!(
        !looping || (start == 0 && end == count),
        "partial sound loop {start}..{end}"
    );
    let bytes = usize::from(bits / 8);
    let data = slice(b, pos + offset, channels * count * bytes)?;
    let frames = data
        .chunks_exact(channels * bytes)
        .map(|row| {
            let value = |i| {
                if bits == 8 {
                    (f32::from(row[i]) - 128.) / 128.
                } else {
                    f32::from(i16::from_be_bytes([row[i], row[i + 1]])) / 32768.
                }
            };
            [value(0), value((channels - 1) * bytes)]
        })
        .collect();
    *budget -= count * 8;
    Ok(Sound {
        pcm: PcmAudio::new(rate, frames)?,
        looping,
    })
}

pub(crate) fn string(info: &[u8], index: usize) -> Result<String> {
    let table = long(info, 0)?;
    let n = word(info, table)? as usize;
    ensure!(index < n, "missing linked cast field {index}");
    let p = table + 2;
    let first = long(info, p + 4 * index)?;
    let last = long(info, p + 4 * (index + 1))?;
    let raw = slice(
        info,
        p + 4 * (n + 1) + first,
        last.checked_sub(first).context("cast offsets")?,
    )?;
    if raw.is_empty() {
        return Ok(String::new());
    }
    Ok(lingo::decode(slice(raw, 1, raw[0] as usize)?))
}
pub fn linked_path(member: &[u8]) -> Result<String> {
    let info = slice(member, 6 + word(member, 0)? as usize, long(member, 2)?)?;
    let dir = string(info, 2)?;
    let leaf = string(info, 3)?;
    ensure!(
        !leaf.is_empty()
            && !leaf.contains(['/', ':', '\\'])
            && !dir.starts_with(['/', '\\'])
            && !dir.contains("::")
            && !dir.contains(":\\")
            && !dir.contains(":/"),
        "unsafe Director media link"
    );
    let mut path = dir
        .strip_prefix(':')
        .unwrap_or(&dir)
        .replace([':', '\\'], "/");
    if !path.is_empty() && !path.ends_with('/') {
        path.push('/')
    }
    path.push_str(&leaf);
    let asset = VfsPath::new(Mount::Asset, &path)?;
    Ok(asset.relative().into())
}

/// Logical cursors only. Client handles and decoder surfaces never cross saves.
#[derive(Default, Serialize, Deserialize)]
pub struct Positions {
    // A one-shot can outlive its Score cue. A cursor at EOF must not replay it.
    audio: [Option<(u16, u64)>; 2],
    video: BTreeMap<u16, (u16, u64)>,
}
impl Positions {
    pub fn valid(&self, m: &Movie) -> bool {
        self.audio.iter().flatten().all(|(id, pos)| {
            m.sounds
                .get(id)
                .is_some_and(|s| *pos <= s.pcm.frame_count() as u64)
        }) && self.video.len() <= 1024
            && self.video.iter().all(|(&ch, (id, pos))| {
                (1..=1024).contains(&ch) && m.videos.contains_key(id) && *pos <= 86_400_000
            })
    }
}
struct Video {
    member: u16,
    id: u32,
    surface: String,
}
#[derive(Default)]
pub struct Tracks {
    sounds: [u16; 2],
    playing: [Option<(u16, u32)>; 2],
    videos: BTreeMap<u16, Video>,
}
impl Tracks {
    pub fn stop(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        for (_, channel) in self.playing.iter().flatten() {
            h.submit_audio(
                client,
                AudioRequest::Stop {
                    channel: *channel,
                    fade_ms: 0.,
                },
            )?;
        }
        for video in self.videos.values() {
            // A full host restore may already have released the decoder.
            if !matches!(h.media_info(client, video.id), Err(Error::NotFound)) {
                h.media_request(client, MediaRequest::Remove { id: video.id })?;
            }
        }
        *self = Self::default();
        Ok(())
    }
    pub fn observe(
        &self,
        m: &Movie,
        pos: &mut Positions,
        h: &dyn HostServices,
        client: ClientId,
    ) -> Result<()> {
        for (slot, voice) in self.playing.iter().enumerate() {
            let Some((member, channel)) = *voice else {
                // An already completed cue stays completed through repeated
                // restores until its Score channel changes.
                if self.sounds[slot] == 0 {
                    pos.audio[slot] = None;
                }
                continue;
            };
            let len = m.sounds[&member].pcm.frame_count() as u64;
            let previous = pos.audio[slot]
                .filter(|(id, _)| *id == member)
                .map_or(0, |(_, v)| v);
            let frame = match h.audio_info(client, channel)? {
                Some(info) if info.source_playing => info.position_frames.min(len),
                Some(_) => len,
                None if previous != 0 => len,
                None => 0,
            };
            pos.audio[slot] = Some((member, frame));
        }
        pos.video.clear();
        for (&ch, v) in &self.videos {
            let info = h.media_info(client, v.id)?;
            pos.video.insert(ch, (v.member, info.position_ms));
        }
        Ok(())
    }
    pub fn sync(
        &mut self,
        m: &Movie,
        state: &State,
        h: &mut dyn HostServices,
        client: ClientId,
        reset: bool,
        depth: u32,
    ) -> Result<()> {
        let f = &m.frames[state.frame];
        for (slot, &cue) in f.sounds.iter().enumerate() {
            let prev = self.sounds[slot];
            if cue == prev && !reset {
                continue;
            }
            let channel = depth * 2 + slot as u32 + 1;
            let saved = state.media.audio[slot]
                .filter(|&(id, _)| reset && (cue == id || (cue == 0 && !m.sounds[&id].looping)));
            let (member, start) = saved.unwrap_or((cue, 0));
            self.sounds[slot] = cue;
            if member == 0 {
                if prev != 0 && m.sounds[&prev].looping {
                    h.submit_audio(
                        client,
                        AudioRequest::Stop {
                            channel,
                            fade_ms: 0.,
                        },
                    )?;
                    self.playing[slot] = None;
                }
                continue;
            }
            let sound = m
                .sounds
                .get(&member)
                .with_context(|| format!("missing sound member {member}"))?;
            if !sound.looping && start == sound.pcm.frame_count() as u64 {
                continue;
            }
            h.submit_audio(
                client,
                AudioRequest::PlayPcm {
                    channel,
                    source: sound.pcm.clone(),
                    parameters: crysirror_core::service::AudioParameters {
                        looping: sound.looping,
                        start_frame: Some(start % sound.pcm.frame_count() as u64),
                        ..Default::default()
                    },
                },
            )?;
            self.playing[slot] = Some((member, channel));
        }
        let mut active = BTreeMap::new();
        for sprite in state.sprites(m).values() {
            if sprite.kind == 16
                && let Some(path) = m.videos.get(&sprite.member)
                && state.rect(sprite).is_some()
                && !state
                    .overrides
                    .get(&sprite.channel)
                    .is_some_and(|v| v.kind == Some(0))
            {
                active.insert(sprite.channel, (sprite.member, path));
            }
        }
        for (&ch, v) in &self.videos {
            if active.get(&ch).is_none_or(|(id, _)| *id != v.member) {
                h.media_request(client, MediaRequest::Remove { id: v.id })?;
            }
        }
        self.videos
            .retain(|ch, v| active.get(ch).is_some_and(|(id, _)| *id == v.member));
        // Host media IDs are below 1024. Interleave independent depth slots
        // instead of assuming a Director channel number is a host ID.
        let mut free = (depth..1024u32).step_by(nested::MAX_DEPTH + 1);
        for (ch, (member, path)) in active {
            if self.videos.contains_key(&ch) {
                continue;
            }
            let id = free
                .find(|&n| !self.videos.values().any(|v| v.id == n))
                .context("Director media ID budget")?;
            let surface = h.media_request(
                client,
                MediaRequest::Play {
                    id,
                    asset: path.clone(),
                    looping: false,
                    audio: true,
                    gain: 1.,
                },
            )?;
            if reset
                && let Some(&(saved, position_ms)) = state.media.video.get(&ch)
                && saved == member
                && position_ms != 0
            {
                h.media_request(client, MediaRequest::Seek { id, position_ms })?;
            }
            self.videos.insert(
                ch,
                Video {
                    member,
                    id,
                    surface: surface.relative().to_owned(),
                },
            );
        }
        Ok(())
    }
    pub fn surface(&self, channel: u16) -> Option<&str> {
        self.videos.get(&channel).map(|v| v.surface.as_str())
    }
}
