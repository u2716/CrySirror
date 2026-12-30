// SPDX-License-Identifier: MPL-2.0
//! The game's save folder, answered from memory as the native calls expect.
//!
//! A worker reads the folder before the first script runs. Later writes change
//! the copy at once and are committed by the storage worker in order.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{ClientStorage, StorageWrite, StorageWriteState},
};
use crysirror_tasks::Cancellation;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

const LIMIT: usize = 64 << 20;

#[derive(Default)]
pub(crate) struct Store {
    storage: Option<Arc<dyn ClientStorage>>,
    files: BTreeMap<String, Arc<[u8]>>,
    queue: VecDeque<(String, Arc<[u8]>)>,
    writing: Option<Box<dyn StorageWrite>>,
}

fn key(name: &str) -> String {
    let name = name.replace('\\', "/");
    name.trim_start_matches("./").to_ascii_uppercase()
}

fn path(name: &str) -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, name)?)
}

impl Store {
    pub fn load(storage: Arc<dyn ClientStorage>, cancel: &Cancellation) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut wait = vec![String::new()];
        while let Some(folder) = wait.pop() {
            let names = match storage.list(Mount::Save, &folder) {
                Ok(names) => names,
                Err(Error::NotFound) => vec![],
                Err(error) => return Err(error.into()),
            };
            ensure!(files.len() + names.len() <= 4096, "AZ System save folder is too large");
            for name in names {
                cancel.check()?;
                let name = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                let facts = match storage.metadata(Mount::Save, &name) {
                    Ok(found) => found,
                    Err(Error::Unsupported(_)) => None,
                    Err(error) => return Err(error.into()),
                };
                if facts.as_ref().is_some_and(|facts| facts.is_directory) {
                    ensure!(name.matches('/').count() < 16, "AZ System save folder is too deep");
                    wait.push(name);
                    continue;
                }
                if facts.as_ref().and_then(|facts| facts.size).is_some_and(|size| size > LIMIT as u64) {
                    log::warn!("AZ System: {name} is too large and was left out");
                    continue;
                }
                let bytes = storage.read(&path(&name)?).with_context(|| name.clone())?;
                ensure!(bytes.len() <= LIMIT, "oversized AZ System file {name}");
                files.insert(key(&name), bytes.into());
            }
        }
        Ok(Self {
            storage: Some(storage),
            files,
            ..Self::default()
        })
    }

    pub fn get(&self, name: &str) -> Option<&Arc<[u8]>> {
        self.files.get(&key(name))
    }

    pub fn put(&mut self, name: &str, bytes: Vec<u8>) {
        let bytes: Arc<[u8]> = bytes.into();
        let name = key(name);
        self.queue.push_back((name.clone(), bytes.clone()));
        self.files.insert(name, bytes);
    }

    /// Advances the write queue. True while something is not on disk yet.
    pub fn poll(&mut self) -> Result<bool> {
        loop {
            if let Some(write) = &mut self.writing {
                match write.poll()? {
                    StorageWriteState::Pending => return Ok(true),
                    StorageWriteState::Ready => {}
                    StorageWriteState::Failed(error) => {
                        log::error!("AZ System could not write a save file: {error}");
                    }
                }
                self.writing = None;
            }
            let (Some((name, bytes)), Some(storage)) = (self.queue.pop_front(), &self.storage)
            else {
                return Ok(false);
            };
            let path = path(&name)?;
            match storage.begin_write_atomic(&path, bytes.clone()) {
                Ok(write) => self.writing = Some(write),
                Err(Error::Unsupported(_)) => storage.write_atomic(&path, &bytes)?,
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Writes everything that is still waiting.
    pub fn flush(&mut self) -> Result<()> {
        if let Some(storage) = &self.storage {
            for (name, bytes) in self.queue.drain(..) {
                storage.write_atomic(&path(&name)?, &bytes)?;
            }
        }
        Ok(())
    }
}
