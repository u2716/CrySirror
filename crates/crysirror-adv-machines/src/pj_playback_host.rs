// SPDX-License-Identifier: MPL-2.0
//! Nonmodal LYRSADV movie layers use the normal host decoder. Decoder 1
//! remains reserved for the modal opening movie.
use super::*;
use crysirror_core::service::{MediaPhase, MediaRequest};

#[derive(Default)]
pub(super) struct Movies(BTreeMap<i32, Live>);
struct Live {
    id: u32,
    serial: u64,
    revision: u64,
    asset: String,
    frame: String,
    gain: f32,
    frames: u64,
}
impl Movies {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn retire(&mut self, remove: &mut Vec<u32>) {
        remove.extend(std::mem::take(&mut self.0).into_values().map(|v| v.id));
    }
    pub(super) fn decorate(&self, scene: &Scene, layers: &mut Layers) {
        if self.0.is_empty() {
            return;
        }
        // Reuse the ordinary sprite transform and UV publication code.
        // A media path is a lease and must not enter Scene.pictures.
        let mut visible = Scene::default();
        visible.image_offset = scene.image_offset;
        visible.shake_targets = scene.shake_targets.clone();
        for (&slot, live) in &self.0 {
            if let Some(sp) = scene.sprites.get(&slot)
                && sp.size.is_some()
                && live.frames > 0
            {
                visible.pictures.insert(slot, live.frame.clone());
                visible.sprites.insert(slot, sp.clone());
            }
        }
        let mut draw = visible.layers([1, 1]);
        for &slot in self.0.keys() {
            let id = 100002 + slot as u32;
            if let Some(layer) = draw.remove(&id) {
                layers.insert(id, layer);
            }
        }
    }
}
impl Player {
    pub(super) fn clear_pj_movies(&mut self, h: &mut dyn HostServices) -> Result<()> {
        while let Some((&slot, m)) = self.pj_movies.0.first_key_value() {
            h.media_request(self.id, MediaRequest::Remove { id: m.id })?;
            self.pj_movies.0.remove(&slot);
        }
        Ok(())
    }
    pub(super) fn sync_pj_movies(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let state = &mut self.state;
        let players = &mut state.pj.playback.objects;
        if players.is_empty() && self.pj_movies.is_empty() {
            return Ok(());
        }
        players.retain(|slot, _| {
            state.scene.sprites.contains_key(slot) && !state.scene.pictures.contains_key(slot)
        });
        let gain = state.pj.movie_gain();
        let mut removed = Vec::new();
        for (&slot, live) in &mut self.pj_movies.0 {
            if let Some(p) = state.pj.playback.objects.get_mut(&slot)
                && p.serial == live.serial
                && p.revision == live.revision
                && p.current().is_some()
            {
                let info = h.media_info(self.id, live.id)?;
                match info.phase {
                    MediaPhase::Failed | MediaPhase::Stopped => bail!(
                        "PJADV movie {} stopped or failed on layer {slot}",
                        live.asset
                    ),
                    MediaPhase::Ended => p.ended(),
                    MediaPhase::Loading | MediaPhase::Playing => {
                        if let Some([w, ht]) = info.size {
                            ensure!(
                                (1..=16384).contains(&w) && (1..=16384).contains(&ht),
                                "invalid PJADV movie size"
                            );
                            let dims = [w as i32, ht as i32];
                            let sp = state
                                .scene
                                .sprites
                                .get_mut(&slot)
                                .context("lost PJADV movie sprite")?;
                            if sp.size != Some(dims) || live.frames == 0 {
                                sp.size = Some(dims);
                                if let Some(xy) =
                                    state
                                        .pj
                                        .planes
                                        .sized(slot, dims, sp.crop, self.config.canvas)
                                {
                                    let mut pose = sp.pose;
                                    pose[..2].copy_from_slice(&xy);
                                    sp.animate(pose, 0)?;
                                }
                                state.scene.dirty = true;
                            }
                        }
                        if info.published_frames != live.frames {
                            live.frames = info.published_frames;
                            state.scene.dirty = true;
                        }
                        if gain != live.gain {
                            h.media_request(self.id, MediaRequest::SetGain { id: live.id, gain })?;
                            live.gain = gain;
                        }
                        continue;
                    }
                }
            }
            h.media_request(self.id, MediaRequest::Remove { id: live.id })?;
            removed.push(slot);
            state.scene.dirty = true;
        }
        for slot in removed {
            self.pj_movies.0.remove(&slot);
        }
        for (&slot, p) in &self.state.pj.playback.objects {
            if self.pj_movies.0.contains_key(&slot) {
                continue;
            }
            let Some(file) = p.current() else { continue };
            let asset = self.resource(h, file, &["movie", ""])?;
            let id = (2u32..1024)
                .find(|&id| !self.pj_movies.0.values().any(|v| v.id == id))
                .context("PJADV movie decoder limit")?;
            let frame = h.media_request(
                self.id,
                MediaRequest::Play {
                    id,
                    asset: asset.clone(),
                    looping: false,
                    audio: true,
                    gain,
                },
            )?;
            self.pj_movies.0.insert(
                slot,
                Live {
                    id,
                    serial: p.serial,
                    revision: p.revision,
                    asset,
                    frame: frame.relative().to_owned(),
                    gain,
                    frames: 0,
                },
            );
            self.state.scene.dirty = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pj_playback_lease_only_visible_after_frame_and_retired_on_restore() {
        let mut movies = Movies::default();
        movies.0.insert(
            7,
            Live {
                id: 4,
                serial: 1,
                revision: 0,
                asset: "intro.mvi".into(),
                frame: "lease".into(),
                gain: 1.,
                frames: 0,
            },
        );
        let mut scene = Scene::default();
        scene.set_sprite(7, 31, 42);
        scene.sprites.get_mut(&7).unwrap().size = Some([320, 240]);
        let mut layers = Layers::new();
        movies.decorate(&scene, &mut layers);
        assert!(layers.is_empty());
        movies.0.get_mut(&7).unwrap().frames = 1;
        movies.decorate(&scene, &mut layers);
        assert_eq!(layers[&100009]["paint"]["asset"], "lease");
        assert_eq!(layers[&100009]["rect"], json!([31, 42, 320, 240]));
        assert!(scene.pictures.is_empty());
        let mut removed = Vec::new();
        movies.retire(&mut removed);
        assert_eq!(removed, [4]);
        assert!(movies.is_empty());
    }
}
