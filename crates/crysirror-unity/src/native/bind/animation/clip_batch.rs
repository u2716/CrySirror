// SPDX-License-Identifier: MPL-2.0
//! Decode immutable animation data in parallel. Only the calling thread
//! interns object references and assigns script slots, in controller order.
use super::overrides::Asset;
use crate::{
    animator::Clip,
    native::assets::{Files, Source},
};
use rayon::prelude::*;

pub(super) fn decode(files: &Files, src: Source) -> anyhow::Result<Clip> {
    if let Some(clip) = decode_motion(files, src)? {
        return Ok(clip);
    }
    Clip::decode(&files.decode(src)?)
}

fn decode_motion(files: &Files, src: Source) -> anyhow::Result<Option<Clip>> {
    let info = files.info(src)?;
    let file = &files.files[src.file].file;
    if info.class_id == 74 && file.format >= 14 && !file.big_endian
        && let Some(tree) = file.tree(&info)
    {
        let bytes = file.bytes(&info)?;
        // Unrecognized trees stay on the lossless decoder, including its errors.
        return Ok(tree.motion_clip(&bytes, &file.ref_types).ok());
    }
    Ok(None)
}

// Limit simultaneous expanded type trees by both count and serialized size.
// A single oversized clip follows the ordinary serial path.
const MAX_BATCH: usize = 16;
const BATCH_BYTES: u64 = 2 << 20;
pub(super) fn prefix(
    files: &Files,
    pending: &[Option<Asset>],
) -> Vec<(Source, anyhow::Result<Clip>)> {
    let mut sources = Vec::with_capacity(pending.len().min(MAX_BATCH));
    let mut bytes = 0;
    for &entry in pending.iter().take(MAX_BATCH) {
        let Some(Asset::File(src)) = entry else { break };
        bytes += files
            .info(src)
            .map_or(BATCH_BYTES + 1, |o| u64::from(o.size));
        if !sources.is_empty() && bytes > BATCH_BYTES {
            break;
        }
        sources.push(src);
    }
    let load = |src| (src, decode(files, src));
    if sources.len() < 2 || bytes < 32768 || cfg!(target_arch = "wasm32") {
        sources.into_iter().map(load).collect()
    } else {
        sources.into_par_iter().map(load).collect()
    }
}

#[test]
#[ignore = "UNITY_GENERIC_ANIMATION_BUNDLES with non-legacy animation clips"]
fn installed_batch_matches_serial_and_stops_at_runtime_overrides() -> anyhow::Result<()> {
    use crysirror_core::path::{Mount, VfsPath};
    let mut compared = 0;
    let (mut keys, mut old_bytes, mut compact_bytes) = (0, 0, 0);
    let mut batches = 0;
    let mut serial = std::time::Duration::ZERO;
    let mut parallel = std::time::Duration::ZERO;
    for path in std::env::split_paths(&std::env::var_os("UNITY_GENERIC_ANIMATION_BUNDLES").unwrap())
    {
        let bundle =
            crate::bundle::Bundle::open(crysirror_resource::io::memory(std::fs::read(path)?))?;
        let engine = crate::native::session::empty_engine(&bundle.engine_version, [320, 180]);
        let mut files = engine.files()?;
        let index = files.open_bundle(&VfsPath::new(Mount::Asset, "anim.unity3d")?, bundle)?;
        let mut ids = Vec::new();
        for &file in &files.bundles[index].files {
            for obj in &files.files[file].file.objects {
                if obj.class_id == 74 {
                    ids.push(Some(Asset::File(Source {
                        file,
                        path_id: obj.path_id,
                    })));
                }
            }
        }
        if ids.is_empty() {
            continue;
        }
        let first = ids[0];
        for boundary in [None, Some(Asset::Live(1))] {
            let got = prefix(&files, &[first, boundary, first]);
            assert_eq!(got.len(), 1);
        }
        let mut remaining = ids.as_slice();
        while !remaining.is_empty() {
            let start = std::time::Instant::now();
            let batch = prefix(&files, remaining);
            parallel += start.elapsed();
            assert!(!batch.is_empty() && batch.len() <= MAX_BATCH);
            batches += usize::from(batch.len() > 1);
            let scheduled = &remaining[..batch.len()];
            remaining = &remaining[batch.len()..];
            assert!(
                batch
                    .iter()
                    .zip(scheduled)
                    .all(|((src, _), a)| Some(Asset::File(*src)) == *a)
            );
            for (src, decoded) in batch {
                let start = std::time::Instant::now();
                let fields = files.decode(src)?;
                let expected = Clip::decode(&fields)?;
                serial += start.elapsed();
                let actual = decoded?;
                let (n, old, new) = actual.verify_stream(&fields);
                keys += n;
                old_bytes += old;
                compact_bytes += new;
                let direct = decode_motion(&files, src)?.expect("expected a recognized motion tree");
                assert!(direct == expected, "motion decoder mismatch at {src:?}");
                assert!(expected == actual, "different clip at {src:?}");
                compared += 1;
            }
        }
    }
    assert!(batches > 0);
    eprintln!("streamed animation keys={keys} original_bytes={old_bytes} compact_bytes={compact_bytes}");
    eprintln!(
        "compared {compared} clips, {batches} multi-clip batches, serial {serial:?}, batched {parallel:?}"
    );
    Ok(())
}
