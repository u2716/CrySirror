// SPDX-License-Identifier: MPL-2.0
//! relic Unified Game Platform: an archive `.rio` that holds a process and a
//! screen, or an index `.rio.ici` of an archive in several files.
use super::*;
use crate::source_path::SourceFile;
use crysirror_rugp::{Config, survey};

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    for file in names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".rio.ici")) {
        let index = dir.join(file).read()?;
        let Ok((size, own)) = survey::index(&index, |part| Ok(SourceFile::open(dir.join(part))?.into_reader())) else { continue };
        let title = if own.is_empty() { name } else { &own };
        return Ok(Some(plan(title, size, file)?));
    }
    for file in names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".rio")) {
        let archive = SourceFile::open(dir.join(file))?.into_reader();
        let Some(size) = survey::screen(archive.as_ref()) else { continue };
        let stem = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem);
        // The archive has the name of the game, unless that is only a part.
        let title = if stem.is_ascii() { name } else { stem };
        return Ok(Some(plan(title, size, file)?));
    }
    Ok(None)
}

fn plan(title: &str, size: [u32; 2], file: &str) -> Result<Plan> {
    let config = Config { file: file.to_owned() };
    Ok(Plan {
        engine: "rUGP",
        project: project(title, size, "rugp", serde_json::to_value(config)?),
        mounts: vec![],
        evidence: vec![],
        profiles: Default::default(),
    })
}
