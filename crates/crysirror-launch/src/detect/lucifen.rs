// SPDX-License-Identifier: MPL-2.0
//! `SCRIPT.LPK` beside a program; its first script names the other archives.
use super::*;
use crate::source_path::SourceFile;
use crysirror_lucifen::{Config, Survey, survey};

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let find = |wanted: &str| names.iter().find(|n| n.eq_ignore_ascii_case(wanted));
    let Some(scripts) = find("SCRIPT.LPK") else { return Ok(None) };
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut SourceFile::open(dir.join(scripts))?, &mut magic)?;
    if &magic != b"LPK1" {
        return Ok(None);
    }
    let open = |name: &str| {
        let file = find(name).with_context(|| format!("no Lucifen file {name}"))?;
        Ok(SourceFile::open(dir.join(file))?.into_reader())
    };
    // The settings program has no identity of a game in it.
    let programs = names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".exe"));
    let mut found = None;
    let mut problem: Option<anyhow::Error> = None;
    for program in programs.take(16) {
        match Survey::new(program, &open) {
            Ok(survey) => {
                found = Some((program.clone(), survey));
                break;
            }
            // The game's own program comes further than the others.
            Err(error) if error.is::<survey::NoIdentity>() => {}
            Err(error) => problem = Some(error.context(program.clone())),
        }
    }
    let Some((program, found)) = found else {
        return Err(problem.unwrap_or_else(|| anyhow::anyhow!("no Lucifen program beside SCRIPT.LPK")));
    };
    let mut mounts = vec![];
    let mut profiles = std::collections::BTreeMap::new();
    for pack in &found.packs {
        let Some(source) = find(&pack.file) else {
            log::warn!("Lucifen archive {} is missing", pack.file);
            continue;
        };
        let stem = pack.stem();
        profiles.insert(stem.clone(), json!({"parameters": {(survey::FORMAT): {"key_id": stem}}}));
        mounts.push(ArchiveMount {
            source: source.clone(),
            target: stem.clone(),
            fallback: false,
            options: json!({"format": survey::FORMAT, "profile": stem}),
        });
    }
    let config = Config {
        entry: survey::MAIN.into(),
        canvas: found.canvas,
        generation: found.generation,
        program,
        identity: found.identity,
    };
    Ok(Some(Plan {
        engine: "Lucifen",
        project: project(name, found.canvas, "lucifen", serde_json::to_value(config)?),
        mounts,
        evidence: vec![],
        profiles,
    }))
}
