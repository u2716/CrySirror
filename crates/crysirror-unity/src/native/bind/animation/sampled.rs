// SPDX-License-Identifier: MPL-2.0
//! File-backed clips are immutable. Cache the decoded curves and resolved
//! script slots together; sample time, graph weights and transforms stay live.
use super::{Clip, Engine, Kind, R, Source, anyhow_err, props, read_clip, root_motion, slots};
use crate::native::assets::Files;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

pub(super) struct Sample {
    pub clip: Clip,
    pub types: Vec<String>,
    pub track: Option<root_motion::Track>,
    start: std::sync::OnceLock<super::offset::Frame>,
}

impl Sample {
    fn new(clip: Clip, types: Vec<String>) -> Self {
        let track = root_motion::Track::read(&clip);
        Self { clip, types, track, start: Default::default() }
    }

    pub(super) fn start(&self) -> super::offset::Frame {
        *self.start.get_or_init(|| super::offset::Frame::start(&self.clip))
    }

    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.clip.allocated_bytes()
            + self.types.capacity() * size_of::<String>()
            + self.types.iter().map(String::capacity).sum::<usize>()
    }
}

// This is an extra pool for direct samples, not controller-owned clips.
// Avoid retaining raw reader handles or the much larger decoded field trees.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 128;

#[derive(Default)]
pub(crate) struct Samples {
    lru: VecDeque<(Source, Arc<Sample>)>,
    bytes: usize,
}

impl Samples {
    pub(crate) fn retire(&mut self, file: usize) {
        self.lru.retain(|(source, sample)| {
            if source.file != file {
                return true;
            }
            self.bytes -= sample.bytes();
            false
        });
    }

    fn read(files: &mut Files, src: Source) -> R<Arc<Sample>> {
        let entries = &mut files.sampled_clips.lru;
        if let Some(i) = entries.iter().rposition(|(source, _)| *source == src) {
            let item = entries.remove(i).unwrap();
            let result = item.1.clone();
            entries.push_back(item);
            return Ok(result);
        }
        let mut types = Vec::new();
        let clip = read_clip(files, src, &mut HashMap::new(), &mut types)?;
        let sample = Arc::new(Sample::new(clip, types));
        let n = sample.bytes();
        if n <= MAX_BYTES {
            let pool = &mut files.sampled_clips;
            while pool.lru.len() >= MAX_ENTRIES || pool.bytes + n > MAX_BYTES {
                let (_, old) = pool.lru.pop_front().unwrap();
                pool.bytes -= old.bytes();
            }
            pool.bytes += n;
            pool.lru.push_back((src, sample.clone()));
        }
        Ok(sample)
    }
}

pub(super) fn for_sample(e: &Engine, id: i32) -> R<Arc<Sample>> {
    let source = {
        let w = e.world()?;
        match &w.obj(id)?.kind {
            Kind::Asset(a) => a.source,
            _ => None,
        }
    };
    if let Some(src) = source {
        return Samples::read(&mut *e.files()?, src);
    }
    // Live objects may have new curves on every evaluation.
    let mut clip = props::with_fields(e, id, |f, _| Clip::decode(f))?.map_err(anyhow_err)?;
    slots::intern(&mut *e.files()?, None, &mut clip);
    Ok(Arc::new(Sample::new(clip, Vec::new())))
}

#[test]
#[ignore = "requires UNITY_GENERIC_ANIMATION_BUNDLES"]
fn installed_direct_sampling_reuses_curves_and_releases_the_source() -> anyhow::Result<()> {
    use crysirror_core::path::{Mount, VfsPath};
    let mut checked = 0;
    let mut reused = std::time::Duration::ZERO;
    let mut fresh = std::time::Duration::ZERO;
    for path in std::env::split_paths(&std::env::var_os("UNITY_GENERIC_ANIMATION_BUNDLES").unwrap())
    {
        let bundle =
            crate::bundle::Bundle::open(crysirror_resource::io::memory(std::fs::read(path)?))?;
        let engine = crate::native::session::empty_engine(&bundle.engine_version, [320, 180]);
        let mut files = engine.files()?;
        let index = files.open_bundle(&VfsPath::new(Mount::Asset, "anim.unity3d")?, bundle)?;
        let ids = files.bundles[index]
            .files
            .iter()
            .flat_map(|&file| {
                files.files[file]
                    .file
                    .objects
                    .iter()
                    .filter(|obj| obj.class_id == 74)
                    .map(move |obj| Source {
                        file,
                        path_id: obj.path_id,
                    })
            })
            .collect::<Vec<_>>();
        for src in ids {
            let first = Samples::read(&mut files, src)?;
            let t = std::time::Instant::now();
            let next = Samples::read(&mut files, src)?;
            reused += t.elapsed();
            let mut scripts = Vec::new();
            let t = std::time::Instant::now();
            let mut reference = read_clip(&mut files, src, &mut HashMap::new(), &mut scripts)?;
            fresh += t.elapsed();
            assert_eq!(scripts, next.types);
            if first.bytes() <= MAX_BYTES {
                assert!(Arc::ptr_eq(&first, &next));
                checked += 1;
            }
            let d = reference.duration();
            for t in [0., d * 0.37, d, d * 1.25] {
                assert_eq!(next.clip.bound_pose(t), reference.bound_pose(t));
            }
            reference.looping = false;
            assert_eq!(
                next.clip.bound_pose_with_loop(d, false),
                reference.bound_pose(d)
            );
            assert!(files.sampled_clips.bytes <= MAX_BYTES);
            assert!(files.sampled_clips.lru.len() <= MAX_ENTRIES);
        }
        files.unload_bundle(index);
        assert_eq!(files.sampled_clips.bytes, 0);
        assert!(files.sampled_clips.lru.is_empty());
    }
    assert!(checked > 0);
    eprintln!("direct clip sampling: {checked} reused, lookup {reused:?}, decode {fresh:?}");
    Ok(())
}
