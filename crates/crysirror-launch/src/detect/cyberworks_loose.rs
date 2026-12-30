// SPDX-License-Identifier: MPL-2.0
//! Ordinary, standalone C,system .a0 records. The extension and length
//! framing alone do not establish an engine version. Startup chooses the
//! grammar. All later scenes must conform to that same grammar.
use super::{Plan, SourcePath, project};
use crate::source_path::SourceFile;
use anyhow::{Context, Result, ensure};
use crysirror_resource::io::read_all;
use serde_json::json;
use std::collections::BTreeMap;

fn scene(name: &str) -> Option<i32> {
    let (stem, ext) = name.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("a0") && stem.bytes().all(|c| c.is_ascii_digit()) {
        stem.parse().ok()
    } else {
        None
    }
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    if !names.iter().any(|file| scene(file) == Some(0)) {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let mut paths = BTreeMap::new();
    for file in names {
        let Some(id) = scene(file) else { continue };
        ensure!(paths.len() < 65536, "Cyberworks loose scenario count limit");
        ensure!(
            paths.insert(id, file).is_none(),
            "ambiguous Cyberworks scene {id}"
        );
    }
    // Ordered IDs put startup first. Don't claim a directory containing
    // unrelated files with a numeric extension, or text without commands.
    let mut legacy = false;
    let mut budget = 128u64 << 20;
    for (&id, &file) in &paths {
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid Cyberworks scene {id} path {file}"
        );
        let reader = SourceFile::open(path)?.into_reader();
        let bytes = read_all(reader.as_ref(), budget.min(8 << 20))
            .with_context(|| format!("reading Cyberworks scene {id} ({file})"))?;
        budget -= bytes.len() as u64;
        if id == 0 {
            legacy = crysirror_cyberworks::recognizes_startup_2005(&bytes, |scene| {
                let path = dir.join(paths.get(&scene)?).canonicalize().ok()?;
                if !path.starts_with(&root) || !path.is_file() {
                    return None;
                }
                let reader = SourceFile::open(path).ok()?.into_reader();
                read_all(reader.as_ref(), 8 << 20).ok()
            });
            if legacy {
                continue;
            }
        } else if legacy {
            // Secondary scenes may consist entirely of common opcodes.
            ensure!(
                bytes.get(4) == Some(&b'S')
                    || matches!(bytes.get(4..7), Some(b"M#N" | b"M$N" | b"MLN")),
                "invalid Cyberworks scene {id} ({file})"
            );
            crysirror_cyberworks::recognizes_scenario_2005(&bytes)
                .with_context(|| format!("unsupported 2005 Cyberworks scene {id} ({file})"))?;
            continue;
        }
        if !crysirror_cyberworks::recognizes_scenario(&bytes)
            .with_context(|| format!("unsupported Cyberworks scene {id} ({file})"))?
        {
            if id == 0 {
                return Ok(None);
            }
            // A text-only secondary scene has no commands of its own.
            // Its full S framing and encoding were validated above.
            ensure!(
                bytes.get(4) == Some(&b'S'),
                "invalid Cyberworks scene {id} ({file}): no executable M records"
            );
        }
    }
    let (profile, canvas) = if legacy {
        ("2005", [800, 600])
    } else {
        ("2018", [1280, 720])
    };
    Ok(Some(Plan {
        engine: "Cyberworks",
        project: project(
            name,
            canvas,
            "cyberworks",
            json!({
                "profile":profile,"scripts":"cyber-scripts","script_paths":paths,"canvas":canvas
            }),
        ),
        profiles: Default::default(),
        mounts: vec![],
        evidence: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_digit_basenames_and_the_full_a0_suffix() {
        assert_eq!(scene("0.a0"), Some(0));
        assert_eq!(scene("000013.A0"), Some(13));
        for name in [
            "0.a",
            "-1.a0",
            "+1.a0",
            "one.a0",
            "0.a0.old",
            ".a0",
            "３.a0",
            "../1.a0",
            "2147483648.a0",
        ] {
            assert_eq!(scene(name), None, "{name}");
        }
    }
}
