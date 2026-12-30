// SPDX-License-Identifier: MPL-2.0
//! Script, picture and sound names resolved through the mounted volumes.
//!
//! A worker resolves every literal name of a script while it parses it, so an
//! operation normally finds its resource without waiting. A computed name is
//! resolved by its own job.
use crate::script::Script;
use anyhow::{Context, Result, bail};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
};
use crysirror_formats_arc::images_c::{YkgFrame, ykg_sequences};
use crysirror_resource::io::{read_all_checked, read_exact_at};
use crysirror_tasks::Cancellation;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// A drawable resource and the timed sequences cut from it.
#[derive(Debug, Default)]
pub(crate) struct Picture {
    pub asset: String,
    pub size: [u32; 2],
    pub sequences: Vec<Vec<YkgFrame>>,
}

#[derive(Debug)]
pub(crate) struct Found {
    pub path: VfsPath,
    pub picture: Option<Arc<Picture>>,
}

/// Folds a script's file name: volumes ignore case and slash direction.
pub(crate) fn key(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase()
}

/// The names resolved so far; `None` records a name no volume holds.
#[derive(Default)]
pub(crate) struct Catalog(Mutex<BTreeMap<String, Option<Arc<Found>>>>);

impl Catalog {
    pub fn get(&self, name: &str) -> Option<Option<Arc<Found>>> {
        self.0.lock().unwrap().get(&key(name)).cloned()
    }
    fn put(&self, name: &str, found: Option<Arc<Found>>) {
        self.0.lock().unwrap().insert(key(name), found);
    }
}

/// What a worker needs to look names up.
#[derive(Clone)]
pub(crate) struct Volumes {
    pub storage: Arc<dyn ClientStorage>,
    pub roots: Arc<[String]>,
    pub catalog: Arc<Catalog>,
}

const PICTURES: [&str; 6] = ["png", "ykg", "bmp", "jpg", "jpeg", "tga"];
const SOUNDS: [&str; 5] = ["ogg", "wav", "mid", "mp3", "wma"];

fn extension(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name.rsplit_once('.')
        .map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase())
}

/// Reads the pixel size from a picture header; nothing else is decoded.
fn picture_size(reader: &dyn AssetReader, at: u64) -> Result<Option<[u32; 2]>> {
    let mut head = [0; 26];
    if reader.len()? < at + 26 {
        return Ok(None);
    }
    read_exact_at(reader, at, &mut head)?;
    let big = |i: usize| u32::from_be_bytes(head[i..i + 4].try_into().unwrap());
    let little = |i: usize| i32::from_le_bytes(head[i..i + 4].try_into().unwrap());
    Ok(
        if head.starts_with(b"\x89PNG\r\n") || head.starts_with(b"\x89GNP\r\n") {
            Some([big(16), big(20)])
        } else if head.starts_with(b"BM") {
            Some([little(18).unsigned_abs(), little(22).unsigned_abs()])
        } else {
            None
        },
    )
}

impl Volumes {
    pub fn open(&self, name: &str) -> Result<Option<(VfsPath, Arc<dyn AssetReader>)>> {
        let name = name.replace('\\', "/");
        let name = name.trim_start_matches("./");
        if name.is_empty() {
            return Ok(None);
        }
        for root in self.roots.iter() {
            let joined = if root.is_empty() {
                name.to_owned()
            } else {
                format!("{root}/{name}")
            };
            // A name outside the capability roots is a name the game lacks.
            let Ok(path) = VfsPath::new(Mount::Asset, &joined) else {
                return Ok(None);
            };
            match self.storage.open_asset(&path) {
                Ok(reader) => return Ok(Some((path, reader))),
                Err(Error::NotFound) => {}
                Err(error) => return Err(error).with_context(|| joined.clone()),
            }
        }
        Ok(None)
    }

    pub fn read(&self, name: &str, limit: usize, cancel: &Cancellation) -> Result<Option<Vec<u8>>> {
        let Some((_, reader)) = self.open(name)? else {
            return Ok(None);
        };
        Ok(Some(read_all_checked(reader.as_ref(), limit as u64, &|| {
            cancel.check()
        })?))
    }

    fn describe(&self, name: &str) -> Result<Option<Arc<Found>>> {
        let Some((path, reader)) = self.open(name)? else {
            return Ok(None);
        };
        let kind = extension(name);
        let picture = if PICTURES.contains(&kind.as_str()) {
            let (at, sequences) = if kind == "ykg" {
                let mut head = [0; 48];
                read_exact_at(reader.as_ref(), 0, &mut head)?;
                let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
                let at = if word(40) == 0 { word(8) } else { word(40) };
                (u64::from(at), ykg_sequences(reader.as_ref())?)
            } else {
                (0, vec![])
            };
            let size = picture_size(reader.as_ref(), at)?;
            Some(Arc::new(Picture {
                asset: path.relative().to_owned(),
                size: size.with_context(|| format!("unknown picture header: {name}"))?,
                sequences,
            }))
        } else {
            None
        };
        Ok(Some(Arc::new(Found { path, picture })))
    }

    /// Resolves names that are not in the catalog yet. A name no volume holds
    /// is recorded as missing, and so is a picture nothing can read.
    pub fn resolve<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
        cancel: &Cancellation,
    ) -> Result<()> {
        for name in names {
            if self.catalog.get(name).is_some() {
                continue;
            }
            cancel.check()?;
            let found = self.describe(name).unwrap_or_else(|error| {
                log::warn!("Yuka: {name}: {error:#}");
                None
            });
            self.catalog.put(name, found);
        }
        Ok(())
    }

    pub fn script(&self, name: &str, cancel: &Cancellation) -> Result<Script> {
        let Some(bytes) = self.read(name, 32 << 20, cancel)? else {
            bail!("Yuka script not found: {name}");
        };
        let script = Script::parse(&bytes).with_context(|| name.to_owned())?;
        self.resolve(
            script.literals().filter(|text| {
                let kind = extension(text);
                PICTURES.contains(&kind.as_str()) || SOUNDS.contains(&kind.as_str())
            }),
            cancel,
        )?;
        Ok(script)
    }
}
