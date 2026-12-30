// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::source_path::SourceFile;
use std::io::Read;

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let mut selected = None;
    for file in with_ext(names, "yne") {
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(dir.canonicalize()?),
            "Yuuki!Novel path outside asset root"
        );
        if !path.is_file() {
            continue;
        }
        let mut head = [0; 46];
        let mut input = SourceFile::open(path)?;
        if let Err(e) = input.read_exact(&mut head) {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                continue;
            }
            return Err(e.into());
        }
        if !crysirror_yuuki::recognizes(&head) {
            continue;
        }
        ensure!(
            selected.is_none(),
            "multiple Yuuki!Novel projects in the same folder"
        );
        selected = Some(file);
    }
    // Prefer an explicitly signed project over an older Alpha 1 source
    // the editor may have left in the same folder when upgrading it.
    if selected.is_none() {
        for file in with_ext(names, "ynw") {
            let path = dir.join(file).canonicalize()?;
            if !path.starts_with(dir.canonicalize()?) || !path.is_file() {
                continue;
            }
            if crysirror_yuuki::recognizes_alpha(&*SourceFile::open(path)?.into_reader())? {
                ensure!(
                    selected.is_none(),
                    "multiple Yuuki!Novel Alpha 1 projects in the same folder"
                );
                selected = Some(file);
            }
        }
    }
    let mut package = None;
    if selected.is_none() {
        for file in with_ext(names, "exe") {
            let path = dir.join(file).canonicalize()?;
            if !path.starts_with(dir.canonicalize()?) || !path.is_file() {
                continue;
            }
            let input = SourceFile::open(path)?.into_reader();
            if crysirror_yuuki::recognizes_package(&*input)? {
                ensure!(
                    package.is_none(),
                    "multiple Yuuki!Novel packages in the same folder"
                );
                package = Some(file);
            }
        }
    }
    let work = selected
        .map(String::as_str)
        .or(package.map(|_| "autorun.yne"));
    Ok(work.map(|work| Plan {
        engine: "Yuuki!Novel",
        project: project(
            name,
            [640, 480],
            "yuuki",
            json!({"work":work,"package":package}),
        ),
        profiles: Default::default(),
        mounts: vec![],
        evidence: vec![],
    }))
}
