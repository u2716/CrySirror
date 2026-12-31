// SPDX-License-Identifier: MPL-2.0
//! Archive extensions and publisher names alone are not script signatures.
use super::*;
use crate::source_path::SourceFile;
use crysirror_adv_machines::{AGE_HEADER, AGE_INDEX, Config, NEKO_HEADER, PJ_HEADER};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, io::read_exact_at};

fn prefix(r: &dyn AssetReader, n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0; n.min(r.len()?.min(1024) as usize)];
    read_exact_at(r, 0, &mut b)?;
    Ok(b)
}
fn at(root: &SourcePath, file: &str, n: usize) -> Result<Vec<u8>> {
    let path = root.join(file).canonicalize()?;
    ensure!(
        path.starts_with(root) && path.is_file(),
        "invalid ADV source"
    );
    prefix(&*SourceFile::open(path)?.into_reader(), n)
}

// Resolve only the declared script, without recursively scanning arbitrary
// game folders. Keep the same root boundary as the mounted pack loader.
fn loose_entry(root: &SourcePath, path: &str) -> Result<Option<String>> {
    use crysirror_core::path::{Mount, VfsPath};
    let Ok(path) = VfsPath::new(Mount::Asset, &path.replace('\\', "/")) else {
        return Ok(None);
    };
    let mut dir = root.clone();
    let mut components = Vec::new();
    for part in path.relative().split('/') {
        if !dir.is_dir() {
            return Ok(None);
        }
        let entries = listing(&dir)?;
        let Some(name) = find(&entries, part) else {
            return Ok(None);
        };
        dir = dir.join(name).canonicalize()?;
        ensure!(dir.starts_with(root), "invalid loose ADV entry");
        components.push(name.clone());
    }
    Ok(dir.is_file().then(|| components.join("/")))
}

fn plan(title: &str, engine: &'static str, id: &str, c: Config, mounts: Vec<ArchiveMount>) -> Plan {
    Plan {
        engine,
        project: project(title, c.canvas, id, json!(c)),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }
}
fn sys4(b: &[u8], magic: &[u8]) -> bool {
    b.starts_with(magic)
        && b.get(4..7)
            .is_some_and(|x| x.iter().all(u8::is_ascii_digit))
        && matches!(b.get(7), Some(0 | 32))
}

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    title: &str,
    entry: Option<&str>,
) -> Result<Option<Plan>> {
    let loose_flow = find(names, "cfg").is_some() && find(names, "flow").is_some();
    if !loose_flow
        && !names.iter().any(|n| {
            matches!(
                n.rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "bin" | "dat" | "pak" | "script" | "txt"
            )
        })
    {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let mut c = Config {
        entry: String::new(),
        text: None,
        names: None,
        roots: vec![],
        canvas: [800, 600],
    };
    for (file, magic) in [("sys4ini.bin", AGE_INDEX), ("sys3ini.bin", b"S3IC")] {
        let Some(file) = find(names, file) else {
            continue;
        };
        let b = at(&root, file, 0x120)?;
        if sys4(&b, magic) {
            ensure!(b.len() >= 0x110, "truncated S4IC profile");
            let reader = SourceFile::open(root.join(file).canonicalize()?)?.into_reader();
            c.canvas = crysirror_adv_machines::catalog_canvas(&crysirror_resource::io::read_all(
                &*reader,
                64 << 20,
            )?)?;
            c.entry = file.clone();
            return Ok(Some(plan(
                title,
                "ArcGameEngine",
                "arcgameengine",
                c,
                vec![],
            )));
        }
    }
    let mut pj = vec![];
    let mut neko = vec![];
    let mut age = vec![];
    let mut volumes = vec![];
    let mut loose = names.to_vec();
    if let Some(sub) = find(names, "script") {
        let folder = root.join(sub);
        if folder.is_dir() && folder.canonicalize()?.starts_with(&root) {
            loose.extend(listing(&folder)?.into_iter().map(|f| format!("{sub}/{f}")));
        }
    }
    for f in with_ext(&loose, "bin")
        .chain(with_ext(&loose, "dat"))
        .chain(with_ext(&loose, "txt"))
        .chain(with_ext(names, "pak"))
    {
        if !root.join(f).is_file() {
            continue;
        }
        let Ok(header) = at(&root, f, 36) else {
            continue;
        };
        if !f.contains('/')
            && (header.starts_with(b"GAMEDAT PACK")
                || header.starts_with(b"GAMEDAT PAC2")
                || header.starts_with(b"NEKOPACK4A"))
        {
            volumes.push((f.clone(), header.starts_with(b"NEKOPACK4A")));
        }
        if header.starts_with(NEKO_HEADER) {
            neko.push(f.clone())
        }
        if (sys4(&header, AGE_HEADER) || sys4(&header, b"SYS3"))
            && header.get(32..36) == Some(&28u32.to_le_bytes())
        {
            age.push(f.clone())
        }
        if header.starts_with(PJ_HEADER) {
            pj.push(f.clone())
        }
    }
    let mut pm = vec![];
    let mut nm = vec![];
    let mut tables = loose;
    let mut init = None;
    let mut candidates = vec![];
    let cx = DecodeContext::new(ClientId(1));
    for (file, is_neko) in volumes {
        let (mounts, format, source) = if is_neko {
            (&mut nm, "nekopack/nekopack4", &mut neko)
        } else {
            (&mut pm, "pajamas/gamedat", &mut pj)
        };
        let decoder =
            crysirror_formats_arc::legacy_archive(format).context("missing ADV archive decoder")?;
        let volume = decoder.open(
            SourceFile::open(root.join(&file).canonicalize()?)?.into_reader(),
            &cx,
        )?;
        let pack = file.rsplit_once('.').unwrap().0.to_ascii_lowercase();
        let target = if is_neko {
            format!("__neko/{pack}")
        } else {
            format!("__adv/{}", mounts.len())
        };
        for item in volume.entries() {
            let short = item
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let path = format!("{target}/{}", item.path.replace('\\', "/"));
            if format == "pajamas/gamedat" {
                if short == "graphic.bin" && item.size >= 16 {
                    let head = prefix(&*volume.open(item.id, &cx)?, 16)?;
                    if head.starts_with(b"PJGraphicDef") && head.len() == 16 {
                        let count = u32::from_le_bytes(head[12..].try_into().unwrap());
                        // The extended directory goes with the 1280x720 placement table.
                        if count > 0 && item.size == 16 + u64::from(count) * 5752 {
                            c.canvas = [1280, 720];
                        }
                    }
                }
                if matches!(short.as_str(), "scenario.dat" | "dlscenario.dat")
                    && item.size <= 64 << 20
                    && prefix(&*volume.open(item.id, &cx)?, 12)?.starts_with(PJ_HEADER)
                {
                    source.push(path);
                } else if matches!(
                    short.as_str(),
                    "textdata.bin"
                        | "textdata.dat"
                        | "filename.dat"
                        | "filename.bin"
                        | "dltextdata.bin"
                        | "dltextdata.dat"
                        | "dlfilename.dat"
                ) {
                    tables.push(path);
                }
            } else if pack == "cfg" && short == "init.ini" && item.size <= 1 << 20 {
                init = Some(crysirror_resource::io::read_all(
                    &*volume.open(item.id, &cx)?,
                    1 << 20,
                )?);
            } else if item.size <= 64 << 20 && (short.ends_with(".bin") || short.ends_with(".txt"))
            {
                candidates.push((path, item.id));
            }
        }
        mounts.push(ArchiveMount {
            source: file.clone(),
            target,
            fallback: false,
            options: json!({"format":format}),
        });
    }
    if let Some(script) = pj
        .iter()
        .find(|n| entry.is_some_and(|e| n.eq_ignore_ascii_case(e)))
        .or_else(|| pj.iter().find(|f| f.eq_ignore_ascii_case("scenario.dat")))
        .or(pj.first())
    {
        let lookup = |keys: &[&str]| {
            tables
                .iter()
                .find(|path| {
                    keys.iter().any(|key| {
                        path.rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .eq_ignore_ascii_case(key)
                    })
                })
                .cloned()
        };
        c.entry = script.clone();
        if script.to_ascii_lowercase().ends_with("dlscenario.dat") {
            c.text = lookup(&["dltextdata.dat", "dltextdata.bin"]);
            c.names = lookup(&["dlfilename.dat"]);
        } else {
            c.text = lookup(&["textdata.dat", "textdata.bin"]);
            c.names = lookup(&["filename.dat", "filename.bin"]);
        }
        c.roots = pm.iter().map(|m| m.target.clone()).collect();
        return Ok(Some(plan(title, "Pajamas", "pajamas", c, pm)));
    }
    let pick = |mut scripts: Vec<String>| -> Result<String> {
        if let Some(name) = entry
            && let Some(found) = scripts.iter().find(|s| s.eq_ignore_ascii_case(name))
        {
            return Ok(found.clone());
        }
        ensure!(
            scripts.len() == 1,
            "multiple ADV scripts with no unique entry; select a loose script file"
        );
        Ok(scripts.remove(0))
    };
    if loose_flow
        && init.is_none()
        && candidates.is_empty()
        && neko.is_empty()
        && let Some(file) = loose_entry(&root, "cfg/init.ini")?
    {
        let reader = SourceFile::open(root.join(file).canonicalize()?)?.into_reader();
        if reader.len()? <= 1 << 20 {
            init = Some(crysirror_resource::io::read_all(&*reader, 1 << 20)?);
        }
    }
    if !candidates.is_empty() || (loose_flow && init.is_some() && neko.is_empty()) {
        // A pack represents a directory. Script references use that directory,
        // including nested episode paths. Do not assume .txt means plain text.
        let ini = init
            .as_ref()
            .map(|b| encoding_rs::SHIFT_JIS.decode(b).0)
            .unwrap_or_default();
        let setting = |key: &str| {
            ini.lines().find_map(|l| {
                let mut fields = l.split_whitespace();
                fields
                    .next()?
                    .eq_ignore_ascii_case(key)
                    .then(|| fields.next())
                    .flatten()
            })
        };
        if let (Some(w), Some(h)) = (setting("WindowWidth"), setting("WindowHeight")) {
            if let (Ok(x), Ok(y)) = (w.parse::<u32>(), h.parse::<u32>()) {
                if (320..=8192).contains(&x) && (200..=8192).contains(&y) {
                    c.canvas = [x, y];
                }
            }
        }
        let mut selected = None;
        for key in ["EntryPointScriptFilename", "FirstFlow"] {
            if let Some(name) = setting(key) {
                let path = format!("__neko/{}", name.replace('\\', "/"));
                if candidates
                    .iter()
                    .any(|(p, _)| p.eq_ignore_ascii_case(&path))
                {
                    selected = Some(path);
                    break;
                }
            }
        }
        if loose_flow && selected.is_none() && candidates.is_empty() && neko.is_empty() {
            for key in ["EntryPointScriptFilename", "FirstFlow"] {
                if let Some(name) = setting(key)
                    && let Some(path) = loose_entry(&root, name)?
                    && at(&root, &path, NEKO_HEADER.len())? == NEKO_HEADER
                {
                    neko.push(path);
                    break;
                }
            }
        }
        // Earlier scenario packs number episode directories from 00 and
        // individual scenes from 000_000. Require an unambiguous origin.
        if selected.is_none()
            && setting("MsgWinFilename").is_some()
            && setting("FirstFlow").is_none()
        {
            let mut origins = candidates.iter().map(|(p, _)| p).filter(|p| {
                let p = p.to_ascii_lowercase();
                p.starts_with("__neko/scr/00.") && p.ends_with("_000_000.txt")
            });
            if let Some(p) = origins.next()
                && origins.next().is_none()
            {
                selected = Some(p.clone())
            }
        }
        let decoder = crysirror_formats_arc::legacy_archive("nekopack/nekopack4")
            .context("missing Neko decoder")?;
        for m in &nm {
            let mut found = candidates
                .iter()
                .filter(|(p, _)| {
                    p.starts_with(&format!("{}/", m.target))
                        && selected.as_ref().is_none_or(|s| p.eq_ignore_ascii_case(s))
                })
                .peekable();
            if found.peek().is_none() {
                continue;
            }
            let volume = decoder.open(
                SourceFile::open(root.join(&m.source).canonicalize()?)?.into_reader(),
                &cx,
            )?;
            for (path, id) in found {
                if neko.len() >= 2 {
                    break;
                }
                if prefix(&*volume.open(*id, &cx)?, NEKO_HEADER.len())? == NEKO_HEADER {
                    neko.push(path.clone());
                }
            }
        }
    }
    if !neko.is_empty() {
        c.entry = pick(neko)?;
        c.roots = vec!["__neko".into()];
        return Ok(Some(plan(title, "NekoSDK", "nekosdk", c, nm)));
    }
    if !age.is_empty() {
        c.entry = pick(age)?;
        return Ok(Some(plan(
            title,
            "ArcGameEngine",
            "arcgameengine",
            c,
            vec![],
        )));
    }
    Ok(None)
}

#[cfg(test)]
#[test]
#[ignore = "requires NEKO_OBJ_2017 pointing to the original obj.pak"]
fn neko_2017_title_and_data_layout() -> Result<()> {
    let cx = DecodeContext::new(ClientId(1));
    let path = SourcePath::local(std::env::var_os("NEKO_OBJ_2017").context("NEKO_OBJ_2017")?);
    let volume = crysirror_formats_arc::legacy_archive("nekopack/nekopack4")
        .context("Neko decoder")?
        .open(SourceFile::open(path)?.into_reader(), &cx)?;
    let mut sizes = std::collections::BTreeMap::new();
    for item in volume.entries() {
        let name = item.path.to_lowercase();
        if name.ends_with(".bmp")
            && (name.starts_with("e0")
                || matches!(
                    name.as_str(),
                    "d004_000.bmp" | "j005_006.bmp" | "k000_000.bmp" | "b001_000.bmp"
                ))
        {
            let b = prefix(&*volume.open(item.id, &cx)?, 26)?;
            ensure!(
                b.starts_with(b"BM") && b.len() == 26,
                "bad Neko button bitmap"
            );
            let w = u32::from_le_bytes(b[18..22].try_into()?);
            let h = i32::from_le_bytes(b[22..26].try_into()?).unsigned_abs();
            println!("{name} {w} x {h}");
            sizes.insert(name, (w, h));
        }
    }
    for (name, cols, rows) in [
        ("d004_000.bmp", 9, 5),
        ("j005_006.bmp", 8, 5),
        ("k000_000.bmp", 1, 8),
        ("e005_000.bmp", 8, 5),
    ] {
        let (w, h) = sizes.get(name).with_context(|| format!("missing {name}"))?;
        ensure!(w % cols == 0 && h % rows == 0, "unexpected atlas {name}");
    }
    Ok(())
}
