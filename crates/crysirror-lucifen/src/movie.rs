// SPDX-License-Identifier: MPL-2.0
//! Movies, played by the shared media players over the whole picture.
use crate::player::{Answer, Args, Halt, Player, unhandled};
use anyhow::Result;
use crysirror_core::{
    service::{AssetReader, HostServices, MediaInfo, MediaPhase, MediaRequest, MediaSourceOptions},
};
use crysirror_tasks::Task;
use serde_json::{Value as Json, json};
use std::sync::Arc;

const PLAYER: u32 = 1;

/// The open movie.
#[derive(Default)]
pub(crate) struct Movie {
    open: Option<(String, Task<Option<Arc<dyn AssetReader>>>)>,
    source: Option<Arc<dyn AssetReader>>,
    /// Picture of the shared player once it was started.
    asset: Option<String>,
    /// Left, top, right, bottom; the size of the film at first.
    at: Option<[i32; 4]>,
    gain: f32,
}

/// Loudness of a volume of 256 steps.
fn gain(volume: i32) -> f32 {
    if volume <= 0 {
        return 0.0;
    }
    let quiet = 17.2 - f64::from(volume.min(256)) * 0.067_187_5;
    10_f64.powf(-quiet.powi(3) / 2000.0).min(1.0) as f32
}

impl Player {
    fn movie_info(&self, h: &dyn HostServices) -> Result<Option<MediaInfo>> {
        Ok(match self.movie.asset {
            Some(_) => Some(h.media_info(self.client, PLAYER)?),
            None => None,
        })
    }
    /// Starts the decoder; `rests` stays before the first picture.
    fn movie_start(&mut self, h: &mut dyn HostServices, rests: bool) -> Result<bool> {
        let Some(source) = self.movie.source.clone() else { return Ok(false) };
        if self.movie.asset.is_none() {
            let options = MediaSourceOptions { looping: false, audio: true, gain: self.movie.gain };
            let picture = h.media_reader(self.client, PLAYER, source, options)?;
            self.movie.asset = Some(picture.relative().to_owned());
            if rests {
                h.media_request(self.client, MediaRequest::Pause { id: PLAYER })?;
            }
        }
        Ok(true)
    }
    /// What the file says about itself, once it is known.
    fn movie_facts(&mut self, h: &mut dyn HostServices) -> Answer<Option<MediaInfo>> {
        if !self.movie_start(h, true)? {
            return Ok(None);
        }
        let info = self.movie_info(h)?;
        if info.is_some_and(|info| info.size.is_none() && info.phase == MediaPhase::Loading) {
            return Err(Halt::Wait);
        }
        Ok(info)
    }
    fn movie_close(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.movie.asset.is_some() {
            h.media_request(self.client, MediaRequest::Remove { id: PLAYER })?;
        }
        self.movie = Movie { gain: 1.0, open: self.movie.open.take(), ..Movie::default() };
        Ok(())
    }

    /// Native functions 0x271 to 0x284.
    pub fn movie_call(&mut self, h: &mut dyn HostServices, id: u32, a: Args) -> Answer {
        let one = a[0];
        let request = |player: &Self, h: &mut dyn HostServices, request: MediaRequest| -> Answer {
            if player.movie.asset.is_none() {
                return Ok(-1);
            }
            h.media_request(player.client, request)?;
            Ok(0)
        };
        match id {
            0x271 => {
                let name = self.text(one)?;
                if self.movie.open.as_ref().is_none_or(|(own, _)| *own != name) {
                    self.movie_close(h)?;
                    let kind = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                    if !matches!(&*kind, "mpg" | "mpeg" | "avi" | "wmv" | "asf" | "wma" | "mpv" | "dat" | "mov" | "mp4") {
                        return Ok(3);
                    }
                    self.movie.open = Some((name.clone(), self.files.open(&name)?));
                }
                let Some((_, task)) = &mut self.movie.open else { return Ok(4) };
                let Some(source) = task.poll_owner()? else { return Err(Halt::Wait) };
                self.movie.open = None;
                if source.is_none() {
                    log::warn!("Lucifen: no movie {name}");
                    return Ok(4);
                }
                self.movie.source = source;
                Ok(0)
            }
            0x272 => {
                self.movie_close(h)?;
                Ok(0)
            }
            // Whether the film fills the window; the host scales it.
            0x273 => Ok(0),
            0x274 => {
                let running = self.movie.asset.is_some();
                if !self.movie_start(h, false)? {
                    return Ok(-1);
                }
                if running {
                    h.media_request(self.client, MediaRequest::Resume { id: PLAYER })?;
                }
                Ok(0)
            }
            0x275 => {
                if request(self, h, MediaRequest::Pause { id: PLAYER })? == -1 {
                    return Ok(-1);
                }
                request(self, h, MediaRequest::Seek { id: PLAYER, position_ms: 0 })
            }
            0x276 => request(self, h, MediaRequest::Pause { id: PLAYER }),
            0x277 => request(self, h, MediaRequest::Resume { id: PLAYER }),
            0x278 => {
                if self.movie.source.is_none() {
                    return Ok(-1);
                }
                self.movie.at = Some([one, a[1], a[2], a[3]]);
                Ok(0)
            }
            0x279 => Ok(self.movie_info(h)?.map_or(0, |info| info.position_ms as i32)),
            0x27A | 0x27B => {
                let size = self.movie_facts(h)?.and_then(|info| info.size);
                Ok(size.map_or(0, |size| size[(id - 0x27A) as usize] as i32))
            }
            0x27C => {
                self.movie_start(h, true)?;
                request(self, h, MediaRequest::Seek { id: PLAYER, position_ms: one.max(0) as u64 })
            }
            0x27D => Ok(self.movie_facts(h)?.and_then(|info| info.duration_ms).unwrap_or(0) as i32),
            // 0 stopped or over, 1 paused, 2 plays.
            0x27E => Ok(match self.movie_info(h)? {
                None => 0,
                Some(info) => match info.phase {
                    MediaPhase::Loading | MediaPhase::Playing => 2 - i32::from(info.paused),
                    MediaPhase::Failed => {
                        log::warn!("Lucifen: a movie failed");
                        0
                    }
                    _ => 0,
                },
            }),
            0x27F => {
                if self.movie.source.is_none() {
                    return Ok(-1);
                }
                self.movie.gain = gain(one);
                if self.movie.asset.is_some() {
                    h.media_request(self.client, MediaRequest::SetGain { id: PLAYER, gain: self.movie.gain })?;
                }
                Ok(0)
            }
            // Only the windowed player of the original answers these.
            0x280 | 0x281 => Ok(2),
            0x282 | 0x283 if self.movie.asset.is_none() => Ok(-1),
            0x282 => {
                let rate = (one as f32 / 65536.0).clamp(0.0, 16.0);
                request(self, h, MediaRequest::SetRate { id: PLAYER, rate, preserve_pitch: false })
            }
            0x284 => Ok(0),
            _ => Err(unhandled(id)),
        }
    }

    /// The movie as engine layers over everything else.
    pub fn movie_scene(&mut self, h: &dyn HostServices, scene: &mut Vec<Json>) -> Result<()> {
        let (Some(asset), Some(info)) = (self.movie.asset.clone(), self.movie_info(h)?) else { return Ok(()) };
        let (Some(size), 1..) = (info.size, info.published_frames) else { return Ok(()) };
        let [left, top, right, bottom] = self.movie.at.unwrap_or([0, 0, size[0] as i32, size[1] as i32]);
        scene.push(json!({
            "rect": [left, top, right - left, bottom - top],
            "paint": {"kind": "image", "asset": asset},
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn volumes_rise() {
        assert_eq!(super::gain(0), 0.0);
        assert!(super::gain(256) > 0.99 && super::gain(128) < super::gain(200));
    }
}
