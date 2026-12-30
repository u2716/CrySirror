// SPDX-License-Identifier: MPL-2.0
//! Match a native script in a YKC directory, never the executable's name.
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::state::ClientId;
use crysirror_resource::{
    DecodeContext,
    io::{read_all, read_exact_at},
};

fn window(bytes: &[u8]) -> Result<Option<[u32; 2]>> {
    // Keep non-ASCII CP932 values out of the ASCII numeric option parser.
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let line = line.split("//").next().unwrap_or("");
        let Some((key, value)) = line.split(';').next().unwrap().split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("WindowSize") {
            let (x, y) = value.split_once(',').context("Yuka WindowSize")?;
            let size = [x.trim().parse()?, y.trim().parse()?];
            ensure!(
                size.iter().all(|n| (1..=8192).contains(n)),
                "Yuka WindowSize outside limits"
            );
            return Ok(Some(size));
        }
    }
    Ok(None)
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let mut files = names
        .iter()
        .filter(|n| n.to_ascii_lowercase().ends_with(".ykc"))
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Ok(None);
    }
    ensure!(files.len() <= 64, "Yuka volume count limit");
    files.sort_by_cached_key(|n| n.to_ascii_lowercase());
    let root = dir.canonicalize()?;
    let format =
        crysirror_formats_arc::legacy_archive("yuka-script/ykc").context("YKC unavailable")?;
    let cx = DecodeContext::new(ClientId(1));
    let mut mounts = Vec::new();
    let mut boot = None;
    let mut canvas = None;
    let mut scripts = 0usize;
    for file in files {
        let source = dir.join(file).canonicalize()?;
        ensure!(source.starts_with(&root), "YKC outside game directory");
        if !source.is_file() {
            continue;
        }
        let reader = SourceFile::open(source)?.into_reader();
        if format.probe(reader.as_ref())?.confidence == 0 {
            continue;
        }
        let archive = format
            .open(reader, &cx)
            .with_context(|| format!("Yuka {file}"))?;
        let target = format!("__yuka/{}", mounts.len());
        for entry in archive.entries() {
            let folded = entry.path.to_ascii_lowercase();
            if folded == "default.ini" {
                let reader = archive.open(entry.id, &cx)?;
                canvas = window(&read_all(reader.as_ref(), 1 << 20)?)?;
            }
            if !folded.ends_with(".yks") {
                continue;
            }
            scripts += 1;
            if folded != "start.yks" {
                continue;
            }
            let reader = archive.open(entry.id, &cx)?;
            let mut header = [0u8; 48];
            read_exact_at(reader.as_ref(), 0, &mut header)?;
            ensure!(
                &header[..6] == b"YKS001" && header[8..12] == 48u32.to_le_bytes(),
                "invalid Yuka startup in {file}"
            );
            boot = Some(entry.path.clone());
        }
        mounts.push(ArchiveMount {
            source: file.clone(),
            target,
            fallback: false,
            options: json!({"format":"yuka-script/ykc"}),
        });
    }
    if scripts == 0 {
        return Ok(None);
    }
    let entry =
        boot.context("Yuka YKC found without start.yks. Specify the entry in a yuka client.")?;
    let canvas = canvas
        .context("missing Yuka default.ini WindowSize. Specify the canvas in a yuka client.")?;
    // A loose file replaces a packed one, and the movies are only loose.
    let volumes = mounts.iter().rev().map(|m| m.target.clone());
    let roots: Vec<String> = std::iter::once(String::new()).chain(volumes).collect();
    Ok(Some(Plan {
        engine: "Yuka System",
        project: project(
            name,
            canvas,
            "yuka",
            json!({"roots":roots,"entry":entry,"canvas":canvas}),
        ),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}
