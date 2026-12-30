// SPDX-License-Identifier: MPL-2.0
//! Files the game writes: its saves, their pictures and its settings. They
//! are answered from memory, and a worker commits changes in order.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{ClientStorage, StorageWrite, StorageWriteState},
};
use crysirror_tasks::Cancellation;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

const LIMIT: usize = 64 << 20;

/// Bytes of a file and when they were written.
type Own = (Arc<[u8]>, i64);

/// Shared with the workers that read pictures.
#[derive(Clone, Default)]
pub(crate) struct Written(Arc<Mutex<BTreeMap<String, Own>>>);

impl Written {
    pub fn key(name: &str) -> String {
        let name = name.replace('\\', "/");
        name.trim_start_matches("./").trim_start_matches('/').to_ascii_lowercase()
    }
    pub fn get(&self, name: &str) -> Option<Own> {
        self.0.lock().ok()?.get(&Self::key(name)).cloned()
    }
    fn put(&self, name: &str, own: Own) {
        if let Ok(mut files) = self.0.lock() {
            files.insert(Self::key(name), own);
        }
    }
    fn remove(&self, name: &str) -> bool {
        self.0.lock().is_ok_and(|mut files| files.remove(&Self::key(name)).is_some())
    }
    pub fn names(&self) -> Vec<String> {
        self.0.lock().map(|files| files.keys().cloned().collect()).unwrap_or_default()
    }
}

enum Change {
    Put(String, Arc<[u8]>),
    Remove(String),
    Rename(String, String),
}

#[derive(Default)]
pub(crate) struct Store {
    storage: Option<Arc<dyn ClientStorage>>,
    pub written: Written,
    queue: VecDeque<Change>,
    writing: Option<Box<dyn StorageWrite>>,
}

fn path(name: &str) -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, name)?)
}

impl Store {
    pub fn load(storage: Arc<dyn ClientStorage>, written: Written, cancel: &Cancellation) -> Result<Self> {
        let mut wait = vec![String::new()];
        let mut count = 0;
        while let Some(folder) = wait.pop() {
            let names = match storage.list(Mount::Save, &folder) {
                Ok(names) => names,
                Err(Error::NotFound) => vec![],
                Err(error) => return Err(error.into()),
            };
            count += names.len();
            ensure!(count <= 8192, "the save folder has too many files");
            for name in names {
                cancel.check()?;
                let name = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                let facts = match storage.metadata(Mount::Save, &name) {
                    Ok(found) => found,
                    Err(Error::Unsupported(_)) => None,
                    Err(error) => return Err(error.into()),
                };
                if facts.as_ref().is_some_and(|facts| facts.is_directory) {
                    ensure!(name.matches('/').count() < 16, "the save folder is too deep");
                    wait.push(name);
                    continue;
                }
                if facts.as_ref().and_then(|facts| facts.size).is_some_and(|size| size > LIMIT as u64) {
                    log::warn!("Whale: {name} is too large and was left out");
                    continue;
                }
                let time = facts.and_then(|facts| facts.modified_ms).unwrap_or(0);
                let bytes = storage.read(&path(&name)?).with_context(|| name.clone())?;
                written.put(&name, (bytes.into(), time));
            }
        }
        Ok(Self { storage: Some(storage), written, ..Self::default() })
    }
    pub fn get(&self, name: &str) -> Option<Arc<[u8]>> {
        self.written.get(name).map(|(bytes, _)| bytes)
    }
    /// When a file was written, in milliseconds since 1970.
    pub fn time(&self, name: &str) -> Option<i64> {
        self.written.get(name).map(|(_, time)| time)
    }
    pub fn put(&mut self, name: &str, bytes: Vec<u8>, time: i64) {
        let bytes: Arc<[u8]> = bytes.into();
        self.written.put(name, (bytes.clone(), time));
        self.queue.push_back(Change::Put(Written::key(name), bytes));
    }
    pub fn remove(&mut self, name: &str) -> bool {
        let there = self.written.remove(name);
        if there {
            self.queue.push_back(Change::Remove(Written::key(name)));
        }
        there
    }
    /// A file that is moved keeps its time.
    pub fn copy(&mut self, from: &str, to: &str, moves: bool) -> bool {
        let Some((bytes, time)) = self.written.get(from) else { return false };
        let (from, to) = (Written::key(from), Written::key(to));
        if from == to {
            return true;
        }
        self.written.put(&to, (bytes.clone(), time));
        if moves {
            self.written.remove(&from);
            self.queue.push_back(Change::Rename(from, to));
        } else {
            self.queue.push_back(Change::Put(to, bytes));
        }
        true
    }

    fn change(storage: &Arc<dyn ClientStorage>, change: Change) -> Result<Option<Box<dyn StorageWrite>>> {
        match change {
            Change::Put(name, bytes) => {
                let path = path(&name)?;
                match storage.begin_write_atomic(&path, bytes.clone()) {
                    Ok(write) => return Ok(Some(write)),
                    Err(Error::Unsupported(_)) => storage.write_atomic(&path, &bytes)?,
                    Err(error) => return Err(error.into()),
                }
            }
            Change::Remove(name) => match storage.remove(&path(&name)?) {
                Ok(()) | Err(Error::NotFound) => {}
                Err(error) => return Err(error.into()),
            },
            Change::Rename(from, to) => {
                let (from, to) = (path(&from)?, path(&to)?);
                match storage.rename_replace(&from, &to) {
                    Ok(()) => {}
                    Err(Error::Unsupported(_)) => {
                        let bytes = storage.read(&from)?;
                        storage.write_atomic(&to, &bytes)?;
                        storage.remove(&from)?;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(None)
    }
    /// Goes on with what is to be written.
    pub fn poll(&mut self) -> Result<()> {
        loop {
            if let Some(write) = &mut self.writing {
                match write.poll()? {
                    StorageWriteState::Pending => return Ok(()),
                    StorageWriteState::Ready => {}
                    StorageWriteState::Failed(error) => log::error!("Whale: a file could not be written: {error}"),
                }
                self.writing = None;
            }
            let (Some(storage), Some(change)) = (&self.storage, self.queue.pop_front()) else { return Ok(()) };
            self.writing = Self::change(storage, change)?;
        }
    }
    /// Writes everything that is still waiting.
    pub fn flush(&mut self) -> Result<()> {
        let Some(storage) = self.storage.clone() else { return Ok(()) };
        while self.writing.is_some() {
            self.poll()?;
            std::thread::yield_now();
        }
        for change in std::mem::take(&mut self.queue) {
            match change {
                Change::Put(name, bytes) => storage.write_atomic(&path(&name)?, &bytes)?,
                other => {
                    Self::change(&storage, other)?;
                }
            }
        }
        Ok(())
    }
}
