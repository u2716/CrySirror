// SPDX-License-Identifier: MPL-2.0
//! Pictures and sounds of the archives. A worker reads and decodes them.
use crate::{
    model::{Code, Figure, Object, Picture as Packed},
    sound, vars::Slot,
    world::World,
};
use anyhow::{Context, Result, bail};
use crysirror_core::{service::HostServices, state::ClientId};
use crysirror_image::rip;
use crysirror_runtime::classic::sheet::{Bin, Picture, Pixels};
use crysirror_tasks::{Task, TaskPool};
use std::{collections::BTreeMap, sync::Arc};

/// Why a step cannot finish now.
pub(crate) enum Halt {
    /// Something is being read; the step starts over then.
    Wait,
    Fail(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Halt {
    fn from(error: E) -> Self {
        Self::Fail(error.into())
    }
}
pub(crate) type Answer<T = ()> = std::result::Result<T, Halt>;

/// Bytes of pixels that stay while nothing shows them.
const KEPT: usize = 192 << 20;

/// A picture of the game: the part that has pixels, and where in the whole
/// picture it lies.
#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub size: [i32; 2],
    pub at: [i32; 2],
    pub picture: Arc<Picture>,
    pub facts: Facts,
}

/// What a picture is in a room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Facts {
    /// Width and height there, and the point that lies where it is put.
    pub place: [f32; 2],
    pub anchor: [f32; 2],
    pub scale: f32,
    pub motion: Motion,
}

/// What a face does at a moment.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Life {
    /// The step that its mouth is at while it speaks.
    pub talks: Option<u32>,
    pub wink: Option<Wink>,
}
/// Eyes that close because a script wants it.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Wink {
    pub since: u64,
    /// How long they stay closed, or nothing for as long as the face is there.
    pub hold: Option<u32>,
    /// After what time they close once more.
    pub again: u32,
}

/// How the pictures of a figure follow each other. Those of eyes and mouths
/// come after the one at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Motion {
    Still,
    /// So many without end, each for a time.
    Loop(u32, u32),
    Eyes(u32),
    Mouth(u32),
}
impl Motion {
    fn of(own: &Figure) -> Self {
        let count = own.frames.len() as u32;
        match own.frames.last().map(|part| part.kind) {
            _ if count < 2 => Self::Still,
            Some(1) => Self::Eyes(count - 1),
            Some(2) => Self::Mouth(count - 1),
            _ => Self::Loop(count, if own.time == 0 { 30 } else { own.time.into() }),
        }
    }
    /// The picture to show at a moment, as it speaks and winks.
    pub fn at(self, now: u64, life: Life) -> u32 {
        match self {
            Self::Still => 0,
            Self::Loop(count, time) => (now / u64::from(time) % u64::from(count)) as u32,
            Self::Eyes(count) => {
                // They close every 2.5 to 7.7 seconds, twice as often while
                // the mouth speaks, and now and then two times in a row.
                if let Some(wink) = life.wink {
                    let past = now.saturating_sub(wink.since);
                    let (long, held) = (u64::from(count) * 32, u64::from(wink.hold.unwrap_or(0)));
                    if wink.hold.is_none() && past >= long {
                        return count;
                    }
                    if past < long + held {
                        return ((past / 32) as u32 + 1).min(count);
                    }
                    let again = past.wrapping_sub(long + held + u64::from(wink.again));
                    if wink.again > 0 && again < long {
                        return (again / 32) as u32 + 1;
                    }
                }
                let round = if life.talks.is_some() { 2550 } else { 5100 };
                let chance = (now / round).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
                let past = (now % round).wrapping_sub(chance % (round / 2));
                let long = u64::from(count) * 32;
                let past = if chance >> 20 & 1 == 1 && past >= long + 80 { past - long - 80 } else { past };
                if past < long { (past / 32) as u32 + 1 } else { 0 }
            }
            Self::Mouth(count) => {
                // Up, down and up again, and closed in between.
                let all = count + 1;
                let step = life.talks.unwrap_or(0) % (3 * all);
                if step >= 2 * all { step - 2 * all } else if step >= all { 2 * all - step - 1 } else { step }
            }
        }
    }
}
impl Facts {
    pub fn flat(size: [i32; 2]) -> Self {
        let place = size.map(|n| n as f32);
        Self { place, anchor: place.map(|n| n / 2.0), scale: 1.0, motion: Motion::Still }
    }
}

pub(crate) struct Surface {
    pub size: [i32; 2],
    pub at: [i32; 2],
    pub part: [u32; 2],
    pub rgba: Vec<u8>,
    pub facts: Facts,
}
/// Stands between the name of a figure and the number of its picture.
const FRAME: char = '\u{1}';
/// The mark that tells which point of a figure stands on the ground.
const ANCHOR: u32 = 0x4B23_5EA8;

/// Decodes a packed picture. A mask becomes gray.
pub(crate) fn decode(own: &Packed) -> Result<Surface> {
    let [x, y, w, h] = own.part.map(u32::from);
    let mut rgba = match own.code {
        Code::Mask => rip::mask(&own.data, w, h)?.into_iter().flat_map(|p| [p, p, p, 255]).collect(),
        Code::Opaque(method) => rip::opaque(&own.data, w, h, method)?,
        Code::Transparent => rip::transparent(&own.data, w, h)?,
        Code::Predicted(info, false) => rip::predicted(&own.data, w, h, rip::Packing::parse(info)?)?,
        Code::Predicted(info, true) => rip::predicted_transparent(&own.data, w, h, rip::Packing::parse(info)?)?,
        Code::Followed(packing, through) => {
            let packing = rip::Following::parse(packing)?;
            if through { rip::followed_transparent(&own.data, w, h, packing, None)? } else { rip::followed(&own.data, w, h, packing)? }
        }
        Code::Blocks([_, depth @ ..], long) => rip::blocks::whole(&own.data, w, h, rip::blocks::Blocks { depth, long })?,
        Code::Gray => own.data.iter().flat_map(|p| [*p, *p, *p, 255]).collect(),
        Code::Raw => {
            let row = w as usize * 4;
            let mut out = Vec::with_capacity(row * h as usize);
            for line in own.data.chunks_exact(row.max(4)).take(h as usize).rev() {
                out.extend(line.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
            }
            out
        }
    };
    rgba.resize(w as usize * h as usize * 4, 0);
    let size = own.size.map(i32::from);
    Ok(Surface { size, at: [x as i32, y as i32], part: [w, h], rgba, facts: Facts::flat(size) })
}

/// One of the pictures of a figure.
fn figure(own: &Figure, frame: usize) -> Result<Surface> {
    let part = own.frames.get(frame).context("no such picture of a figure")?;
    let [w, h] = own.size.map(u32::from);
    let packing = rip::Following::parse(own.packing)?;
    let rgba = rip::followed_transparent(&part.data, w, h, packing, Some(part.rows.into()))?;
    let place = [own.place[2] - own.place[0], own.place[3] - own.place[1]].map(f32::from);
    let mark = own.marks.iter().find(|mark| mark.name == ANCHOR && mark.kind == 1);
    let anchor = match mark.map(|mark| &*mark.values) {
        Some([x, y, ..]) => [x - (i32::from(own.place[0]) << 16), y - (i32::from(own.place[1]) << 16)].map(|n| n as f32 / 65536.0),
        _ => [place[0] / 2.0, place[1]],
    };
    let facts = Facts { place, anchor, scale: own.scale[0] as f32 / 65536.0, motion: Motion::of(own) };
    Ok(Surface { size: own.size.map(i32::from), at: [0; 2], part: [w, h], rgba, facts })
}

fn picture(object: Object, frame: usize) -> Result<Surface> {
    let mut own = unpack(object, frame)?;
    // It is drawn larger and smaller than it is.
    crysirror_image::clear_edges::colour_clear_edges(&mut own.rgba, own.part[0] as usize);
    Ok(own)
}
fn unpack(object: Object, frame: usize) -> Result<Surface> {
    match object {
        Object::Picture(own) => decode(&own),
        Object::Figure(own) => figure(&own, frame),
        Object::Scenery(own) => {
            let [(_, layer)] = &*own.layers else { bail!("a place of {} pictures", own.layers.len()) };
            match layer.as_ref().and_then(|refer| refer.inner.get()) {
                Some(Object::Picture(own)) => decode(own),
                _ => bail!("a place without a picture of its own"),
            }
        }
        Object::File(bytes) => {
            let own = crysirror_image::decode_standard(&bytes)?;
            let part = [own.width, own.height];
            let size = part.map(|n| n as i32);
            Ok(Surface { size, at: [0; 2], part, rgba: own.rgba.to_vec(), facts: Facts::flat(size) })
        }
        _ => bail!("not a picture"),
    }
}

struct Kept {
    image: Option<Image>,
    used: u64,
}

pub(crate) struct Files {
    pub world: Arc<World>,
    client: ClientId,
    pool: TaskPool,
    images: BTreeMap<String, Kept>,
    loading: BTreeMap<String, Task<Option<Surface>>>,
    sounds: BTreeMap<String, Task<Option<Vec<u8>>>>,
    /// Scripts and the like, as the third version asks for them.
    objects: BTreeMap<String, Option<Arc<Object>>>,
    reading: BTreeMap<String, Task<Option<Object>>>,
    bin: Bin,
    clock: u64,
    /// Pictures that the player draws itself.
    made: BTreeMap<String, Arc<Picture>>,
    /// What the uploads show.
    names: BTreeMap<String, String>,
}

impl Files {
    pub fn new(client: ClientId, world: Arc<World>, pool: TaskPool) -> Self {
        Self {
            world,
            client,
            pool,
            images: BTreeMap::new(),
            loading: BTreeMap::new(),
            sounds: BTreeMap::new(),
            objects: BTreeMap::new(),
            reading: BTreeMap::new(),
            bin: Bin::default(),
            clock: 0,
            made: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }
    pub fn slot(&mut self, slot: &Slot) -> Answer<Option<Image>> {
        match slot {
            Slot::Object(key) => self.image(key),
            _ => Ok(None),
        }
    }
    pub fn image(&mut self, key: &str) -> Answer<Option<Image>> {
        if key.is_empty() {
            return Ok(None);
        }
        self.clock += 1;
        if let Some(kept) = self.images.get_mut(key) {
            kept.used = self.clock;
            return Ok(kept.image.clone());
        }
        if !self.loading.contains_key(key) {
            let (world, name) = (self.world.clone(), key.to_owned());
            let Ok(room) = self.pool.reserve() else { return Err(Halt::Wait) };
            let task = room.spawn(move |_| {
                let (own, frame) = name.split_once(FRAME).unwrap_or((&name, "0"));
                let frame = frame.parse().unwrap_or(0);
                Ok(match world.read(own).and_then(|own| picture(own, frame)).with_context(|| name) {
                    Ok(surface) => Some(surface),
                    Err(error) => {
                        log::warn!("rUGP: picture {error:#}");
                        None
                    }
                })
            })?;
            self.loading.insert(key.to_owned(), task);
        }
        Err(Halt::Wait)
    }
    /// The picture of a figure that belongs to a time: some have several.
    pub fn moving_image(&mut self, key: &str, now: u64, life: Life) -> Answer<Option<Image>> {
        let Some(first) = self.image(key)? else { return Ok(None) };
        let frame = first.facts.motion.at(now, life);
        if frame == 0 { Ok(Some(first)) } else { self.image(&format!("{key}{FRAME}{frame}")) }
    }
    /// An object that is not a picture or a sound, or nothing when it cannot
    /// be read.
    pub fn object(&mut self, key: &str) -> Answer<Option<Arc<Object>>> {
        if key.is_empty() {
            return Ok(None);
        }
        if let Some(own) = self.world.shared(key) {
            return Ok(Some(own));
        }
        if let Some(own) = self.objects.get(key) {
            return Ok(own.clone());
        }
        if !self.reading.contains_key(key) {
            let (world, name) = (self.world.clone(), key.to_owned());
            let Ok(room) = self.pool.reserve() else { return Err(Halt::Wait) };
            let task = room.spawn(move |_| {
                Ok(world.read(&name).with_context(|| name).inspect_err(|error| log::warn!("rUGP: {error:#}")).ok())
            })?;
            self.reading.insert(key.to_owned(), task);
        }
        let Some(done) = self.reading.get_mut(key).map(|task| task.poll_owner()).transpose()?.flatten() else {
            return Err(Halt::Wait);
        };
        self.reading.remove(key);
        let own = done.map(Arc::new);
        self.objects.insert(key.to_owned(), own.clone());
        Ok(own)
    }
    /// A sound as a file that the mixer can play.
    pub fn sound(&mut self, key: &str) -> Result<Option<Option<Arc<[u8]>>>> {
        if !self.sounds.contains_key(key) {
            let (world, name) = (self.world.clone(), key.to_owned());
            let Ok(room) = self.pool.reserve() else { return Ok(None) };
            let task = room.spawn(move |_| {
                Ok(match world.read(&name).and_then(|own| sound::file(own, &world.setups)).with_context(|| name) {
                    Ok(bytes) => Some(bytes),
                    Err(error) => {
                        log::warn!("rUGP: sound {error:#}");
                        None
                    }
                })
            })?;
            self.sounds.insert(key.to_owned(), task);
        }
        let Some(task) = self.sounds.get_mut(key) else { return Ok(None) };
        let Some(done) = task.poll_owner()? else { return Ok(None) };
        self.sounds.remove(key);
        Ok(Some(done.map(Into::into)))
    }
    /// Uploads what has been decoded and lets go of what was not used lately.
    pub fn poll(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut done = vec![];
        for (key, task) in &mut self.loading {
            if let Some(surface) = task.poll_owner()? {
                done.push((key.clone(), surface));
            }
        }
        for (key, surface) in done {
            self.loading.remove(&key);
            let image = match surface {
                Some(Surface { size, at, part, rgba, facts }) if part[0] > 0 && part[1] > 0 => {
                    let picture = self.upload(h, part, rgba)?;
                    self.names.insert(picture.asset.clone(), key.clone());
                    Some(Image { size, at, picture, facts })
                }
                _ => None,
            };
            self.clock += 1;
            self.images.insert(key, Kept { image, used: self.clock });
        }
        let size = |kept: &Kept| kept.image.as_ref().map_or(0, |image| image.picture.pixels.len());
        let mut total: usize = self.images.values().map(size).sum();
        while total > KEPT {
            let idle = |kept: &&Kept| kept.image.as_ref().is_some_and(|i| Arc::strong_count(&i.picture) == 1);
            let oldest = self.images.iter().filter(|(_, kept)| idle(kept)).min_by_key(|(_, kept)| kept.used);
            let Some((key, kept)) = oldest.map(|(key, kept)| (key.clone(), size(kept))) else { break };
            total -= kept;
            self.images.remove(&key);
        }
        Ok(())
    }
    /// A picture that is drawn once.
    pub fn made(
        &mut self,
        h: &mut dyn HostServices,
        key: &str,
        draw: impl FnOnce() -> ([u32; 2], Vec<u8>),
    ) -> Result<Arc<Picture>> {
        if let Some(picture) = self.made.get(key) {
            return Ok(picture.clone());
        }
        let (size, rgba) = draw();
        let picture = self.upload(h, size, rgba)?;
        self.names.insert(picture.asset.clone(), key.to_owned());
        self.made.insert(key.to_owned(), picture.clone());
        Ok(picture)
    }
    /// The object, or the own picture, that an upload shows.
    pub fn name(&self, asset: &str) -> Option<&String> {
        self.names.get(asset)
    }
    pub fn upload(&self, h: &mut dyn HostServices, size: [u32; 2], rgba: Vec<u8>) -> Result<Arc<Picture>> {
        let rgba: Arc<[u8]> = rgba.into();
        let pixels = Pixels { client: self.client, size, rgba: rgba.clone() };
        let info = h.publish_image_resource(self.client, 1, Arc::new(pixels))?;
        Ok(Arc::new(Picture {
            asset: info.path.relative().to_owned(),
            size: size.map(|n| n as i32),
            opaque: rgba.chunks_exact(4).all(|p| p[3] == 255),
            pixels: rgba,
            bin: self.bin.clone(),
        }))
    }
    /// Gives uploads back that no frame shows any more.
    pub fn empty_bin(&self, h: &mut dyn HostServices) -> Result<()> {
        let gone = self.bin.lock().map(|mut bin| std::mem::take(&mut *bin)).unwrap_or_default();
        for asset in gone {
            h.release_image_resource(self.client, &asset)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Life, Motion, Wink};

    #[test]
    fn eyes_close_and_mouths_speak() {
        let eyes = Motion::Eyes(2);
        let shown: Vec<u32> = (0..10_200).map(|now| eyes.at(now, Life::default())).collect();
        assert!([0, 1, 2].iter().all(|n| shown.contains(n)));
        assert!(shown.iter().filter(|n| **n > 0).count() <= 4 * 64);
        let wink = |hold, again| Life { wink: Some(Wink { since: 100, hold, again }), ..Life::default() };
        assert_eq!([100, 132, 164, 9000].map(|now| eyes.at(now, wink(None, 0))), [1, 2, 2, 2]);
        assert_eq!([100, 132, 200, 264, 300].map(|now| eyes.at(now, wink(Some(100), 36))), [1, 2, 2, 0, 1]);
        let mouth = Motion::Mouth(2);
        assert_eq!(mouth.at(500, Life::default()), 0);
        let steps: Vec<u32> = (0..10).map(|n| mouth.at(0, Life { talks: Some(n), wink: None })).collect();
        assert_eq!(steps, [0, 1, 2, 2, 1, 0, 0, 1, 2, 0]);
        assert_eq!([0, 30, 89, 90].map(|now| Motion::Loop(3, 30).at(now, Life::default())), [0, 1, 2, 0]);
    }
}
