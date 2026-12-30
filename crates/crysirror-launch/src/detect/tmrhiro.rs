// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::state::ClientId;
use crysirror_resource::{DecodeContext, io::read_all};

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let lookup = |stem: &str| {
        names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(&format!("{stem}.pac")))
    };
    if lookup("srp").is_none() || lookup("grd").is_none() {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let cx = DecodeContext::new(ClientId(1));
    let mut mounts = vec![];
    for stem in ["srp", "grd", "mus", "vic", "se", "sse"] {
        let Some(file) = lookup(stem) else { continue };
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid Tmr-Hiro volume"
        );
        let id = if stem == "mus" {
            "tmrhiro/mus"
        } else {
            "tmrhiro/pac"
        };
        let fmt =
            crysirror_formats_arc::legacy_archive(id).context("Tmr-Hiro PAC reader missing")?;
        let reader = SourceFile::open(path)?.into_reader();
        let archive = match fmt.open(reader, &cx) {
            Err(_) if stem == "srp" => return Ok(None),
            other => other.with_context(|| format!("Tmr-Hiro {file}"))?,
        };
        if stem == "srp" {
            let Some(entry) = archive
                .entries()
                .iter()
                .find(|e| e.path.eq_ignore_ascii_case("start"))
            else {
                return Ok(None);
            };
            let data = read_all(archive.open(entry.id, &cx)?.as_ref(), 8 << 20)?;
            crysirror_tmrhiro::validate_start(&data).context("unsupported Tmr-Hiro SRP version")?;
        }
        mounts.push(ArchiveMount {
            source: file.clone(),
            target: format!("__tmrhiro/{stem}"),
            fallback: false,
            options: json!({"format":id}),
        });
    }
    // 40F3E0 initializes three name fields from the executable. Only use
    // fixed offsets for the exact image whose layout they describe.
    let mut defaults: [String; 3] = Default::default();
    if let Some(exe) = names.iter().find(|n| n.eq_ignore_ascii_case("maimiko.exe")) {
        use sha2::{Digest, Sha256};
        let path = dir.join(exe).canonicalize()?;
        if path.starts_with(&root) && path.is_file() && path.metadata()?.len() == 233472 {
            let image = read_all(SourceFile::open(path)?.into_reader().as_ref(), 233472)?;
            if format!("{:x}", Sha256::digest(&image))
                == "834501d2a40fa91f5c59a74f9f749ae8960d1a17a8ab5045478c6b55c2a6d5bf"
            {
                for (slot, at) in defaults.iter_mut().zip([0x3354c, 0x33544, 0x3353c]) {
                    let raw = image[at..at + 8].split(|&c| c == 0).next().unwrap();
                    *slot = encoding_rs::SHIFT_JIS.decode(raw).0.into_owned();
                }
            }
        }
    }
    Ok(Some(Plan {
        engine: "Tmr-Hiro ADV System",
        project: project(
            name,
            [800, 600],
            "tmrhiro",
            json!({"root":"__tmrhiro","entry":"start","default_names":defaults}),
        ),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}
