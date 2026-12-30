// SPDX-License-Identifier: MPL-2.0
//! 45B1F0 plays one movie at a time. 4655E0, 472260 and 472C50
//! accept an input interruption for native modes 1 and 2.
use super::*;
use crysirror_core::service::{MediaPhase, MediaRequest};

const MOVIE: u32 = 1;
const OVERLAY: u32 = 65536;

pub(super) struct Movie {
    texture: String,
    skippable: bool,
    published: bool,
}

impl Movie {
    pub fn start(h: &mut dyn HostServices, id: ClientId, path: &str, mode: i32) -> Result<Self> {
        let texture = h.media_request(
            id,
            MediaRequest::Play {
                id: MOVIE,
                asset: path.into(),
                looping: false,
                audio: true,
                gain: 1.,
            },
        )?;
        Ok(Self {
            texture: texture.relative().into(),
            skippable: matches!(mode, 1 | 2),
            published: false,
        })
    }

    pub fn update(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        [w, height]: [u32; 2],
        input: u64,
    ) -> Result<bool> {
        let info = h.media_info(id, MOVIE)?;
        ensure!(info.phase != MediaPhase::Failed, "movie decoder failed");
        if info.phase == MediaPhase::Ended {
            ensure!(
                self.published || info.published_frames > 0,
                "movie ended without a published picture"
            );
        }
        let skip = self.skippable
            && input
                & (buttons::MOUSE_LEFT | buttons::MOUSE_RIGHT | buttons::ENTER | buttons::SPACE)
                != 0;
        if skip || matches!(info.phase, MediaPhase::Stopped | MediaPhase::Ended) {
            self.release(h, id)?;
            return Ok(true);
        }
        if !self.published && info.published_frames > 0 {
            h.submit_engine(
                id,
                1,
                &serde_json::to_vec(&json!({"layers":[{"op":"put","layer":{
                    "id":OVERLAY,"order":[65536,0],"rect":[0,0,w,height],
                    "paint":{"kind":"image","asset":self.texture}
                }}]}))?,
            )?;
            self.published = true;
        }
        Ok(false)
    }

    pub fn release(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if self.published {
            h.submit_engine(
                id,
                1,
                &serde_json::to_vec(&json!({"layers":[{"op":"remove","id":OVERLAY}]}))?,
            )?;
            self.published = false;
        }
        h.media_request(id, MediaRequest::Remove { id: MOVIE })?;
        Ok(())
    }
}
