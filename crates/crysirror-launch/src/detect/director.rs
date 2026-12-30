// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::source_path::SourceFile;

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    entry: Option<&str>,
) -> Result<Option<Plan>> {
    let mut found = None;
    for file in with_ext(names, "dir")
        .chain(with_ext(names, "dxr"))
        .chain(with_ext(names, "exe"))
    {
        // Director 4 loads SHARED.DIR as a library alongside the selected
        // movie. It must not make single-movie folder detection ambiguous.
        if entry.is_none() && file.eq_ignore_ascii_case("shared.dir") {
            continue;
        }
        if entry.is_some_and(|e| !file.eq_ignore_ascii_case(e)) {
            continue;
        }
        let path = dir.join(file).canonicalize()?;
        if !path.starts_with(dir.canonicalize()?) || !path.is_file() {
            continue;
        }
        let reader = SourceFile::open(path)?.into_reader();
        if let Some(size) = crysirror_director::probe(&*reader)? {
            ensure!(
                found.is_none(),
                "multiple Director movies, select a single movie"
            );
            found = Some(Plan {
                engine: "Macromedia Director",
                project: project(name, size, "director", json!({"movie":file})),
                profiles: Default::default(),
                mounts: vec![],
                evidence: vec![],
            });
        }
    }
    Ok(found)
}
