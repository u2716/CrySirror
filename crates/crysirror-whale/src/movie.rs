// SPDX-License-Identifier: MPL-2.0
//! Films and moving pictures as the pictures of sprites. When one is over its
//! last picture stays.
use crate::{
    clip,
    files::{Answer, Halt},
    flow::Args,
    sound::Sounds,
    stage::{Body, number},
    value::decode,
    world::World,
};
use anyhow::{Context, Result};
use crysirror_core::{
    service::{AssetReader, HostServices, MediaPhase, MediaRequest, MediaSourceOptions, MemoryAssetReader},
    state::ClientId,
};
use serde_json::Value as Json;
use std::{collections::BTreeMap, sync::Arc};

pub(crate) struct Film {
    name: Vec<u8>,
    /// Times it is played; none is without end.
    count: i32,
    /// Pictures in a second instead of those the file has.
    rate: i32,
    begin: u64,
    id: u32,
    asset: Option<String>,
    size: Option<[i32; 2]>,
    failed: bool,
    /// The command that began it is not done.
    awaited: bool,
    pub over: bool,
    pub position: u64,
    pub duration: u64,
    frames: u64,
    sent: f32,
    paused: bool,
}

/// All films, by their sprites.
#[derive(Default)]
pub(crate) struct Films {
    pub list: BTreeMap<i32, Film>,
    closed: Vec<(u32, String)>,
    halted: Vec<u32>,
    seek: Option<(i32, u64)>,
    /// Pictures of films held still for a scene drawn as a whole.
    stills: BTreeMap<String, String>,
    stale: Vec<String>,
}

impl Films {
    /// The one whose sound is channel 0.
    pub fn first(&self) -> Option<&Film> {
        self.list.values().find(|film| !film.over && !film.failed)
    }
    pub fn close(&mut self, n: i32) {
        if let Some(film) = self.list.remove(&n)
            && let Some(asset) = film.asset
        {
            self.closed.push((film.id, asset));
        }
    }
    pub fn close_all(&mut self) {
        let all: Vec<i32> = self.list.keys().copied().collect();
        all.into_iter().for_each(|n| self.close(n));
    }
    /// A number no film has, not even one that is still to be let go.
    fn unused(&self) -> u32 {
        let used = |id: &u32| self.list.values().any(|film| film.id == *id) || self.closed.iter().any(|(own, _)| own == id);
        (1..).find(|id| !used(id)).unwrap_or(0)
    }
    /// Ends one; its last picture stays.
    pub fn stop(&mut self, n: i32) {
        if let Some(film) = self.list.get_mut(&n).filter(|film| !film.over) {
            film.over = true;
            self.halted.push(film.id);
        }
    }
    pub fn seek(&mut self, to: u64) {
        self.seek = self.list.iter().find(|(_, film)| !film.over).map(|(n, _)| (*n, to));
    }
    pub fn pause(&mut self, on: bool) {
        self.list.values_mut().for_each(|film| film.paused = on);
    }
    pub fn running(&self, n: i32) -> bool {
        self.list.get(&n).is_some_and(|film| !film.over && !film.failed)
    }

    fn freeze(&mut self, layers: &mut Json, mut publish: impl FnMut(u32) -> Result<Option<String>>) -> Result<()> {
        // A scene commit can close a sprite before the transition draws its old scene.
        // The host still owns that film until drop_films runs after submission.
        let sources = self.list.values().filter_map(|film| Some((film.id, film.asset.as_deref()?)))
            .chain(self.closed.iter().map(|(id, asset)| (*id, asset.as_str())));
        for (id, asset) in sources {
            if !self.stills.contains_key(asset) && within(layers, asset, false)
                && let Some(still) = publish(id)?
            {
                self.stills.insert(asset.to_owned(), still);
            }
        }
        replace(layers, &self.stills, false);
        Ok(())
    }
}

impl World {
    /// sprite, file, layer, times, how it is read, pictures a second, delay.
    pub fn play_film(&mut self, args: &Args) -> Answer {
        let n = number(args.int(1)?)?;
        let name = args.text(2)?;
        if self.modes.jump != 0 {
            self.stage.show(n, Body::Empty([1; 2]), args.int(3)?, 0, &name)?;
            self.note_film(n, args)?;
            return Ok(());
        }
        let begun = self.films.list.get(&n).is_some_and(|film| film.awaited && film.name == name);
        if !begun {
            self.films.close(n);
            let id = self.films.unused();
            let film = Film {
                name: name.clone(),
                count: args.int(4)?,
                rate: args.int(6)?,
                begin: self.now + args.int(7)?.max(0) as u64,
                id,
                asset: None,
                size: None,
                failed: false,
                awaited: true,
                over: false,
                position: 0,
                duration: 0,
                frames: 0,
                sent: -1.0,
                paused: false,
            };
            self.films.list.insert(n, film);
            return Err(Halt::Wait);
        }
        let Some(film) = self.films.list.get_mut(&n) else { return Ok(()) };
        if film.failed {
            self.films.close(n);
            self.stage.doom(n);
            return Ok(());
        }
        let (Some(size), Some(asset)) = (film.size, film.asset.clone()) else { return Err(Halt::Wait) };
        film.awaited = false;
        let shown = film.frames > 0;
        self.stage.show(n, Body::Film { asset, pixels: size, shown }, args.int(3)?, 0, &name)?;
        self.note_film(n, args)?;
        Ok(())
    }
    fn note_film(&mut self, n: i32, args: &Args) -> Result<()> {
        if let Some(own) = self.stage.sprites.get_mut(&n) {
            own.film = Some([args.int(4)?, args.int(5)?, args.int(6)?]);
        }
        Ok(())
    }
    pub fn poll_films(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        for id in std::mem::take(&mut self.films.halted) {
            h.media_request(client, MediaRequest::Pause { id })?;
        }
        let gain = (self.sounds.own(0) * Sounds::level(&self.settings, 0)) as f32;
        let seek = self.films.seek.take();
        for (n, film) in &mut self.films.list {
            if film.failed {
                continue;
            }
            if film.asset.is_none() {
                if self.now < film.begin {
                    continue;
                }
                let name = decode(&film.name);
                let Some((_, reader)) = self.files.names.open(&name)? else {
                    log::warn!("Whale: no film {name}");
                    film.failed = true;
                    continue;
                };
                let mut head = [0; 4];
                let reader = if reader.read_at(0, &mut head)? == 4 && head == *clip::SIGNATURE {
                    let bytes = match self.files.bytes(&film.name) {
                        Err(Halt::Fail(error)) => return Err(error),
                        Err(Halt::Wait) | Ok(None) => continue,
                        Ok(Some(bytes)) => bytes,
                    };
                    let own = clip::avi(&bytes).with_context(|| name.clone())?;
                    Arc::new(MemoryAssetReader(own.into())) as Arc<dyn AssetReader>
                } else {
                    reader
                };
                let options = MediaSourceOptions { looping: film.count == 0, audio: true, gain };
                film.sent = gain;
                match h.media_reader(client, film.id, reader, options) {
                    Ok(path) => film.asset = Some(path.relative().to_owned()),
                    Err(error) => {
                        log::warn!("Whale: film {name}: {error}");
                        film.failed = true;
                        continue;
                    }
                }
            }
            let info = h.media_info(client, film.id)?;
            film.size = info.size.map(|size| size.map(|n| n as i32));
            (film.position, film.duration, film.frames) =
                (info.position_ms, info.duration_ms.unwrap_or(0), info.published_frames);
            match info.phase {
                MediaPhase::Failed => {
                    log::warn!("Whale: film {} cannot be played", decode(&film.name));
                    film.failed = true;
                }
                MediaPhase::Ended if film.count > 1 => {
                    film.count -= 1;
                    h.media_request(client, MediaRequest::Seek { id: film.id, position_ms: 0 })?;
                }
                MediaPhase::Ended | MediaPhase::Stopped => film.over = true,
                _ => {}
            }
            if film.over || film.failed {
                continue;
            }
            if gain != film.sent {
                film.sent = gain;
                h.media_request(client, MediaRequest::SetGain { id: film.id, gain })?;
            }
            if film.rate > 0 && info.frame_ms > 0 {
                let rate = film.rate as f32 * info.frame_ms as f32 / 1000.0;
                film.rate = 0;
                h.media_request(client, MediaRequest::SetRate { id: film.id, rate: rate.clamp(0.0, 16.0), preserve_pitch: false })?;
            }
            if film.paused != info.paused {
                let id = film.id;
                h.media_request(client, if film.paused { MediaRequest::Pause { id } } else { MediaRequest::Resume { id } })?;
            }
            if let Some((_, position_ms)) = seek.filter(|(own, _)| own == n) {
                h.media_request(client, MediaRequest::Seek { id: film.id, position_ms })?;
            }
            if film.frames > 0 {
                self.stage.film_shows(*n);
            }
        }
        Ok(())
    }

    /// Lets closed films go that nothing on the screen shows any more.
    pub fn drop_films(&mut self, h: &mut dyn HostServices, client: ClientId, shown: &[Json]) -> Result<()> {
        for (id, asset) in std::mem::take(&mut self.films.closed) {
            if self.stage.has_film(&asset) || shown.iter().any(|layer| within(layer, &asset, true)) {
                h.media_request(client, MediaRequest::Pause { id })?;
                self.films.closed.push((id, asset));
            } else {
                h.media_request(client, MediaRequest::Remove { id })?;
            }
        }
        Ok(())
    }

    // Drawings of whole scenes cannot follow a film; they get its picture.

    pub fn hold_films(&mut self, h: &mut dyn HostServices, client: ClientId, layers: &mut Json) -> Result<()> {
        self.films.freeze(layers, |id| {
            let Some(frame) = h.media_frame(client, id)? else { return Ok(None) };
            let still = h.publish_image_resource(client, 1, frame.as_image(client))?;
            Ok(Some(still.path.relative().to_owned()))
        })
    }
    /// Lets the pictures go once no such drawing is there.
    pub fn free_films(&mut self, h: &mut dyn HostServices, client: ClientId) -> Result<()> {
        for asset in std::mem::take(&mut self.films.stale) {
            h.release_image_resource(client, &asset)?;
        }
        self.films.stale.extend(std::mem::take(&mut self.films.stills).into_values());
        Ok(())
    }
}

fn drawing(map: &serde_json::Map<String, Json>) -> bool {
    map.get("kind").is_some_and(|kind| kind == "snapshot")
}
fn within(value: &Json, asset: &str, inside: bool) -> bool {
    match value {
        Json::String(text) => inside && text == asset,
        Json::Array(list) => list.iter().any(|one| within(one, asset, inside)),
        Json::Object(map) => map.values().any(|one| within(one, asset, inside || drawing(map))),
        _ => false,
    }
}
fn replace(value: &mut Json, names: &BTreeMap<String, String>, inside: bool) {
    match value {
        Json::String(text) if inside => {
            if let Some(asset) = names.get(text) {
                asset.clone_into(text);
            }
        }
        Json::Array(list) => list.iter_mut().for_each(|one| replace(one, names, inside)),
        Json::Object(map) => {
            let inside = inside || drawing(map);
            map.values_mut().for_each(|one| replace(one, names, inside));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transition_keeps_a_closed_films_last_picture() -> Result<()> {
        let surface = "__surface/1895825409";
        let mut films = Films::default();
        films.closed.push((1, surface.to_owned()));
        let scene = json!([
            {"paint": {"kind": "image", "asset": surface}},
            {"paint": {"kind": "snapshot", "layers": [
                {"paint": {"kind": "image", "asset": surface}}
            ]}}
        ]);
        let mut first = scene.clone();
        films.freeze(&mut first, |id| {
            assert_eq!(id, 1);
            Ok(Some("still".to_owned()))
        })?;
        assert_eq!(first[0]["paint"]["asset"], surface);
        assert_eq!(first[1]["paint"]["layers"][0]["paint"]["asset"], "still");

        // Each frame rebuilds the old scene, even after the host removes the film.
        films.closed.clear();
        let mut next = scene;
        films.freeze(&mut next, |_| panic!("published the same picture twice"))?;
        assert_eq!(next, first);
        Ok(())
    }
}
