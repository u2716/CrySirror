// SPDX-License-Identifier: MPL-2.0
//! Content keys of immutable scene declarations. Font generations and the
//! asset store are resolved at use time, independently of the declaration.
use super::*;
use crysirror_scene::layer::LayerSpec;
use std::{
    cell::RefCell,
    io::{self, Write},
    sync::Weak,
};

struct HashWriter {
    hash: blake3::Hasher,
    remaining: usize,
}

impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.remaining = self.remaining.checked_sub(bytes.len()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot definition byte budget",
            )
        })?;
        self.hash.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// A page without font references has no suffix to hash at draw time.
// Retain just the finished digest, including when it is placed in a parent.
enum PageHash {
    Fixed(blake3::Hash),
    Fonts(Box<blake3::Hasher>),
}

impl PageHash {
    fn finalize(&self) -> blake3::Hash {
        match self {
            Self::Fixed(hash) => *hash,
            Self::Fonts(state) => state.finalize(),
        }
    }
}

enum Definition {
    Transparent,
    Draw {
        hash: PageHash,
        fonts: Vec<String>,
        child_depth: usize,
    },
}

impl Definition {
    fn child_depth(&self) -> usize {
        match self {
            Self::Transparent => 0,
            Self::Draw { child_depth, .. } => *child_depth,
        }
    }

    fn build(
        size: [u32; 2],
        layers: &[LayerSpec],
        graph: &mut PageGraph,
        depth: usize,
    ) -> Result<Self> {
        ensure!(depth <= 16, "snapshot definition nesting budget");
        ensure!(
            layers.len() <= crysirror_scene::layer::MAX_LAYERS,
            "snapshot page node budget"
        );
        if !layers.is_empty()
            && layers.iter().all(|l| {
                matches!(&l.paint,Paint::Solid{color} if *color==[0;4])
                    && l.filter.is_none()
                    && l.blend == crysirror_scene::layer::Blend::Normal
            })
        {
            Paint::Snapshot {
                size,
                layers: Arc::new(layers.to_vec()),
            }
            .validate()?;
            return Ok(Self::Transparent);
        }

        let mut writer = HashWriter {
            hash: blake3::Hasher::new(),
            remaining: (layers.len() * 2048).max(4 << 20),
        };
        let mut fonts = BTreeSet::new();
        let mut child_depth = 0;
        let mut chunks = io::BufWriter::with_capacity(32 << 10, &mut writer);
        // Hash a page's own declarations. A child contributes its content
        // digest at every placement; its backing is processed once. No tree
        // expansion or pointer value becomes part of the texture identity.
        chunks.write_all(b"CrySirror snapshot page v2\0")?;
        serde_json::to_writer(&mut chunks, &size)?;
        let empty = Arc::new(Vec::new());
        for layer in layers {
            let paint = match &layer.paint {
                Paint::CoverageWrite { paint } => paint.as_ref(),
                p => p,
            };
            if let Paint::Snapshot {
                size: child_size,
                layers: children,
            } = paint
            {
                let child = graph.page(*child_size, children, depth + 1)?;
                child_depth = child_depth.max(1 + child.child_depth());
                let mut placement = layer.clone();
                let paint = match &mut placement.paint {
                    Paint::CoverageWrite { paint } => paint.as_mut(),
                    p => p,
                };
                if let Paint::Snapshot { layers, .. } = paint {
                    *layers = empty.clone();
                }
                serde_json::to_writer(&mut chunks, &placement)?;
                match child.as_ref() {
                    Definition::Transparent => chunks.write_all(b"T")?,
                    Definition::Draw {
                        hash,
                        fonts: aliases,
                        ..
                    } => {
                        chunks.write_all(b"D")?;
                        chunks.write_all(hash.finalize().as_bytes())?;
                        fonts.extend(aliases.iter().cloned());
                    }
                }
            } else {
                serde_json::to_writer(&mut chunks, layer)?;
                match paint {
                    Paint::Text { font, .. } => {
                        fonts.insert(font.clone());
                    }
                    Paint::GlyphRun { font, glyphs, .. } => {
                        fonts.insert(font.clone());
                        fonts.extend(glyphs.iter().filter_map(|g| g.font.clone()));
                    }
                    _ => {}
                }
            }
            chunks.write_all(b"\n")?;
        }
        chunks.flush()?;
        drop(chunks);
        Ok(Self::Draw {
            hash: if fonts.is_empty() {
                PageHash::Fixed(writer.hash.finalize())
            } else {
                PageHash::Fonts(Box::new(writer.hash))
            },
            fonts: fonts.into_iter().collect(),
            child_depth,
        })
    }

    fn key(&self, assets: &Assets, owner: u32, size: [u32; 2]) -> Result<String> {
        let Self::Draw { hash, fonts, .. } = self else {
            return Ok(format!(
                "snapshot:{}:{owner}:transparent:{}x{}",
                assets.store_id(),
                size[0],
                size[1]
            ));
        };
        let PageHash::Fonts(state) = hash else {
            return Ok(format!(
                "snapshot:{}:{owner}:{}",
                assets.store_id(),
                hash.finalize()
            ));
        };
        let mut hash = (**state).clone();
        for font in fonts {
            hash.update(font.as_bytes());
            hash.update(
                assets
                    .text
                    .for_client(crysirror_core::state::ClientId(owner))
                    .font_digest(font)?
                    .as_bytes(),
            );
        }
        Ok(format!(
            "snapshot:{}:{owner}:{}",
            assets.store_id(),
            hash.finalize()
        ))
    }
}

type PageKey = (usize, [u32; 2]);
type Entry = (Weak<Vec<LayerSpec>>, Arc<Definition>);

// A tiled snapshot can reference hundreds of small pages. Rebuilding every
// page whenever their count crosses a fixed entry limit defeats memoization.
// Charge compact entries and retained hashers against the former hasher budget.
// The flat per-entry estimate includes map nodes, the FIFO and Arc metadata.
const CACHE_BYTES: usize = 128 * std::mem::size_of::<blake3::Hasher>();
const SLOT_BYTES: usize = 256;

#[derive(Default)]
struct Definitions {
    entries: BTreeMap<PageKey, Entry>,
    order: std::collections::VecDeque<(PageKey, usize)>,
    bytes: usize,
}

impl Definitions {
    fn lookup(&self, key: PageKey) -> Option<Arc<Definition>> {
        self.entries
            .get(&key)
            .filter(|(weak, _)| weak.strong_count() != 0)
            .map(|(_, value)| value.clone())
    }

    fn insert(&mut self, key: PageKey, layers: &Arc<Vec<LayerSpec>>, value: &Arc<Definition>) {
        let mut bytes = SLOT_BYTES;
        if let Definition::Draw {
            hash: PageHash::Fonts(_),
            fonts,
            ..
        } = value.as_ref()
        {
            let names = fonts.iter().map(String::len).sum::<usize>();
            if names > 8192 {
                return;
            }
            bytes += std::mem::size_of::<blake3::Hasher>()
                + fonts.capacity() * std::mem::size_of::<String>()
                + fonts.iter().map(String::capacity).sum::<usize>();
        }
        if bytes > CACHE_BYTES || self.entries.contains_key(&key) {
            return;
        }
        while self.bytes + bytes > CACHE_BYTES {
            let (old, charge) = self.order.pop_front().expect("charged snapshot definition");
            self.entries.remove(&old);
            self.bytes -= charge;
        }
        self.order.push_back((key, bytes));
        self.entries
            .insert(key, (Arc::downgrade(layers), value.clone()));
        self.bytes += bytes;
    }
}

thread_local! {
    // Weak keys keep retired addresses from being reused, without retaining
    // drawing surfaces. Copy-on-write edits get different keys.
    static DEFINITIONS: RefCell<Definitions> = RefCell::new(Definitions::default());
}

#[derive(Default)]
struct PageGraph {
    seen: BTreeMap<PageKey, Arc<Definition>>,
}

impl PageGraph {
    fn page(
        &mut self,
        size: [u32; 2],
        layers: &Arc<Vec<LayerSpec>>,
        depth: usize,
    ) -> Result<Arc<Definition>> {
        ensure!(depth <= 16, "snapshot definition nesting budget");
        let key = (Arc::as_ptr(layers) as usize, size);
        if let Some(value) = self.seen.get(&key) {
            ensure!(
                depth + value.child_depth() <= 16,
                "snapshot definition nesting budget"
            );
            return Ok(value.clone());
        }
        ensure!(
            self.seen.len() < crysirror_scene::layer::MAX_LAYERS,
            "distinct snapshot page budget"
        );
        let cached = DEFINITIONS.with(|cache| cache.borrow().lookup(key));
        let value = if let Some(value) = cached {
            value
        } else {
            let value = Arc::new(Definition::build(size, layers, self, depth)?);
            DEFINITIONS.with(|e| e.borrow_mut().insert(key, layers, &value));
            value
        };
        ensure!(
            depth + value.child_depth() <= 16,
            "snapshot definition nesting budget"
        );
        ensure!(
            self.seen.len() < crysirror_scene::layer::MAX_LAYERS,
            "distinct snapshot page budget"
        );
        self.seen.insert(key, value.clone());
        Ok(value)
    }
}

fn definition_for(size: [u32; 2], layers: &Arc<Vec<LayerSpec>>) -> Result<Arc<Definition>> {
    // A root hit has no parent depth or traversal state to account for.
    let key = (Arc::as_ptr(layers) as usize, size);
    if let Some(value) = DEFINITIONS.with(|cache| cache.borrow().lookup(key)) {
        return Ok(value);
    }
    PageGraph::default().page(size, layers, 0)
}

pub(super) fn cached(
    assets: &Assets,
    owner: u32,
    size: [u32; 2],
    layers: &Arc<Vec<LayerSpec>>,
) -> Result<String> {
    definition_for(size, layers)?.key(assets, owner, size)
}

pub(super) fn uncached(
    assets: &Assets,
    owner: u32,
    size: [u32; 2],
    layers: &[LayerSpec],
) -> Result<String> {
    Definition::build(size, layers, &mut PageGraph::default(), 0)?.key(assets, owner, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_frame_reuses_declarations_and_does_not_pin_surface_data() {
        DEFINITIONS.with(|c| *c.borrow_mut() = Definitions::default());
        let base: LayerSpec = serde_json::from_value(serde_json::json!({
            "id":1,"rect":[0,0,3,2],"paint":{"kind":"solid","color":[111,22,33,255]}
        }))
        .unwrap();
        let mut grid = Vec::new();
        // More than the old 128 full hash states, but comfortably within
        // the byte allowance for compact digests.
        for i in 0..384 {
            let mut tile = base.clone();
            tile.id = i + 1;
            let layers = Arc::new(vec![tile]);
            let d = definition_for([3, 2], &layers).unwrap();
            let Definition::Draw {
                hash: PageHash::Fixed(actual),
                ..
            } = d.as_ref()
            else {
                panic!("static tile")
            };
            let Definition::Draw { hash: expected, .. } =
                Definition::build([3, 2], &layers, &mut PageGraph::default(), 0).unwrap()
            else {
                panic!("tile declaration")
            };
            assert_eq!(*actual, expected.finalize());
            grid.push((layers, d));
        }
        for (layers, d) in &grid {
            assert!(Arc::ptr_eq(d, &definition_for([3, 2], layers).unwrap()));
            assert_eq!(Arc::strong_count(layers), 1);
        }
        let dead = Arc::downgrade(&grid[0].0);
        drop(grid);
        assert!(dead.upgrade().is_none());
        for _ in 0..(CACHE_BYTES / SLOT_BYTES) * 2 {
            let tile = Arc::new(vec![base.clone()]);
            definition_for([3, 2], &tile).unwrap();
        }
        DEFINITIONS.with(|c| {
            let c = c.borrow();
            assert!(c.bytes <= CACHE_BYTES);
            assert_eq!(c.order.len(), c.entries.len());
            assert_eq!(c.entries.len(), CACHE_BYTES / SLOT_BYTES);
            assert_eq!(c.bytes, c.order.iter().map(|v| v.1).sum::<usize>());
        });
    }

    #[test]
    fn font_references_keep_the_appendable_hash_and_are_charged() {
        let layers = Arc::new(Vec::new());
        let make = |font: String| {
            Arc::new(Definition::Draw {
                hash: PageHash::Fonts(Box::new(blake3::Hasher::new())),
                fonts: vec![font],
                child_depth: 0,
            })
        };
        let mut cache = Definitions::default();
        let addr = Arc::as_ptr(&layers) as usize;
        cache.insert((addr, [3, 4]), &layers, &make("f".repeat(8193)));
        assert_eq!(cache.bytes, 0);
        let value = make("font".into());
        cache.insert((addr, [3, 4]), &layers, &value);
        let charge = cache.bytes;
        assert!(charge >= SLOT_BYTES + std::mem::size_of::<blake3::Hasher>() + 4);
        cache.insert((addr, [3, 4]), &layers, &value);
        assert_eq!(cache.bytes, charge);
        for size in 1..=128 {
            cache.insert((addr, [2, size]), &layers, &value);
        }
        assert!(!cache.entries.contains_key(&(addr, [3, 4])));
        assert_eq!(cache.entries.len() * charge, cache.bytes);
        assert!(cache.bytes <= CACHE_BYTES);
    }

    #[test]
    fn immutable_pages_hash_without_an_expanded_json_allocation() {
        let leaf: LayerSpec = serde_json::from_value(serde_json::json!({
            "id":1,"rect":[0,0,1,1],"paint":{"kind":"solid","color":[111,22,33,255]}
        }))
        .unwrap();
        let mut children = vec![leaf.clone()];
        for id in 2..=3200 {
            let mut child = leaf.clone();
            child.id = id;
            child.parent = Some(1);
            children.push(child);
        }
        let mut page = leaf.clone();
        page.parent = Some(1);
        page.id = 2;
        page.paint = Paint::Snapshot {
            size: [1, 1],
            layers: Arc::new(children),
        };
        let mut placements = vec![leaf];
        for id in 2..=9 {
            let mut copy = page.clone();
            copy.id = id;
            placements.push(copy);
        }
        let mut layers = Arc::new(placements); // >25,000 expanded layers
        let mut graph = PageGraph::default();
        let previous = graph.page([1, 1], &layers, 0).unwrap();
        assert_eq!(graph.seen.len(), 2);
        assert!(graph.page([1, 1], &layers, 16).is_err());
        assert!(PageGraph::default().page([1, 1], &layers, 16).is_err());
        assert!(Arc::ptr_eq(
            &previous,
            &definition_for([1, 1], &layers).unwrap()
        ));
        fn digest(value: &Definition) -> blake3::Hash {
            let Definition::Draw { hash, .. } = value else {
                panic!("visible scene")
            };
            hash.finalize()
        }
        let duplicate = Arc::new(
            layers
                .iter()
                .cloned()
                .map(|mut layer| {
                    if let Paint::Snapshot { layers, .. } = &mut layer.paint {
                        *layers = Arc::new((**layers).clone());
                    }
                    layer
                })
                .collect(),
        );
        assert_eq!(
            digest(&previous),
            digest(&definition_for([1, 1], &duplicate).unwrap())
        );
        Arc::make_mut(&mut layers)[2].opacity = 128;
        assert_ne!(
            digest(&previous),
            digest(&definition_for([1, 1], &layers).unwrap())
        );
        let mut changed = (*layers).clone();
        let Paint::Snapshot { layers: child, .. } = &mut changed[1].paint else {
            panic!("nested page")
        };
        Arc::make_mut(child)[1].rect[0] = 0.5;
        assert_ne!(
            digest(&definition_for([1, 1], &layers).unwrap()),
            digest(&definition_for([1, 1], &Arc::new(changed)).unwrap())
        );
    }
}
