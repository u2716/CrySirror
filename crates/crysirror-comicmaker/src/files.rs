// SPDX-License-Identifier: MPL-2.0
//! Files of the game in the order the program looks for them. A worker reads
//! and decodes them.
use crate::sheet::{Bin, Picture, Pixels};
use anyhow::{Context, Result};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage, HostServices},
    state::ClientId,
};
use crysirror_resource::io::read_all_checked;
use crysirror_tasks::{Task, TaskPool};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Why a step cannot finish now.
pub(crate) enum Halt {
    /// A file is being read; the step starts over then.
    Wait,
    Fail(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Halt {
    fn from(error: E) -> Self {
        Self::Fail(error.into())
    }
}
pub(crate) type Answer<T = ()> = std::result::Result<T, Halt>;

const LIMIT: u64 = 256 << 20;
/// Bytes of pixels that stay while nothing shows them.
const KEPT: usize = 128 << 20;

type Folder = Arc<BTreeMap<String, String>>;

pub(crate) struct Names {
    storage: Arc<dyn ClientStorage>,
    /// Folders in the order they are looked through.
    roots: Vec<String>,
    /// Folders seen so far: names in lower case and as they are.
    folders: Mutex<BTreeMap<String, Folder>>,
}

impl Names {
    pub fn new(storage: Arc<dyn ClientStorage>, roots: Vec<String>) -> Self {
        Self { storage, roots, folders: Mutex::default() }
    }
    fn folder(&self, folder: &str) -> Result<Folder> {
        if let Some(names) = self.folders.lock().ok().and_then(|all| all.get(folder).cloned()) {
            return Ok(names);
        }
        let names = match self.storage.list(Mount::Asset, folder) {
            Ok(names) => names,
            Err(Error::NotFound) => vec![],
            Err(error) => return Err(error).with_context(|| format!("folder {folder}")),
        };
        let names: Folder = Arc::new(names.into_iter().map(|name| (name.to_lowercase(), name)).collect());
        if let Ok(mut all) = self.folders.lock() {
            all.insert(folder.to_owned(), names.clone());
        }
        Ok(names)
    }
    /// A file under the first folder that has it.
    pub fn find(&self, name: &str) -> Result<Option<VfsPath>> {
        let name = name.trim().replace('\\', "/");
        'roots: for root in &self.roots {
            let mut at = String::new();
            for part in root.split('/').chain(name.split('/')).filter(|part| !matches!(*part, "" | ".")) {
                let Some(own) = self.folder(&at)?.get(&part.to_lowercase()).cloned() else { continue 'roots };
                if !at.is_empty() {
                    at.push('/');
                }
                at += &own;
            }
            if at != *root && !at.is_empty() {
                return Ok(VfsPath::new(Mount::Asset, &at).ok());
            }
        }
        Ok(None)
    }
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(path) = self.find(name)? else { return Ok(None) };
        let reader: Arc<dyn AssetReader> = self.storage.open_asset(&path).with_context(|| name.to_owned())?;
        Ok(Some(read_all_checked(reader.as_ref(), LIMIT, &|| Ok(())).with_context(|| name.to_owned())?))
    }
}

/// Which pixels of a picture without its own transparency do not show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    #[default]
    None,
    /// Those like the one at this place.
    At([i32; 2]),
    /// Those like the first one of the lowest row.
    BottomLeft,
    Colour([u8; 3]),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Look {
    pub key: Key,
    pub half: bool,
    /// PNG files bring their transparency and ignore the rest.
    pub png: bool,
}

struct Surface {
    size: [u32; 2],
    rgba: Vec<u8>,
}

fn decode(bytes: &[u8], look: Look) -> Result<Surface> {
    let picture = if crysirror_image::mag::is_mag(bytes) {
        crysirror_image::mag::decode(bytes)?
    } else {
        crysirror_image::decode_standard(bytes)?
    };
    let mut rgba = picture.rgba.to_vec();
    if !(look.png && bytes.starts_with(b"\x89PNG")) {
        let key = match look.key {
            Key::None => None,
            Key::At([x, y]) if (0..picture.width as i32).contains(&x) && y >= 0 => {
                rgba.get((y as usize * picture.width as usize + x as usize) * 4..).and_then(|p| p.first_chunk()).copied()
            }
            Key::At(_) => None,
            Key::BottomLeft => {
                let row = picture.height.saturating_sub(1) as usize * picture.width as usize;
                rgba.get(row * 4..).and_then(|p| p.first_chunk()).copied()
            }
            Key::Colour(colour) => Some(colour),
        };
        let shown = if look.half { 128 } else { 255 };
        for p in rgba.chunks_exact_mut(4) {
            p[3] = if key.is_some_and(|key| p[..3] == key) { 0 } else { shown };
        }
    }
    Ok(Surface { size: [picture.width, picture.height], rgba })
}

type PictureKey = (String, Look);
struct Kept {
    picture: Option<Arc<Picture>>,
    used: u64,
}

pub(crate) struct Files {
    pub names: Arc<Names>,
    client: ClientId,
    pool: TaskPool,
    pictures: BTreeMap<PictureKey, Kept>,
    loading: BTreeMap<PictureKey, Task<Option<Surface>>>,
    texts: BTreeMap<String, Task<Option<Vec<u8>>>>,
    /// Files of an open save, which are found first.
    pub open: BTreeMap<String, Arc<[u8]>>,
    pub bin: Bin,
    clock: u64,
}

impl Files {
    pub fn new(client: ClientId, names: Arc<Names>, pool: TaskPool) -> Self {
        Self {
            names,
            client,
            pool,
            pictures: BTreeMap::new(),
            loading: BTreeMap::new(),
            texts: BTreeMap::new(),
            open: BTreeMap::new(),
            bin: Bin::default(),
            clock: 0,
        }
    }
    /// Changes the files of the open save.
    pub fn set_open(&mut self, files: BTreeMap<String, Arc<[u8]>>) {
        let old = std::mem::replace(&mut self.open, files);
        let gone = |name: &String| old.contains_key(name) || self.open.contains_key(name);
        self.pictures.retain(|(name, _), _| !gone(name));
        self.loading.retain(|(name, _), _| !gone(name));
    }
    pub fn picture(&mut self, name: &str, look: Look) -> Answer<Option<Arc<Picture>>> {
        let name = name.trim().to_lowercase();
        if name.is_empty() {
            return Ok(None);
        }
        let key = (name, look);
        self.clock += 1;
        if let Some(kept) = self.pictures.get_mut(&key) {
            kept.used = self.clock;
            return Ok(kept.picture.clone());
        }
        if !self.loading.contains_key(&key) {
            let (names, name) = (self.names.clone(), key.0.clone());
            let own = self.open.get(&name).cloned();
            let task = self.pool.spawn(move |_| {
                let bytes = match own {
                    Some(bytes) => bytes,
                    None => match names.read(&name)? {
                        Some(bytes) => bytes.into(),
                        None => return Ok(None),
                    },
                };
                match decode(&bytes, look) {
                    Ok(surface) => Ok(Some(surface)),
                    Err(error) => {
                        log::warn!("Comic Maker: picture {name}: {error:#}");
                        Ok(None)
                    }
                }
            })?;
            self.loading.insert(key, task);
        }
        Err(Halt::Wait)
    }
    /// A script or another file that is needed once.
    pub fn bytes(&mut self, name: &str) -> Answer<Option<Vec<u8>>> {
        let key = name.to_lowercase();
        if let Some(own) = self.open.get(&key) {
            return Ok(Some(own.to_vec()));
        }
        if !self.texts.contains_key(&key) {
            let (names, name) = (self.names.clone(), name.to_owned());
            self.texts.insert(key.clone(), self.pool.spawn(move |_| names.read(&name))?);
        }
        let done = self.texts.get_mut(&key).and_then(|task| task.poll_owner().transpose());
        let Some(done) = done else { return Err(Halt::Wait) };
        self.texts.remove(&key);
        Ok(done?)
    }
    #[cfg(test)]
    pub fn idle(&self) -> bool {
        self.loading.is_empty()
    }
    /// Waits for everything that is read, without a host.
    #[cfg(test)]
    pub fn settle(&mut self) {
        while !self.loading.is_empty() {
            let mut kept = BTreeMap::new();
            for (key, mut task) in std::mem::take(&mut self.loading) {
                let Some(surface) = task.poll_owner().unwrap() else {
                    kept.insert(key, task);
                    continue;
                };
                let picture = surface.map(|own| {
                    Arc::new(Picture {
                        asset: format!("{key:?}"),
                        size: own.size.map(|n| n as i32),
                        opaque: own.rgba.chunks_exact(4).all(|p| p[3] == 255),
                        pixels: own.rgba.into(),
                        bin: self.bin.clone(),
                    })
                });
                self.pictures.insert(key, Kept { picture, used: 0 });
            }
            self.loading = kept;
            std::thread::yield_now();
        }
        std::thread::yield_now();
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
            let picture = match surface {
                Some(surface) => Some(self.upload(h, surface.size, surface.rgba)?),
                None => None,
            };
            self.clock += 1;
            self.pictures.insert(key, Kept { picture, used: self.clock });
        }
        let size = |kept: &Kept| kept.picture.as_ref().map_or(0, |picture| picture.pixels.len());
        let mut total: usize = self.pictures.values().map(size).sum();
        while total > KEPT {
            let idle = |kept: &&Kept| kept.picture.as_ref().is_some_and(|p| Arc::strong_count(p) == 1);
            let oldest = self.pictures.iter().filter(|(_, kept)| idle(kept)).min_by_key(|(_, kept)| kept.used);
            let Some((key, kept)) = oldest.map(|(key, kept)| (key.clone(), size(kept))) else { break };
            total -= kept;
            self.pictures.remove(&key);
        }
        Ok(())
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
    use super::*;

    #[test]
    fn a_key_colour_and_half_are_applied_to_pictures_without_transparency() -> Result<()> {
        // Two pixels of 24 bits.
        let mut bmp = b"BM".to_vec();
        for n in [62u32, 0, 54, 40, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0] {
            bmp.extend(n.to_le_bytes());
        }
        bmp.extend([1, 2, 3, 4, 5, 6, 0, 0]);
        let own = decode(&bmp, Look { key: Key::At([0, 0]), half: true, png: true })?;
        assert_eq!((own.size, own.rgba), ([2, 1], vec![3, 2, 1, 0, 6, 5, 4, 128]));
        let own = decode(&bmp, Look { key: Key::BottomLeft, ..Look::default() })?;
        assert_eq!((own.rgba[3], own.rgba[7]), (0, 255));
        let own = decode(&bmp, Look { key: Key::Colour([6, 5, 4]), ..Look::default() })?;
        assert_eq!(own.rgba[3..], [255, 6, 5, 4, 0]);
        Ok(())
    }
}
