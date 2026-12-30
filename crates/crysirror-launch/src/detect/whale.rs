// SPDX-License-Identifier: MPL-2.0
//! Whale keeps its scripts in `script.dat`. Every script is deflated under a
//! key that follows from the file, so a file that opens is one of Whale's.
use super::*;
use crysirror_core::service::MemoryAssetReader;

/// The value a script gives a variable where it declares it.
fn declared<'a>(scripts: &'a [String], name: &str) -> Option<&'a str> {
    let lines = scripts.iter().flat_map(|script| script.lines());
    let mut lines = lines.filter(|line| line.starts_with("int ") || line.starts_with("string "));
    lines.find_map(|line| {
        let (_, rest) = line.split_once(' ')?;
        rest.split(',').find_map(|one| one.trim().strip_prefix(name)?.strip_prefix('=')).map(str::trim)
    })
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let (Some(script), Some(_)) = (find(names, "script.dat"), find(names, "arc0.dat")) else {
        return Ok(None);
    };
    let bytes = read_bounded(dir, script, 64 << 20)?;
    let context = crysirror_resource::DecodeContext::new(crysirror_core::state::ClientId(1));
    let source = std::sync::Arc::new(MemoryAssetReader(bytes.into()));
    let Ok(scripts) = crysirror_formats_arc::whale_scripts(source, &context) else {
        return Ok(None);
    };
    let scripts: Vec<_> = scripts.iter().map(|script| encoding_rs::SHIFT_JIS.decode(script).0.into_owned()).collect();
    let number = |name| declared(&scripts, name).and_then(|value| value.parse::<u32>().ok());
    let (Some(width), Some(height)) = (number("Width"), number("Height")) else {
        return Ok(None);
    };
    ensure!((1..=8192).contains(&width) && (1..=8192).contains(&height), "Whale screen size");
    // Pictures may come in twice the size the scripts count in.
    let real = number("Width2").filter(|real| (width..=8192).contains(real)).unwrap_or(width);
    let size = [real, (u64::from(height) * u64::from(real) / u64::from(width)) as u32];
    let title = declared(&scripts, "GameName").map(|text| text.trim_matches('"')).unwrap_or(name);

    let mut volumes = vec![script.to_owned()];
    volumes.extend((0..9).map_while(|n| find(names, &format!("arc{n}.dat")).map(|own| own.to_owned())));
    let mounts = volumes.iter().enumerate().map(|(n, volume)| ArchiveMount {
        source: volume.clone(),
        target: format!("__whale/{n}"),
        fallback: false,
        options: json!({"format": "whale/dat"}),
    });
    Ok(Some(Plan {
        engine: "Whale",
        project: project(name, size, "whale", json!({"title": title, "canvas": size, "volumes": volumes.len()})),
        mounts: mounts.collect(),
        profiles: Default::default(),
        evidence: vec![],
    }))
}
