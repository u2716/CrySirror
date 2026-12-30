// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::source_path::SourceFile;
use crysirror_core::state::ClientId;
use crysirror_resource::{DecodeContext, io::read_all};
use std::collections::BTreeMap;

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let Some(scenario) = find(names, "scenario.mpk") else {
        return Ok(None);
    };
    if find(names, "system.mpk").is_none() {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let cx = DecodeContext::new(ClientId(1));
    let fmt = crysirror_formats_arc::legacy_archive("propeller/mpk").context("MPK reader")?;
    let open = |file: &str| {
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid MPK volume"
        );
        fmt.open(SourceFile::open(path)?.into_reader(), &cx)
    };
    let Ok(archive) = open(scenario) else {
        return Ok(None);
    };
    let Some(start) = archive
        .entries()
        .iter()
        .find(|e| e.path.eq_ignore_ascii_case("system.msc"))
    else {
        return Ok(None);
    };
    let bytes = read_all(&*archive.open(start.id, &cx)?, 8 << 20)?;
    let (locale, compact) = crysirror_propeller::startup_profile(&bytes)?;
    let wide = archive
        .entries()
        .iter()
        .find(|e| e.path.eq_ignore_ascii_case("99opening.msc"))
        .map(|e| -> Result<bool> {
            let data = read_all(&*archive.open(e.id, &cx)?, 8 << 20)?;
            Ok(crysirror_propeller::wide_opening(&data))
        })
        .transpose()?
        .unwrap_or(false);
    let mut mounts = vec![];
    let mut paths = BTreeMap::new();
    for file in names {
        let Some((base, ext)) = file.rsplit_once('.') else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("mpk") {
            continue;
        }
        let stem = base.to_ascii_lowercase();
        let target = format!("__propeller/{stem}");
        // Movies are MPEG program streams with the very same extension.
        let mut header = [0; 4];
        let path = dir.join(file).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid MPK path"
        );
        let source = SourceFile::open(path)?.into_reader();
        if source.read_at(0, &mut header)? == 4 && header == [0, 0, 1, 0xba] {
            paths.insert(file.to_ascii_lowercase(), file.clone());
            continue;
        }
        let volume = fmt.open(source, &cx).with_context(|| file.clone())?;
        for e in volume.entries() {
            let key = format!("{stem}/{}", e.path.to_ascii_lowercase());
            ensure!(
                paths.insert(key, format!("{target}/{}", e.path)).is_none(),
                "duplicate Stuff asset {}",
                e.path
            );
        }
        mounts.push(ArchiveMount {
            source: file.clone(),
            target,
            fallback: false,
            options: json!({"format":"propeller/mpk"}),
        });
    }
    Ok(Some(Plan {
        engine: "Propeller (Stuff Script Engine)",
        project: project(
            name,
            if wide { [1024, 576] } else { [800, 600] },
            "propeller",
            json!({"assets":paths,"locale":locale,"wide":wide,"compact":compact}),
        ),
        mounts,
        profiles: Default::default(),
        evidence: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn archive(name: &str, data: &[u8]) -> Vec<u8> {
        volume(&[(name, data)])
    }
    fn volume(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload.extend((files.len() as u32).to_le_bytes());
        let mut table = vec![];
        for &(name, data) in files {
            let mut row = [0; 32];
            row[..name.len()].copy_from_slice(name.as_bytes());
            table.extend(row);
            table.extend((payload.len() as u32).to_le_bytes());
            table.extend((data.len() as u32).to_le_bytes());
            payload.extend(data);
        }
        let offset = payload.len() as u32;
        payload[..4].copy_from_slice(&offset.to_le_bytes());
        payload.extend(table);
        payload
    }
    #[test]
    fn startup_requires_msc_and_keeps_mpeg_out_of_the_archive_mounts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = SourcePath::local(tmp.path());
        let names = vec![
            "SCENARIO.MPK".into(),
            "System.mpk".into(),
            "Opening.mpk".into(),
        ];
        let write = |i: usize, b: &[u8]| std::fs::write(tmp.path().join(&names[i]), b);
        write(0, &archive("another.msc", &[1, 2]))?;
        write(1, &archive("Button.mgr", &[0]))?;
        write(2, &[0, 0, 1, 0xba])?;
        assert!(detect(&root, &names, "test")?.is_none());
        let data = [
            0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, b'A', 0, 6,
        ];
        write(0, &archive("SYSTEM.MSC", &data))?;
        let plan = detect(&root, &names, "test")?.unwrap();
        assert_eq!(plan.mounts.len(), 2);
        assert_eq!(plan.project["canvas"], json!([800, 600]));
        let c = &plan.project["clients"][0]["config"];
        assert_eq!(
            c["assets"]["system/button.mgr"],
            "__propeller/system/Button.mgr"
        );
        assert_eq!(c["assets"]["opening.mpk"], "Opening.mpk");
        assert_eq!(c["locale"], "ja-JP");
        assert_eq!(c["compact"], false);
        assert_eq!(c["wide"], false);
        let mut compact = data[..18].to_vec();
        compact.extend_from_slice(&data[20..]);
        write(0, &archive("system.msc", &compact))?;
        let plan = detect(&root, &names, "test")?.unwrap();
        assert_eq!(plan.project["clients"][0]["config"]["compact"], true);
        let mut opening = data[..14].to_vec();
        opening.extend([6, 15, 0, 80, 0, 0, 0, 0, 6]);
        let wide = volume(&[("system.msc", &data), ("99opening.msc", &opening)]);
        write(0, &wide)?;
        let plan = detect(&root, &names, "test")?.unwrap();
        assert_eq!(plan.project["canvas"], json!([1024, 576]));
        assert_eq!(plan.project["clients"][0]["config"]["wide"], true);
        write(0, &archive("system.msc", &data[..18]))?;
        assert!(detect(&root, &names, "test").is_err());
        Ok(())
    }
}
