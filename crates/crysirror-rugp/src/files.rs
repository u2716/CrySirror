// SPDX-License-Identifier: MPL-2.0
//! Pictures and sounds of the archives. A worker reads and decodes them.
use crate::{
    model::{Code, Object, Picture as Packed},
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
}

pub(crate) struct Surface {
    pub size: [i32; 2],
    pub at: [i32; 2],
    pub part: [u32; 2],
    pub rgba: Vec<u8>,
}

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
    Ok(Surface { size: own.size.map(i32::from), at: [x as i32, y as i32], part: [w, h], rgba })
}

pub(crate) fn surface(object: Object) -> Result<Surface> {
    match object {
        Object::Picture(own) => decode(&own),
        Object::File(bytes) => {
            let own = crysirror_image::decode_standard(&bytes)?;
            let part = [own.width, own.height];
            Ok(Surface { size: part.map(|n| n as i32), at: [0; 2], part, rgba: own.rgba.to_vec() })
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
        self.clock += 1;
        if let Some(kept) = self.images.get_mut(key) {
            kept.used = self.clock;
            return Ok(kept.image.clone());
        }
        if !self.loading.contains_key(key) {
            let (world, name) = (self.world.clone(), key.to_owned());
            let task = self.pool.spawn(move |_| {
                Ok(match world.read(&name).and_then(surface).with_context(|| name) {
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
    /// A sound as a file that the mixer can play.
    pub fn sound(&mut self, key: &str) -> Result<Option<Option<Arc<[u8]>>>> {
        if !self.sounds.contains_key(key) {
            let (world, name) = (self.world.clone(), key.to_owned());
            let task = self.pool.spawn(move |_| {
                Ok(match world.read(&name).and_then(sound::file).with_context(|| name) {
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
                Some(Surface { size, at, part, rgba }) if part[0] > 0 && part[1] > 0 => {
                    let picture = self.upload(h, part, rgba)?;
                    self.names.insert(picture.asset.clone(), key.clone());
                    Some(Image { size, at, picture })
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
