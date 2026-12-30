// SPDX-License-Identifier: MPL-2.0
//! The objects of a game: all of its archives as one tree of names. What a
//! script needs at once is read before it starts, pictures and sounds later.
use crate::model::{self, Object, Pointer};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
};
use crysirror_formats_arc::rugp::{self, Index, Refer, Tree};
use crysirror_tasks::Cancellation;
use unicode_normalization::UnicodeNormalization;
use std::{collections::HashMap, sync::Arc};

/// The largest object that is read.
const LIMIT: u32 = 256 << 20;

struct Archive {
    reader: Arc<dyn AssetReader>,
    tree: Tree,
}

pub(crate) struct World {
    storage: Arc<dyn ClientStorage>,
    /// The library of the scripts of the original, for texts that only it has.
    pub library: Option<Arc<[u8]>>,
    archives: Vec<Archive>,
    /// Paths without the project they begin with.
    names: HashMap<String, (usize, usize)>,
    /// Those that stand for what a function is called with, by their place.
    arguments: HashMap<String, u32>,
    objects: HashMap<String, Arc<Object>>,
    /// Folder of the archive.
    folder: String,
}

pub(crate) fn read(reader: &dyn AssetReader, at: u64, size: usize) -> Result<Vec<u8>> {
    let mut out = vec![0; size];
    let mut done = 0;
    while done < size {
        let count = reader.read_at(at + done as u64, &mut out[done..])?;
        ensure!(count > 0, "the archive ends too early");
        done += count;
    }
    Ok(out)
}

/// An archive that is cut into files.
struct Joined(Vec<(Arc<dyn AssetReader>, u64, u64)>);
impl AssetReader for Joined {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.0.iter().map(|(_, at, size)| at + size).max().unwrap_or(0))
    }
    fn read_at(&self, offset: u64, output: &mut [u8]) -> crysirror_core::Result<usize> {
        let Some((reader, at, size)) = self.0.iter().find(|(_, at, size)| (*at..at + size).contains(&offset)) else {
            return Ok(0);
        };
        let count = output.len().min(usize::try_from(at + size - offset).unwrap_or(usize::MAX));
        reader.read_at(offset - at, &mut output[..count])
    }
}

/// Opens an archive by its index file, which knows the others by name.
pub(crate) fn joined(index: &[u8], open: impl Fn(&str) -> Result<Arc<dyn AssetReader>>) -> Result<(Arc<dyn AssetReader>, Tree, Index)> {
    let index = Index::parse(index)?;
    let mut parts = vec![];
    for part in &index.parts {
        parts.push((open(&part.name)?, part.at, part.size));
    }
    let reader = Joined(parts);
    let (tree, _) = Tree::parse(&read(&reader, index.tree.at, index.tree.size as usize)?)?;
    Ok((Arc::new(reader), tree, index))
}

/// The tree lies at the front; how long it is shows only when it is read.
pub(crate) fn tree(reader: &dyn AssetReader) -> Result<Tree> {
    let whole = usize::try_from(reader.len()?)?;
    let mut size = whole.min(1 << 20);
    loop {
        match Tree::parse(&read(reader, 0, size)?) {
            Ok((tree, _)) => return Ok(tree),
            Err(error) if size == whole => return Err(error),
            Err(_) => size = whole.min(size * 4),
        }
    }
}

/// Media are not kept, they are read when something shows or plays them.
fn heavy(class: &str) -> bool {
    class.starts_with("CRip") || matches!(class, "CS5i" | "CBmp" | "CWave" | "CrelicHicompAudio" | "CIcon")
}

fn inside(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.into() } else { format!("{folder}/{name}") }
}

impl World {
    pub fn load(storage: Arc<dyn ClientStorage>, file: &str, cancel: &Cancellation) -> Result<Self> {
        let open = |name: &str| -> Result<Arc<dyn AssetReader>> {
            Ok(storage.open_asset(&VfsPath::new(Mount::Asset, name)?).with_context(|| name.to_owned())?)
        };
        let main = open(file)?;
        let mut world = Self {
            archives: vec![Archive { tree: tree(main.as_ref())?, reader: main }],
            names: HashMap::new(),
            arguments: HashMap::new(),
            objects: HashMap::new(),
            folder: file.rsplit_once('/').map_or(String::new(), |(folder, _)| folder.to_owned()),
            storage: storage.clone(),
            library: None,
        };
        let beside = storage.list(Mount::Asset, &world.folder).unwrap_or_default();
        if let Some(name) = beside.iter().find(|name| name.eq_ignore_ascii_case("Vm60.dll")) {
            let reader = open(&inside(&world.folder, name))?;
            let mut data = vec![0; reader.len()? as usize];
            reader.read_at(0, &mut data)?;
            world.library = Some(data.into());
        }
        world.enter(0, "");
        // Oceans that were taken out of the archive lie in folders beside it.
        let beside = format!("{file}.Op");
        for ocean in storage.list(Mount::Asset, &beside).unwrap_or_default() {
            let Some(name) = ocean.strip_suffix(".Op") else { continue };
            for part in storage.list(Mount::Asset, &format!("{beside}/{ocean}"))? {
                cancel.check()?;
                let reader = open(&format!("{beside}/{ocean}/{part}"))?;
                world.archives.push(Archive { tree: tree(reader.as_ref())?, reader });
                // Some systems take the marks of kana off in names of files.
                let part: String = part.nfc().collect();
                world.enter(world.archives.len() - 1, &format!("{name}/{part}/"));
            }
        }
        let small: Vec<String> = world
            .names
            .iter()
            .filter(|(_, (archive, node))| {
                let node = &world.archives[*archive].tree.nodes[*node];
                node.place.is_some() && !heavy(&node.class.name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in small {
            cancel.check()?;
            let object = world.read(&name).with_context(|| name.clone())?;
            world.objects.insert(name, Arc::new(object));
        }
        Ok(world)
    }
    fn enter(&mut self, archive: usize, before: &str) {
        let tree = &self.archives[archive].tree;
        for (i, node) in tree.nodes.iter().enumerate().skip(1) {
            let path = format!("{before}{}", tree.path(i));
            if node.typed {
                self.arguments.insert(path, node.index);
            } else if node.place.is_some() || !self.names.contains_key(&path) {
                self.names.insert(path, (archive, i));
            }
        }
    }

    /// Whether it is a game of the first version.
    pub fn first(&self) -> bool {
        self.archives[0].tree.style.schema < 0x10
    }
    /// The path of an object without the project.
    pub fn key(&self, refer: &Refer<Object>) -> String {
        let path = refer.path();
        let whole = path.join("/");
        if self.archives[0].tree.style.hidden {
            return whole;
        }
        if path.len() < 2 || self.known(&whole) {
            return whole;
        }
        path[1..].join("/")
    }
    fn known(&self, key: &str) -> bool {
        self.names.contains_key(key) || self.arguments.contains_key(key)
    }
    /// The path that a text gives, which names the archive first.
    pub fn named(&self, text: &str) -> Option<String> {
        let text = text.trim().replace("\\\\", "\\");
        let mut rest = &*text;
        loop {
            if self.known(rest) {
                return Some(rest.to_owned());
            }
            rest = rest.split_once('/')?.1;
        }
    }
    pub fn argument(&self, key: &str) -> Option<u32> {
        self.arguments.get(key).copied()
    }
    pub fn class<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        let Some((archive, node)) = self.names.get(key) else {
            return Some(rugp::placed(key.rsplit('/').next()?)?.0);
        };
        Some(&self.archives[*archive].tree.nodes[*node].class.name)
    }
    pub fn object(&self, key: &str) -> Option<&Object> {
        self.objects.get(key).map(|object| &**object)
    }
    pub fn shared(&self, key: &str) -> Option<Arc<Object>> {
        self.objects.get(key).cloned()
    }
    /// What a pointer leads to, when it is one of the small ones.
    pub fn at<'a>(&'a self, pointer: &'a Pointer) -> Option<&'a Object> {
        let refer = pointer.as_ref()?;
        refer.inner.get().or_else(|| self.object(&self.key(refer)))
    }
    /// Reads any object from its archive.
    pub fn read(&self, key: &str) -> Result<Object> {
        let Some(&(archive, node)) = self.names.get(key) else {
            let own = rugp::refer(key).with_context(|| format!("no object {key}"))?;
            let place = own.place.with_context(|| format!("{key} has no content"))?;
            ensure!(place.size <= LIMIT, "{key} is too large");
            let Archive { reader, tree } = &self.archives[0];
            let data = read(reader.as_ref(), place.at, place.size as usize)?;
            return Ok(model::load(&data, &own.class.clone(), own, tree.style)?.0);
        };
        let Archive { reader, tree } = &self.archives[archive];
        let own = &tree.nodes[node];
        let place = own.place.with_context(|| format!("{key} has no content"))?;
        ensure!(place.size <= LIMIT, "{key} is too large");
        let data = read(reader.as_ref(), place.at, place.size as usize)?;
        Ok(model::load(&data, &own.class, tree.own(node), tree.style)?.0)
    }
    /// A track of the disc that was put beside the game.
    pub fn track(&self, number: u32) -> Option<VfsPath> {
        let find = |folder: &str, name: &str| {
            let names = self.storage.list(Mount::Asset, folder).ok()?;
            names.into_iter().find(|own| own.eq_ignore_ascii_case(name))
        };
        let cd = find(&self.folder, "CD").map(|cd| inside(&self.folder, &cd));
        for folder in cd.iter().chain([&self.folder]) {
            for end in ["flac", "ogg", "wav", "mp3"] {
                if let Some(name) = find(folder, &format!("track{number:02}.{end}")) {
                    return VfsPath::new(Mount::Asset, &inside(folder, &name)).ok();
                }
            }
        }
        None
    }
}
