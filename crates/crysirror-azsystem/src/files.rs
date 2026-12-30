// SPDX-License-Identifier: MPL-2.0
//! Files of the game, looked up in the native order and described by a worker.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
};
use crysirror_formats_arc::images_c;
use crysirror_resource::io::{read_all_checked, read_exact_at};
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

/// Loose files win over archives; later data archives win over earlier ones.
pub(crate) const ROOTS: [&str; 19] = [
    "", "data09", "data08", "data07", "data06", "data05", "data04", "data03", "data02", "data01",
    "data00", "system", "scenario", "graphic1", "graphic2", "graphic3", "music", "sound", "voice",
];
const MOVIES: &str = "movie";

pub(crate) struct Names {
    storage: Arc<dyn ClientStorage>,
    /// Folders in the order they are looked through.
    roots: Vec<String>,
    /// Folders seen so far: names in lower case and as they are.
    folders: Mutex<BTreeMap<String, Arc<BTreeMap<String, String>>>>,
}

impl Names {
    pub fn new(storage: Arc<dyn ClientStorage>) -> Self {
        Self::among(storage, ROOTS.iter().chain([&MOVIES]).map(|root| (*root).to_owned()).collect())
    }
    pub fn among(storage: Arc<dyn ClientStorage>, roots: Vec<String>) -> Self {
        Self { storage, roots, folders: Mutex::default() }
    }
    fn folder(&self, folder: &str) -> Result<Arc<BTreeMap<String, String>>> {
        if let Some(names) = self.folders.lock().ok().and_then(|all| all.get(folder).cloned()) {
            return Ok(names);
        }
        let names = match self.storage.list(Mount::Asset, folder) {
            Ok(names) => names,
            Err(Error::NotFound) => vec![],
            Err(error) => return Err(error).with_context(|| format!("folder {folder}")),
        };
        let names: BTreeMap<_, _> = names.into_iter().map(|name| (name.to_ascii_lowercase(), name)).collect();
        let names = Arc::new(names);
        if let Ok(mut all) = self.folders.lock() {
            all.insert(folder.to_owned(), names.clone());
        }
        Ok(names)
    }
    pub fn find(&self, name: &str) -> Result<Option<VfsPath>> {
        let name = name.to_ascii_lowercase();
        let top = self.folder("")?;
        for root in &self.roots {
            let at = match (root.is_empty(), top.get(root)) {
                (true, _) => "",
                (false, Some(own)) => own,
                (false, None) => continue,
            };
            if let Some(own) = self.folder(at)?.get(&name) {
                let path = if at.is_empty() { own.clone() } else { format!("{at}/{own}") };
                return Ok(VfsPath::new(Mount::Asset, &path).ok());
            }
        }
        Ok(None)
    }
    pub fn open(&self, name: &str) -> Result<Option<(VfsPath, Arc<dyn AssetReader>)>> {
        let Some(path) = self.find(name)? else { return Ok(None) };
        let reader = self.storage.open_asset(&path).with_context(|| name.to_owned())?;
        Ok(Some((path, reader)))
    }
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let Some((_, reader)) = self.open(name)? else { return Ok(None) };
        let bytes = read_all_checked(reader.as_ref(), 64 << 20, &|| Ok(()));
        Ok(Some(bytes.with_context(|| name.to_owned())?))
    }
}

/// A picture the shared engine decodes itself.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Picture {
    pub asset: String,
    pub size: [i32; 2],
    /// Has levels of transparency of its own.
    pub alpha: bool,
}

fn describe(names: &Names, name: &str) -> Result<Option<Picture>> {
    let Some((path, reader)) = names.open(name)? else { return Ok(None) };
    let mut head = [0; 32];
    ensure!(reader.len()? >= 32, "{name} is too short for a picture");
    read_exact_at(reader.as_ref(), 0, &mut head)?;
    let half = |at: usize| i32::from(u16::from_le_bytes([head[at], head[at + 1]]));
    let word = |at: usize| i32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let (size, alpha) = if head.starts_with(b"CPB\x1a") {
        ([half(8), half(10)], head[5] == 32)
    } else if head.starts_with(b"TYP") {
        ([half(6), half(8)], head[4] == 32 || head[4] == 8 && head[5] == 1)
    } else if head.starts_with(b"BM") {
        ([word(18), word(22).abs()], half(28) == 32)
    } else {
        anyhow::bail!("{name} is neither CPB nor BMP");
    };
    Ok(Some(Picture { asset: path.relative().to_owned(), size, alpha }))
}

/// Which pixels of a button can be hit.
#[derive(Debug)]
pub(crate) struct Hits {
    pub size: [i32; 2],
    pub hit: Vec<bool>,
}

fn hits(names: &Names, name: &str) -> Result<Option<Hits>> {
    let Some(bytes) = names.read(name)? else { return Ok(None) };
    let surface = images_c::azsystem_picture(&bytes).with_context(|| name.to_owned())?;
    let size = [surface.width as i32, surface.height as i32];
    let hit = surface.rgba.chunks_exact(4).map(|p| p[..3] != [0; 3]).collect();
    Ok(Some(Hits { size, hit }))
}

/// A picture as pixels, for those that are joined here.
pub(crate) struct Surface {
    pub size: [i32; 2],
    pub rgba: Vec<u8>,
}

fn surface(names: &Names, name: &str) -> Result<Option<Surface>> {
    let Some(bytes) = names.read(name)? else { return Ok(None) };
    let surface = images_c::azsystem_picture(&bytes).with_context(|| name.to_owned())?;
    Ok(Some(Surface { size: [surface.width as i32, surface.height as i32], rgba: surface.rgba.to_vec() }))
}

#[derive(Clone)]
enum Found {
    Bytes(Arc<[u8]>),
    Picture(Arc<Picture>),
    Hits(Arc<Hits>),
    Surface(Arc<Surface>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Want {
    Bytes,
    Picture,
    Hits,
    Surface,
}
type Key = (Want, String);

pub(crate) struct Files {
    pub names: Arc<Names>,
    pool: TaskPool,
    ready: BTreeMap<Key, Option<Found>>,
    reading: BTreeMap<Key, Task<Option<Found>>>,
}

impl Files {
    pub fn new(names: Arc<Names>, pool: TaskPool) -> Self {
        Self { names, pool, ready: BTreeMap::new(), reading: BTreeMap::new() }
    }
    fn get(&mut self, want: Want, name: &str) -> Answer<Option<Found>> {
        let key = (want, name.to_ascii_lowercase());
        if let Some(found) = self.ready.get(&key) {
            return Ok(found.clone());
        }
        if !self.reading.contains_key(&key) {
            let (names, name) = (self.names.clone(), name.to_owned());
            let task = self.pool.spawn(move |_| {
                anyhow::Ok(match want {
                    Want::Bytes => names.read(&name)?.map(|bytes| Found::Bytes(bytes.into())),
                    Want::Picture => describe(&names, &name)?.map(|picture| Found::Picture(Arc::new(picture))),
                    Want::Hits => hits(&names, &name)?.map(|hits| Found::Hits(Arc::new(hits))),
                    Want::Surface => surface(&names, &name)?.map(|surface| Found::Surface(Arc::new(surface))),
                })
            })?;
            self.reading.insert(key.clone(), task);
        }
        let Some(done) = self.reading.get_mut(&key).and_then(|task| task.poll_owner().transpose()) else {
            return Err(Halt::Wait);
        };
        self.reading.remove(&key);
        let found = done?;
        self.ready.insert(key, found.clone());
        Ok(found)
    }
    /// A script or table; it is read again the next time.
    pub fn bytes(&mut self, name: &str) -> Answer<Option<Arc<[u8]>>> {
        let found = self.get(Want::Bytes, name)?;
        self.ready.remove(&(Want::Bytes, name.to_ascii_lowercase()));
        Ok(match found {
            Some(Found::Bytes(bytes)) => Some(bytes),
            _ => None,
        })
    }
    pub fn picture(&mut self, name: &str) -> Answer<Option<Arc<Picture>>> {
        Ok(match self.get(Want::Picture, name)? {
            Some(Found::Picture(picture)) => Some(picture),
            _ => None,
        })
    }
    pub fn hits(&mut self, name: &str) -> Answer<Option<Arc<Hits>>> {
        Ok(match self.get(Want::Hits, name)? {
            Some(Found::Hits(hits)) => Some(hits),
            _ => None,
        })
    }
    pub fn surface(&mut self, name: &str) -> Answer<Option<Arc<Surface>>> {
        Ok(match self.get(Want::Surface, name)? {
            Some(Found::Surface(surface)) => Some(surface),
            _ => None,
        })
    }
    /// Asks for many pictures at once; waits until all are there.
    pub fn pictures<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) -> Answer {
        let mut waits = false;
        for name in names {
            match self.picture(name) {
                Err(Halt::Wait) => waits = true,
                Err(error) => return Err(error),
                Ok(_) => {}
            }
        }
        if waits { Err(Halt::Wait) } else { Ok(()) }
    }
    pub fn path(&self, name: &str) -> Result<Option<VfsPath>> {
        self.names.find(name)
    }
}
