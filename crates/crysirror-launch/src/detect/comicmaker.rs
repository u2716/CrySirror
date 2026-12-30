// SPDX-License-Identifier: MPL-2.0
//! Interactive Comic Maker: a `.cpf` package or a `.ci` installer of the first
//! two generations, or a package of the third one, which is a `.cp3` file, the
//! end of a program, or a script by itself.
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::service::AssetReader;
use crysirror_comicmaker::{Config, inspect, inspect_third, survey};
use std::sync::Arc;

const PACKAGE: &str = "package";
const LIBRARY: &str = "library";

fn ends(name: &str, extension: &str) -> bool {
    name.to_ascii_lowercase().ends_with(extension)
}
fn reader(dir: &SourcePath, file: &str) -> Result<Arc<dyn AssetReader>> {
    Ok(SourceFile::open(dir.join(file))?.into_reader())
}
fn mount(source: &str, target: &str, format: &str) -> ArchiveMount {
    ArchiveMount { source: source.into(), target: target.into(), fallback: false, options: json!({"format": format}) }
}
fn plan(title: &str, size: [u32; 2], config: Config, mounts: Vec<ArchiveMount>) -> Result<Option<Plan>> {
    Ok(Some(Plan {
        engine: "Comic Maker",
        project: project(title, size, "comicmaker", serde_json::to_value(config)?),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }))
}
fn folder(data: &str) -> Option<String> {
    let data = data.replace('\\', "/").trim_matches('/').to_owned();
    (!data.is_empty()).then_some(data)
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let kinds: [(&str, &[u8]); 2] = [(".cpf", b"ICM95\0\0\0"), (".ci", b"CMINST\0\0")];
    for (extension, magic) in kinds {
        for file in names.iter().filter(|n| ends(n, extension)) {
            let mut own = [0u8; 8];
            let read = std::io::Read::read_exact(&mut SourceFile::open(dir.join(file))?, &mut own);
            if read.is_err() || own != magic {
                continue;
            }
            let script = survey::file(reader(dir, file)?, survey::FORMAT, survey::SCRIPT)?;
            let Some((title, size, data)) = script.as_deref().and_then(inspect) else { continue };
            let roots = [PACKAGE.into()].into_iter().chain(folder(&data)).chain([String::new()]).collect();
            let config = Config { file: file.clone(), script: survey::SCRIPT.into(), roots, third: false };
            let title = if title.is_empty() { name } else { title.as_str() };
            return plan(title, size, config, vec![mount(file, PACKAGE, survey::FORMAT)]);
        }
    }
    // The package beside a player comes before what a player may hold.
    for extension in [".cp3", ".exe", ".cf3"] {
        for file in names.iter().filter(|n| ends(n, extension)) {
            let packed = extension != ".cf3";
            let (script, bytes) = if packed {
                let source = reader(dir, file)?;
                if !crysirror_formats_arc::has_cm3(source.as_ref())? {
                    continue;
                }
                (survey::THIRD_SCRIPT, survey::file(source, survey::THIRD_FORMAT, survey::THIRD_SCRIPT)?)
            } else {
                (file.as_str(), Some(dir.join(file).read()?))
            };
            let Some((title, size, data)) = bytes.as_deref().and_then(inspect_third) else { continue };
            // Without a folder of its own the game has one named like the file.
            let stem = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem);
            let data = folder(&data).unwrap_or_else(|| stem.into());
            let mut mounts = vec![];
            let mut roots = vec![];
            if packed {
                roots.push(PACKAGE.into());
                mounts.push(mount(file, PACKAGE, survey::THIRD_FORMAT));
            }
            roots.extend([data, String::new()]);
            if let Some((source, format)) = library(dir, names) {
                roots.push(LIBRARY.into());
                mounts.push(mount(source, LIBRARY, format));
            }
            let config = Config { file: file.clone(), script: script.into(), roots, third: true };
            let title = if title.is_empty() { name } else { title.as_str() };
            return plan(title, size, config, mounts);
        }
    }
    Ok(None)
}

/// The menus of the third generation: beside the game, or in the program that
/// installs the runtime when the game comes with that.
fn library<'a>(dir: &SourcePath, names: &'a [String]) -> Option<(&'a str, &'static str)> {
    if let Some(own) = names.iter().find(|n| n.eq_ignore_ascii_case(crysirror_formats_arc::CM3_LIBRARY)) {
        return Some((own, survey::THIRD_FORMAT));
    }
    let installs = |n: &&String| ends(n, ".cab") || n.to_ascii_lowercase().starts_with("cm3rt") && ends(n, ".exe");
    let own = names.iter().filter(installs).find(|n| {
        let read = reader(dir, n).and_then(|own| survey::file(own, survey::INSTALLER_FORMAT, survey::LIBRARY));
        read.is_ok_and(|script| script.is_some())
    })?;
    Some((own, survey::INSTALLER_FORMAT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_third_generation_is_found_in_all_its_forms() -> Result<()> {
        let script = "<Head=\"Comic\">\r\nTitle=t\r\nImageWidth=800\r\nImageHeight=600\r\n<Head End>\r\n";
        let package = crysirror_formats_arc::cm3_save(&[("comic.cf3", script.into())])?;
        let library = crysirror_formats_arc::cm3_save(&[(survey::LIBRARY, b"<Book=\"_system\">\r\n<Book End>".to_vec())])?;
        let mut program = b"MZ".to_vec();
        program.extend([b'-'; 201]);
        program.push(b'+');
        program.extend(&package);
        for (file, bytes, roots) in [
            ("My Game.cp3", &package[..], &["package", "My Game", "", "library"][..]),
            ("game.exe", &program, &["package", "game", "", "library"]),
            ("loose.cf3", script.as_bytes(), &["loose", "", "library"]),
        ] {
            let temp = tempfile::tempdir()?;
            std::fs::write(temp.path().join(file), bytes)?;
            std::fs::write(temp.path().join("ComicRT3.cml"), &library)?;
            let names = [file, "ComicRT3.cml"].map(String::from);
            let dir = SourcePath::local(temp.path());
            let plan = detect(&dir, &names, "folder")?.context("not found")?;
            assert_eq!(plan.mounts.len(), roots.len() - 2);
            let text = serde_json::to_string(&plan.project)?;
            assert!(text.contains(&serde_json::to_string(roots)?), "{text}");
            assert!(text.contains("\"third\":true") && text.contains("800"));
            assert_eq!(detect(&dir, &names[1..], "folder")?.map(|_| ()), None);
        }
        Ok(())
    }
}
