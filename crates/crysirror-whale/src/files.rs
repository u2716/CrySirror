// SPDX-License-Identifier: MPL-2.0
//! Files of the game by the paths scripts give, read and decoded by workers.
use crate::{
    image::{Sheet, Want},
    value::decode,
};
use anyhow::{Context, Result};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
};
use crysirror_image::{DecoderRegistry, ImageSurface};
use crysirror_resource::io::read_all_checked;
use crate::store::Written;
use crysirror_tasks::{Task, TaskPool};
use std::{collections::BTreeMap, sync::Arc};

/// Why a command cannot finish now.
#[derive(Debug)]
pub(crate) enum Halt {
    /// Something is not there yet; the command is asked again.
    Wait,
    Fail(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Halt {
    fn from(error: E) -> Self {
        Self::Fail(error.into())
    }
}
pub(crate) type Answer<T = ()> = std::result::Result<T, Halt>;

/// Where the archives are mounted: the scripts first, then the others by
/// their numbers.
pub(crate) const VOLUMES: &str = "__whale";

pub(crate) struct Names {
    pub storage: Arc<dyn ClientStorage>,
    volumes: usize,
    pub images: DecoderRegistry,
    /// Files the game wrote; they come before its own.
    pub written: Written,
}

impl Names {
    pub fn new(storage: Arc<dyn ClientStorage>, volumes: usize) -> Result<Self> {
        let mut images = DecoderRegistry::default();
        crysirror_formats_arc::register_images(&mut images)?;
        Ok(Self { storage, volumes, images, written: Written::default() })
    }
    /// Later archives win over earlier ones and all of them over loose files.
    pub fn open(&self, name: &str) -> Result<Option<(VfsPath, Arc<dyn AssetReader>)>> {
        let name = name.replace('\\', "/");
        let name = name.trim_start_matches("./").trim_start_matches('/');
        if name.is_empty() || name.ends_with('/') {
            return Ok(None);
        }
        let inside = (1..self.volumes).rev().map(|volume| format!("{VOLUMES}/{volume}/{name}"));
        for path in inside.chain([name.to_owned()]) {
            let Ok(path) = VfsPath::new(Mount::Asset, &path) else { return Ok(None) };
            match self.storage.open_asset(&path) {
                Ok(reader) => return Ok(Some((path, reader))),
                Err(Error::NotFound) => {}
                Err(error) => return Err(error).with_context(|| name.to_owned()),
            }
        }
        Ok(None)
    }
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        if let Some((bytes, _)) = self.written.get(name) {
            return Ok(Some(bytes.to_vec()));
        }
        let Some((_, reader)) = self.open(name)? else { return Ok(None) };
        let bytes = read_all_checked(reader.as_ref(), 256 << 20, &|| Ok(()));
        Ok(Some(bytes.with_context(|| name.to_owned())?))
    }
}

#[derive(Clone)]
enum Found {
    Bytes(Arc<[u8]>),
    Sheet(Arc<Sheet>),
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Bytes(String),
    Sheet(Want),
}

/// Pixels of pictures kept for the next time, in bytes.
const KEPT: usize = 192 << 20;

pub(crate) struct Files {
    pub names: Arc<Names>,
    pool: TaskPool,
    /// How much larger pictures of the `z` folder are.
    pub scale: f64,
    ready: BTreeMap<Key, (u64, Option<Found>)>,
    reading: BTreeMap<Key, Task<Option<Found>>>,
    uses: u64,
    /// Pictures made here that wait for an upload.
    pub fresh: Vec<std::sync::Weak<Sheet>>,
}

impl Files {
    pub fn new(names: Arc<Names>, pool: TaskPool, scale: f64) -> Self {
        Self { names, pool, scale, ready: BTreeMap::new(), reading: BTreeMap::new(), uses: 0, fresh: vec![] }
    }
    fn start(&mut self, key: &Key) -> Result<()> {
        if self.reading.contains_key(key) || self.ready.contains_key(key) {
            return Ok(());
        }
        let (names, scale, wanted) = (self.names.clone(), self.scale, key.clone());
        let task = self.pool.spawn(move |cancel| {
            let check = || Ok(cancel.check()?);
            anyhow::Ok(match wanted {
                Key::Bytes(name) => names.read(&name)?.map(|bytes| Found::Bytes(bytes.into())),
                Key::Sheet(want) => want.load(&names, scale, &check)?.map(|sheet| Found::Sheet(Arc::new(sheet))),
            })
        })?;
        self.reading.insert(key.clone(), task);
        Ok(())
    }
    fn get(&mut self, key: Key) -> Answer<Option<Found>> {
        self.uses += 1;
        if let Some((used, found)) = self.ready.get_mut(&key) {
            *used = self.uses;
            return Ok(found.clone());
        }
        self.start(&key)?;
        let Some(done) = self.reading.get_mut(&key).and_then(|task| task.poll_owner().transpose()) else {
            return Err(Halt::Wait);
        };
        self.reading.remove(&key);
        let found = done?;
        if let Some(Found::Sheet(sheet)) = &found {
            self.fresh.push(Arc::downgrade(sheet));
        }
        self.ready.insert(key, (self.uses, found.clone()));
        self.forget();
        Ok(found)
    }
    /// Drops pictures that were not used for the longest time.
    fn forget(&mut self) {
        let size = |found: &Option<Found>| match found {
            Some(Found::Sheet(sheet)) => sheet.bytes(),
            Some(Found::Bytes(bytes)) => bytes.len(),
            None => 0,
        };
        let mut all: usize = self.ready.values().map(|(_, found)| size(found)).sum();
        while all > KEPT && self.ready.len() > 1 {
            let oldest = self.ready.iter().min_by_key(|(_, (used, _))| *used).map(|(key, _)| key.clone());
            let Some((_, found)) = oldest.and_then(|key| self.ready.remove(&key)) else { return };
            all -= size(&found);
        }
    }
    pub fn bytes(&mut self, name: &[u8]) -> Answer<Option<Arc<[u8]>>> {
        Ok(match self.get(Key::Bytes(decode(name)))? {
            Some(Found::Bytes(bytes)) => Some(bytes),
            _ => None,
        })
    }
    pub fn sheet(&mut self, want: Want) -> Answer<Option<Arc<Sheet>>> {
        Ok(match self.get(Key::Sheet(want))? {
            Some(Found::Sheet(sheet)) => Some(sheet),
            _ => None,
        })
    }
    /// Begins to read a picture that will be asked for.
    pub fn expect(&mut self, want: Want) {
        let key = Key::Sheet(want);
        if self.reading.len() < 8
            && let Err(error) = self.start(&key)
        {
            log::debug!("Whale: {error:#}");
        }
        let done: Vec<Key> = self.reading.keys().filter(|key| matches!(key, Key::Sheet(_))).cloned().collect();
        for key in done {
            // Errors come up again when the picture is really needed.
            let _ = self.get(key);
        }
    }
    /// A picture drawn here.
    pub fn draw(&mut self, image: ImageSurface, high: bool) -> Arc<Sheet> {
        let sheet = Arc::new(Sheet::new(image, high));
        self.fresh.push(Arc::downgrade(&sheet));
        sheet
    }
    /// A picture as it lies on a canvas: `place` has where it begins and how
    /// long it is, across and down.
    pub fn window(&mut self, sheet: &Arc<Sheet>, size: [i32; 2], place: [(i32, i32); 2]) -> Result<Arc<Sheet>> {
        let image = sheet.copy(size, place);
        Ok(self.draw(image, sheet.high))
    }
    pub fn path(&self, name: &[u8]) -> Result<Option<VfsPath>> {
        Ok(self.names.open(&decode(name))?.map(|(path, _)| path))
    }
    pub fn exists(&self, name: &[u8]) -> Result<bool> {
        Ok(self.names.written.get(&decode(name)).is_some() || self.path(name)?.is_some())
    }
    /// The file of this name is another one now.
    pub fn forget_name(&mut self, name: &[u8]) {
        let own = Written::key(&decode(name));
        let same = |key: &Key| match key {
            Key::Bytes(name) => Written::key(name) == own,
            Key::Sheet(want) => Written::key(&decode(&want.name)) == own,
        };
        self.ready.retain(|key, _| !same(key));
        self.reading.retain(|key, _| !same(key));
    }
    pub fn forget_all(&mut self) {
        self.ready.clear();
    }
}
