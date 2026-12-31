// SPDX-License-Identifier: MPL-2.0
//! Two independent native records identify the counted BIN profile.
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::state::ClientId;
use crysirror_resource::{DecodeContext, read_all};

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let (Some(script), Some(config)) = (find(names, "Script.pac"), find(names, "Config.pac"))
    else {
        return Ok(None);
    };
    let format = crysirror_formats_arc::legacy_archive("nexas/pac")
        .context("NeXAS PAC reader unavailable")?;
    let root = dir.canonicalize()?;
    let mut cx = DecodeContext::new(ClientId(1));
    cx.limits.max_entry_size = 64 * 1024 * 1024;
    let read = |file: &str, entry: &str| -> Result<Option<Vec<u8>>> {
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(&root),
            "NeXAS archive outside selected game"
        );
        if !path.is_file() {
            return Ok(None);
        }
        let source = SourceFile::open(path)?.into_reader();
        if format.probe(source.as_ref())?.confidence == 0 {
            log::info!("NeXAS: {file} has no PAC index this reader knows");
            return Ok(None);
        }
        let archive = format.open(source, &cx)?;
        let Some(item) = archive
            .entries()
            .iter()
            .find(|e| e.path.eq_ignore_ascii_case(entry))
        else {
            log::info!("NeXAS: {file} has no {entry} in {} entries", archive.entries().len());
            return Ok(None);
        };
        let reader = archive.open(item.id, &cx)?;
        Ok(Some(crysirror_nexas::normalize(entry, read_all(reader.as_ref(), cx.limits.max_entry_size)?)))
    };
    let Some(bytes) = read(script, "System.bin")? else {
        return Ok(None);
    };
    let Some(system) = read(config, "System.dat")? else {
        return Ok(None);
    };
    crysirror_nexas::Script::parse(&bytes).context("NeXAS System.bin")?;
    let canvas = crysirror_nexas::config::canvas(&system)?;
    let mut mounts = Vec::new();
    for kind in [
        "Script",
        "Config",
        "System",
        "Visual",
        "Bgm",
        "Se",
        "Stand",
        "Face",
        "Voice",
        "Voice2",
        "Voice3",
        "Voice4",
        "Thumbnail",
        "Effect",
    ] {
        let Some(file) = find(names, &format!("{kind}.pac")) else {
            continue;
        };
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.is_file() && path.starts_with(&root),
            "invalid NeXAS archive {file}"
        );
        mounts.push(ArchiveMount {
            source: file.clone(),
            target: format!("__nexas/{}", kind.to_ascii_lowercase()),
            fallback: false,
            options: json!({"format":"nexas/pac"}),
        });
    }
    Ok(Some(Plan {
        engine: "NeXAS",
        project: project(name, canvas, "nexas", json!({"root":"__nexas"})),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}
