// SPDX-License-Identifier: MPL-2.0
//! `system.arc` and `scenario.arc` beside a program that opens the scripts, or
//! a `system.arc` that describes a game of the second generation.
use super::*;
use crate::source_path::SourceFile;
use crysirror_azsystem::{Config, supports, survey};

/// Archives as the program looks through them, the first one first.
const ARCHIVES: [&str; 9] =
    ["system", "scenario", "graphic1", "graphic2", "graphic3", "music", "sound", "voice", "movie"];

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let find = |wanted: &str| names.iter().find(|n| n.eq_ignore_ascii_case(wanted));
    let Some(system) = find("system.arc") else { return Ok(None) };
    let Some(scripts) = find("scenario.arc") else { return second(dir, names, name, system) };
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut SourceFile::open(dir.join(scripts))?, &mut magic)?;
    if &magic != b"ARC\x1a" {
        return Ok(None);
    }
    let Some(script) = survey::script(SourceFile::open(dir.join(scripts))?.into_reader())? else { return Ok(None) };
    let mut identity = None;
    for program in names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".exe")).take(16) {
        let mut bytes = vec![];
        std::io::Read::read_to_end(&mut std::io::Read::take(SourceFile::open(dir.join(program))?, 16 << 20), &mut bytes)?;
        identity = survey::identify(&bytes, &script);
        if identity.is_some() {
            break;
        }
    }
    let identity = identity.context("no program beside scenario.arc opens its scripts")?;
    anyhow::ensure!(supports(&identity), "AZ System game {} is not supported: its screens are part of its program", identity.title);
    let updates = (0..10).rev().map(|n| format!("data{n:02}"));
    let mounts = updates
        .chain(ARCHIVES.map(str::to_owned))
        .filter_map(|stem| {
            let source = find(&format!("{stem}.arc"))?.clone();
            Some(ArchiveMount { source, target: stem, fallback: false, options: json!({"format": survey::FORMAT}) })
        })
        .collect();
    let config = serde_json::to_value(Config { identity })?;
    Ok(Some(Plan {
        engine: "AZ System",
        project: project(name, [640, 480], "azsystem", config),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}

fn second(dir: &SourcePath, names: &[String], name: &str, system: &str) -> Result<Option<Plan>> {
    let Some(mut config) = survey::environment(SourceFile::open(dir.join(system))?.into_reader())? else {
        return Ok(None);
    };
    // Updates come before what they replace.
    let updates = ["append", "data"].into_iter().flat_map(|stem| (0..=10).rev().map(move |n| format!("{stem}{n:02}")));
    let mut mounts = vec![];
    let mut roots = vec![];
    for stem in updates.chain(["system".to_owned()]).chain(std::mem::take(&mut config.roots)) {
        let file = format!("{}.arc", stem.strip_suffix(".arc").unwrap_or(&stem));
        let Some(source) = names.iter().find(|n| n.eq_ignore_ascii_case(&file)) else { continue };
        let target = file[..file.len() - 4].to_owned();
        roots.push(target.to_ascii_lowercase());
        mounts.push(ArchiveMount {
            source: source.clone(),
            target,
            fallback: false,
            options: json!({"format": survey::SECOND}),
        });
    }
    roots.push(String::new());
    config.roots = roots;
    let size = config.size.map(|n| n as u32);
    Ok(Some(Plan {
        engine: "AZ System",
        project: project(name, size, "azsystem", serde_json::to_value(config)?),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}
