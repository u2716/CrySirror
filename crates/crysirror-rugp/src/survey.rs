// SPDX-License-Identifier: MPL-2.0
//! Reads out of an archive what the launcher has to know, or all of its objects
//! to see that none is misunderstood.
use crate::{
    model::{self, Object},
    world,
};
use anyhow::{Context, Result};
use crysirror_core::service::AssetReader;
use crysirror_formats_arc::rugp::{self, Place, Refer, Tree};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

/// The size of the screen of a game, when the archive holds one.
pub fn screen(archive: &dyn AssetReader) -> Option<[u32; 2]> {
    let mut head = [0; 4];
    archive.read_at(0, &mut head).ok()?;
    if !Tree::known(&head) {
        return None;
    }
    let tree = world::tree(archive).ok()?;
    tree.nodes.iter().find(|node| &*node.class.name == "CProcessOcean")?;
    let (i, node) = tree.nodes.iter().enumerate().find(|(_, node)| &*node.class.name == "CFrameBuffer")?;
    let place = node.place?;
    let data = world::read(archive, place.at, place.size as usize).ok()?;
    match model::load(&data, &node.class, tree.own(i), tree.style).ok()?.0 {
        Object::Frame(own) => Some([own.place[2], own.place[3]].map(|n| n.max(1) as u32)),
        _ => None,
    }
}

/// The size of the screen and the name of a game that is found by its index
/// file.
pub fn index(file: &[u8], open: impl Fn(&str) -> Result<Arc<dyn AssetReader>>) -> Result<([u32; 2], String)> {
    let (_, tree, index) = world::joined(file, open)?;
    tree.nodes.iter().find(|node| &*node.class.name == "CProcessOcean").context("no process")?;
    // Its scripts give the boxes this size, whatever they had before.
    Ok((crate::later::SIZE, index.title))
}

/// All objects of an archive, or of the one that an index file belongs to.
pub fn survey(file: &Path, show: &str) -> Result<()> {
    let open = |name: &str| -> Result<Arc<dyn AssetReader>> { Ok(Arc::new(Whole(File::open(file.with_file_name(name))?))) };
    let (reader, tree) = if file.extension().is_some_and(|own| own.eq_ignore_ascii_case("ici")) {
        let (reader, tree, index) = world::joined(&std::fs::read(file)?, open)?;
        println!("{}: {:?}", index.title, index.parts);
        (reader, tree)
    } else {
        let reader: Arc<dyn AssetReader> = Arc::new(Whole(File::open(file)?));
        let tree = world::tree(reader.as_ref())?;
        (reader, tree)
    };
    println!("{} objects", tree.nodes.len());
    let mut good = BTreeMap::<String, usize>::new();
    let mut bad = BTreeMap::<String, usize>::new();
    let mut wanted = BTreeSet::<String>::new();
    let mut check = |name: String, place: Place, own: Refer<Object>| -> Result<Vec<String>> {
        let class = own.class.clone();
        let bytes = world::read(reader.as_ref(), place.at, place.size as usize)?;
        let object = model::load(&bytes, &class, own, tree.style);
        let shown = !show.is_empty() && name.contains(show);
        let result = object.and_then(|(object, left)| {
            anyhow::ensure!(left == 0, "{left} bytes left");
            Ok(object)
        });
        let object = match result {
            Ok(object) => object,
            Err(error) => {
                let count = bad.entry(class.name.to_string()).or_default();
                *count += 1;
                if *count < 4 || shown {
                    println!("{name}: {error:?}");
                }
                return Ok(vec![]);
            }
        };
        *good.entry(class.name.to_string()).or_default() += 1;
        match &object {
            _ if !shown => {}
            Object::Script(script) => {
                println!("== {name}");
                let mut at = 0;
                for line in &script.lines {
                    println!("{at:5x} {:x} {:?}", line.flags, line.command);
                    at = line.next;
                }
            }
            Object::Orders(script) => {
                println!("== {name} {:x} {:x}", script.id, script.flags);
                println!("words {:?}\nlinks {:?}", String::from_utf16_lossy(&script.words), script.links);
                let mut at = 0;
                for line in &script.lines {
                    println!("{at:5x} {:x} {:?}", line.flags, line.order);
                    at = line.next;
                }
            }
            _ => println!("{name}: {:.3000}", format!("{object:?}")),
        }
        // What it leads to, as it tells itself.
        if !tree.style.hidden || matches!(object, Object::Picture(_) | Object::Figure(_) | Object::Film(_) | Object::Packed(_)) {
            return Ok(vec![]);
        }
        let text = format!("{object:?}");
        Ok(text.split('<').filter_map(|part| Some(part.split_once('>')?.0.split_once(' ')?.1.to_owned())).collect())
    };
    let mut known = HashSet::new();
    for (i, node) in tree.nodes.iter().enumerate() {
        if node.typed && !show.is_empty() && tree.path(i).contains(show) {
            println!("{} is argument {} {:#x}", tree.path(i), node.index, node.flags);
        }
        let Some(place) = node.place.filter(|_| !node.typed) else { continue };
        known.insert(place.at);
        let name = format!("{}@{:x}:{} {}", node.class.name, place.at, place.size, tree.path(i));
        wanted.extend(check(name, place, tree.own(i))?);
    }
    // Media and the like are in no tree.
    while let Some(path) = wanted.pop_first() {
        let Some(own) = rugp::refer(&path) else { continue };
        let Some(place) = own.place else { continue };
        if known.insert(place.at) {
            wanted.extend(check(path, place, own)?);
        }
    }
    println!("bad: {bad:?}\ngood: {good:?}");
    Ok(())
}

struct Whole(File);
impl AssetReader for Whole {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.0.metadata().map_err(io)?.len())
    }
    fn read_at(&self, offset: u64, output: &mut [u8]) -> crysirror_core::Result<usize> {
        let mut file = &self.0;
        file.seek(SeekFrom::Start(offset)).map_err(io)?;
        Ok(file.read(output).map_err(io)?)
    }
}
fn io(error: std::io::Error) -> crysirror_core::Error {
    crysirror_core::Error::Io(error.to_string())
}
