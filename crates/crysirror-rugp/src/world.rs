// SPDX-License-Identifier: MPL-2.0
//! The objects of a game: all of its archives as one tree of names. What a
//! script needs at once is read before it starts, pictures and sounds later.
use crate::model::{self, Object, Pointer};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
};
use crysirror_formats_arc::rugp::{self, Index, Refer, Tree, vorbis::Setups};
use crysirror_tasks::Cancellation;
use unicode_normalization::UnicodeNormalization;
use std::{collections::HashMap, sync::Arc};

/// The largest object that is read.
const LIMIT: u32 = 256 << 20;
/// What the list of the pictures of a film lies in.
const FILM_HEAD: u32 = 2 << 20;

struct Archive {
    reader: Arc<dyn AssetReader>,
    tree: Tree,
}

pub(crate) struct World {
    storage: Arc<dyn ClientStorage>,
    /// The library of the scripts of the original, for texts that only it has.
    pub library: Option<Arc<[u8]>>,
    /// What sounds of the third version need of the program.
    pub setups: Setups,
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
        || matches!(class, "CAC7Ti" | "Cr6Ti" | "Cr8CT" | "CBg2d" | "CRsi" | "COptimizedObs")
}

fn inside(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.into() } else { format!("{folder}/{name}") }
}

impl World {
    /// One of objects that are there already, for tests.
    #[cfg(test)]
    pub fn of(storage: Arc<dyn ClientStorage>, objects: Vec<(&str, Object)>, style: rugp::Style) -> Self {
        struct Nothing;
        impl AssetReader for Nothing {
            fn len(&self) -> crysirror_core::Result<u64> {
                Ok(0)
            }
            fn read_at(&self, _: u64, _: &mut [u8]) -> crysirror_core::Result<usize> {
                Ok(0)
            }
        }
        let mut tree = Tree::default();
        tree.style = style;
        let class = rugp::Class::new("CRio", 1);
        tree.nodes.push(rugp::Node { name: "".into(), class, typed: false, index: 0, flags: 0, place: None, up: None, kids: vec![] });
        Self {
            storage,
            library: None,
            setups: Setups::default(),
            archives: vec![Archive { reader: Arc::new(Nothing), tree }],
            names: objects.iter().map(|(key, _)| ((*key).to_owned(), (0, 0))).collect(),
            arguments: HashMap::new(),
            objects: objects.into_iter().map(|(key, own)| (key.to_owned(), Arc::new(own))).collect(),
            folder: String::new(),
        }
    }
    /// The paths of all objects of a class.
    pub fn keys_of(&self, class: &str) -> Vec<String> {
        let tree = &self.archives[0].tree;
        let found = tree.nodes.iter().enumerate().filter(|(_, node)| node.place.is_some() && &*node.class.name == class);
        found.map(|(node, _)| tree.path(node)).collect()
    }
    pub fn load(storage: Arc<dyn ClientStorage>, file: &str, cancel: &Cancellation) -> Result<Self> {
        let open = |name: &str| -> Result<Arc<dyn AssetReader>> {
            Ok(storage.open_asset(&VfsPath::new(Mount::Asset, name)?).with_context(|| name.to_owned())?)
        };
        let main = open(file)?;
        let (tree_, reader) = if file.to_ascii_lowercase().ends_with(".ici") {
            let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            let index = read(main.as_ref(), 0, usize::try_from(main.len()?)?)?;
            let (reader, tree, _) = joined(&index, |name| open(&inside(folder, name)))?;
            (tree, reader)
        } else {
            (tree(main.as_ref())?, main)
        };
        let mut world = Self {
            setups: Setups::default(),
            archives: vec![Archive { tree: tree_, reader }],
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
        if world.hidden() {
            return world.later(cancel);
        }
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
    /// The third version reads its objects when they are asked for, but its
    /// sounds need something of the program.
    fn later(mut self, cancel: &Cancellation) -> Result<Self> {
        for name in self.storage.list(Mount::Asset, &self.folder)? {
            cancel.check()?;
            if !name.to_ascii_lowercase().ends_with(".exe") {
                continue;
            }
            let reader = self.storage.open_asset(&VfsPath::new(Mount::Asset, &inside(&self.folder, &name))?)?;
            let size = reader.len()?;
            if size > 64 << 20 {
                continue;
            }
            if let Ok(own) = Setups::find(&read(reader.as_ref(), 0, size as usize)?) {
                self.setups = own;
                break;
            }
        }
        if self.setups.is_empty() {
            log::warn!("rUGP: no program beside the game, so there is no sound");
        }
        Ok(self)
    }
    /// Whether it is a game of the third version.
    pub fn hidden(&self) -> bool {
        self.archives[0].tree.style.hidden
    }
    /// The first object of a class.
    pub fn sole(&self, class: &str) -> Option<String> {
        let tree = &self.archives[0].tree;
        let node = tree.nodes.iter().position(|node| node.place.is_some() && &*node.class.name == class)?;
        Some(tree.path(node))
    }
    /// Some bytes of an object that is known by its place.
    pub fn slice(&self, key: &str, at: u64, size: u32) -> Result<Vec<u8>> {
        let (_, place) = rugp::placed(key.rsplit('/').next().unwrap_or_default()).context("no place")?;
        ensure!(at + u64::from(size) <= u64::from(place.size), "beyond the end of {key}");
        read(self.archives[0].reader.as_ref(), place.at + at, size as usize)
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
            let Archive { reader, tree } = &self.archives[0];
            if &*own.class.name == "CRsi" {
                let data = read(reader.as_ref(), place.at, place.size.min(FILM_HEAD) as usize)?;
                let object = model::load(&data, &own.class.clone(), own, tree.style)?.0;
                let ends = |own: &model::Frames| own.at + u64::from(own.size) <= u64::from(place.size);
                ensure!(!matches!(&object, Object::Film(film) if !film.frames.iter().all(ends)), "{key} ends early");
                return Ok(object);
            }
            ensure!(place.size <= LIMIT, "{key} is too large");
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
